// DJI DUML v1 checksums and the video-packet check (mirrors src/common/crc.py and
// common/video.py is_wellformed_video_packet; work/PROTOCOL.md §9.1, §9.5).
#pragma once
#include <stddef.h>
#include <stdint.h>

uint8_t dji_crc8(const uint8_t *p, size_t n);     // init 0x77, reflected poly 0x8C
uint16_t dji_crc16(const uint8_t *p, size_t n);   // init 0x3692, reflected poly 0x8408

// A DUML v1 packet with correct length and both CRCs.
bool duml_ok(const uint8_t *p, size_t n);

// The only thing the bridge forwards from the PC: len >= 71, 55 CC 4A 57, both lengths = len - 8,
// inner sync 0x55, header crc8 at byte 31, crc16 at the end.
bool video_packet_wellformed(const uint8_t *p, uint32_t n);
