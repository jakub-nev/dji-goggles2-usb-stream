#!/usr/bin/env python3
"""Decode DJI goggles IF4 protocol structure using classification results."""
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
    except usb.core.USBError as e:
        return None, f"write:{e}"
    for to in [20, 100, 300]:
        try:
            resp = dev.read(EP_IN, 512, timeout=to)
            return bytes(resp), "ok"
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
        print("=== Multi-byte LE integer interpretation ===\n")

        # Send sequential 16-bit LE values and show response type
        # If device interprets as uint16 LE, byte pairs AB = value AB (little endian)
        print("--- Sequential uint16 LE values ---")
        for val in range(0, 256*4, 4):
            data = val.to_bytes(2, 'little')
            resp, status = send_read(dev, data)
            if status == "ok" and resp:
                typ = "SHORT" if len(resp)==14 else f"LONG({len(resp)})"
                flags = f"flag=0x{resp[6]:02x} b7=0x{resp[7]:02x}" if len(resp) > 7 else ""
                print(f"  LE({val:3d}) = [{data[0]:02x},{data[1]:02x}] -> {typ:>8}, {flags}")

        # Now try the timeout values to understand silent inputs
        print("\n--- Silent (timeout) inputs ---")
        for val in range(512):
            for length in [2, 4]:
                try:
                    if length == 2:
                        data = val.to_bytes(2, 'little')
                    else:
                        data = val.to_bytes(4, 'little')
                except:
                    continue
                resp, status = send_read(dev, data)
                if status == "timeout":
                    print(f"  LE {val:3d} ({data.hex()}) -> SILENT")

        # Try specific values that might be command codes
        print("\n--- Targeted probes ---")
        cmd_tests = [
            ("get_ver16",   b'\x00\x00'),           # value 0, silent?
            ("get_len4",    b'\x04\x00'),           # LE 4
            ("len_0004",    b'\x04\x00\x00\x00'),   # little-endian 4
            ("len_0001",    b'\x01\x00\x00\x00'),   # little-endian 1
            ("val_69",      b'\x45\x00'),           # LE 69, from seq=69 SHORT test
            ("0466_le16",   b'\x66\x04'),           # LE bytes of device ID low word
        ]

        for name, data in cmd_tests:
            resp, status = send_read(dev, data)
            if status == "ok" and resp:
                typ = "SHORT" if len(resp)==14 else f"LONG({len(resp)})"
                print(f"  {name:>15} ({data.hex()}) -> {typ:>8}, resp[6:8]={resp[6]:02x} {resp[7]:02x}")
            else:
                print(f"  {name:>15} ({data.hex()}) -> {status}")

        # Try reading data from device by sending "command + length" patterns
        print("\n--- Command-like structures (device ID header) ---")
        cmds = [
            ("sync_only",     b'\x55'),
            ("sync_val0",     b'\x55\x00'),
            ("sync_val5",     b'\x55\x05'),
            ("sync_5500",     b'\x55\x55\x00'),
            ("full_header",   b'\x55\x4d\x04\xa8'),
            ("short_header",  b'\x55\x0e\x04\x66'),
        ]
        for name, data in cmds:
            resp, status = send_read(dev, data)
            if status == "ok" and resp:
                typ = "SHORT" if len(resp)==14 else f"LONG({len(resp)})"
                print(f"  {name:>15} ({data.hex()}) -> {typ:>8}")
            else:
                print(f"  {name:>15} ({data.hex()}) -> {status}")

        # Try IF0 (RNDIS) - maybe we can communicate over the network instead
        print("\n--- Network probe on RNDIS ---")
        import socket
        sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        sock.settimeout(0.5)
        for port in [5000, 5555, 6000, 7000, 8000, 9000, 10000]:
            try:
                msg = f"hello{port}".encode()
                sock.sendto(msg, ('192.168.60.1', port))
                data, addr = sock.recvfrom(256)
                print(f"  UDP {port}: response from {addr}: {data[:40].hex()}")
            except:
                pass
        sock.close()

    finally:
        usb.util.release_interface(dev, 4)

if __name__ == '__main__':
    main()
