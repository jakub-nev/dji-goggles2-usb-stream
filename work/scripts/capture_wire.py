#!/usr/bin/env python3
"""Capture the DJI app's raw AOA traffic with the goggles, both directions.

The DJI app on the phone is a repackaged debug build with a Frida Gadget inside: while the app is
open, the gadget listens on port 27042 (password in work/.frida-token, from the gadget's config).
This attaches to it and loads capture-wire-v7.js, which passively records every read()/write()
(and readv/writev) on /dev/usb_accessory. Nothing is sent to the goggles by this tool; it only
watches the app. Switch the goggles to Virtual Flight mode after it attaches, so the session
start is recorded too. Saves:

  work/captures/wire-<stamp>.bin   every chunk, in the DJIWIRE1 format below
  work/captures/wire-<stamp>.log   decoded timeline: every DUML message both ways, video summarised

DJIWIRE1 (little endian): b'DJIWIRE1', then records of
  u8 type ('W' app->goggles, 'R' goggles->app, 'E' event text), 3 x u8 0,
  u32 thread id, u64 phone CLOCK_MONOTONIC in us, u32 len, data

Usage:
  python3 capture_wire.py                       # app open on the phone; FRIDA_HOST=<phone-ip>:27042
  python3 capture_wire.py --host <phone-ip>:27042
  python3 capture_wire.py --decode wire-X.bin   # rebuild the .log from a saved capture
"""
import argparse
import os
import struct
import sys
import threading
import time
from collections import Counter
from pathlib import Path

from replay_pc_mode import CAPTURES, crc8, duml_desc, duml_ok

TOKEN_FILE = CAPTURES.parent / '.frida-token'
AGENT = Path(__file__).with_name('capture-wire-v7.js')
MAGIC = b'DJIWIRE1'
REC = struct.Struct('<B3xIQI')
SHOW_FIRST = 25   # print this many decoded messages per direction live, then only stats


class Stream:
    """Reassembles one direction into packets: ('mux', bytes) / ('duml', bytes) / ('junk', bytes)."""

    def __init__(self):
        self.buf = bytearray()

    def feed(self, data):
        self.buf += data
        b, i, out, junk = self.buf, 0, [], bytearray()
        while len(b) - i >= 4:
            if b[i] == 0x55 and b[i + 1] == 0xCC:   # 55 CC <chan> <57|75> <len16> 00 00 + payload
                if len(b) - i < 8:
                    break
                n = 8 + (b[i + 4] | b[i + 5] << 8)
                if len(b) - i < n:
                    break
                kind = 'mux'
            elif b[i] == 0x55 and b[i + 2] >> 2 == 1 and crc8(b[i:i + 3]) == b[i + 3]:
                n = b[i + 1] | (b[i + 2] & 3) << 8
                if n < 13:
                    junk.append(b[i]); i += 1
                    continue
                if len(b) - i < n:
                    break
                kind = 'duml'
            else:
                junk.append(b[i]); i += 1
                continue
            if junk:
                out.append(('junk', bytes(junk))); junk = bytearray()
            out.append((kind, bytes(b[i:i + n])))
            i += n
        if junk:
            out.append(('junk', bytes(junk)))
        del b[:i]
        return out


def describe(kind, p):
    """One line for a packet, or None for a video frame (summarised separately)."""
    if kind == 'junk':
        return f'junk {len(p)} B: {p[:32].hex(" ")}'
    if kind == 'mux':
        chan, inner = p[2], p[8:]
        if chan == 0x4A:
            return None
        head = f'mux {chan:02x}/{p[3]:02x} '
    else:
        head, inner = 'bare   ', p
    if duml_ok(inner):
        return head + duml_desc(inner)
    return head + f'{len(inner)} B non-DUML: {inner[:32].hex(" ")}'


def duml_kind(kind, p):
    inner = p[8:] if kind == 'mux' else p
    if not duml_ok(inner):
        return None
    return f'{"ACK" if inner[8] & 0x80 else "REQ"} {inner[4]:02x}->{inner[5]:02x} {inner[9]:02x}/{inner[10]:02x}'


