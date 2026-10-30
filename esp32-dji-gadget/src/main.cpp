/*
 * DJI Gadget Box Firmware for ESP32-S3 (Seeed Studio XIAO) — USB-ONLY mode
 *
 * Pure wired relay. No WiFi, no TCP.
 *   Goggles (USB host, AOA) ←bulk→ ESP32-S3 (USB device) ←CDC bytes→ PC
 *
 * The PC runs gadget_pc_server.py which talks to the ESP32 over its native
 * USB CDC serial port (/dev/ttyACM*). Bulk data from goggles arrives on the
 * vendor-specific IN/OUT endpoints; it is echoed back through the CDC RX
 * buffer so the PC can read/write it.
 *
 * Hardware: Seeed Studio XIAO ESP32S3 (8MB Flash, 4MB PSRAM, Rev3)
 * Debug: Native USB serial (auto-flash via DTR/RTS on Rev3 boards)
 */

#include <Arduino.h>
#include "USBVendor.h"

/* ==========================================================================
 * Configuration
 * ========================================================================== */

#define HEARTBEAT_INTERVAL_MS  10000    /* Interval between heartbeat packets   */
#define VENDOR_EP_SIZE        512       /* Full-speed bulk endpoint packet size */

/* Buffer sizes (PSRAM-backed) — USB vendor endpoint buffers for AOA bulk data */
#define VENDOR_RX_BUF_SIZE     (32 * 1024)   /* Goggles → ESP32 bulk IN data */
#define VENDOR_TX_BUF_SIZE     (32 * 1024)   /* PC    → ESP32 bulk OUT data  */

/* ==========================================================================
 * Globals
 * ========================================================================== */

/* USBVendor instance — backs vendor-specific control + bulk endpoints */
USBVendor usb;

/* Circular buffers for vendor bulk data. Allocated in PSRAM in setup(). */
static uint8_t *vendor_rx_buf = nullptr;   /* Data from goggles (USB bulk IN) */
static size_t   rx_head = 0, rx_tail = 0, rx_len = 0;

static uint8_t *vendor_tx_buf = nullptr;   /* Data to goggles (USB bulk OUT) */
static size_t   tx_head = 0, tx_tail = 0, tx_len = 0;

/* Heart beat state — toggles between FOREGROUND(0) and BACKGROUND(1) */
static int heartbeat_state = 0;
static unsigned long last_heartbeat_ms = 0;

/* AOA data-mode flag — set when START control request completes */
static volatile bool aoa_started = false;

/* ==========================================================================
 * Circular buffer helpers (PSRAM-backed)
 * ========================================================================== */

static void vendor_buf_write(const uint8_t *data, size_t len) {
    if (len == 0 || data == nullptr || vendor_rx_buf == nullptr) return;
    size_t free_space = VENDOR_RX_BUF_SIZE - rx_len;
    if (len > free_space) len = free_space;

    for (size_t i = 0; i < len; i++) {
        vendor_rx_buf[rx_head] = data[i];
        rx_head = (rx_head + 1) % VENDOR_RX_BUF_SIZE;
    }
    rx_len += len;
}

static size_t vendor_buf_read(uint8_t *out, size_t max) {
    if (rx_len == 0 || max == 0 || out == nullptr || vendor_rx_buf == nullptr) return 0;
    size_t n = max < rx_len ? max : rx_len;
    for (size_t i = 0; i < n; i++) {
        out[i] = vendor_rx_buf[rx_tail];
        rx_tail = (rx_tail + 1) % VENDOR_RX_BUF_SIZE;
    }
    rx_len -= n;
    return n;
}

static void vendor_tx_buf_write(const uint8_t *data, size_t len) {
    if (len == 0 || data == nullptr || vendor_tx_buf == nullptr) return;
    size_t free_space = VENDOR_TX_BUF_SIZE - tx_len;
    if (len > free_space) len = free_space;

    for (size_t i = 0; i < len; i++) {
        vendor_tx_buf[tx_head] = data[i];
        tx_head = (tx_head + 1) % VENDOR_TX_BUF_SIZE;
    }
    tx_len += len;
}

