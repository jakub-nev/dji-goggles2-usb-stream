#include "session.h"

#include <Arduino.h>
#include "aoa_usb.h"
#include "dji_crc.h"
#include "esp_partition.h"
#include "esp_timer.h"
#include "video_queue.h"

#define SESSION_SUBTYPE   0x41
#define START_DELAY_MS    500      // after the goggles open the accessory
#define REPEAT_GAP_US     500000   // pause before repeating a gate's ping writes (the app pings every ~0.5 s)
#define MAX_GATES         4
#define MAX_WRITE         4096     // the largest session write (checked at load)

struct RecHdr { uint8_t kind, a, b, c; uint32_t t_us, len; };   // see make_session.py

/* A gated write: held until the goggles send src -> app, cmd set/id (ACK or REQ). */
struct Gate { uint32_t rec, wait_from; uint8_t src, set, id, ack; volatile bool seen; };

static const esp_partition_t *part;
static uint32_t start_count, keep_count, keep_period_us, *rec_off;
static Gate gates[MAX_GATES];
static int ngates;
static volatile bool ready;
static volatile uint32_t st_video_bytes, st_keep_sent;
static uint32_t session_epoch;        // the USB epoch this session belongs to

static bool alive() { return aoa_usb_open() && aoa_usb_epoch() == session_epoch; }

bool session_ready() { return ready; }
uint32_t session_video_bytes() { return st_video_bytes; }
uint32_t session_keep_sent() { return st_keep_sent; }

static bool read_hdr(uint32_t i, RecHdr &h) { return esp_partition_read(part, rec_off[i], &h, sizeof(h)) == ESP_OK; }

bool session_load() {
    part = esp_partition_find_first(ESP_PARTITION_TYPE_DATA, (esp_partition_subtype_t)SESSION_SUBTYPE, "session");
    uint8_t hdr[20];
    if (!part || esp_partition_read(part, 0, hdr, 20) != ESP_OK || memcmp(hdr, "AOASESS1", 8)) return false;
    memcpy(&start_count, hdr + 8, 4);
    memcpy(&keep_count, hdr + 12, 4);
    memcpy(&keep_period_us, hdr + 16, 4);
    uint32_t total = start_count + keep_count;
    if (!start_count || !keep_count || !(rec_off = (uint32_t *)malloc(total * sizeof(uint32_t)))) return false;
    uint32_t off = 20;
    for (uint32_t i = 0; i < total; i++) {
        RecHdr h;
        rec_off[i] = off;
        if (off + sizeof(h) > part->size || !read_hdr(i, h)) return false;
        if (h.kind == 'G' && i < start_count) {
            uint8_t d[8];
            if (ngates == MAX_GATES || esp_partition_read(part, off + sizeof(h), d, 8) != ESP_OK) return false;
            uint32_t from;
            memcpy(&from, d + 4, 4);
            gates[ngates++] = {i, from, h.a, h.b, h.c, d[0], false};
        } else if (h.kind != 'W' || h.len > MAX_WRITE) {
            return false;
        }
        off += sizeof(h) + ((h.len + 3) & ~3u);
    }
    Serial.printf("[session] %u start records (%d gates), %u keep-alive records every %.1f s, %u kB\n",
                  (unsigned)start_count, ngates, (unsigned)keep_count, keep_period_us / 1e6, (unsigned)(off / 1024));
    return off <= part->size;
}

static bool send_record(uint32_t i, const RecHdr &h) {
    static uint8_t buf[MAX_WRITE];
    return esp_partition_read(part, rec_off[i] + sizeof(h), buf, h.len) == ESP_OK && aoa_usb_send(buf, h.len, session_epoch);
}

static Gate *gate_at(uint32_t i) {
    for (int g = 0; g < ngates; g++)
        if (gates[g].rec == i) return &gates[g];
    return NULL;
}

/* The gate whose wait region [wait_from, rec) contains i, if its trigger has arrived. */
static Gate *triggered_gate_ahead(uint32_t i) {
    for (int g = 0; g < ngates; g++)
        if (gates[g].seen && i >= gates[g].wait_from && i < gates[g].rec) return &gates[g];
    return NULL;
}

/* The app's session start with its gates (the spike's player logic). False if the goggles left. */
static bool run_start() {
    for (int g = 0; g < ngates; g++) gates[g].seen = false;
    RecHdr h;
    auto rebase = [&](uint32_t i) { return read_hdr(i, h) ? esp_timer_get_time() - (int64_t)h.t_us : 0; };
    int64_t base = rebase(0);
    bool waiting = false;
    for (uint32_t i = 0; i < start_count;) {
        if (!alive() || !read_hdr(i, h)) return false;
        if (h.kind == 'G') {
            Gate *g = gate_at(i);
            if (g->seen) {
                Serial.printf("[session] goggles sent %s %02x %02x/%02x: sending the app's reply\n",
                              g->ack ? "ACK" : "REQ", g->src, g->set, g->id);
                waiting = false;
                base = rebase(++i);
            } else {
                if (!waiting)
                    Serial.printf("[session] waiting for %s %02x %02x/%02x from the goggles, repeating the app's pings\n",
                                  g->ack ? "ACK" : "REQ", g->src, g->set, g->id);
                waiting = true;
                i = g->wait_from;
                base = rebase(i) + REPEAT_GAP_US;
            }
            continue;
        }
        Gate *ahead = NULL;
        while (esp_timer_get_time() < base + (int64_t)h.t_us && !(ahead = triggered_gate_ahead(i))) {
            if (!alive()) return false;
            vTaskDelay(1);
        }
        if (ahead) {   // the app reacted within milliseconds, so skip straight to the gated write
            i = ahead->rec;
            continue;
        }
        if (!send_record(i, h)) return false;
        i++;
    }
    return true;
}

