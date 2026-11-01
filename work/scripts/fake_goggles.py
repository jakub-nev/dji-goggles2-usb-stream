#!/usr/bin/env python3
"""Desk test for esp32-aoa-test without the goggles: the PC plays the goggles' part.

Plug the XIAO into the PC normally (no BOOT button). It gets no AOA handshake, so after 8 s
it restarts as an accessory (18d1:2d00) and starts its clip. This opens it, reads everything
it sends as fast as it can (a host that never stops reading), and answers like the goggles
did in the wire capture, with their own bytes: ACK 1c 00/00 once the pings run, REQ 1c 0b/51
after the app's 00/4f. That opens both gates. Any pause in the data is reported, so a stall
on the XIAO's side shows up here. Nothing here talks to the goggles.

Usage:
  python3 fake_goggles.py               # waits up to 60 s for the XIAO, runs 45 s
  python3 fake_goggles.py --seconds 90
"""
import argparse
import hashlib
import sys
import time
from collections import Counter
from pathlib import Path

import usb.core
import usb.util

from capture_wire import Stream, duml_kind, read_records
from replay_pc_mode import CAPTURES

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / 'src'))
from common.video import build_video_packet, parse_video_packet  # noqa: E402

ACCESSORY = dict(idVendor=0x18D1, idProduct=0x2D00)
TRIGGERS = ('ACK 1c->02 00/00', 'REQ 1c->02 0b/51')
FIRST_ACK_AFTER = 3.0   # s after opening; the real goggles took ~10 s
STALL_S = 1.5


def label(kind, p):
    if kind == 'mux' and p[2] == 0x4A:
        return 'video IDR' if len(p) > 72 and p[71] == 0x67 else 'video'
    if kind == 'junk':
        return 'junk ' + p[:8].hex()
    return duml_kind(kind, p) or 'bad DUML'


def from_captures(caps):
    """The goggles' own bytes for each trigger message (first one seen, in the first capture), and
    hashes of every packet the app wrote in any capture, to check that what the XIAO sends is the
    app's bytes unchanged."""
    found, app = {}, set()
    for n, cap in enumerate(caps):
        streams = {'R': Stream(), 'W': Stream()}
        for typ, _, _, d in read_records(cap):
            if typ not in streams:
                continue
            for kind, p in streams[typ].feed(d):
                if typ == 'W':
                    app.add(hashlib.sha1(p).digest())
                elif n == 0 and (k := label(kind, p)) in TRIGGERS and k not in found:
                    found[k] = p
    return found, app


def generated_ok(p):
    """A video packet built by our packer: it must parse and rebuild to the same bytes."""
    try:
        return build_video_packet(parse_video_packet(p)) == p
    except ValueError:
        return False


def delay_report(timing_path, received):
    """Join the sender's '<counter> <monotonic_ns>' lines with our receive times (same clock)."""
    sent = {}
    for line in Path(timing_path).read_text().splitlines():
        counter, ns = line.split()
        sent.setdefault(int(counter), []).append(int(ns))
    delays = []   # (receive time, delay ms)
    for counter, t_recv in received:
        earlier = [t for t in sent.get(counter, []) if t <= t_recv]
        if earlier:
            delays.append((t_recv, (t_recv - max(earlier)) / 1e6))
    if not delays:
        return 'no packets matched the sender timing log'

    def summary(ds):
        d = sorted(ds)
        pick = lambda q: d[min(len(d) - 1, int(q * len(d)))]
        return f'p50 {pick(0.5):.1f} ms, p99 {pick(0.99):.1f} ms, max {d[-1]:.1f} ms'

    lines = [f'PC send -> rig receive, {len(delays)} packets: ' + summary([d for _, d in delays])]
    t0 = delays[0][0]
    minutes = {}
    for t, d in delays:
        minutes.setdefault(int((t - t0) / 60e9), []).append(d)
    lines += [f'  minute {m + 1}: {len(ds)} packets, ' + summary(ds) for m, ds in sorted(minutes.items())]
    return '\n'.join(lines)