class Decoder:
    """Turns records into the text timeline and running stats."""

    def __init__(self, log, live):
        self.log, self.live = log, live
        self.t0 = None
        self.streams = {'W': Stream(), 'R': Stream()}
        self.shown = Counter()
        self.stats = {d: Counter() for d in 'WR'}
        self.kinds = {d: Counter() for d in 'WR'}
        self.chunks = {d: Counter() for d in 'WR'}   # chunk sizes
        self.video_sec = None
        self.video_acc = [0, 0, 0]   # frames, bytes, IDRs in the current second

    def out(self, line, show=False):
        self.log.write(line + '\n')
        if show and self.live:
            print(line, flush=True)

    def flush_video(self):
        if self.video_sec is not None and self.video_acc[0]:
            f, nb, idr = self.video_acc
            self.out(f'{self.video_sec:10d}s W video: {f} frames, {nb / 1024:.0f} kB' + (f', {idr} IDR' if idr else ''))
        self.video_acc = [0, 0, 0]

    def record(self, typ, tid, us, data):
        if self.t0 is None:
            self.t0 = us
        t = (us - self.t0) / 1e6
        if typ == 'E':
            self.out(f'{t:12.6f}   [event] {data.decode(errors="replace")}', show=True)
            return
        self.chunks[typ][len(data)] += 1
        self.stats[typ]['chunks'] += 1
        self.stats[typ]['bytes'] += len(data)
        for kind, p in self.streams[typ].feed(data):
            line = describe(kind, p)
            if line is None:   # video frame
                self.stats[typ]['video'] += 1
                sec = int(t)
                if sec != self.video_sec:
                    self.flush_video()
                    self.video_sec = sec
                self.video_acc[0] += 1
                self.video_acc[1] += len(p)
                if len(p) > 72 and p[71] == 0x67:
                    self.video_acc[2] += 1
                    if self.stats[typ]['idr'] == 0:
                        self.out(f'{t:12.6f} {typ} first IDR, {len(p)} B, frame counter {p[15] | p[16] << 8:#06x}', show=True)
                    self.stats[typ]['idr'] += 1
                continue
            self.stats[typ]['msgs'] += 1
            k = duml_kind(kind, p)
            if k:
                self.kinds[typ][k] += 1
            self.shown[typ] += 1
            self.out(f'{t:12.6f} {typ} {line}', show=self.shown[typ] <= SHOW_FIRST)
            if self.live and self.shown[typ] == SHOW_FIRST:
                print(f'  ({"app->goggles" if typ == "W" else "goggles->app"}: further messages only in the .log)')

    def status(self):
        w, r = self.stats['W'], self.stats['R']
        return (f'[stat] app->goggles {w["video"]} video frames, {w["msgs"]} msgs, {w["bytes"] / 1e6:.1f} MB | '
                f'goggles->app {r["msgs"]} msgs, {r["bytes"] / 1e3:.1f} kB')

    def summary(self):
        self.flush_video()
        lines = ['', '=== summary ===', self.status()]
        for d, name in (('W', 'app->goggles'), ('R', 'goggles->app')):
            lines.append(f'{name} message kinds:')
            lines += [f'  {n:6d}  {k}' for k, n in self.kinds[d].most_common()]
            sizes = self.chunks[d].most_common(8)
            lines.append(f'{name} {self.stats[d]["chunks"]} read/write calls, commonest sizes: '
                         + ', '.join(f'{s} B x{n}' for s, n in sizes))
        for line in lines:
            self.out(line, show=True)


def read_records(path):
    d = path.read_bytes()
    if d[:8] != MAGIC:
        sys.exit(f'{path}: not a DJIWIRE1 file')
    p = 8
    while p + REC.size <= len(d):
        typ, tid, us, n = REC.unpack_from(d, p)
        p += REC.size
        yield chr(typ), tid, us, d[p:p + n]
        p += n


def decode_file(path):
    logpath = path.with_suffix('.log')
    with open(logpath, 'w') as log:
        dec = Decoder(log, live=False)
        for rec in read_records(path):
            dec.record(*rec)
        dec.summary()
    print(f'wrote {logpath}')


def capture(args):
    import frida

    stamp = time.strftime('%Y%m%d-%H%M%S')
    binpath, logpath = CAPTURES / f'wire-{stamp}.bin', CAPTURES / f'wire-{stamp}.log'
    binf, log = open(binpath, 'wb'), open(logpath, 'w', buffering=1)
    binf.write(MAGIC)
    dec = Decoder(log, live=True)
    lock, done = threading.Lock(), threading.Event()

    def on_message(msg, data):
        if msg['type'] == 'error':
            print('[agent error]', msg.get('stack') or msg.get('description'), flush=True)
            return
        m = msg['payload']
        body = data if m['t'] in 'WR' else m['msg'].encode()
        with lock:
            binf.write(REC.pack(ord(m['t']), m['tid'], m['us'], len(body)) + body)
            dec.record(m['t'], m['tid'], m['us'], body)

    def on_detached(reason, crash):
        print(f'[frida] detached: {reason}' + (f' ({crash})' if crash else ''), flush=True)
        done.set()

    token = args.token or (TOKEN_FILE.read_text().strip() if TOKEN_FILE.exists() else None)
    if not args.host:
        sys.exit('give --host <phone-ip>:27042 or set FRIDA_HOST')
    print(f'connecting to the Frida Gadget at {args.host} ...', flush=True)
    dev = frida.get_device_manager().add_remote_device(args.host, **({'token': token} if token else {}))
    try:
        gadget = next((p for p in dev.enumerate_processes() if p.name == 'Gadget'), None)
    except (frida.ServerNotRunningError, frida.TransportError) as e:
        sys.exit(f'cannot reach the gadget ({e}); is the DJI app open on the phone, on the same Wi-Fi?')
    if gadget is None:
        sys.exit('connected, but no Gadget process is listed')
    session = dev.attach(gadget.pid)
    session.on('detached', on_detached)
    script = session.create_script(AGENT.read_text())
    script.on('message', on_message)
    script.load()
    print(f'capturing to {binpath.name} / {logpath.name}.\n'
          'Now switch the goggles to Virtual Flight mode, let the video run ~60 s, then press Ctrl+C.\n', flush=True)
    try:
        while not done.wait(5):
            with lock:
                print(dec.status(), flush=True)
    except KeyboardInterrupt:
        print('\nstopping (the app keeps running) ...', flush=True)
    try:
        script.unload()
        session.detach()
    except frida.InvalidOperationError:
        pass
    with lock:
        dec.summary()
        binf.close()
        log.close()
    print(f'\nsaved {binpath}\n      {logpath}')


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument('--host', default=os.environ.get('FRIDA_HOST'), help='gadget address <phone-ip>:27042 (default: $FRIDA_HOST)')
    ap.add_argument('--token', help='gadget password (default: read from work/.frida-token)')
    ap.add_argument('--decode', type=Path, metavar='WIRE_BIN', help='rebuild the .log of a saved capture and exit')
    args = ap.parse_args()
    if args.decode:
        decode_file(args.decode)
    else:
        capture(args)


if __name__ == '__main__':
    main()
