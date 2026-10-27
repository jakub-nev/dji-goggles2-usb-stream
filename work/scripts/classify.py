#!/usr/bin/env python3
"""Classify DJI goggles IF4 responses - FAST version."""
import sys, time
import usb.core
import usb.util

VID = 0x2ca3
PID = 0x0020
EP_OUT = 0x04
EP_IN = 0x85

def send_read(dev, data):
    try:
        dev.write(EP_OUT, data)
    except usb.core.USBError:
        return None, "err"
    for to in [20, 100, 300]:
        try:
            resp = dev.read(EP_IN, 512, timeout=to)
            b = bytes(resp)
            t = "SHORT" if len(b) == 14 else f"LONG({len(b)})"
            return b, t
        except usb.core.USBError:
            continue
    return None, "timeout"

def main():
    dev = usb.core.find(idVendor=VID, idProduct=PID)
    if not dev:
        print("Not found"); sys.exit(1)

    for i in range(8):
        try:
            if dev.is_kernel_driver_active(i): dev.detach_kernel_driver(i)
        except: pass
    dev.set_configuration()
    usb.util.claim_interface(dev, 4)

    try:
        print("=== Single-byte inputs -> response type ===\n")

        # Show each byte with S=short or L=long
        chart = ""
        long_bytes = []
        for val in range(256):
            resp, t = send_read(dev, bytes([val]))
            is_long = "LONG" in t
            if is_long:
                chart += "L"
                long_bytes.append(val)
            else:
                chart += "S"

            # Print every row of 16
            if (val + 1) % 16 == 0:
                start = val - 15
                hexrow = ' '.join(f'{start+i:02x}' for i in range(16))
                print(f"  {hexrow}")
                print(f"  {chart[-16:]}")
                chart = ""

        print(f"\nLONG-triggering bytes ({len(long_bytes)}): {[hex(b) for b in long_bytes]}")

        # Now study patterns with common byte repeats at interesting lengths
        print("\n=== Common byte repeat patterns ===")
        test_vals = [0x00, 0xFF, 0x55, 0xAA, 0x4D, 0x0E]
        for length in [1, 2, 4, 8]:
            for val in test_vals:
                resp, t = send_read(dev, bytes([val]) * length)
                flag = "?"
                if resp and len(resp) > 7:
                    flag = f"0x{resp[6]:02x}"
                print(f"  0x{val:02x}*{length:>2} -> {t:>8}, flag={flag}")

        # Test multi-byte patterns that might be commands
        print("\n=== Structured command-like probes ===")
        cmd_tests = [
            ("sync+cmd+len",  b'\x55\x4d\x00\x10'),       # sync + long type + 16 len
            ("554d",          b'\x55\x4d'),
            ("4d55",          b'\x4d\x55'),
            ("aa55aa",        b'\xaa\x55\xaa'),
            ("ff00ff",        b'\xff\x00\xff'),
            # Try the device ID bytes as command
            ("04660e2a",      b'\x04\x66\x0e\x2a'),
            ("04a8bc2a",      b'\x04\xa8\xbc\x2a'),
        ]

        for name, data in cmd_tests:
            resp, t = send_read(dev, data)
            flag = "?"
            if resp and len(resp) > 7:
                flag = f"0x{resp[6]:02x} 0x{resp[7]:02x}"
            print(f"  {name:>15} -> {t:>8}, resp[6:8]={flag}")

    finally:
        usb.util.release_interface(dev, 4)

if __name__ == '__main__':
    main()
