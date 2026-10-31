// A small queue of video packets from the PC, waiting for the USB writer. Kept short on purpose:
// when it is full the PC link stops reading TCP, so the PC skips frames instead of queueing them.
#pragma once
#include <stdint.h>
#include "freertos/FreeRTOS.h"

#define VIDEO_QUEUE_SLOTS 2

void vq_begin();
bool vq_push(const uint8_t *p, uint32_t n, TickType_t wait);    // copies the packet
bool vq_peek(const uint8_t **p, uint32_t *n, TickType_t wait);  // oldest packet, stays queued
void vq_pop();                                                   // release the peeked packet
void vq_clear();
uint8_t vq_count();
