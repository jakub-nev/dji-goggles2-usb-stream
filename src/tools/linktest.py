"""Measure the PC -> bridge links. Desk only: the link-test firmware never touches USB.

Phases:
  1. echo, idle: 100 Hz ECHO frames for 10 s; round-trip times
  2. Wi-Fi sink: 32 KB SINK frames as fast as possible for --seconds, with 100 Hz echo alongside;
     rate from the bridge's STATUS sink_bytes, round-trip times under load
  3. (with --uart) UART sink: UART_BAUD, then the byte pattern i & 0xFF through the USB-serial
     adapter for --seconds; rate and errors from STATUS
Results are printed and written to work/captures/linktest-<stamp>.txt.

Usage: cd src && python3 -m tools.linktest [--bridge goggles-bridge.local] [--seconds 60] [--uart /dev/ttyACM0 --baud 3000000]
"""
import argparse
import os
import socket
import struct
import termios
import threading
import time

from common.capture import CAPTURES
from common.link import (ECHO, ECHO_REPLY, PORT, SINK, STATUS, UART_BAUD, FrameReader, encode_frame,
                         parse_status)

LOG_BAUD = 921600


class Bridge:
    def __init__(self, host, port):
        self.sock = socket.create_connection((host, port), timeout=10)
        self.sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        self.lock = threading.Lock()
        self.statuses = []            # (monotonic, Status)
        self.rtts = []                # seconds
        self.closed = False
        threading.Thread(target=self._reader, daemon=True).start()

    def _reader(self):
        r = FrameReader()
        while not self.closed:
            try:
                data = self.sock.recv(65536)
            except OSError:
                break
            if not data:
                break
            now = time.monotonic()
            for ftype, payload in r.feed(data):
                if ftype == STATUS:
                    self.statuses.append((now, parse_status(payload)))
                elif ftype == ECHO_REPLY:
                    _, sent = struct.unpack('<Iq', payload[:12])
                    self.rtts.append(now - sent / 1e9)
        self.closed = True

    def send(self, ftype, payload=b''):
        with self.lock:
            self.sock.sendall(encode_frame(ftype, payload))

    def echo_loop(self, stop):
        seq = 0
        while not stop.is_set():
            self.send(ECHO, struct.pack('<Iq', seq, time.monotonic_ns()) + bytes(4))
            seq += 1
            time.sleep(0.01)


def rtt_summary(rtts):
    if not rtts:
        return 'no echo replies'
    s = sorted(rtts)
    pick = lambda q: s[min(len(s) - 1, int(q * len(s)))] * 1000
    return f'{len(s)} echoes: p50 {pick(0.5):.1f} ms, p99 {pick(0.99):.1f} ms, max {s[-1] * 1000:.1f} ms'


def sink_rate(statuses, t0, t1):
    inside = [(t, s) for t, s in statuses if t0 <= t <= t1]
    if len(inside) < 2:
        return 0.0, 0
    (ta, a), (tb, b) = inside[0], inside[-1]
    return (b.sink_bytes - a.sink_bytes) / (tb - ta) / 1e6, b.sink_errors - a.sink_errors


def open_uart(dev, baud):
    fd = os.open(dev, os.O_RDWR | os.O_NOCTTY)
    attr = termios.tcgetattr(fd)
    speed = getattr(termios, f'B{baud}')
    attr[0] = attr[1] = attr[3] = 0                       # raw: no input/output/local processing
    attr[2] = termios.CS8 | termios.CREAD | termios.CLOCAL
    attr[4] = attr[5] = speed
    termios.tcsetattr(fd, termios.TCSANOW, attr)
    return fd


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument('--bridge', default='goggles-bridge.local')
    ap.add_argument('--port', type=int, default=PORT)
    ap.add_argument('--seconds', type=float, default=60)
    ap.add_argument('--uart', help='USB-serial adapter wired to XIAO D7, e.g. /dev/ttyACM0')
    ap.add_argument('--baud', type=int, default=3000000)
    args = ap.parse_args()

    b = Bridge(args.bridge, args.port)
    lines = [f'linktest {time.strftime("%Y-%m-%d %H:%M:%S")}, bridge {args.bridge}:{args.port}']
    say = lambda s: (print(s, flush=True), lines.append(s))

    stop = threading.Event()
    threading.Thread(target=b.echo_loop, args=(stop,), daemon=True).start()
    time.sleep(10)
    say('echo, idle:        ' + rtt_summary(b.rtts))

    n0 = len(b.rtts)
    t0 = time.monotonic()
    chunk = bytes(32768)
    while time.monotonic() - t0 < args.seconds and not b.closed:
        b.send(SINK, chunk)
    t1 = time.monotonic()
    time.sleep(0.5)
    mbps, _ = sink_rate(b.statuses, t0, t1 + 0.5)
    say(f'wifi sink:         {mbps:.3f} MB/s over {t1 - t0:.0f} s')
    say('echo, wifi loaded: ' + rtt_summary(b.rtts[n0:]))

    if args.uart:
        stop.set()
        b.send(UART_BAUD, struct.pack('<I', args.baud))
        time.sleep(0.5)
        fd = open_uart(args.uart, args.baud)
        pattern = bytes(i & 0xFF for i in range(4096))
        t0 = time.monotonic()
        while time.monotonic() - t0 < args.seconds:
            os.write(fd, pattern)
        t1 = time.monotonic()
        time.sleep(1.0)
        mbps, errors = sink_rate(b.statuses, t0, t1 + 1.0)
        say(f'uart sink {args.baud} baud: {mbps:.3f} MB/s over {t1 - t0:.0f} s, {errors} pattern errors')
        os.close(fd)
        b.send(UART_BAUD, struct.pack('<I', LOG_BAUD))

    stop.set()
    b.closed = True
    out = CAPTURES / f'linktest-{time.strftime("%Y%m%d-%H%M%S")}.txt'
    out.write_text('\n'.join(lines) + '\n')
    print(f'saved {out}')


if __name__ == '__main__':
    main()
