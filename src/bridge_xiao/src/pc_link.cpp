#include "pc_link.h"

#include <Arduino.h>
#include <ESPmDNS.h>
#include <WiFi.h>
#include "esp32-hal-tinyusb.h"

#if __has_include("wifi_secrets.h")
#include "wifi_secrets.h"
#define HAVE_WIFI_SECRETS 1
#else
#define HAVE_WIFI_SECRETS 0   // see include/wifi_secrets.example.h
#endif

#define STATUS_EVERY_MS     200
#define KEYFRAME_GAP_MS     500

static LinkHooks hooks;
static volatile uint32_t rx_bytes, sink_bytes, sink_errors;
static volatile bool want_keyframe;
static WiFiClient client;
static volatile bool client_connected;
static uint8_t frame[5 + LINK_MAX_PAYLOAD];

void pc_link_need_keyframe() { want_keyframe = true; }
bool pc_link_wifi_up() { return WiFi.status() == WL_CONNECTED; }
bool pc_link_client_connected() { return client_connected; }
uint32_t pc_link_rx_bytes() { return rx_bytes; }

void pc_link_count_sink(uint32_t bytes, uint32_t errors) {
    sink_bytes += bytes;
    sink_errors += errors;
}

static bool send_frame(const LinkIo &io, uint8_t type, const void *payload, uint32_t n) {
    uint8_t head[5];
    uint32_t len = n + 1;
    memcpy(head, &len, 4);
    head[4] = type;
    return io.write(head, 5) && (n == 0 || io.write((const uint8_t *)payload, n));
}

static void dispatch(const LinkIo &io, uint8_t type, const uint8_t *p, uint32_t n) {
    switch (type) {
    case FT_VIDEO:
        rx_bytes += n;
        if (!hooks.video || !hooks.video(p, n)) pc_link_need_keyframe();
        break;
    case FT_ECHO:
        send_frame(io, FT_ECHO_REPLY, p, n);
        break;
    case FT_SINK:
        sink_bytes += n;
        break;
    case FT_UART_BAUD:
        if (n == 4 && hooks.uart_baud) {
            uint32_t baud;
            memcpy(&baud, p, 4);
            hooks.uart_baud(baud);
        }
        break;
    case FT_REBOOT_DOWNLOAD:   // desk only: the XIAO, not the goggles, restarts into its ROM bootloader
        Serial.println("[link] restarting into the ROM bootloader for flashing");
        Serial.flush();
        // Hands the USB pins back to the chip's own USB-serial port first, so the ROM bootloader
        // is reachable over USB (a bare force-download restart leaves them on USB-OTG: no device).
        usb_persist_restart(RESTART_BOOTLOADER);
        break;
    default:
        Serial.printf("[link] unknown frame type 0x%02x (%u bytes), ignored\n", type, (unsigned)n);
    }
}

void link_serve(const LinkIo &io) {
    uint32_t have = 0, need = 5, last_status = 0, last_keyframe = 0;
    for (;;) {
        uint32_t now = millis();
        if (now - last_status >= STATUS_EVERY_MS) {
            LinkStatus s = {};
            if (hooks.status) hooks.status(s);
            s.rx_bytes = rx_bytes;
            s.sink_bytes = sink_bytes;
            s.sink_errors = sink_errors;
            if (!send_frame(io, FT_STATUS, &s, sizeof(s))) return;
            last_status = now;
        }
        if (want_keyframe && now - last_keyframe >= KEYFRAME_GAP_MS) {
            want_keyframe = false;
            if (!send_frame(io, FT_NEED_KEYFRAME, NULL, 0)) return;
            last_keyframe = now;
        }
        int got = io.read(frame + have, need - have);
        if (got < 0) return;
        if (got == 0) {
            vTaskDelay(1);
            continue;
        }
        have += got;
        if (have < need) continue;
        if (need == 5) {
            uint32_t len;
            memcpy(&len, frame, 4);
            if (len == 0 || len > LINK_MAX_PAYLOAD + 1) {
                Serial.printf("[link] bad frame length %u, dropping the connection\n", (unsigned)len);
                return;
            }
            need = 4 + len;
            if (have < need) continue;
        }
        dispatch(io, frame[4], frame + 5, need - 5);
        have = 0;
        need = 5;
    }
}

static int tcp_read(uint8_t *buf, size_t max) {
    int n = client.available();   // read what arrived before a close, then report the close
    if (n > 0) return client.read(buf, (size_t)n < max ? n : max);
    return client.connected() ? 0 : -1;
}

static bool tcp_write(const uint8_t *buf, size_t n) {
    return client.connected() && client.write(buf, n) == n;
}

static void link_task(void *) {
    if (!HAVE_WIFI_SECRETS) {
        Serial.println("[link] include/wifi_secrets.h missing: Wi-Fi disabled");
        vTaskDelete(NULL);
    }
#if HAVE_WIFI_SECRETS
    WiFi.mode(WIFI_STA);
    WiFi.setSleep(false);                 // power save off: lower and steadier latency
    WiFi.setHostname(LINK_MDNS_NAME);
    WiFi.begin(WIFI_SSID, WIFI_PASSWORD);
#endif
    while (WiFi.status() != WL_CONNECTED) vTaskDelay(pdMS_TO_TICKS(200));
    Serial.printf("[link] wifi up, ip %s, rssi %d dBm\n", WiFi.localIP().toString().c_str(), WiFi.RSSI());
    if (MDNS.begin(LINK_MDNS_NAME)) MDNS.addService("goggles-bridge", "tcp", LINK_PORT);
    WiFiServer server(LINK_PORT);
    server.begin();
    server.setNoDelay(true);
    const LinkIo tcp = {tcp_read, tcp_write};
    for (;;) {
        client = server.available();
        if (!client) {
            vTaskDelay(pdMS_TO_TICKS(20));
            continue;
        }
        client.setNoDelay(true);
        Serial.printf("[link] PC connected from %s\n", client.remoteIP().toString().c_str());
        client_connected = true;
        link_serve(tcp);
        client_connected = false;
        client.stop();
        Serial.println("[link] PC disconnected");
    }
}

void pc_link_begin(const LinkHooks &h) {
    hooks = h;
    xTaskCreatePinnedToCore(link_task, "link", 8192, NULL, 4, NULL, 0);
}
