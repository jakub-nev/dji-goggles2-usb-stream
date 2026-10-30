#!/usr/bin/env python3
"""Replay the captured Virtual Flight session into Goggles 2 in PC mode (2ca3:0020).

Question this answers: will the goggles show video sent straight from the PC's own
USB port, with the goggles acting as the USB device?

What gets written (only with --send):
  - only bytes the DJI app itself handed to AoaServicePort::SendData, taken from
    work/captures/session-v5b.log (control packets + ordering) and
    work/captures/dji-v6-full.bin (full video frames, VID#n == record n)
  - control packets must be valid DUML v1 (CRC8 + CRC16) and one of the two
    commands the app sends: set 0x00 id 0x00 and set 0x00 id 0x4f
  - only to the goggles' vendor interfaces (class 0xFF); RNDIS and mass storage
    are never touched, and no kernel driver is detached

Framings tried (--framing, default all):
  mux   everything exactly as captured (video keeps its 55 CC 4A 57 header)
  bare  the 8-byte 55 CC xx 57 header stripped from video and control
  h264  control as bare DUML, video as raw H.264 Annex B (from offset 67)

Usage:
  python3 replay_pc_mode.py                 # dry run: parse captures, list interfaces, listen
  python3 replay_pc_mode.py --send          # every vendor interface x every framing
  python3 replay_pc_mode.py --send --iface 4 --framing mux --seconds 30
"""
import argparse
import re
import struct
import sys
import threading
import time
from collections import Counter
from pathlib import Path

import usb.core
import usb.util

VID, PID = 0x2CA3, 0x0020
CAPTURES = Path(__file__).resolve().parents[1] / 'captures'
LOG = CAPTURES / 'session-v5b.log'
BIN = CAPTURES / 'dji-v6-full.bin'
ALLOWED_CMDS = {(0x00, 0x00), (0x00, 0x4F)}   # (cmd set, cmd id) the app sends
WRITE_TIMEOUT_MS = 1000
MAX_TIMEOUTS = 3


# --- DUML v1 (CRC parameters verified on captured app packets) ---------------

def crc8(data, c=0x77):
    for b in data:
        c ^= b
        for _ in range(8):
            c = (c >> 1) ^ 0x8C if c & 1 else c >> 1
    return c


def crc16(data, c=0x3692):
    for b in data:
        c ^= b
        for _ in range(8):
            c = (c >> 1) ^ 0x8408 if c & 1 else c >> 1
    return c


def duml_ok(p):
    return (len(p) >= 13 and p[0] == 0x55 and p[2] >> 2 == 1
            and (p[1] | (p[2] & 3) << 8) == len(p)
            and crc8(p[:3]) == p[3]
            and crc16(p[:-2]) == int.from_bytes(p[-2:], 'little'))


def duml_desc(p):
    kind = 'ACK' if p[8] & 0x80 else 'REQ'
    return (f'{kind} {p[4]:02x}->{p[5]:02x} seq={int.from_bytes(p[6:8], "little")} '
            f'set={p[9]:02x} id={p[10]:02x} payload={p[11:-2].hex(" ")}')


def strip_mux(p):
    """55 CC <chan> 57 <len16> 00 00 + payload -> payload (or p unchanged)."""
    if len(p) >= 8 and p[:2] == b'\x55\xcc' and p[3] == 0x57:
        n = struct.unpack_from('<H', p, 4)[0]
        if n == len(p) - 8:
            return p[8:]
    return p


# --- capture loading -----------------------------------------------------------

def load_frames():
    d = BIN.read_bytes()
    if d[:8] != b'DJIFULL\x01':
        sys.exit(f'{BIN}: bad magic')
    frames, p = [], 8
    while p + 8 <= len(d):
        _, n = struct.unpack_from('<II', d, p)
        frames.append(d[p + 8:p + 8 + n])
        p += 8 + n
    return frames