static size_t vendor_tx_buf_read(uint8_t *out, size_t max) {
    if (tx_len == 0 || max == 0 || out == nullptr || vendor_tx_buf == nullptr) return 0;
    size_t n = max < tx_len ? max : tx_len;
    for (size_t i = 0; i < n; i++) {
        out[i] = vendor_tx_buf[tx_tail];
        tx_tail = (tx_tail + 1) % VENDOR_TX_BUF_SIZE;
    }
    tx_len -= n;
    return n;
}

/* ==========================================================================
 * Heart beat packet — JSON format matching DJI SDK AppHeartBeatInfo
 *   {"runningState":N}  N=0 FOREGROUND, N=1 BACKGROUND
 * ========================================================================== */

static size_t build_heartbeat(uint8_t *buf, size_t sz) {
    if (sz < 20) return 0;
    int n = heartbeat_state;
    int w = snprintf((char *)buf, sz, "{\"runningState\":%d}", n);
    return (w > 0 && (size_t)w < sz) ? (size_t)w : 0;
}

/* ==========================================================================
 * USB Vendor Control Handler — AOA Protocol (Android Open Accessory)
 *
 * Callback signature per Arduino-ESP32 USBVendor.h:
 *   bool handler(uint8_t port, uint8_t stage, arduino_usb_control_request_t*)
 * ========================================================================== */

/* ==========================================================================
 * USB Control String Table — used for AOA SEND_STRING (request 53)
 * Indices match what PROBE response references + extra strings
 * ========================================================================== */

static const char* control_strings[] = {
    /* 0 */ "http://dji.com/gadget",     /* URI config (A0)   */
    /* 1 */ "1.0",                        /* version (A1)      */
    /* 2 */ "DJI",                        /* manufacturer (A3) */
    /* 3 */ "Gadget Box",                 /* model (A4)        */
    /* 4 */ "ESP32-S3 DJI Gadget Box",   /* serial (A5)       */
    /* 5 */ "1.0",                        /* firmware version  */
};
static const size_t CONTROL_STRING_COUNT = sizeof(control_strings) / sizeof(control_strings[0]);

/* ==========================================================================
 * Build UTF-16 LE string descriptor into buffer
 * Returns total descriptor length (including header bytes)
 * ========================================================================== */

static size_t build_string_descriptor(const char *str, uint8_t *buf, size_t sz) {
    if (!str || !buf || sz < 2) return 0;
    size_t slen = strlen(str);
    size_t total = 2 + slen * 2;  /* len byte + type byte + UTF-16 chars */
    if (total > sz) total = sz;

    buf[0]   = total;           /* Descriptor length */
    buf[1]   = 0x03;            /* bDescriptorType = STRING */
    for (size_t i = 0; i < slen && (2 + i * 2) < total - 1; i++) {
        buf[2 + i * 2]     = ((uint8_t*)str)[i];      /* Low byte (LE) */
        buf[2 + i * 2 + 1] = 0x00;                     /* High byte */
    }
    return total;
}

/* ==========================================================================
 * AOA PROBE response (request 51) — accessory identification
 * Format per Android Open Accessory spec v2:
 *   length(2) type(1?) vendorId(2) productId(2)
 *   protocolVersion(4) numURIConfigs(1) URIStringIndex(2)
 *   serialNumberIndex(2) manufacturerIndex(2) modelIndex(2)
 * Total = 18 bytes. Type field is NOT part of standard spec —
 * the DJI APK sends length=0x1200 which we decode as LE uint16.
 * ========================================================================== */

