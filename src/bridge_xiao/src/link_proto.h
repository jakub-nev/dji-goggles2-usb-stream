// PC <-> bridge link: TCP frames of u32 LE length | u8 type | payload, length = 1 + payload.
// Mirrors src/common/link.py; keep the two in step.
#pragma once
#include <stdint.h>

#define LINK_PORT          5700
#define LINK_MDNS_NAME     "goggles-bridge"

#define FT_VIDEO           0x01   // PC -> bridge: one DJI video packet for the goggles
#define FT_ECHO            0x02   // PC -> bridge: answered with FT_ECHO_REPLY (link test)
#define FT_SINK            0x03   // PC -> bridge: counted and dropped (link test)
#define FT_UART_BAUD       0x04   // PC -> bridge: u32 LE baud for the UART sink (link-test build)
#define FT_REBOOT_DOWNLOAD 0x05   // PC -> bridge (desk): restart into the ROM bootloader for flashing
#define FT_STATUS          0x81   // bridge -> PC, every 200 ms
#define FT_ECHO_REPLY      0x82
#define FT_NEED_KEYFRAME   0x83   // bridge -> PC: a video packet was dropped; send an IDR

#define LINK_MAX_PAYLOAD   65543  // the largest possible DJI packet: 8 + 0xFFFF

struct __attribute__((packed)) LinkStatus {
    uint8_t ready, queued;
    uint16_t reserved;
    uint32_t rx_bytes, usb_video_bytes, usb_failed, sink_bytes, sink_errors;
};
static_assert(sizeof(LinkStatus) == 24, "LinkStatus must match STATUS_FMT '<BBHIIIII'");
