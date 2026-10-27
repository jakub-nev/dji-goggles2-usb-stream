#!/usr/bin/env python3
"""Probe IF4 on DJI Goggles 2 using pyusb bulk transfers."""
import sys, time
import usb.core
import usb.util

VID = 0x2ca3
PID = 0x0020

# Hardcoded from lsusb -v: IF4 uses EP4 OUT (0x04), EP5 IN (0x85)
EP_OUT = 0x04
EP_IN = 0x85

probes = [
    ("1x00",     b'\x00'),
    ("2x00",     b'\x00\x00'),
    ("4x00",     b'\x00'*4),
    ("8x00",     b'\x00'*8),
    ("16x00",    b'\x00'*16),
    ("32x00",    b'\x00'*32),
    ("64x00",    b'\x00'*64),
    ("1xff",     b'\xff'),
    ("4xff",     b'\xff'*4),
    ("55aa",     b'\x55\xaa'),
    ("aa55",     b'\xaa\x55'),
    ("5555aa",   b'\x55\x55\xaa'),
]

def hexdump(data, cols=16):
    lines = []
    for i in range(0, min(len(data), 80), cols):
        chunk = data[i:i+cols]
        hx = ' '.join(f'{b:02x}' for b in chunk)
        lines.append(hx)
    return ' '.join(lines)

def main():
    dev = usb.core.find(idVendor=VID, idProduct=PID)
    if dev is None:
        print("Not found")
        sys.exit(1)

    print(f"Found DJI {dev.idVendor:#06x}:{dev.idProduct:#06x} ({dev.product})")

    # Detach kernel drivers from ALL interfaces
    for i in range(8):
        try:
            if dev.is_kernel_driver_active(i):
                dev.detach_kernel_driver(i)
                print(f"  detached IF{i}")
        except usb.core.USBError as e:
            pass

    # Set config and claim IF4
    dev.set_configuration()
    usb.util.claim_interface(dev, 4)
    print("Claimed IF4\n")

    try:
        # Try read first (unsolicited data?)
        try:
            resp = dev.read(EP_IN, 512, timeout=500)
            print(f"Unsolicited read: {len(resp)} bytes: {hexdump(resp)}")
        except usb.core.USBError:
            pass

        for name, data in probes:
            try:
                dev.write(EP_OUT, data, timeout=2000)
            except usb.core.USBError as e:
                print(f"{name:>12}: write {e}")
                continue

            # Try read with short timeout, then longer if needed
            got = False
            for to in [100, 500, 1000]:
                try:
                    resp = dev.read(EP_IN, 512, timeout=to)
                    print(f"{name:>12}: wrote {len(data):>3}, read {len(resp):>3}: {hexdump(resp)}")
                    got = True
                    break
                except usb.core.USBError:
                    if to == 1000:
                        print(f"{name:>12}: wrote {len(data):>3}, no response (tried up to 1s)")

            if not got and name != "5555aa":
                time.sleep(0.05)  # small delay between probes

    finally:
        usb.util.release_interface(dev, 4)

if __name__ == '__main__':
    main()
