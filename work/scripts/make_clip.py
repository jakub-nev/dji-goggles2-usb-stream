#!/usr/bin/env python3
"""Cut the ESP32 AOA test clip from a raw wire capture (capture_wire.py).

The clip is the DJI app's own write() calls to /dev/usb_accessory, byte for byte, with their
original timing, from the start of the session to just before the second keyframe. Two gates
reproduce the moments where the app reacted to the goggles in the capture:

  gate 1  the app sent 00/ff (to 3c) and 00/4f (to bc) right after the goggles' first
          ACK from 1c to its 00/00 ping
  gate 2  the app sent 0b/1a (to 1c) right after the goggles' 0b/51 request

The player holds the gated write until the goggles send that message, replaying the app's
earlier ping writes in the meantime, as the app kept pinging. After the last record it loops
back to the first keyframe.

Format (little endian):
  header  b'AOACLIP2', u32 record_count, u32 loop_index
  record  u8 kind, u8 a, u8 b, u8 c, u32 t_us (from the first write), u32 len, data, zero pad to 4
          kind 'W': one app write, data = the bytes written
          kind 'G': gate, a/b/c = trigger src/cmd set/cmd id,
                    data = u8 want_ack, 3 x u8 0, u32 index to replay from while waiting
"""
import argparse
import struct
from pathlib import Path

from capture_wire import Stream, duml_kind, read_records
from replay_pc_mode import CAPTURES

OUT = Path(__file__).resolve().parents[2] / 'esp32-aoa-test' / 'clip.bin'
PARTITION_SIZE = 0x600000   # esp32-aoa-test/partitions.csv
REC = struct.Struct('<BBBBII')


def packets(d):
    """Labels of the packets in one write: 'REQ 02->1c 00/00', 'video', 'video IDR', 'junk 60'."""
    out, stream = [], Stream()
    for kind, p in stream.feed(d):
        if kind == 'mux' and p[2] == 0x4A:
            out.append('video IDR' if len(p) > 72 and p[71] == 0x67 else 'video')
        elif kind == 'junk':
            out.append('junk ' + p.hex())
        else:
            out.append(duml_kind(kind, p) or 'bad DUML')
    if stream.buf:   # too short to parse, e.g. the app's 1-byte writes
        out.append('junk ' + bytes(stream.buf).hex())
    return out


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument('capture', nargs='?', type=Path, help='wire-*.bin (default: the newest in work/captures)')
    ap.add_argument('-o', '--out', type=Path, default=OUT)
    args = ap.parse_args()
    cap = args.capture or max(CAPTURES.glob('wire-*.bin'))

    recs = list(read_records(cap))
    writes = [(us, d) for typ, _, us, d in recs if typ == 'W']
    reads = [(us, packets(d)) for typ, _, us, d in recs if typ == 'R']
    labels = [packets(d) for _, d in writes]
    t0 = writes[0][0]

    def first(label, after=0):
        return next(i for i in range(after, len(writes)) if label in labels[i])

    g1 = first('REQ 02->3c 00/ff')
    bc = first('REQ 02->bc 00/4f', g1)
    g2 = first('REQ 02->1c 0b/1a', bc)
    v0 = first('video IDR', g2)
    v1 = first('video IDR', v0 + 1)

    # Check the capture really shows the goggles' trigger just before each gated write.
    for gi, trig in ((g1, 'ACK 1c->02 00/00'), (g2, 'REQ 1c->02 0b/51')):
        t = max(us for us, labs in reads if trig in labs and us < writes[gi][0])
        print(f'gate before write {gi}: "{trig}" from the goggles, app reacted {(writes[gi][0] - t) / 1000:.1f} ms later')

    # End just before the second keyframe, or earlier if that doesn't fit the partition.
    size, end = 16 + 2 * (REC.size + 8), 0
    while end < v1 and size + REC.size + len(writes[end][1]) + 3 <= PARTITION_SIZE:
        size += REC.size + ((len(writes[end][1]) + 3) & ~3)
        end += 1
    if end <= v0:
        raise SystemExit('the clip does not reach the first keyframe within the partition')

    # Capture write index -> clip record index (a 'G' record goes in before g1 and before g2).
    clip_idx = lambda i: i + (i >= g1) + (i >= g2)
    blob = bytearray(b'AOACLIP2' + struct.pack('<II', end + 2, clip_idx(v0)))
    for i in range(end):
        us, d = writes[i]
        if i == g1:
            blob += REC.pack(ord('G'), 0x1C, 0x00, 0x00, us - t0, 8) + struct.pack('<B3xI', 1, clip_idx(0))
        if i == g2:
            blob += REC.pack(ord('G'), 0x1C, 0x0B, 0x51, us - t0, 8) + struct.pack('<B3xI', 0, clip_idx(bc + 1))
        blob += REC.pack(ord('W'), 0, 0, 0, us - t0, len(d)) + d + bytes(-len(d) % 4)

    kinds = sorted({lab for labs in labels[:end] for lab in labs})
    if any(k == 'bad DUML' or (k.startswith('junk') and k != 'junk 60') for k in kinds):
        raise SystemExit(f'unexpected content in the app writes: {kinds}')
    args.out.write_bytes(blob)
    nv = sum(labs.count('video') + labs.count('video IDR') for labs in labels[:end])
    print(f'{args.out}: {end} app writes + 2 gates from {cap.name}, {len(blob) / 1e6:.2f} MB, '
          f'{(writes[end - 1][0] - t0) / 1e6:.1f} s of session, {nv} video frames '
          f'({(writes[end - 1][0] - writes[v0][0]) / 1e6:.1f} s from the first keyframe, then loops)')
    print('contents:', ', '.join(kinds))


if __name__ == '__main__':
    main()