def open_xiao(wait_s, reset=False):
    print('waiting for the XIAO as an accessory (18d1:2d00); it switches ~8 s after plugging in ...', flush=True)
    end = time.monotonic() + wait_s
    while (dev := usb.core.find(**ACCESSORY)) is None:
        if time.monotonic() > end:
            raise SystemExit('no 18d1:2d00 device showed up')
        time.sleep(0.2)
    if reset:   # a USB port reset makes the bridge drop its session and start a fresh one
        dev.reset()
        print('reset the XIAO\'s USB port: the bridge starts a fresh session', flush=True)
        time.sleep(1.0)
        dev = usb.core.find(**ACCESSORY)
    intf = dev.get_active_configuration()[(0, 0)]
    if dev.is_kernel_driver_active(intf.bInterfaceNumber):
        dev.detach_kernel_driver(intf.bInterfaceNumber)
    usb.util.claim_interface(dev, intf.bInterfaceNumber)
    is_in = lambda e: usb.util.endpoint_direction(e.bEndpointAddress) == usb.util.ENDPOINT_IN
    ep_in = usb.util.find_descriptor(intf, custom_match=is_in)
    ep_out = usb.util.find_descriptor(intf, custom_match=lambda e: not is_in(e))
    print(f'opened: bulk IN {ep_in.bEndpointAddress:#04x} ({ep_in.wMaxPacketSize} B packets), '
          f'OUT {ep_out.bEndpointAddress:#04x}', flush=True)
    return dev, intf, ep_in, ep_out


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument('--seconds', type=float, default=45, help='how long to read (default 45)')
    ap.add_argument('--wait', type=float, default=60, help='how long to wait for the XIAO (default 60)')
    ap.add_argument('--reset', action='store_true', help='reset the XIAO\'s USB port first, so its session starts fresh')
    ap.add_argument('--generated', action='store_true',
                    help='video comes from our packer: check it parses and rebuilds instead of matching app bytes')
    ap.add_argument('--save-h264', type=Path, metavar='PATH', help='write the H.264 bytes of every video packet here')
    ap.add_argument('--pc-timing', type=Path, metavar='PATH',
                    help="the sender's --timing-log file: report the PC -> rig delay per packet")
    args = ap.parse_args()

    caps = sorted(CAPTURES.glob('wire-*.bin'))
    trig, app = from_captures(caps)
    if set(trig) != set(TRIGGERS):
        raise SystemExit(f'{caps[0].name}: trigger messages not found ({sorted(trig)})')
    dev, intf, ep_in, ep_out = open_xiao(args.wait, args.reset)
    h264 = open(args.save_h264, 'wb') if args.save_h264 else None
    received = []   # (packet counter, receive monotonic_ns) for --pc-timing

    stream, kinds, sent = Stream(), Counter(), set()
    t0 = last = time.monotonic()
    total = sec_bytes = frames = idrs = foreign = early_video = 0
    longest_gap, stalled, sec = 0.0, False, 0

    def send(k):
        ep_out.write(trig[k], timeout=1000)
        sent.add(k)
        print(f'{time.monotonic() - t0:7.2f}s  -> sent the goggles\' {k}', flush=True)

    try:
        while (now := time.monotonic()) - t0 < args.seconds:
            try:
                d = bytes(ep_in.read(16384, timeout=200))
            except usb.core.USBTimeoutError:
                d = b''
            except usb.core.USBError as e:
                print(f'{time.monotonic() - t0:7.2f}s  USB ERROR reading from the XIAO: {e} '
                      f'({total} B, {frames} frames read so far)', flush=True)
                break
            now = time.monotonic()
            if d:
                gap = now - last
                if frames:
                    longest_gap = max(longest_gap, gap)
                if stalled:
                    print(f'{now - t0:7.2f}s  data again after {gap:.1f} s', flush=True)
                    stalled = False
                last = now
                total += len(d)
                sec_bytes += len(d)
                for kind, p in stream.feed(d):
                    k = label(kind, p)
                    kinds[k] += 1
                    is_video = k.startswith('video')
                    if is_video and args.reset and TRIGGERS[1] not in sent:
                        early_video += 1
                        if early_video == 1:
                            print(f'{now - t0:7.2f}s  VIDEO BEFORE THE SESSION START FINISHED: the bridge did not '
                                  f'restart its session after the reset', flush=True)
                    if is_video:
                        received.append((p[15] | p[16] << 8, time.monotonic_ns()))
                        if h264:
                            h264.write(p[67:-2])
                    if args.generated and is_video:
                        if not generated_ok(p):
                            foreign += 1
                            if foreign <= 5:
                                print(f'{now - t0:7.2f}s  BAD VIDEO PACKET, {len(p)} B: {p[:24].hex(" ")}', flush=True)
                    elif kind != 'junk' and hashlib.sha1(p).digest() not in app:
                        foreign += 1
                        if foreign <= 5:
                            print(f'{now - t0:7.2f}s  NOT AN APP PACKET: {k}, {len(p)} B: {p[:24].hex(" ")}', flush=True)
                    if k.startswith('video'):
                        frames += 1
                        if k == 'video IDR':
                            idrs += 1
                            print(f'{now - t0:7.2f}s  keyframe {idrs} ({len(p)} B, frame counter '
                                  f'{p[15] | p[16] << 8:#06x}), {frames} frames so far', flush=True)
                    elif kinds[k] == 1:
                        print(f'{now - t0:7.2f}s  first {k}', flush=True)
                    if k == 'REQ 02->1c 00/00' and TRIGGERS[0] not in sent and now - t0 > FIRST_ACK_AFTER:
                        send(TRIGGERS[0])
                    if k == 'REQ 02->bc 00/4f' and TRIGGERS[1] not in sent:
                        send(TRIGGERS[1])
            elif not stalled and now - last > STALL_S:
                print(f'{now - t0:7.2f}s  STALL: nothing from the XIAO for {STALL_S} s '
                      f'({total} B, {frames} frames read so far)', flush=True)
                stalled = True
            if int(now - t0) > sec:
                sec = int(now - t0)
                print(f'{sec:5d}s  {sec_bytes / 1024:6.1f} kB/s, {frames} frames, {idrs} keyframes', flush=True)
                sec_bytes = 0
    except KeyboardInterrupt:
        pass
    finally:
        usb.util.release_interface(dev, intf.bInterfaceNumber)
        usb.util.dispose_resources(dev)
        if h264:
            h264.close()

    print(f'\n{total / 1e6:.2f} MB in {time.monotonic() - t0:.1f} s, {frames} video frames, {idrs} keyframes, '
          f'longest pause after video started {longest_gap:.2f} s')
    if args.generated:
        print(f'{foreign} bad packets (video that does not rebuild, or control bytes the app never wrote)' if foreign
              else 'every video packet rebuilds exactly; every other packet matches one the app wrote')
    else:
        print(f'{foreign} packets differ from everything the app wrote' if foreign
              else 'every packet matches one the app wrote, byte for byte')
    if args.pc_timing:
        print(delay_report(args.pc_timing, received))
    if args.reset:
        print(f'{early_video} video packets arrived before the fresh session start finished' if early_video
              else 'after the reset, video waited for the full session start')
    for k, n in kinds.most_common():
        print(f'  {n:6d}  {k}')


if __name__ == '__main__':
    main()
