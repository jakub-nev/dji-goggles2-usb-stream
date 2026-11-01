// USB side: the XIAO plays an Android phone for the goggles (ported from esp32-aoa-test).
//   phone mode      18d1:4ee1, answers the AOA handshake; START (or no handshake within 8 s)
//                   restarts the chip as an accessory
//   accessory mode  18d1:2d00 with one bulk IN/OUT interface, like a phone running the DJI app
#pragma once
#include <stddef.h>
#include <stdint.h>
#include "freertos/FreeRTOS.h"

#define USB_PIECE_SIZE 8128   // 127 x 64: the S3 core counts at most 127 packets per transfer and
                              // this TinyUSB (dcd_esp32sx) doesn't split; see work/PROTOCOL.md §9.6

void aoa_usb_begin();                  // reads the boot flag, sets up USB
void aoa_usb_poll();                   // call from loop(): phone mode -> restart as accessory when due
bool aoa_usb_is_accessory();
bool aoa_usb_open();                   // the goggles have opened the accessory interface
uint32_t aoa_usb_epoch();              // changes on every USB reset and every (re)open
// Blocking; false as soon as the interface closes or the epoch moves on from `epoch`, so a send
// can never land in a newer session than the one it belongs to.
bool aoa_usb_send(const uint8_t *buf, uint32_t len, uint32_t epoch);
size_t aoa_usb_read(uint8_t *buf, size_t max, TickType_t wait);   // bytes from the goggles
uint32_t aoa_usb_failed();             // IN transfers that didn't complete successfully
uint32_t aoa_usb_bytes();              // bytes the goggles have read
