"""Send the DJI app's own video packets from a wire capture through the bridge, unchanged.

Waits until the bridge reports the goggles session is up, then sends the capture's video packets
from its first keyframe (packet counter 0), at their recorded timing or, with --fast, as fast as
the bridge takes them; it loops back to the first keyframe at the end, and starts over from it
whenever the session restarts. These are the app's bytes, so this may also run with the goggles.

--malformed-test (desk only) then sends one packet with a flipped byte and one on the wrong
channel; the bridge must drop both and ask for a keyframe twice.

Usage: cd src && python3 -m tools.push_capture [--bridge goggles-bridge.local] [--capture PATH] [--fast]
                                               [--seconds N] [--malformed-test]
"""
import argparse
import socket
import threading
import time
from pathlib import Path

from common.capture import CAPTURES, app_video_packets
from common.link import NEED_KEYFRAME, PORT, STATUS, VIDEO, FrameReader, encode_frame, parse_status


class Bridge:
    def __init__(self, host, port):
        self.sock = socket.create_connection((host, port), timeout=10)
        self.sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        self.sock.settimeout(None)
        self.status, self.need_keyframe = None, 0
        threading.Thread(target=self._reader, daemon=True).start()

    def _reader(self):
        r = FrameReader()
        while data := self.sock.recv(65536):
            for ftype, payload in r.feed(data):
                if ftype == STATUS:
                    self.status = parse_status(payload)
                elif ftype == NEED_KEYFRAME:
                    self.need_keyframe += 1

    @property
    def ready(self):
        return bool(self.status and self.status.ready)

    def send(self, packet):
        self.sock.sendall(encode_frame(VIDEO, packet))


def wait_ready(b):
    print('waiting for the bridge to report the goggles session up ...', flush=True)
    while not b.ready:
        time.sleep(0.05)
    print('session up', flush=True)


def malformed_test(b):
    good = app_video_packets(CAPTURES / 'wire-20261031-151408.bin')[0][1]
    before = b.need_keyframe
    b.send(good[:40] + bytes([good[40] ^ 0xFF]) + good[41:])     # crc16 no longer matches
    time.sleep(0.7)                                             # the bridge asks at most every 500 ms
    b.send(good[:2] + b'\x49' + good[3:])                       # control channel, not video
    time.sleep(1.0)
    got = b.need_keyframe - before
    print(f'malformed test: {got} NEED_KEYFRAME (expected 2)', flush=True)
    return got == 2


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument('--bridge', default='goggles-bridge.local')
    ap.add_argument('--port', type=int, default=PORT)
    ap.add_argument('--capture', type=Path, default=CAPTURES / 'wire-20261031-151408.bin')
    ap.add_argument('--fast', action='store_true', help='ignore the recorded timing')
    ap.add_argument('--seconds', type=float, default=120)
    ap.add_argument('--malformed-test', action='store_true')
    args = ap.parse_args()

    pkts = app_video_packets(args.capture)
    start = next(i for i, (_, p) in enumerate(pkts) if p[15] | p[16] << 8 == 0)
    pkts = pkts[start:]
    b = Bridge(args.bridge, args.port)
    wait_ready(b)
    if args.malformed_test:
        raise SystemExit(0 if malformed_test(b) else 1)

    t_end = time.monotonic() + args.seconds
    sent = sec_bytes = 0
    last_print = time.monotonic()
    while time.monotonic() < t_end:
        t0, us0 = time.monotonic(), pkts[0][0]
        for us, p in pkts:
            if not b.ready:
                print('session down: waiting, then starting over from the first keyframe', flush=True)
                wait_ready(b)
                break
            if not args.fast:
                delay = t0 + (us - us0) / 1e6 - time.monotonic()
                if delay > 0:
                    time.sleep(delay)
            b.send(p)
            sent += 1
            sec_bytes += len(p)
            now = time.monotonic()
            if now - last_print >= 1:
                s = b.status
                print(f'sent {sent} packets, {sec_bytes / 1024 / (now - last_print):.0f} kB/s | bridge queued {s.queued}, '
                      f'usb video {s.usb_video_bytes / 1e6:.1f} MB, failed {s.usb_failed}', flush=True)
                sec_bytes, last_print = 0, now
            if now >= t_end:
                break
    print(f'done: {sent} packets sent', flush=True)


if __name__ == '__main__':
    main()