static const uint8_t probe_response[] = {
    /* layout: length, type-field, vendorId, productId, protoVer[4],
       numURI, URIidx[2], serialIdx[2], mfgIdx[2], modelIdx[2] */
    0x12, 0x00,                           /* 0x0012 = 18 bytes (LE), "type" byte from spec */
    0xD1, 0x18,                           /* vendorId  = 0x18D1 (Google) */
    0x01, 0xD0,                           /* productId = 0xD001 (Accessory v2) */
    0x05, 0x00, 0x00, 0x01,               /* protocolVersion = 0x01000005 */
    0x01,                                 /* numURIConfigs = 1 */
    0x09, 0x00,                           /* URIStringIndex = 9 (LE) */
    0x06, 0x00,                           /* serialNumberIndex = 6 (LE) */
    0x03, 0x00,                           /* manufacturerIndex = 3 (LE) */
    0x04, 0x00,                           /* modelIndex = 4 (LE) */
};

/* Debug LED on GPIO15 — toggles on every USB vendor control request.
 * Blink rate reveals if goggles are sending AOA requests. */
static void debug_led_toggle(void) {
    static bool led_on = false;
    led_on = !led_on;
    pinMode(15, OUTPUT);
    digitalWrite(15, led_on ? HIGH : LOW);
}

bool vendor_control_handler(uint8_t port, uint8_t stage,
                            arduino_usb_control_request_t const * req) {
    debug_led_toggle();  /* Fast blink = control request received */

    /* Only handle Vendor → Device requests */
    if (req->bmRequestType != REQUEST_TYPE_VENDOR ||
        req->bmRequestRecipient != REQUEST_RECIPIENT_DEVICE) {
        return false;
    }

    switch (req->bRequest) {

        case 51: { /* === AOA PROBE === */
            if (stage == REQUEST_STAGE_SETUP) {
                uint16_t want = req->wLength;
                if (want > sizeof(probe_response)) want = sizeof(probe_response);
                usb.sendResponse(port, req, (void *)probe_response, want);
            }
            /* DATA/ACK: nothing — SETUP response fulfills the transfer. */
            return true;
        }

        case 52: { /* === AOA START === */
            if (stage == REQUEST_STAGE_ACK) {
                aoa_started = true;
                Serial.println("[aoa] Data mode active — bulk transfer enabled");
            } else if (stage == REQUEST_STAGE_SETUP) {
                /* Auto-ACK the START request in SETUP stage. */
                usb.sendResponse(port, req, nullptr, 0);
            }
            return true;
        }

        case 53: { /* === AOA SEND_STRING === */
            uint16_t idx = (uint16_t)req->wValue;
            if (idx < CONTROL_STRING_COUNT && idx > 0) {
                uint8_t buf[128];
                size_t total = build_string_descriptor(
                    control_strings[idx], buf, sizeof(buf));
                if (stage == REQUEST_STAGE_SETUP) {
                    usb.sendResponse(port, req, buf, total);
                }
            } else if (idx == 0 && stage == REQUEST_STAGE_SETUP) {
                /* URI config string index — respond with empty to complete handshake. */
                usb.sendResponse(port, req, nullptr, 0);
            }
            return true;
        }

        default:
            Serial.printf("[usb] Unknown vendor request 0x%02X\n", req->bRequest);
            break;
    }

    return false;
}

/* ==========================================================================
 * Bulk data callback — called by TinyUSB when bulk IN/OUT is available
 * ========================================================================== */

void usb_vendor_rx_cb(uint8_t port, uint32_t tx_len) {
    /* Goggles sent data on bulk OUT (→ our RX buffer). Forward to CDC for PC. */
    if (!aoa_started || !usb.mounted()) return;

    uint8_t chunk[512];
    size_t n = tx_len < sizeof(chunk) ? tx_len : sizeof(chunk);
    /* Note: TinyUSB provides the data via usb.read() in the relay loop. */
}

/* ==========================================================================
 * Relay loop — bidirectional USB ↔ CDC forwarding
 * ========================================================================== */

