#!/usr/bin/env python3
"""Probe DJI Goggles 2 vendor interfaces (VID 0x2CA3, PID 0x0020) via pyusb.

The earlier raw-ctypes version called libusb_find_busses(), which belongs to the
removed libusb-0.1 API and is not exported by libusb-1.0 (libusb-1.0.so.0).
pyusb wraps libusb-1.0 correctly, so this uses it. Run with the project venv so
pyusb resolves even under sudo:

    sudo /home/jakub/Downloads/dji-virtual-flight/work/venv/bin/python probe_raw.py
"""
import struct
import sys

import usb.core
import usb.util

VID, PID = 0x2CA3, 0x0020

PROBES = [
    ("zeros", b"\x00" * 64),
    ("ones", b"\xff" * 64),
    ("heartbeat", struct.pack("<HH", 0x5555, 0xAAAA)),
]

_TYPE_NAME = {
    usb.util.ENDPOINT_TYPE_BULK: "bulk",
    usb.util.ENDPOINT_TYPE_INTR: "intr",
    usb.util.ENDPOINT_TYPE_ISO: "iso",
    usb.util.ENDPOINT_TYPE_CTRL: "ctrl",
}


def main():
    dev = usb.core.find(idVendor=VID, idProduct=PID)
    if dev is None:
        print(f"Device {VID:#06x}:{PID:#06x} not found.")
        print("Devices currently present:")
        for d in usb.core.find(find_all=True):
            print(f"  {d.idVendor:#06x}:{d.idProduct:#06x}")
        return 1

    print(f"Found {VID:#06x}:{PID:#06x}  bus={dev.bus} addr={dev.address}")

    try:
        dev.set_configuration()
    except usb.core.USBError as e:
        print(f"set_configuration failed: {e}  (continuing with active config)")

    cfg = dev.get_active_configuration()
    print(f"Active configuration #{cfg.bConfigurationValue}, "
          f"{cfg.bNumInterfaces} interfaces\n")

    # Read the real interface/endpoint map from the descriptor instead of
    # assuming one. Collect vendor-specific interfaces (class 0xFF) that expose
    # a bulk OUT+IN pair for the write/read probe below.
    vendor_ifaces = []
    for intf in cfg:
        inum = intf.bInterfaceNumber
        out_ep = in_ep = None
        eps = []
        for ep in intf:
            direction = usb.util.endpoint_direction(ep.bEndpointAddress)
            ttype = usb.util.endpoint_type(ep.bmAttributes)
            dname = "IN" if direction == usb.util.ENDPOINT_IN else "OUT"
            eps.append(f"{ep.bEndpointAddress:#04x} {dname} "
                       f"{_TYPE_NAME.get(ttype, '?')}")
            if ttype == usb.util.ENDPOINT_TYPE_BULK:
                if direction == usb.util.ENDPOINT_OUT and out_ep is None:
                    out_ep = ep
                elif direction == usb.util.ENDPOINT_IN and in_ep is None:
                    in_ep = ep
        cls = intf.bInterfaceClass
        print(f"IF{inum} class={cls:#04x} alt={intf.bAlternateSetting}: "
              f"{', '.join(eps) if eps else 'no endpoints'}")
        if cls == 0xFF and out_ep is not None and in_ep is not None:
            vendor_ifaces.append((inum, out_ep, in_ep))

    if not vendor_ifaces:
        print("\nNo vendor-class interface with a bulk OUT+IN pair found.")
        usb.util.dispose_resources(dev)
        return 0

    print("\n--- Bulk probes (vendor interfaces) ---")
    for inum, out_ep, in_ep in vendor_ifaces:
        if dev.is_kernel_driver_active(inum):
            try:
                dev.detach_kernel_driver(inum)
                print(f"Detached kernel driver on IF{inum}")
            except usb.core.USBError as e:
                print(f"IF{inum}: detach failed: {e}")
                continue
        try:
            usb.util.claim_interface(dev, inum)
        except usb.core.USBError as e:
            print(f"IF{inum}: claim failed: {e}")
            continue

        print(f"\nIF{inum}: OUT {out_ep.bEndpointAddress:#04x} / "
              f"IN {in_ep.bEndpointAddress:#04x}")
        for name, data in PROBES:
            try:
                wrote = out_ep.write(data, timeout=2000)
            except usb.core.USBError as e:
                print(f"  {name:>10}: write failed: {e}")
                continue
            try:
                resp = in_ep.read(512, timeout=500)
                print(f"  {name:>10}: wrote {wrote}, read {len(resp)}: "
                      f"{bytes(resp[:64]).hex()}")
            except usb.core.USBError as e:
                print(f"  {name:>10}: wrote {wrote}, no response ({e.errno})")

        usb.util.release_interface(dev, inum)

    usb.util.dispose_resources(dev)
    print("\nDone.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
