#!/usr/bin/env python3
"""Decode DJI goggles IF4 response format + try to find valid commands."""
import sys, time
import usb.core
import usb.util

VID = 0x2ca3
PID = 0x0020
EP_OUT = 0x04
EP_IN = 0x85

def hexdump(data):
    return ' '.join(f'{b:02x}' for b in data[:100])

def send_and_read(dev, data, label=""):
    try:
        dev.write(EP_OUT, data)
    except usb.core.USBError as e:
        print(f"  {label or 'write'}: {e}")
        return None
    time.sleep(0.02)
    for to in [50, 100, 300, 500]:
        try:
            resp = dev.read(EP_IN, 512, timeout=to)
            return bytes(resp)
        except usb.core.USBError:
            continue
    return None

def analyze(resp, label=""):
    if not resp:
        print(f"  {label}: NO RESPONSE")
        return
    print(f"  {label:>25} ({len(resp):>3}B): {hexdump(resp)}")
    # Show type
    b1 = resp[1]
    if b1 == 0x0E:
        seq = resp[6]
        crc = f"{resp[12]:02x}{resp[13]:02x}"
        print(f"                           -> SHORT ACK, seq={seq}, CRC=0x{crc}")
    elif b1 == 0x4D:
        flag = resp[6]
        # Extract echoed data if present (after header)
        # Header seems to be 12 bytes + data area
        print(f"                           -> LONG ECHO, flag=0x{flag:02x}")
    else:
        print(f"                           -> UNKNOWN TYPE 0x{b1:02x}")

def main():
    dev = usb.core.find(idVendor=VID, idProduct=PID)
    if dev is None:
        print("Not found"); sys.exit(1)

    # Detach & claim IF4
    for i in range(8):
        try:
            if dev.is_kernel_driver_active(i):
                dev.detach_kernel_driver(i)
        except: pass
    dev.set_configuration()
    usb.util.claim_interface(dev, 4)

    try:
        print("=== Command format analysis ===\n")

        # --- Study the byte-7 field (response type) ---
        print("--- Byte 7 by input length ---")
        for length in [1, 2, 3, 4, 5, 6, 8, 10, 12, 16, 20, 24, 32, 48, 64]:
            resp = send_and_read(dev, b'\x00' * length)
            if resp:
                analyze(resp, f"zeros({length})")

        print("\n--- Byte 7 by input byte value ---")
        for val in range(0, 256, 16):
            resp = send_and_read(dev, bytes([val]))
            if resp:
                b7 = resp[7]
                print(f"  input=0x{val:02x} -> byte7=0x{b7:02x} ({len(resp)}B)")

        print("\n--- Trying 'command-like' sequences ---")
        # Try various command patterns - DJI often uses structured commands
        cmd_tests = [
            ("GET_VER",    b'\x55\x00\x00\x01\x00\x01'),      # version request?
            ("GET_DEV",    b'\x55\x00\x00\x01\x00\x02'),      # device info?
            ("PING",       b'\x55\x00\x00\x04\x00\x00\x00\x00'),
            ("START",      b'\x55\xaa\x00\x01'),              # magic start?
            ("BOOT",       b'\xaa\x55\x00\x01'),
            ("RESET",      b'\xff\xff\xff\xff'),
            ("IDENTIFY",   b'\x55\x4d'),                       # short long-header
            ("READ1",      b'\x00\x00\x00\x01'),              # read 1 byte?
            ("READ2",      b'\x00\x00\x00\x02'),              # read 2 bytes?
        ]

        for name, data in cmd_tests:
            resp = send_and_read(dev, data)
            analyze(resp, name)

        print("\n--- Testing if we can get the device to send unsolicited data ---")
        # After claiming interface, wait and see if anything comes in
        for i in range(5):
            try:
                resp = dev.read(EP_IN, 512, timeout=200)
                print(f"  Unsolicited #{i+1} ({len(resp)}B): {hexdump(resp)}")
                analyze(resp, f"unsolicited#{i+1}")
            except usb.core.USBError:
                pass

        # Send an empty write (0 bytes) - might trigger some response
        print("\n--- Special writes ---")
        resp = send_and_read(dev, b'', "write(0)")
        analyze(resp, "after 0-byte write")
        time.sleep(0.5)
        try:
            resp = dev.read(EP_IN, 512, timeout=500)
            print(f"  After 0-byte write read ({len(resp)}B): {hexdump(resp)}")
        except usb.core.USBError:
            print("  No response after 0-byte write")

    finally:
        usb.util.release_interface(dev, 4)

if __name__ == '__main__':
    main()
