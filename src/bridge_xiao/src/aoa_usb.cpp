#include "aoa_usb.h"

#include <Arduino.h>
#include "USB.h"
#include "device/usbd_pvt.h"
#include "esp32-hal-tinyusb.h"
#include "freertos/semphr.h"
#include "freertos/stream_buffer.h"

#define GOOGLE_VID         0x18D1
#define PHONE_PID          0x4EE1   // what an Android phone shows before the handshake
#define ACCESSORY_PID      0x2D00   // Android accessory mode
#define HANDSHAKE_WAIT_MS  8000     // phone mode: no AOA request by then -> retry as accessory
#define AOA_GET_PROTOCOL   51
#define AOA_SEND_STRING    52
#define AOA_START          53
#define BOOT_MAGIC         0xA0A0C0DE
#define AOA_DESC_LEN       (9 + 7 + 7)

RTC_NOINIT_ATTR static uint32_t boot_as_accessory;   // survives esp_restart(), not power-off

static bool accessory_mode;
static volatile bool aoa_seen, start_requested, accessory_open;
static uint8_t ep_in, ep_out;
static uint8_t rx_buf[512], ctrl_buf[256];
static StreamBufferHandle_t rx_stream;
static SemaphoreHandle_t tx_done;
static volatile uint32_t st_failed, st_bytes, epoch;

static const char *aoa_string_names[] = {"manufacturer", "model", "description", "version", "uri", "serial"};

extern "C" bool tinyusb_vendor_control_request_cb(uint8_t rhport, uint8_t stage, tusb_control_request_t const *req) {
    uint16_t len = req->wLength < sizeof(ctrl_buf) - 1 ? req->wLength : sizeof(ctrl_buf) - 1;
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
            if (stage == CONTROL_STAGE_DATA) Serial.printf("[aoa] request %u, %u bytes\n", req->bRequest, len);
            return true;
        }
        return false;   // stall anything else
    }
}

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

static void drv_reset(uint8_t rhport) {
    accessory_open = false;
    epoch++;
}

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
    epoch++;
    accessory_open = true;
    return len;
}

static bool drv_control(uint8_t rhport, uint8_t stage, tusb_control_request_t const *req) { return false; }

static bool drv_xfer(uint8_t rhport, uint8_t ep_addr, xfer_result_t result, uint32_t n) {
    if (ep_addr == ep_out) {
        if (n) xStreamBufferSend(rx_stream, rx_buf, n, 0);
        usbd_edpt_xfer(rhport, ep_out, rx_buf, sizeof(rx_buf));
    } else if (ep_addr == ep_in) {
        if (result != XFER_RESULT_SUCCESS) st_failed++;
        else st_bytes += n;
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

static bool alive(uint32_t e) { return accessory_open && epoch == e; }

static bool tx_piece(const uint8_t *buf, uint16_t len, uint32_t e) {
    while (!tx_start(buf, len))
        if (alive(e)) vTaskDelay(1);
        else return false;
    for (int t = 1; !xSemaphoreTake(tx_done, pdMS_TO_TICKS(50)); t++) {
        if (!alive(e)) return false;
        if (t % 20 == 0) Serial.printf("[usb] goggles haven't read for %d s\n", t / 20);
    }
    return alive(e);
}

bool aoa_usb_send(const uint8_t *buf, uint32_t len, uint32_t e) {
    static uint8_t zlp;
    for (uint32_t done = 0; done < len;) {
        uint32_t n = len - done < USB_PIECE_SIZE ? len - done : USB_PIECE_SIZE;
        if (!tx_piece(buf + done, n, e)) return false;
        done += n;
    }
    // A write that ends on a full packet gets a zero-length packet, as Android's f_accessory sends.
    return len % 64 || tx_piece(&zlp, 0, e);
}

size_t aoa_usb_read(uint8_t *buf, size_t max, TickType_t wait) { return xStreamBufferReceive(rx_stream, buf, max, wait); }
bool aoa_usb_is_accessory() { return accessory_mode; }
bool aoa_usb_open() { return accessory_open; }
uint32_t aoa_usb_epoch() { return epoch; }
uint32_t aoa_usb_failed() { return st_failed; }
uint32_t aoa_usb_bytes() { return st_bytes; }

static void usb_event(void *, esp_event_base_t, int32_t id, void *) {
    static const char *names[] = {"configured by the goggles", "disconnected", "suspended", "resumed"};
    if (id >= 0 && id < 4) Serial.printf("[usb] %s\n", names[id]);
}

void aoa_usb_begin() {
    accessory_mode = boot_as_accessory == BOOT_MAGIC;
    boot_as_accessory = 0;
    Serial.printf("[usb] %s mode\n", accessory_mode ? "accessory (18d1:2d00)" : "phone (18d1:4ee1)");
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
}

void aoa_usb_poll() {
    if (!accessory_mode && (start_requested || (!aoa_seen && millis() > HANDSHAKE_WAIT_MS))) {
        Serial.println(start_requested ? "[aoa] START received, re-enumerating as accessory"
                                       : "[aoa] no accessory request, retrying directly as accessory");
        Serial.flush();
        delay(100);
        boot_as_accessory = BOOT_MAGIC;
        esp_restart();
    }
}
