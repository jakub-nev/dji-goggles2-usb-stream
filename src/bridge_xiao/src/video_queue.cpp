#include "video_queue.h"

#include <Arduino.h>
#include <string.h>
#include "freertos/semphr.h"
#include "link_proto.h"

static uint8_t *slot[VIDEO_QUEUE_SLOTS];
static uint32_t len[VIDEO_QUEUE_SLOTS];
static volatile uint32_t head, tail;       // head: next to fill, tail: oldest; both count up
static SemaphoreHandle_t filled, free_slots, lock;

void vq_begin() {
    for (int i = 0; i < VIDEO_QUEUE_SLOTS; i++) {
        slot[i] = (uint8_t *)heap_caps_malloc(LINK_MAX_PAYLOAD, MALLOC_CAP_SPIRAM | MALLOC_CAP_8BIT);
        if (!slot[i]) slot[i] = (uint8_t *)heap_caps_malloc(LINK_MAX_PAYLOAD, MALLOC_CAP_8BIT);
    }
    filled = xSemaphoreCreateCounting(VIDEO_QUEUE_SLOTS, 0);
    free_slots = xSemaphoreCreateCounting(VIDEO_QUEUE_SLOTS, VIDEO_QUEUE_SLOTS);
    lock = xSemaphoreCreateMutex();
}

bool vq_push(const uint8_t *p, uint32_t n, TickType_t wait) {
    if (n > LINK_MAX_PAYLOAD || !slot[head % VIDEO_QUEUE_SLOTS] || !xSemaphoreTake(free_slots, wait)) return false;
    xSemaphoreTake(lock, portMAX_DELAY);
    uint32_t i = head % VIDEO_QUEUE_SLOTS;
    memcpy(slot[i], p, n);
    len[i] = n;
    head++;
    xSemaphoreGive(lock);
    xSemaphoreGive(filled);
    return true;
}

bool vq_peek(const uint8_t **p, uint32_t *n, TickType_t wait) {
    if (!xSemaphoreTake(filled, wait)) return false;
    xSemaphoreGive(filled);                // peek: the count drops in vq_pop
    uint32_t i = tail % VIDEO_QUEUE_SLOTS;
    *p = slot[i];
    *n = len[i];
    return true;
}

void vq_pop() {
    if (!xSemaphoreTake(filled, 0)) return;
    xSemaphoreTake(lock, portMAX_DELAY);
    tail++;
    xSemaphoreGive(lock);
    xSemaphoreGive(free_slots);
}

void vq_clear() {
    while (uxSemaphoreGetCount(filled)) vq_pop();
}

uint8_t vq_count() { return uxSemaphoreGetCount(filled); }
