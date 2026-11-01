/*
 * Goggles bridge on a Seeed XIAO ESP32S3 (step one).
 * See docs/superpowers/specs/2026-10-31-pc-screen-to-goggles-design.md and src/bridge_xiao/README.md.
 *
 * Log: UART0 on D6 (GPIO43, TX) at 921600 baud, read through a USB-TTL adapter.
 */
#include <Arduino.h>
#include "pc_link.h"

#define LOG_BAUD 921600

#if LINKTEST
/* Desk-only link measurement: Wi-Fi echo/sink through pc_link, plus a UART sink on UART0 RX
 * (D7/GPIO44) that checks the PC's byte pattern i & 0xFF. USB is not used. */

static volatile uint32_t uart_baud_req;

static bool video_hook(const uint8_t *, uint32_t) { return false; }
static void status_hook(LinkStatus &s) { s.ready = 0; }
static void uart_baud_hook(uint32_t baud) { uart_baud_req = baud; }

void setup() {
    Serial.setRxBufferSize(32768);
    Serial.begin(LOG_BAUD);
    Serial.println("\n=== goggles bridge: link test (desk only, USB unused) ===");
    pc_link_begin({video_hook, status_hook, uart_baud_hook});
}

void loop() {
    static uint8_t expected, buf[4096];
    static bool synced;
    if (uart_baud_req) {
        Serial.flush();
        Serial.updateBaudRate(uart_baud_req);
        while (Serial.available()) Serial.read();
        uart_baud_req = 0;
        synced = false;
    }
    size_t n = Serial.read(buf, sizeof(buf));
    if (!n) {
        vTaskDelay(1);
        return;
    }
    uint32_t errors = 0;
    for (size_t i = 0; i < n; i++) {
        if (synced && buf[i] != expected) errors++;
        expected = buf[i] + 1;
        synced = true;
    }
    pc_link_count_sink(n, errors);
}

#else
/* The bridge: plays the phone for the goggles (aoa_usb), replays the app's session start and
 * keep-alive bytes (session), and forwards well-formed video packets from the PC (pc_link). */
#include "aoa_usb.h"
#include "dji_crc.h"
#include "session.h"
#include "video_queue.h"

static volatile uint32_t st_dropped_malformed, st_dropped_not_ready, st_dropped_full;

static bool video_hook(const uint8_t *p, uint32_t n) {
    if (!video_packet_wellformed(p, n)) {
        st_dropped_malformed++;
        Serial.printf("[pc] dropped a packet that isn't a well-formed video packet (%u bytes)\n", (unsigned)n);
        return false;
    }
    if (!session_ready()) {
        st_dropped_not_ready++;
        return false;
    }
    // Wait while the queue is full: the link stops reading TCP, so the PC skips frames. Give up
    // after a second, so the link keeps answering and reporting status while the goggles stall.
    for (int i = 0; !vq_push(p, n, pdMS_TO_TICKS(100)); i++) {
        if (!session_ready()) return false;
        if (i == 9) {
            st_dropped_full++;
            return false;
        }
    }
    return true;
}

static void status_hook(LinkStatus &s) {
    s.ready = session_ready();
    s.queued = vq_count();
    s.usb_video_bytes = session_video_bytes();
    s.usb_failed = aoa_usb_failed();
}

static void stats_task(void *) {
    uint32_t last_rx = 0, last_usb = 0;
    for (;;) {
        vTaskDelay(pdMS_TO_TICKS(2000));
        uint32_t rx = pc_link_rx_bytes(), usb = aoa_usb_bytes();
        Serial.printf("[stat] %s open=%d ready=%d wifi=%d client=%d rx %u kB/s, usb %u kB/s, queue %u, failed %u, "
                      "keep sent %u, dropped %u malformed / %u not ready / %u queue full | goggles",
                      aoa_usb_is_accessory() ? "accessory" : "phone", aoa_usb_open(), session_ready(),
                      pc_link_wifi_up(), pc_link_client_connected(), (unsigned)((rx - last_rx) / 2048),
                      (unsigned)((usb - last_usb) / 2048), vq_count(), (unsigned)aoa_usb_failed(),
                      (unsigned)session_keep_sent(), (unsigned)st_dropped_malformed, (unsigned)st_dropped_not_ready,
                      (unsigned)st_dropped_full);
        session_print_kinds();
        Serial.println();
        last_rx = rx;
        last_usb = usb;
    }
}

void setup() {
    Serial.begin(LOG_BAUD);
    Serial.println("\n=== goggles bridge ===");
    bool have_session = session_load();
    if (!have_session) Serial.println("[session] no valid session.bin in flash (pio run -t uploadsession): USB handshake only");
    vq_begin();
    aoa_usb_begin();
    if (aoa_usb_is_accessory() && have_session) {
        session_start_task();
        pc_link_begin({video_hook, status_hook, NULL});
    }
    xTaskCreatePinnedToCore(stats_task, "stats", 4096, NULL, 1, NULL, 0);
}

void loop() {
    aoa_usb_poll();
    delay(20);
}
#endif
