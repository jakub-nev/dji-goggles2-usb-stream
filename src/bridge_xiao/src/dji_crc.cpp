#include "dji_crc.h"

static uint8_t t8[256];
static uint16_t t16[256];

static void make_tables() {
    static bool made;
    if (made) return;
    for (int n = 0; n < 256; n++) {
        uint8_t c8 = n;
        uint16_t c16 = n;
        for (int i = 0; i < 8; i++) {
            c8 = (c8 & 1) ? (c8 >> 1) ^ 0x8C : c8 >> 1;
            c16 = (c16 & 1) ? (c16 >> 1) ^ 0x8408 : c16 >> 1;
        }
        t8[n] = c8;
        t16[n] = c16;
    }
    made = true;
}

uint8_t dji_crc8(const uint8_t *p, size_t n) {
    make_tables();
    uint8_t c = 0x77;
    while (n--) c = t8[c ^ *p++];
    return c;
}

uint16_t dji_crc16(const uint8_t *p, size_t n) {
    make_tables();
    uint16_t c = 0x3692;
    while (n--) c = (c >> 8) ^ t16[(c ^ *p++) & 0xFF];
    return c;
}

static uint16_t u16(const uint8_t *p) { return p[0] | p[1] << 8; }

bool duml_ok(const uint8_t *p, size_t n) {
    return n >= 13 && p[0] == 0x55 && (p[2] >> 2) == 1 && (size_t)(p[1] | (p[2] & 3) << 8) == n &&
           dji_crc8(p, 3) == p[3] && dji_crc16(p, n - 2) == u16(p + n - 2);
}

bool video_packet_wellformed(const uint8_t *p, uint32_t n) {
    return n >= 71 && p[0] == 0x55 && p[1] == 0xCC && p[2] == 0x4A && p[3] == 0x57 && u16(p + 4) == n - 8 &&
           p[8] == 0x55 && u16(p + 11) == n - 8 && p[31] == dji_crc8(p + 8, 23) &&
           u16(p + n - 2) == dji_crc16(p + 8, n - 10);
}
