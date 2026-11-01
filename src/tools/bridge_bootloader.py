"""Desk only: restart the bridge (the XIAO) into its ROM bootloader over the link, so it can be
flashed without the BOOT button: then `pio run -e xiao -t upload --upload-port /dev/ttyACMx`.

Usage: cd src && python3 -m tools.bridge_bootloader [--bridge goggles-bridge.local]
"""
import argparse
import socket

from common.link import PORT, REBOOT_DOWNLOAD, encode_frame


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument('--bridge', default='goggles-bridge.local')
    ap.add_argument('--port', type=int, default=PORT)
    args = ap.parse_args()
    with socket.create_connection((args.bridge, args.port), timeout=10) as s:
        s.sendall(encode_frame(REBOOT_DOWNLOAD))
        # Stay connected until the bridge restarts and the connection drops: closing straight away
        # can make the bridge see the close before it has read the frame.
        s.settimeout(5)
        try:
            while s.recv(4096):
                pass
        except OSError:
            pass
    print('sent: the XIAO restarts into its bootloader (303a:1001) in a moment')


if __name__ == '__main__':
    main()
