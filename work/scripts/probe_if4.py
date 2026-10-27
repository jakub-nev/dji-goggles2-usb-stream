#!/usr/bin/env python3
"""Focused probe of IF4 (the only responding vendor interface).

Tries to understand the packet format by sending smaller/different probes.
"""
from ctypes import *
import ctypes.util
import struct
import sys

L = CDLL(ctypes.util.find_library('usb-1.0') or 'libusb-1.0.so')

# Signatures
for name, args, rest in [
    ('libusb_init', [POINTER(c_void_p)], c_int),
    ('libusb_exit', [c_void_p], None),
    ('libusb_get_device_list', [c_void_p, POINTER(c_void_p)], c_int),
    ('libusb_free_device_list', [c_void_p, c_int], None),
    ('libusb_get_device_descriptor', [c_void_p, c_void_p], c_int),
    ('libusb_open', [c_void_p, POINTER(c_void_p)], c_int),
    ('libusb_close', [c_void_p], None),
    ('libusb_set_configuration', [c_void_p, c_int], c_int),
    ('libusb_claim_interface', [c_void_p, c_int], c_int),
    ('libusb_release_interface', [c_void_p, c_int], c_int),
    ('libusb_detach_kernel_driver', [c_void_p, c_int], c_int),
    ('libusb_control_transfer', [
        c_void_p, c_uint8, c_uint8, c_uint16, c_uint16,
        c_void_p, c_uint16, c_uint32], c_int),
    ('libusb_bulk_transfer', [
        c_void_p, c_uint8, c_void_p, c_int,
        POINTER(c_int), c_uint32], c_int),
]:
    setattr(L, name, getattr(L, name))
    getattr(L, name).argtypes = args
    if rest is not None:
        getattr(L, name).restype = rest


def probe():
    ctx = c_void_p()
    L.libusb_init(ctx)

    dev_list = (c_void_p * 128)()
    count = L.libusb_get_device_list(ctx, cast(dev_list, POINTER(c_void_p)))

    target = None
    for i in range(count):
        buf = create_string_buffer(18)
        r = L.libusb_get_device_descriptor(dev_list[i], cast(buf, c_void_p))
        if r >= 0:
            vid, pid = struct.unpack_from('<HH', buf, 8)
            if vid == 0x2ca3 and pid == 0x0020:
                target = dev_list[i]
                break

    if not target:
        print("Not found"); L.libusb_free_device_list(dev_list, 1); return

    handle = c_void_p()
    L.libusb_open(target, byref(handle))
    L.libusb_free_device_list(dev_list, 1)

    for i in range(8):
        L.libusb_detach_kernel_driver(handle, i)
    L.libusb_set_configuration(handle, 0)
    L.libusb_claim_interface(handle, 4)  # IF4 only

    print("=== IF4 probing ===\n")

    # Probes: smaller and more targeted
    probes = [
        # (name, data)
        ("1x00", b'\x00'),
        ("2x00", b'\x00\x00'),
        ("3x00", b'\x00\x00\x00'),
        ("4x00", b'\x00\x00\x00\x00'),
        ("8x00", b'\x00' * 8),
        ("16x00", b'\x00' * 16),
        ("32x00", b'\x00' * 32),
        ("64x00", b'\x00' * 64),
        ("1x01", b'\x01'),
        ("1xff", b'\xff'),
        ("55aa", b'\x55\xaa'),
        ("55aa55aa", b'\x55\xaa\x55\xaa'),
        ("5555aa", b'\x55\x55\xaa'),
        ("09430306 6b", bytes([0x09, 0x43, 0x03, 0x06, 0x6b])),
        # Try the "ones" data truncated
        ("1fff", b'\xff' * 4),
        ("3fff", b'\xff' * 3),
    ]

    for name, data in probes:
        transferred = c_int(0)
        buf = (c_uint8 * len(data))(*data)
        r = L.libusb_bulk_transfer(handle, 0x04, buf, len(buf), byref(transferred), 1000)
        if r != 0 or transferred.value == 0:
            print(f"  {name:>12}: write timeout/fail (r={r})")
            continue

        # Read with increasing timeouts
        for read_timeout in [100, 500, 1000]:
            read_buf = create_string_buffer(512)
            rt = c_int(0)
            r2 = L.libusb_bulk_transfer(handle, 0x85, read_buf, 512, byref(rt), read_timeout)
            if r2 == 0 and rt.value > 0:
                print(f"  {name:>12}: wrote {transferred.value}, read {rt.value}: {read_buf.raw[:min(rt.value,80)].hex()}")
                break
            elif read_timeout == 1000:
                print(f"  {name:>12}: wrote {transferred.value}, no response in {read_timeout}ms")

    L.libusb_release_interface(handle, 4)
    L.libusb_close(handle)
    L.libusb_exit(ctx)


if __name__ == '__main__':
    probe()
