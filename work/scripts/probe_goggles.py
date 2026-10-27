#!/usr/bin/env python3
"""Probe DJI Goggles 2 vendor interfaces (VID 0x2CA3, PID 0x0020).

Run on your desktop:
    sudo python3 probe_goggles.py

Or set up udev rules so you don't need sudo (see end of script output if that fails).
"""
import sys
import usb.core
import usb.util

VID = 0x2ca3
PID = 0x0020

# Vendor interfaces: (iface_num, OUT_endpoint, IN_endpoint)
VENDOR_EPS = [
    (3, 0x07, 0x87),  # IF3
    (4, 0x06, 0x86),  # IF4
    (5, 0x05, 0x85),  # IF5
    (6, 0x04, 0x84),  # IF6
    (7, None, None),   # IF7 — need to check its EP numbers from descriptor
]

def main():
    dev = usb.core.find(idVendor=VID, idProduct=PID)
    if dev is None:
        print(f"Device VID {VID:#06x}:PID {PID:#06x} not found")
        sys.exit(1)

    print(f"Found: DJI {dev.idVendor:#06x}:{dev.idProduct:#06x}")
    try:
        print(f"  Product: {dev.product}")
    except:
        pass
    try:
        print(f"  Serial: {dev.serial_number}")
    except:
        pass
    cfg = dev[0]
    print(f"  Interfaces: {cfg.bNumInterfaces}, Speed: {dev.speed}")

    # --- Detach kernel drivers ---
    for i in range(cfg.bNumInterfaces):
        try:
            if dev.is_kernel_driver_active(i):
                dev.detach_kernel_driver(i)
                print(f"Detached kernel driver from interface {i}")
        except usb.core.USBError as e:
            print(f"Interface {i} detach: {e}")

    # --- Set configuration ---
    try:
        dev.set_configuration()
        print("Configuration set OK")
    except usb.core.USBError as e:
        print(f"Set config: {e}")
        print("\nTry running with sudo:")
        print("  sudo python3 probe_goggles.py")
        sys.exit(1)

    # --- Enumerate ALL endpoints across all interfaces ---
    print("\n--- Full endpoint map ---")
    for i in range(cfg.bNumInterfaces):
        iface = cfg[(0, i)]
        cls = iface.bInterfaceClass
        sub = iface.bInterfaceSubClass
        proto = iface.bInterfaceProtocol
        driver = "CLAIMED" if dev.is_kernel_driver_active(i) else "free"
        print(f"IF{i}: class={cls:#04x} sub={sub} proto={proto} alt={iface.bAlternateSetting} drv={driver}")
        for ep in iface:
            d = "IN" if (ep.bEndpointAddress & 0x80) else "OUT"
            # bTransferType may not be available on all pyusb versions, fallback to raw bits
            # bmAttributes lower 2 bits = transfer type (0=ctrl,1=isoc,2=bulk,3=int)
            bm = getattr(ep, 'bmAttributes', None)
            if bm is None:
                t = "???"
            else:
                t = ["CTRL", "ISO", "BULK", "INT"][bm & 0x03]
            print(f"    EP{ep.bEndpointAddress:#04x} {d} {t} maxpkt={ep.wMaxPacketSize.size}")

    # --- Control transfer probes ---
    print("\n--- Control transfer probes ---")
    # GET_STATUS on device
    try:
        s = dev.read(0x80, 1, [0], 8, timeout=1000)
        print(f"GET_STATUS(device): {s.hex()}")
    except usb.core.USBError as e:
        print(f"GET_STATUS(device): {e}")

    # GET_STATUS on each interface
    for i in range(cfg.bNumInterfaces):
        try:
            s = dev.read(0x81, 1, [i], 8, timeout=1000)
            print(f"GET_STATUS(IF{i}): {s.hex()}")
        except usb.core.USBError as e:
            pass  # silent for most

    # --- Bulk transfer probes on vendor interfaces ---
    print("\n--- Bulk probes (vendor IFs 3-7) ---")
    # Send various probe payloads to each OUT endpoint
    probes = [
        ("zeros", b'\x00' * 64),
        ("magic", b'\x55\x55\x00' + b'\x00' * 61),  # DUML-style 0x55 sync
        ("dji", b'DJI\x00' + b'\x00' * 60),
        ("hello", b'Hello\x00' + b'\x00' * 58),
        ("empty", b''),
    ]

    for iface_num, ep_out, ep_in in VENDOR_EPS[:4]:
        if ep_out is None:
            continue
        print(f"\n=== Interface {iface_num} (OUT EP{ep_out:#04x}, IN EP{ep_in:#04x}) ===")
        for name, data in probes:
            try:
                dev.write(ep_out, data, timeout=1000)
                resp = dev.read(ep_in, 512, timeout=1000)
                print(f"  {name:>8}: write OK, read {len(resp)} bytes: {resp[:64].hex()}")
            except usb.core.USBError as e:
                if str(e).startswith('[Errno 110]'):
                    print(f"  {name:>8}: wrote OK, no response (timeout)")
                else:
                    print(f"  {name:>8}: {e}")

    # --- RNDIS/Network probe ---
    print("\n--- Network check ---")
    import socket
    sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    sock.settimeout(1)
    for port in [67, 68, 69, 5000, 5555, 8000, 9999]:
        try:
            sock.sendto(b'\x00' * 4, ('192.168.60.1', port))
            data, addr = sock.recvfrom(1024)
            print(f"UDP {port}: response from {addr}: {data[:50].hex()}")
        except socket.timeout:
            pass
        except Exception as e:
            pass
    sock.close()

    # --- Cleanup: re-attach drivers ---
    for i in range(cfg.bNumInterfaces):
        try:
            if not dev.is_kernel_driver_active(i):
                dev.attach_kernel_driver(i)
        except:
            pass
    print("\nDone — drivers reattached")


if __name__ == '__main__':
    # Check for root/sudo or udev permissions
    import os
    if os.geteuid() != 0:
        print("*** Running without root — will likely fail. Try:")
        print("    sudo python3 probe_goggles.py")
        print()

    main()