def load_events(frames, keep_opening_control=False):
    """Ordered [('V', frame_bytes) | ('C', packet_bytes)], deduplicated and validated.

    Starts at the first IDR; keep_opening_control also keeps the control packets
    sent before it (video before the IDR is always dropped).
    """
    lines = LOG.read_text(errors='replace').splitlines()
    events, rejected = [], Counter()
    for i, line in enumerate(lines):
        m = re.match(r'\[VID#(\d+)\] len=(\d+)', line)
        if m:
            f = frames[int(m[1]) - 1]
            if len(f) != int(m[2]) or f[:4] != b'\x55\xcc\x4a\x57' \
                    or struct.unpack_from('<H', f, 4)[0] != len(f) - 8:
                rejected['video frame failed header check'] += 1
                continue
            events.append(('V', f))
            continue
        m = re.match(r'\[CTL#\d+\] \S+ len=(\d+)', line)
        if m:
            pkt = bytes.fromhex(lines[i + 1].strip())
            inner = strip_mux(pkt)
            if len(pkt) != int(m[1]) or not duml_ok(inner):
                rejected['control packet failed DUML/CRC check'] += 1
            elif (inner[9], inner[10]) not in ALLOWED_CMDS:
                rejected[f'control set={inner[9]:02x} id={inner[10]:02x} not allowed'] += 1
            else:
                events.append(('C', pkt))
    # Both SendData hooks fired for each call, so drop back-to-back duplicates.
    deduped = [e for k, e in enumerate(events) if k == 0 or e != events[k - 1]]
    # Start at the first IDR (SPS NAL at offset 71) so a decoder can lock on.
    start = next(k for k, (t, b) in enumerate(deduped) if t == 'V' and b[71] == 0x67)
    opening = [e for e in deduped[:start] if e[0] == 'C'] if keep_opening_control else []
    return opening + deduped[start:], rejected


def to_framing(kind, b, framing):
    if framing == 'mux':
        return b
    if kind == 'C' or framing == 'bare':
        return strip_mux(b)
    i = b.find(b'\x00\x00\x00\x01', 60, 80)     # h264: Annex B access unit
    return b[i:]


# --- USB ---------------------------------------------------------------------

class Iface:
    def __init__(self, intf):
        self.num = intf.bInterfaceNumber
        eps = [e for e in intf if usb.util.endpoint_type(e.bmAttributes) == usb.util.ENDPOINT_TYPE_BULK]
        self.out = next((e.bEndpointAddress for e in eps
                         if usb.util.endpoint_direction(e.bEndpointAddress) == usb.util.ENDPOINT_OUT), None)
        self.inp = next((e.bEndpointAddress for e in eps
                         if usb.util.endpoint_direction(e.bEndpointAddress) == usb.util.ENDPOINT_IN), None)
        self.rx = Counter()       # DUML kinds received during the current test
        self.rx_bytes = 0
        self.buf = b''


def open_goggles():
    dev = usb.core.find(idVendor=VID, idProduct=PID)
    if dev is None:
        others = [f'{d.idVendor:04x}:{d.idProduct:04x}' for d in usb.core.find(find_all=True, idVendor=VID)]
        sys.exit('Goggles 2 in PC mode (2ca3:0020) not found.'
                 + (f' DJI devices present: {", ".join(others)}' if others else
                    ' Power the goggles on and plug them into the PC.'))
    cfg = dev.get_active_configuration()   # never set_configuration: it would knock RNDIS off
    ifaces = []
    for intf in cfg:
        if intf.bInterfaceClass != 0xFF or intf.bAlternateSetting != 0:
            continue
        if dev.is_kernel_driver_active(intf.bInterfaceNumber):
            print(f'  IF{intf.bInterfaceNumber}: kernel driver bound, leaving it alone')
            continue
        usb.util.claim_interface(dev, intf.bInterfaceNumber)
        ifaces.append(Iface(intf))
    return dev, ifaces


