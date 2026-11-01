"""Build session.bin for the bridge from a raw wire capture of the DJI app.

The file holds only the app's own bytes, unchanged:
  start part  the app's control writes from the session start up to its first video write or its
              0b/1a reply, whichever is later (video packets left out), with two gates where the
              app reacted to the goggles:
                gate 1 before the write with REQ 02->3c 00/ff: wait for ACK 1c 00/00
                gate 2 before the REQ 02->1c 0b/1a packet: wait for REQ 1c 0b/51
              The app sometimes starts video before the goggles' 0b/51 and bundles its 0b/1a reply
              with pings (wire-20261101-010432); that packet is then split out, unchanged, behind
              gate 2, so video always waits for it, as in wire-20261031-151408.
  keep part   the app's control packets after that, to the end of the session, on their recorded
              schedule; the bridge loops it to keep the session alive

Format (little endian):
  header  b'AOASESS1', u32 start_count, u32 keep_count, u32 keep_period_us
  record  u8 kind, u8 a, u8 b, u8 c, u32 t_us, u32 len, data, zero pad to 4
          'W' write; 'G' gate: a/b/c = trigger src/set/id, data = u8 want_ack, 3 x 0, u32 wait_from
          start t_us from the first write, keep t_us from the first keep record

Usage: cd src && python3 -m tools.make_session [capture] [-o bridge_xiao/session.bin]
       (default capture: the largest wire capture)
"""
import argparse
import statistics
import struct
from pathlib import Path

from common.capture import Stream, app_writes, packet_labels, wire_captures

OUT = Path(__file__).resolve().parents[1] / 'bridge_xiao' / 'session.bin'
PARTITION_SIZE = 0x600000            # src/bridge_xiao/partitions.csv
REC = struct.Struct('<BBBBII')
# the app's one-byte write (thread dji_background_, 1 Hz) is 60 or e0 depending on the session
KEEP_ALLOWED = {'REQ 02->0e 00/00', 'REQ 02->1c 00/00', 'REQ 02->2d 00/4f', 'junk 60', 'junk e0'}


def _record(kind, a, b, c, t_us, data):
    return REC.pack(kind, a, b, c, t_us, len(data)) + data + bytes(-len(data) % 4)


def _control_packets(data):
    """The write's non-video packets, bytes unchanged and in order."""
    stream = Stream()
    out = [p for kind, p in stream.feed(data) if not (kind == 'mux' and p[2] == 0x4A)]
    return out + ([bytes(stream.buf)] if stream.buf else [])


def _control_bytes(data):
    return b''.join(_control_packets(data))


def build_session(cap: Path) -> bytes:
    writes = app_writes(cap)
    labels = [packet_labels(d) for _, d in writes]

    def first(label, after=0):
        return next(i for i in range(after, len(writes)) if label in labels[i])

    v0 = next(i for i, labs in enumerate(labels) if any(l.startswith('video') for l in labs))
    g1 = first('REQ 02->3c 00/ff')
    bc = first('REQ 02->bc 00/4f', g1)
    g2 = first('REQ 02->1c 0b/1a', bc)
    if not (g1 < bc < v0 and bc < g2):
        raise SystemExit(f'{cap.name}: unexpected session start order {g1}, {bc}, {g2}, {v0}')

    t0 = writes[0][0]
    start, after_bc = [], None
    W = lambda us, d: start.append(_record(ord('W'), 0, 0, 0, us - t0, d))
    for i in range(max(v0, g2 + 1)):
        us, d = writes[i]
        if i == g1:
            start.append(_record(ord('G'), 0x1C, 0x00, 0x00, us - t0, struct.pack('<B3xI', 1, 0)))
        pkts = [d] if i < v0 else _control_packets(d)       # before video: the write exactly as made
        if i == g2:
            k = next(n for n, p in enumerate(pkts) if packet_labels(p) == ['REQ 02->1c 0b/1a'])
            if pkts[:k]:
                W(us, b''.join(pkts[:k]))
            start.append(_record(ord('G'), 0x1C, 0x0B, 0x51, us - t0, struct.pack('<B3xI', 0, after_bc)))
            W(us, pkts[k])
            if pkts[k + 1:]:
                W(us, b''.join(pkts[k + 1:]))
        elif b''.join(pkts):
            W(us, b''.join(pkts))
        if i == bc:
            after_bc = len(start)                            # gate 2 repeats from here while waiting

    # Keep part: from there to the app's last video write before a second session start, if any.
    k0 = max(v0, g2 + 1)
    restart = next((i for i in range(k0, len(writes)) if 'REQ 02->3c 00/ff' in labels[i]), len(writes))
    end = max(i for i in range(v0, restart) if any(l.startswith('video') for l in labels[i])) + 1
    keep, times = [], []
    for i in range(k0, end):
        us, d = writes[i]
        ctl = _control_bytes(d)
        if not ctl:
            continue
        bad = set(packet_labels(ctl)) - KEEP_ALLOWED
        if bad:
            raise SystemExit(f'{cap.name}: write {i} has unexpected keep-alive content {sorted(bad)}')
        times.append(us)
        keep.append((us, ctl))
    k0 = times[0]
    gaps = [b - a for a, b in zip(times, times[1:])]
    period = times[-1] - k0 + int(statistics.median(gaps))
    blob = b'AOASESS1' + struct.pack('<III', len(start), len(keep), period) + b''.join(start) \
        + b''.join(_record(ord('W'), 0, 0, 0, us - k0, d) for us, d in keep)
    if len(blob) > PARTITION_SIZE:
        raise SystemExit(f'session data is {len(blob)} bytes, more than the {PARTITION_SIZE}-byte partition')
    return blob


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument('capture', nargs='?', type=Path)
    ap.add_argument('-o', '--out', type=Path, default=OUT)
    args = ap.parse_args()
    cap = args.capture or max(wire_captures(), key=lambda p: p.stat().st_size)
    blob = build_session(cap)
    start_count, keep_count, period = struct.unpack_from('<III', blob, 8)
    args.out.write_bytes(blob)
    print(f'{args.out}: from {cap.name}, {start_count} start records (2 gates), {keep_count} keep-alive '
          f'records looping every {period / 1e6:.1f} s, {len(blob)} bytes')


if __name__ == '__main__':
    main()
