import usb.core
import usb.util

dev = usb.core.find(idVendor=0x2ca3, idProduct=0x0020)
if dev is None:
    print("Not found")
else:
    # Send a probe to vendor interface 3 OUT endpoint (EP 3)
    dev.set_configuration()
    # Endpoint 0x07 is IF3 OUT, 0x87 is IF3 IN
    try:
        dev.write(0x07, b'\x00' * 64, timeout=1000)
        print("Wrote to IF3 OUT — checking for response...")
        resp = dev.read(0x87, 512, timeout=1000)
        print(f"Got {len(resp)} bytes: {resp[:64].hex()}")
    except Exception as e:
        print(f"IF3: {e}")

    # Try IF4 (EP 0x06 OUT, 0x86 IN)
    try:
        dev.write(0x06, b'\x00' * 64, timeout=1000)
        resp = dev.read(0x86, 512, timeout=1000)
        print(f"IF4 response: {len(resp)} bytes: {resp[:64].hex()}")
    except Exception as e:
        print(f"IF4: {e}")
