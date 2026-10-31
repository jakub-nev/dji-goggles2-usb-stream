/*
 * AOA test for DJI Goggles 2 on a Seeed XIAO ESP32S3 (throwaway experiment).
 *
 * The XIAO plugs into the goggles' USB-C port (goggles in Virtual Flight mode)
 * and pretends to be an Android phone:
 *   1. enumerates as a phone (18d1:4ee1), answers the Android Open Accessory
 *      handshake and logs every request and string the goggles send
 *   2. on START, restarts and re-enumerates as an accessory (18d1:2d00) with one
 *      bulk IN/OUT interface, like a phone running the DJI app
 *   3. replays clip.bin from the clip partition: the DJI app's own write() calls
 *      from a raw capture (work/scripts/make_clip.py), with their original timing.
 *      Two gates hold the writes the app sent in reaction to the goggles until the
 *      goggles send the same trigger; meanwhile the app's earlier ping writes repeat.
 *      After the last record it loops from the first keyframe. Everything the
 *      goggles send back is logged.
 * If the goggles never start the handshake, it retries directly as an accessory.
 *
 * Log: UART0 on D6 (GPIO43, TX) / D7 (GPIO44, RX) at 921600 baud, read through a
 * USB-TTL adapter.
 */
#include <Arduino.h>
#include "USB.h"
#include "esp32-hal-tinyusb.h"
#include "device/usbd_pvt.h"
#include "esp_partition.h"
#include "esp_timer.h"
#include "freertos/stream_buffer.h"

#define LOG_BAUD           921600
#define GOOGLE_VID         0x18D1
#define PHONE_PID          0x4EE1   // what an Android phone shows before the handshake
#define ACCESSORY_PID      0x2D00   // Android accessory mode
#define HANDSHAKE_WAIT_MS  8000     // phone mode: no AOA request by then -> retry as accessory
#define START_DELAY_MS     500      // accessory mode: pause after the goggles configure us
#define SEND_ZLP           1        // end transfers that are a multiple of 64 bytes with a ZLP
#define CLIP_SUBTYPE       0x40
#define PIECE_SIZE         8128     // 127 x 64: the S3 USB core counts only 127 packets per transfer and
                                    // this TinyUSB (dcd_esp32sx) doesn't split, so larger writes go out in
                                    // pieces; a multiple of 64 keeps the packets identical
#define REPEAT_GAP_US      500000   // pause before repeating a gate's ping writes (the app pings every ~0.5 s)
#define NO_INDEX           0xFFFFFFFF
#define MAX_GATES          4

#define AOA_GET_PROTOCOL   51
#define AOA_SEND_STRING    52
#define AOA_START          53

#define BOOT_MAGIC         0xA0A0C0DE
RTC_NOINIT_ATTR static uint32_t boot_as_accessory;   // survives esp_restart(), not power-off

static bool accessory_mode;
static volatile bool aoa_seen, start_requested, accessory_open;
static uint8_t ep_in, ep_out;
static uint8_t rx_buf[512];
static uint8_t ctrl_buf[256];
static StreamBufferHandle_t rx_stream;
static SemaphoreHandle_t tx_done;

static const esp_partition_t *clip;
static uint32_t clip_count, clip_loop;
static uint32_t *rec_off;   // flash offset of each clip record

/* A gated write: held until the goggles send src -> app, cmd set/id (ACK or REQ). */
struct Gate { uint32_t rec, wait_from; uint8_t src, set, id, ack; volatile bool seen; };
static Gate gates[MAX_GATES];
static int ngates;

/* Stats, printed by the logger task. */
static volatile uint32_t st_writes, st_loops, st_bytes, st_rx_bytes, st_tx_fail;

/* ---------- DUML v1 (same CRCs as work/scripts/replay_pc_mode.py) ---------- */

static uint8_t crc8(const uint8_t *p, size_t n) {
    uint8_t c = 0x77;
    while (n--) {
        c ^= *p++;
        for (int i = 0; i < 8; i++) c = (c & 1) ? (c >> 1) ^ 0x8C : c >> 1;
    }
    return c;
}