def reader(dev, iface, log, stop):
    while not stop.is_set():
        try:
            data = bytes(dev.read(iface.inp, 16384, timeout=200))
        except usb.core.USBTimeoutError:
            continue
        except usb.core.USBError as e:
            log(f'IF{iface.num} read error: {e}')
            return
        iface.rx_bytes += len(data)
        log(f'IF{iface.num} RX {len(data)}: {data.hex(" ")}')
        iface.buf += data
        while len(iface.buf) >= 13:
            j = iface.buf.find(b'\x55')
            if j < 0:
                iface.buf = b''
                break
            iface.buf = iface.buf[j:]
            if iface.buf[1] == 0xCC:                 # mux-wrapped
                if len(iface.buf) < 8:
                    break
                n = 8 + struct.unpack_from('<H', iface.buf, 4)[0]
                if len(iface.buf) < n:
                    break
                pkt, iface.buf = strip_mux(iface.buf[:n]), iface.buf[n:]
            else:
                n = iface.buf[1] | (iface.buf[2] & 3) << 8
                if crc8(iface.buf[:3]) != iface.buf[3] or n < 13:
                    iface.buf = iface.buf[1:]
                    continue
                if len(iface.buf) < n:
                    break
                pkt, iface.buf = iface.buf[:n], iface.buf[n:]
            if duml_ok(pkt):
                key = f'{"ACK" if pkt[8] & 0x80 else "REQ"} {pkt[4]:02x}->{pkt[5]:02x} set={pkt[9]:02x} id={pkt[10]:02x}'
                if not iface.rx[key]:
                    print(f'    IF{iface.num} new from goggles: {duml_desc(pkt)}')
                iface.rx[key] += 1
                log(f'IF{iface.num} DUML {duml_desc(pkt)}')
            else:
                iface.rx['non-DUML'] += 1


