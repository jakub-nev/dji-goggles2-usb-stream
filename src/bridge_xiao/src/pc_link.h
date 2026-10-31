// Wi-Fi + TCP link to the PC sender (frames per link_proto.h).
#pragma once
#include <stddef.h>
#include <stdint.h>
#include "link_proto.h"

struct LinkHooks {
    bool (*video)(const uint8_t *p, uint32_t n);   // false = dropped, the PC is asked for an IDR
    void (*status)(LinkStatus &s);                 // fills ready, queued, usb_video_bytes, usb_failed
    void (*uart_baud)(uint32_t baud);              // link-test build only; may be NULL
};

// A byte transport the frame parser runs on (TCP now; a UART could replace it).
struct LinkIo {
    int (*read)(uint8_t *buf, size_t max);         // bytes read (0 = none yet), -1 = closed
    bool (*write)(const uint8_t *buf, size_t n);
};

// Joins Wi-Fi (wifi_secrets.h), power save off, mDNS LINK_MDNS_NAME, and serves one TCP client
// at a time on LINK_PORT from its own task.
void pc_link_begin(const LinkHooks &h);

// Parses and dispatches frames from io until it closes; sends STATUS every 200 ms.
void link_serve(const LinkIo &io);

// Ask the PC for an IDR (sent at most once per 500 ms).
void pc_link_need_keyframe();

// Link-test UART sink adds its counts here so they reach the PC in STATUS.
void pc_link_count_sink(uint32_t bytes, uint32_t errors);

// For the log line.
bool pc_link_wifi_up();
bool pc_link_client_connected();
uint32_t pc_link_rx_bytes();