static uint16_t crc16(const uint8_t *p, size_t n) {
    uint16_t c = 0x3692;
    while (n--) {
        c ^= *p++;
        for (int i = 0; i < 8; i++) c = (c & 1) ? (c >> 1) ^ 0x8408 : c >> 1;
    }
    return c;
}

static bool duml_ok(const uint8_t *p, size_t n) {
    return n >= 13 && p[0] == 0x55 && (p[2] >> 2) == 1 && (size_t)(p[1] | (p[2] & 3) << 8) == n &&
           crc8(p, 3) == p[3] && crc16(p, n - 2) == (uint16_t)(p[n - 2] | p[n - 1] << 8);
}

static void print_hex(const uint8_t *p, size_t n, size_t max) {
    for (size_t i = 0; i < n && i < max; i++) Serial.printf("%02x ", p[i]);
    if (n > max) Serial.printf("... (%u bytes)", (unsigned)n);
    Serial.println();
}

/* ---------- AOA control requests (vendor requests to the device) ---------- */

static const char *aoa_string_names[] = {"manufacturer", "model", "description", "version", "uri", "serial"};

extern "C" bool tinyusb_vendor_control_request_cb(uint8_t rhport, uint8_t stage, tusb_control_request_t const *req) {
    uint16_t len = req->wLength < sizeof(ctrl_buf) - 1 ? req->wLength : sizeof(ctrl_buf) - 1;
    if (stage == CONTROL_STAGE_SETUP)
        Serial.printf("[ctl] bmRequestType=0x%02x bRequest=%u wValue=%u wIndex=%u wLength=%u\n",
                      req->bmRequestType, req->bRequest, req->wValue, req->wIndex, req->wLength);
    switch (req->bRequest) {
    case AOA_GET_PROTOCOL:
        if (stage == CONTROL_STAGE_SETUP) {
            static uint16_t version = 2;
            aoa_seen = true;
            return tud_control_xfer(rhport, req, &version, 2);
        }
        return true;
    case AOA_SEND_STRING:
        if (stage == CONTROL_STAGE_SETUP) {
            memset(ctrl_buf, 0, sizeof(ctrl_buf));
            return tud_control_xfer(rhport, req, ctrl_buf, len);
        }
        if (stage == CONTROL_STAGE_DATA)
            Serial.printf("[aoa] %s = \"%s\"\n", req->wIndex < 6 ? aoa_string_names[req->wIndex] : "?", ctrl_buf);
        return true;
    case AOA_START:
        if (stage == CONTROL_STAGE_SETUP) {
            aoa_seen = true;
            start_requested = true;
            return tud_control_status(rhport, req);
        }
        return true;
    default:
        if (req->bRequest >= 54 && req->bRequest <= 58) {   // AOA2 HID / audio: accept and log
            if (stage == CONTROL_STAGE_SETUP)
                return req->wLength ? tud_control_xfer(rhport, req, ctrl_buf, len) : tud_control_status(rhport, req);
            if (stage == CONTROL_STAGE_DATA) {
                Serial.printf("[aoa] request %u data: ", req->bRequest);
                print_hex(ctrl_buf, len, 64);
            }
            return true;
        }
        return false;   // stall anything else
    }
}

/* ---------- Accessory interface: descriptor + TinyUSB class driver ---------- */

#define AOA_DESC_LEN (9 + 7 + 7)

static uint16_t aoa_descriptor(uint8_t *dst, uint8_t *itf) {
    uint8_t str = tinyusb_add_string_descriptor("Android Accessory Interface");
    uint8_t ep = tinyusb_get_free_duplex_endpoint();
    if (!ep) return 0;
    ep_out = ep;
    ep_in = 0x80 | ep;
    // Same shape as Android's f_accessory: class/subclass 0xFF/0xFF, bulk IN then bulk OUT.
    uint8_t d[AOA_DESC_LEN] = {
        9, TUSB_DESC_INTERFACE, *itf, 0, 2, 0xFF, 0xFF, 0x00, str,
        7, TUSB_DESC_ENDPOINT, ep_in, TUSB_XFER_BULK, 64, 0, 0,
        7, TUSB_DESC_ENDPOINT, ep_out, TUSB_XFER_BULK, 64, 0, 0,
    };
    *itf += 1;
    memcpy(dst, d, sizeof(d));
    return sizeof(d);
}