def run_test(dev, video_if, ctl_if, framing, events, args, log):
    for i in {video_if, ctl_if} - {None}:
        i.rx.clear()
    sent = Counter()
    timeouts, t0, k = 0, time.monotonic(), 0
    deadline = t0 + args.seconds
    for kind, b in events:
        now = time.monotonic()
        if now >= deadline:
            break
        if kind == 'C' and ctl_if is None:
            continue
        if kind == 'V':
            due = t0 + k / args.fps
            if due > now:
                time.sleep(due - now)
            k += 1
        target = video_if if kind == 'V' else ctl_if
        payload = to_framing(kind, b, framing)
        try:
            dev.write(target.out, payload, timeout=WRITE_TIMEOUT_MS)
            sent[kind] += 1
            sent['bytes'] += len(payload)
            timeouts = 0
        except usb.core.USBTimeoutError:
            timeouts += 1
            sent['timeouts'] += 1
            log(f'IF{target.num} write timeout ({kind}, {len(payload)} B)')
            if timeouts >= MAX_TIMEOUTS:
                print(f'    IF{target.num} is not accepting data (write timed out {MAX_TIMEOUTS}x), stopping this test')
                break
        except usb.core.USBError as e:
            print(f'    IF{target.num} write failed: {e}')
            log(f'IF{target.num} write error: {e}')
            if e.errno == 19:   # ENODEV: goggles unplugged or rebooted
                raise
            break
    time.sleep(0.5)   # let late replies arrive
    return sent


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument('--send', action='store_true', help='actually write to the goggles (default: dry run)')
    ap.add_argument('--iface', default='all', help='vendor interface number for video, or "all" (default)')
    ap.add_argument('--ctl-iface', default='same',
                    help='interface for control packets: "same" as video (default), a number, or "none"')
    ap.add_argument('--framing', default='all', choices=['all', 'mux', 'bare', 'h264'])
    ap.add_argument('--seconds', type=float, default=15, help='length of each test (default 15)')
    ap.add_argument('--fps', type=float, default=30, help='video frame rate (default 30)')
    ap.add_argument('--no-prompt', action='store_true', help="don't pause between tests")
    args = ap.parse_args()

    frames = load_frames()
    events, rejected = load_events(frames)
    nv = sum(1 for t, _ in events if t == 'V')
    print(f'Capture: {len(frames)} records -> {nv} unique video frames + '
          f'{len(events) - nv} control packets, starting at the first IDR '
          f'({nv / args.fps:.0f} s of video at {args.fps:g} fps)')
    for why, n in rejected.items():
        print(f'  skipped {n}: {why}')

    dev, ifaces = open_goggles()
    print(f'Goggles: {dev.manufacturer or "?"} {dev.product or "?"}  vendor interfaces:')
    for i in ifaces:
        print(f'  IF{i.num}: OUT 0x{i.out or 0:02x}  IN 0x{i.inp or 0:02x}')

    stamp = time.strftime('%Y%m%d-%H%M%S')
    logpath = CAPTURES / f'replay-pc-mode-{stamp}.log'
    logf = open(logpath, 'w')
    lock = threading.Lock()

    def log(msg):
        with lock:
            logf.write(f'{time.monotonic():.3f} {msg}\n')

    stop = threading.Event()
    threads = [threading.Thread(target=reader, args=(dev, i, log, stop), daemon=True)
               for i in ifaces if i.inp]
    for t in threads:
        t.start()

    by_num = {i.num: i for i in ifaces if i.out}
    video_ifs = list(by_num.values()) if args.iface == 'all' else [by_num[int(args.iface)]]
    framings = ['mux', 'bare', 'h264'] if args.framing == 'all' else [args.framing]
    results = []
    try:
        if not args.send:
            print('\nDry run: listening 3 s, nothing is written. Add --send to run the replay.')
            time.sleep(3)
            for i in ifaces:
                print(f'  IF{i.num}: {i.rx_bytes} bytes received  {dict(i.rx)}')
            return
        tests = [(v, f) for v in video_ifs for f in framings]
        for n, (vif, framing) in enumerate(tests, 1):
            cif = (vif if args.ctl_iface == 'same' else
                   None if args.ctl_iface == 'none' else by_num[int(args.ctl_iface)])
            title = (f'Test {n}/{len(tests)}: video -> IF{vif.num}, control -> '
                     f'{"IF" + str(cif.num) if cif else "none"}, framing {framing}, {args.seconds:g} s')
            print(f'\n=== {title}')
            if not args.no_prompt:
                input('    Watch the goggles. Press Enter to start... ')
            log(f'=== {title}')
            sent = run_test(dev, vif, cif, framing, events, args, log)
            got = {f'IF{i.num}': dict(i.rx) for i in {vif, cif} - {None} if i.rx}
            print(f'    sent {sent["V"]} frames + {sent["C"]} control packets '
                  f'({sent["bytes"] / 1e6:.1f} MB), {sent["timeouts"]} write timeouts')
            print(f'    received from goggles: {got or "nothing"}')
            picture = '?'
            if not args.no_prompt:
                picture = input('    Did anything change on the goggles screen? [y/N] ').strip().lower() or 'n'
            results.append((title, sent, got, picture))
            log(f'result: sent={dict(sent)} rx={got} picture={picture}')
    except KeyboardInterrupt:
        print('\nInterrupted.')
    except usb.core.USBError as e:
        print(f'\nGoggles went away: {e}')
    finally:
        stop.set()
        for t in threads:
            t.join(timeout=1)
        try:
            for i in ifaces:
                usb.util.release_interface(dev, i.num)
            usb.util.dispose_resources(dev)
        except usb.core.USBError:
            pass
        if results:
            print('\nSummary:')
            for title, sent, got, picture in results:
                print(f'  [{picture}] {title}: {sent["V"]} frames sent, '
                      f'{sent["timeouts"]} timeouts, replies {sum(sum(c.values()) for c in got.values())}')
        logf.close()
        print(f'Full log: {logpath}')


if __name__ == '__main__':
    main()