void loop(void) {
    unsigned long now = millis();

    /* --- Wait for USB mount (host connected) --- */
    if (!usb.mounted()) {
        delay(10);
        return;
    }

    /* --- Direction A: Goggles → PC via CDC serial ---
     * Goggles send bulk OUT data → we read it from vendor endpoints and echo
     * it back through Serial (CDC RX) so the PC app can read it. */
    if (aoa_started) {
        int avail = usb.available();
        if (avail > 0) {
            uint8_t chunk[512];
            size_t n = (size_t)avail < sizeof(chunk) ? (size_t)avail : sizeof(chunk);
            size_t read_n = usb.read(chunk, n);

            /* Store in vendor buffer for PC to consume */
            vendor_buf_write(chunk, read_n);

            /* Also echo through CDC Serial so PC can read it raw */
            Serial.write(chunk, read_n);
        }

        /* --- Direction B: PC → Goggles via CDC serial → USB bulk IN ---
         * The PC sends data via CDC (Serial.write). We drain the CDC RX buffer
         * and forward it to the goggles via vendor bulk OUT. */
        if (Serial.available() > 0) {
            uint8_t chunk[512];
            size_t n = (size_t)Serial.available() < sizeof(chunk)
                       ? (size_t)Serial.available() : sizeof(chunk);
            size_t read_n = Serial.read(chunk, n);

            /* Forward to goggles via USB bulk OUT endpoint */
            usb.write(chunk, read_n);
            usb.flush();
        }
    }

    /* --- Periodic heartbeat packet (via CDC → PC) --- */
    if (aoa_started && now - last_heartbeat_ms >= HEARTBEAT_INTERVAL_MS) {
        last_heartbeat_ms = now;

        uint8_t hb[32];
        size_t hblen = build_heartbeat(hb, sizeof(hb));
        if (hblen > 0) {
            /* Send heartbeat to PC via CDC Serial */
            Serial.write(hb, hblen);
            /* Also send to goggles via USB bulk OUT */
            usb.write(hb, hblen);
            usb.flush();
        }

        heartbeat_state = 1 - heartbeat_state; /* Toggle 0↔1 */
    }

    delay(1); /* Yield to FreeRTOS scheduler */
}

/* ==========================================================================
 * Setup — initialize USB vendor device and CDC serial
 * ========================================================================== */

void setup(void) {
    Serial.begin(115200);

    /* Goggles are USB HOST (AOA), not a PC — they won't enumerate the CDC
     * serial port.  Boot output may go nowhere; the delay gives any attached
     * PC time to enumerate before data starts flowing. */
    delay(3000);

    Serial.println("\n========================================");
    Serial.println("  DJI Gadget Box — ESP32-S3 (USB-only)");
    Serial.println("========================================");

    /* Check PSRAM availability */
    if (psramFound()) {
        Serial.println("[mem] PSRAM found");
    } else {
        Serial.println("[mem] WARNING: No PSRAM!");
    }

    /* Allocate circular buffers in PSRAM */
    vendor_rx_buf = (uint8_t *)malloc(VENDOR_RX_BUF_SIZE);
    vendor_tx_buf = (uint8_t *)malloc(VENDOR_TX_BUF_SIZE);
    if (!vendor_rx_buf || !vendor_tx_buf) {
        Serial.println("[FATAL] Failed to allocate PSRAM buffers — aborting");
        while (1) delay(1000);
    }
    Serial.printf("[mem] Buffers: RX=%u TX=%u\n", VENDOR_RX_BUF_SIZE, VENDOR_TX_BUF_SIZE);

    /* Register control transfer handler for AOA protocol */
    usb.onRequest(vendor_control_handler);

    /* Initialize USB vendor device (AOA) */
    usb.begin();

    Serial.println("[usb] Vendor device ready — awaiting goggles");
    Serial.println("\n[main] Relay loop running\n");
}