static void drv_init(void) {}

static void drv_reset(uint8_t rhport) { accessory_open = false; }

static uint16_t drv_open(uint8_t rhport, tusb_desc_interface_t const *itf, uint16_t max_len) {
    if (itf->bInterfaceClass != 0xFF || itf->bInterfaceSubClass != 0xFF) return 0;
    uint16_t len = sizeof(tusb_desc_interface_t);
    uint8_t const *p = tu_desc_next(itf);
    for (int i = 0; i < itf->bNumEndpoints; i++) {
        if (len >= max_len || tu_desc_type(p) != TUSB_DESC_ENDPOINT) return 0;
        if (!usbd_edpt_open(rhport, (tusb_desc_endpoint_t const *)p)) return 0;
        len += tu_desc_len(p);
        p = tu_desc_next(p);
    }
    usbd_edpt_xfer(rhport, ep_out, rx_buf, sizeof(rx_buf));
    accessory_open = true;
    return len;
}

static bool drv_control(uint8_t rhport, uint8_t stage, tusb_control_request_t const *req) { return false; }

static bool drv_xfer(uint8_t rhport, uint8_t ep_addr, xfer_result_t result, uint32_t n) {
    if (ep_addr == ep_out) {
        if (n) xStreamBufferSend(rx_stream, rx_buf, n, 0);
        usbd_edpt_xfer(rhport, ep_out, rx_buf, sizeof(rx_buf));
    } else if (ep_addr == ep_in) {
        if (result != XFER_RESULT_SUCCESS) st_tx_fail++;
        xSemaphoreGive(tx_done);
    }
    return true;
}

static usbd_class_driver_t aoa_driver;

extern "C" usbd_class_driver_t const *usbd_app_driver_get_cb(uint8_t *driver_count) {
    aoa_driver.init = drv_init;
    aoa_driver.reset = drv_reset;
    aoa_driver.open = drv_open;
    aoa_driver.control_xfer_cb = drv_control;
    aoa_driver.xfer_cb = drv_xfer;
    aoa_driver.sof = NULL;
    *driver_count = 1;
    return &aoa_driver;
}

static bool tx_start(const uint8_t *buf, uint16_t len) {
    xSemaphoreTake(tx_done, 0);
    if (!accessory_open || !usbd_edpt_claim(0, ep_in)) return false;
    if (!usbd_edpt_xfer(0, ep_in, (uint8_t *)buf, len)) {
        usbd_edpt_release(0, ep_in);
        return false;
    }
    return true;
}

/* Wait for the goggles to read the transfer; complain every second they don't. */
static bool tx_wait(uint32_t what) {
    for (int s = 1; !xSemaphoreTake(tx_done, pdMS_TO_TICKS(1000)); s++) {
        if (!accessory_open) return false;
        Serial.printf("[play] goggles haven't read clip record %u for %d s\n", (unsigned)what, s);
    }
    return true;
}

/* ---------- Clip playback ---------- */

struct RecHdr { uint8_t kind, a, b, c; uint32_t t_us, len; };   // see make_clip.py

static bool read_hdr(uint32_t idx, RecHdr &h) {
    return esp_partition_read(clip, rec_off[idx], &h, sizeof(h)) == ESP_OK;
}