/* After the start: the app's keep-alive records on their schedule, video packets in between. */
static void run_streaming() {
    uint32_t k = 0;
    RecHdr h;
    int64_t base = esp_timer_get_time();
    if (!read_hdr(start_count, h)) return;
    while (alive()) {
        int64_t due = base + h.t_us, now = esp_timer_get_time();
        if (now >= due) {
            if (!send_record(start_count + k, h)) return;
            st_keep_sent++;
            if (++k == keep_count) {
                k = 0;
                base += keep_period_us;
            }
            if (!read_hdr(start_count + k, h)) return;
            continue;
        }
        const uint8_t *p;
        uint32_t n;
        TickType_t wait = pdMS_TO_TICKS((due - now) / 1000);
        if (vq_peek(&p, &n, wait ? wait : 1)) {
            bool ok = aoa_usb_send(p, n, session_epoch);
            vq_pop();
            if (!ok) return;
            st_video_bytes += n;
        }
    }
}

static void writer_task(void *) {
    for (;;) {
        while (!aoa_usb_open()) vTaskDelay(pdMS_TO_TICKS(10));
        vTaskDelay(pdMS_TO_TICKS(START_DELAY_MS));
        if (!aoa_usb_open()) continue;
        session_epoch = aoa_usb_epoch();
        Serial.println("[session] goggles opened the accessory: replaying the app's session start");
        if (run_start()) {
            ready = true;
            Serial.println("[session] session up: video from the PC may flow");
            run_streaming();
        }
        ready = false;
        vq_clear();
        Serial.println("[session] the goggles closed or reset the accessory: waiting to start a fresh session");
    }
}

/* ---------- What the goggles send: logged, and matched against the gates ---------- */

struct Kind { uint8_t ack, src, dst, set, id; uint32_t count; };
static Kind kinds[64];
static int nkinds;

static void on_packet(const uint8_t *p, size_t n) {
    if (!duml_ok(p, n)) {
        Serial.printf("[rx] non-DUML packet, %u bytes\n", (unsigned)n);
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
    Serial.printf("[rx] %s %02x->%02x seq=%u set=%02x id=%02x, %u payload bytes\n", k.ack ? "ACK" : "REQ", k.src,
                  k.dst, p[6] | p[7] << 8, k.set, k.id, (unsigned)(n - 13));
}

void session_print_kinds() {
    for (int i = 0; i < nkinds; i++)
        Serial.printf(", %s %02x->%02x %02x/%02x x%u", kinds[i].ack ? "ACK" : "REQ", kinds[i].src, kinds[i].dst,
                      kinds[i].set, kinds[i].id, (unsigned)kinds[i].count);
}

static void reader_task(void *) {
    static uint8_t pbuf[4096];
    size_t plen = 0;
    for (;;) {
        size_t n = aoa_usb_read(pbuf + plen, sizeof(pbuf) - plen, pdMS_TO_TICKS(100));
        if (!n) continue;
        plen += n;
        size_t i = 0;
        while (plen - i >= 4) {
            if (pbuf[i] != 0x55) { i++; continue; }
            if (pbuf[i + 1] == 0xCC) {   // 55 CC 30 75 <len16> 00 00 + DUML
                if (plen - i < 8) break;
                size_t m = 8 + (pbuf[i + 4] | pbuf[i + 5] << 8);
                if (m > sizeof(pbuf)) { i++; continue; }
                if (plen - i < m) break;
                on_packet(pbuf + i + 8, m - 8);
                i += m;
                continue;
            }
            size_t m = pbuf[i + 1] | (pbuf[i + 2] & 3) << 8;
            if (dji_crc8(pbuf + i, 3) != pbuf[i + 3] || m < 13) { i++; continue; }
            if (plen - i < m) break;
            on_packet(pbuf + i, m);
            i += m;
        }
        if (i == 0 && plen == sizeof(pbuf)) i = plen / 2;   // stuck on garbage: drop some
        memmove(pbuf, pbuf + i, plen - i);
        plen -= i;
    }
}

void session_start_task() {
    xTaskCreatePinnedToCore(writer_task, "session", 6144, NULL, 5, NULL, 1);
    xTaskCreatePinnedToCore(reader_task, "goggles-rx", 4096, NULL, 3, NULL, 1);
}
