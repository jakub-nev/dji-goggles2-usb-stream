/* probe.c - Minimal libusb probe for DJI Goggles 2 vendor interface IF4 */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <stdint.h>
#include <libusb-1.0/libusb.h>

static const uint16_t VID = 0x2ca3;
static const uint16_t PID = 0x0020;

/* Test payloads */
typedef struct {
    const char *name;
    const uint8_t *data;
    int len;
} probe_t;

static probe_t probes[] = {
    {"1x00",    (uint8_t[]){0x00},                                  1},
    {"2x00",    (uint8_t[]){0x00, 0x00},                            2},
    {"4x00",    (uint8_t[]){0x00, 0x00, 0x00, 0x00},                4},
    {"8x00",    (uint8_t[]){0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00}, 8},
    {"16x00",   NULL, 16},                                          /* filled below */
    {"32x00",   NULL, 32},
    {"64x00",   NULL, 64},
    {"1xff",    (uint8_t[]){0xff},                                  1},
    {"4xff",    (uint8_t[]){0xff, 0xff, 0xff, 0xff},                4},
    {"55aa",    (uint8_t[]){0x55, 0xaa},                            2},
    {"5555aa",  (uint8_t[]){0x55, 0x55, 0xaa},                     3},
    {"aa55",    (uint8_t[]){0xaa, 0x55},                            2},
};

static void hexdump(const uint8_t *d, int len) {
    int i;
    for (i = 0; i < len && i < 80; i++) {
        printf("%02x", d[i]);
    }
}

int main(void) {
    libusb_context *ctx = NULL;
    libusb_device **devs = NULL;
    libusb_device_handle *handle = NULL;
    ssize_t count;
    int r, i;
    uint8_t desc[18];
    ssize_t n_probes = sizeof(probes) / sizeof(probes[0]);

    /* Fill fixed payloads */
    memset(probes[4].data ? (uint8_t *)probes[4].data : (void*)0x1, 0, 16);
    for (i = 0; i < 32; i++) probes[5].data[i] = 0; /* will allocate below */

    /* Actually let's use static buffers instead */
    uint8_t buf_16[16], buf_32[32], buf_64[64];
    memset(buf_16, 0, 16);
    memset(buf_32, 0, 32);
    memset(buf_64, 0, 64);

    probes[4].data = buf_16;
    probes[5].data = buf_32;
    probes[6].data = buf_64;

    printf("=== DJI Goggles 2 IF4 Probe ===\n\n");

    /* Init libusb */
    r = libusb_init(&ctx);
    if (r < 0) { fprintf(stderr, "init failed: %s\n", libusb_error_name(r)); return 1; }

    count = libusb_get_device_list(ctx, &devs);
    if (count < 0) { fprintf(stderr, "get_device_list failed\n"); return 1; }

    /* Find device */
    libusb_device *target = NULL;
    for (i = 0; i < count; i++) {
        libusb_get_device_descriptor(devs[i], (struct libusb_device_descriptor *)desc);
        if (*(uint16_t *)(desc + 8) == VID && *(uint16_t *)(desc + 10) == PID) {
            target = devs[i];
            printf("Found VID=0x%04x PID=0x%04x bus=%d addr=%d\n",
                   VID, PID, libusb_get_bus_number(target), libusb_get_device_address(target));
            break;
        }
    }

    if (!target) {
        printf("Not found.\n");
        goto done;
    }

    r = libusb_open(target, &handle);
    if (r < 0) {
        printf("Open failed: %s (need root or udev rules?)\n", libusb_error_name(r));
        goto done;
    }

    /* Detach all kernel drivers */
    for (i = 0; i < 8; i++) {
        r = libusb_detach_kernel_driver(handle, i);
        if (r == 0) printf("Detached IF%d\n", i);
    }

    /* Set config & claim IF4 */
    libusb_set_configuration(handle, 0);
    r = libusb_claim_interface(handle, 4);
    if (r != 0) {
        printf("Claim IF4 failed: %s\n", libusb_error_name(r));
        goto done;
    }

    /* Try read on IN endpoint first, before any write */
    uint8_t rdbuf[512];
    int transferred = 0;
    r = libusb_bulk_transfer(handle, 0x85, rdbuf, sizeof(rdbuf), &transferred, 500);
    if (r == 0 && transferred > 0) {
        printf("Unsolicited read (before write): %d bytes: ", transferred);
        hexdump(rdbuf, transferred);
        printf("\n");
    }

    /* Now probe */
    for (i = 0; i < n_probes; i++) {
        uint8_t wrbuf[64];
        int wlen;

        if (probes[i].len > 64) continue; /* skip oversized for now */
        memcpy(wrbuf, probes[i].data, probes[i].len);
        wlen = probes[i].len;

        transferred = 0;
        r = libusb_bulk_transfer(handle, 0x04, wrbuf, wlen, &transferred, 1000);
        if (r != 0 || transferred == 0) {
            printf("%-12s: write fail/r=%d\n", probes[i].name, r);
            continue;
        }

        /* Read with short timeout first */
        uint8_t resp[512];
        int rlen = 0;
        int got = 0;
        for (int to = 100; to <= 1000 && !got; to *= 3) {
            rlen = 0;
            r = libusb_bulk_transfer(handle, 0x85, resp, sizeof(resp), &rlen, to);
            if (r == 0 && rlen > 0) got = 1;
        }

        if (got) {
            printf("%-12s: wrote %d, read %3d: ", probes[i].name, transferred, rlen);
            hexdump(resp, rlen);
            printf("\n");
        } else {
            printf("%-12s: wrote %d, no response\n", probes[i].name, transferred);
        }

        /* Small delay to allow any delayed responses */
        libusb_handle_events_timeout(ctx, &(struct libusb_timespec){.tv_sec=0, .tv_nsec=50000000});
    }

    libusb_release_interface(handle, 4);

done:
    if (handle) libusb_close(handle);
    libusb_free_device_list(devs, 1);
    libusb_exit(ctx);
    printf("\nDone.\n");
    return 0;
}