/* Send one app write as captured; writes over PIECE_SIZE go out in pieces, read ahead from flash. */
static bool send_write(uint32_t idx, uint32_t len, uint8_t *buf[2]) {
    static uint8_t zlp;
    uint32_t off = rec_off[idx] + sizeof(RecHdr), done = 0, n = len < PIECE_SIZE ? len : PIECE_SIZE;
    int cur = 0;
    if (esp_partition_read(clip, off, buf[cur], n) != ESP_OK) return false;
    for (;;) {
        while (!tx_start(buf[cur], n) && accessory_open) vTaskDelay(1);
        if (!accessory_open) return false;
        uint32_t left = len - done - n, next = left < PIECE_SIZE ? left : PIECE_SIZE;
        if (next && esp_partition_read(clip, off + done + n, buf[cur ^ 1], next) != ESP_OK) return false;
        if (!tx_wait(idx)) return false;
        done += n;
        st_bytes += n;
        if (!next) break;
        cur ^= 1;
        n = next;
    }
    if (SEND_ZLP && len % 64 == 0 && tx_start(&zlp, 0)) tx_wait(idx);
    st_writes++;
    return true;
}

static Gate *gate_at(uint32_t idx) {
    for (int g = 0; g < ngates; g++)
        if (gates[g].rec == idx) return &gates[g];
    return NULL;
}

/* The gate whose wait region [wait_from, rec) contains idx, if its trigger has arrived. */
static Gate *triggered_gate_ahead(uint32_t idx) {
    for (int g = 0; g < ngates; g++)
        if (gates[g].seen && gates[g].wait_from != NO_INDEX && idx >= gates[g].wait_from && idx < gates[g].rec)
            return &gates[g];
    return NULL;
}

static void player_task(void *) {
    uint8_t *buf[2];
    for (int i = 0; i < 2; i++) buf[i] = (uint8_t *)heap_caps_malloc(PIECE_SIZE, MALLOC_CAP_INTERNAL | MALLOC_CAP_8BIT);
    if (!buf[0] || !buf[1]) {
        Serial.println("[play] out of memory for buffers");
        vTaskDelete(NULL);
    }
    for (;;) {
        while (!accessory_open) vTaskDelay(pdMS_TO_TICKS(10));
        vTaskDelay(pdMS_TO_TICKS(START_DELAY_MS));
        for (int g = 0; g < ngates; g++) gates[g].seen = false;
        Serial.printf("[play] starting clip: %u records, loops from record %u\n", (unsigned)clip_count,
                      (unsigned)clip_loop);
        uint32_t i = 0;
        bool waiting = false, video_started = false;
        RecHdr h;
        // Record i is due at base + its t_us; base moves on loops, gates and repeats.
        auto rebase = [&](uint32_t idx) { return read_hdr(idx, h) ? esp_timer_get_time() - h.t_us : 0; };
        int64_t base = rebase(0);
        while (accessory_open) {
            if (i == clip_count) {
                i = clip_loop;
                st_loops++;
                base = rebase(i);
            }
            if (!read_hdr(i, h)) {
                Serial.println("[play] clip read failed");
                vTaskDelete(NULL);
            }
            if (h.kind == 'G') {
                Gate *g = gate_at(i);
                if (g->seen) {
                    Serial.printf("[play] goggles sent %s %02x %02x/%02x: sending the app's reply\n",
                                  g->ack ? "ACK" : "REQ", g->src, g->set, g->id);
                    waiting = false;
                    base = rebase(++i);
                } else {
                    if (!waiting)
                        Serial.printf("[play] waiting for %s %02x %02x/%02x from the goggles, repeating the app's pings\n",
                                      g->ack ? "ACK" : "REQ", g->src, g->set, g->id);
                    waiting = true;
                    if (g->wait_from != NO_INDEX) {
                        i = g->wait_from;
                        base = rebase(i) + REPEAT_GAP_US;
                    } else {
                        vTaskDelay(1);
                    }
                }
                continue;
            }
            Gate *ahead = NULL;
            while (esp_timer_get_time() < base + h.t_us && !(ahead = triggered_gate_ahead(i))) vTaskDelay(1);
            if (ahead) {   // the app reacted within milliseconds, so skip straight to the gated write
                i = ahead->rec;
                continue;
            }
            if (i == clip_loop && !video_started) {
                Serial.println("[play] first keyframe going out");
                video_started = true;
            }
            if (!send_write(i, h.len, buf)) break;
            i++;
        }
        Serial.println("[play] goggles closed the accessory, waiting");
    }
}

/* ---------- Logger: decode what the goggles send ---------- */

struct Kind { uint8_t ack, src, dst, set, id; uint32_t count; };
static Kind kinds[64];
static int nkinds;

static void on_packet(const uint8_t *p, size_t n, int chan) {
    if (!duml_ok(p, n)) {
        Serial.printf("[rx] chan=%02x non-DUML %u bytes: ", chan, (unsigned)n);
        print_hex(p, n, 32);
        return;
    }
    Kind k = {(uint8_t)(p[8] >> 7), p[4], p[5], p[9], p[10], 0};
    for (int g = 0; g < ngates; g++)
        if (!gates[g].seen && gates[g].src == k.src && gates[g].set == k.set && gates[g].id == k.id &&
            gates[g].ack == k.ack)
            gates[g].seen = true;
    Kind *e = NULL;
    for (int i = 0; i < nkinds; i++)
        if (!memcmp(&kinds[i], &k, 5)) e = &kinds[i];
    if (!e && nkinds < 64) {
        e = &kinds[nkinds++];
        *e = k;
    }
    if (e && e->count++ >= 3) return;   // print the first three of each kind
    Serial.printf("[rx] %s%s %02x->%02x seq=%u set=%02x id=%02x payload: ", chan ? "(mux) " : "",
                  k.ack ? "ACK" : "REQ", k.src, k.dst, p[6] | p[7] << 8, k.set, k.id);
    print_hex(p + 11, n - 13, 48);
}

static void logger_task(void *) {
    static uint8_t pbuf[4096];
    size_t plen = 0, raw_dumped = 0;
    uint32_t last = millis(), last_bytes = 0;
    for (;;) {
        size_t n = xStreamBufferReceive(rx_stream, pbuf + plen, sizeof(pbuf) - plen, pdMS_TO_TICKS(100));
        if (n) {
            st_rx_bytes += n;
            if (raw_dumped < 512) {   // first bytes raw, in case they aren't DUML at all
                Serial.print("[rx raw] ");
                print_hex(pbuf + plen, n, 512 - raw_dumped);
                raw_dumped += n;
            }
            plen += n;
            size_t i = 0;
            while (plen - i >= 4) {
                if (pbuf[i] != 0x55) { i++; continue; }
                if (pbuf[i + 1] == 0xCC) {   // 55 CC <chan> 57 <len16> 00 00 + payload
                    if (plen - i < 8) break;
                    size_t m = 8 + (pbuf[i + 4] | pbuf[i + 5] << 8);
                    if (m > sizeof(pbuf)) { i++; continue; }
                    if (plen - i < m) break;
                    on_packet(pbuf + i + 8, m - 8, pbuf[i + 2]);
                    i += m;
                    continue;
                }
                size_t m = pbuf[i + 1] | (pbuf[i + 2] & 3) << 8;
                if (crc8(pbuf + i, 3) != pbuf[i + 3] || m < 13) { i++; continue; }
                if (plen - i < m) break;
                on_packet(pbuf + i, m, 0);
                i += m;
            }
            if (i == 0 && plen == sizeof(pbuf)) i = plen / 2;   // stuck on garbage: drop some
            memmove(pbuf, pbuf + i, plen - i);
            plen -= i;
        }
        if (millis() - last >= 2000) {
            uint32_t b = st_bytes;
            Serial.printf("[stat] mode=%s open=%d sent %u writes, %u kB/s, loops %u, failed transfers %u | from goggles %u bytes",
                          accessory_mode ? "accessory" : "phone", accessory_open, (unsigned)st_writes,
                          (unsigned)((b - last_bytes) / 2048), (unsigned)st_loops, (unsigned)st_tx_fail,
                          (unsigned)st_rx_bytes);
            for (int i = 0; i < nkinds; i++)
                Serial.printf(", %s %02x->%02x %02x/%02x x%u", kinds[i].ack ? "ACK" : "REQ", kinds[i].src,
                              kinds[i].dst, kinds[i].set, kinds[i].id, (unsigned)kinds[i].count);
            Serial.println();
            last = millis();
            last_bytes = b;
        }
    }
}

static void usb_event(void *, esp_event_base_t, int32_t id, void *) {
    static const char *names[] = {"configured by the goggles", "disconnected", "suspended", "resumed"};
    if (id >= 0 && id < 4) Serial.printf("[usb] %s\n", names[id]);
}

/* Index the clip records and collect the gates (format in work/scripts/make_clip.py). */
static bool load_clip() {
    clip = esp_partition_find_first(ESP_PARTITION_TYPE_DATA, (esp_partition_subtype_t)CLIP_SUBTYPE, "clip");
    uint8_t hdr[16];
    if (!clip || esp_partition_read(clip, 0, hdr, 16) != ESP_OK || memcmp(hdr, "AOACLIP2", 8)) return false;
    memcpy(&clip_count, hdr + 8, 4);
    memcpy(&clip_loop, hdr + 12, 4);
    if (!clip_count || clip_loop >= clip_count) return false;
    rec_off = (uint32_t *)malloc(clip_count * sizeof(uint32_t));
    if (!rec_off) return false;
    uint32_t off = 16;
    for (uint32_t i = 0; i < clip_count; i++) {
        RecHdr h;
        rec_off[i] = off;
        if (off + sizeof(h) > clip->size || !read_hdr(i, h)) return false;
        if (h.kind == 'G') {
            uint8_t d[8];
            if (ngates == MAX_GATES || esp_partition_read(clip, off + sizeof(h), d, 8) != ESP_OK) return false;
            Gate &g = gates[ngates++];
            g = {i, (uint32_t)(d[4] | d[5] << 8 | d[6] << 16 | (uint32_t)d[7] << 24), h.a, h.b, h.c, d[0], false};
        } else if (h.kind != 'W') {
            return false;
        }
        off += sizeof(h) + ((h.len + 3) & ~3u);
    }
    Serial.printf("[clip] %u records (%u gates), %u kB, loops from record %u\n", (unsigned)clip_count,
                  (unsigned)ngates, (unsigned)(off / 1024), (unsigned)clip_loop);
    return off <= clip->size;
}

/* ---------- Arduino ---------- */

void setup() {
    Serial.begin(LOG_BAUD);
    accessory_mode = boot_as_accessory == BOOT_MAGIC;
    boot_as_accessory = 0;
    Serial.printf("\n=== DJI AOA test: %s mode ===\n", accessory_mode ? "accessory (18d1:2d00)" : "phone (18d1:4ee1)");

    clip = esp_partition_find_first(ESP_PARTITION_TYPE_DATA, (esp_partition_subtype_t)CLIP_SUBTYPE, "clip");
    if (!load_clip()) {
        clip = NULL;
        Serial.println("[clip] no valid clip.bin in flash (pio run -t uploadclip); handshake logging only");
    }

    rx_stream = xStreamBufferCreate(16384, 1);
    tx_done = xSemaphoreCreateBinary();

    USB.VID(GOOGLE_VID);
    USB.PID(accessory_mode ? ACCESSORY_PID : PHONE_PID);
    USB.manufacturerName("Google");
    USB.productName(accessory_mode ? "Android Accessory" : "Android");
    USB.serialNumber("0123456789ABCDEF");
    USB.usbClass(0);
    USB.usbSubClass(0);
    USB.usbProtocol(0);
    USB.onEvent(usb_event);
    tinyusb_enable_interface(USB_INTERFACE_CUSTOM, AOA_DESC_LEN, aoa_descriptor);
    USB.begin();

    xTaskCreatePinnedToCore(logger_task, "log", 4096, NULL, 2, NULL, 0);
    if (accessory_mode && clip) xTaskCreatePinnedToCore(player_task, "play", 4096, NULL, 5, NULL, 1);
}

void loop() {
    if (!accessory_mode && (start_requested || (!aoa_seen && millis() > HANDSHAKE_WAIT_MS))) {
        Serial.println(start_requested ? "[aoa] START received, re-enumerating as accessory"
                                       : "[aoa] no accessory request from the goggles, retrying directly as accessory");
        Serial.flush();
        delay(100);
        boot_as_accessory = BOOT_MAGIC;
        esp_restart();
    }
    delay(20);
}
