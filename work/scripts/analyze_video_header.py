#!/usr/bin/env python3
"""Find a rule for every video-header byte in the app's captured video packets.

For each offset 8..66 it prints the first rule that holds in EVERY packet of every capture given:
  const            same value everywhere
  len-k            (u16 LE) packet length minus k
  copy@N           same as offset N
  crc8[8:N]        DUML crc8 over bytes 8..N-1
  +1/packet        (u16 LE) goes up by 1 per packet, restarting where a session restarts
  time             (u32 LE) linear in write time; slope per second and worst residual
  role             fully decided by (first part of frame, last part, keyframe)
  NO RULE          none of the above; the commonest values are shown

Usage: python3 analyze_video_header.py [wire-*.bin ...]   (default: all wire captures)
"""
import sys
from collections import Counter, defaultdict
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / 'src'))
from common.capture import app_video_packets, wire_captures  # noqa: E402
from common.crc import crc8  # noqa: E402


def packet_roles(pkts):
    """(first, last, idr) per packet. A frame is a run of packets: byte 59 == 1 starts one."""
    roles = []
    for i, p in enumerate(pkts):
        first = p[59] == 1
        last = i + 1 == len(pkts) or pkts[i + 1][59] == 1
        idr = first and p[71] == 0x67
        roles.append((first, last, idr))
    return roles


def u16(p, o):
    return p[o] | p[o + 1] << 8


def u32(p, o):
    return int.from_bytes(p[o:o + 4], 'little')


def sessions(pkts):
    """Split where the frame counter (bytes 15-16) returns to 0."""
    out, cur = [], []
    for us, p in pkts:
        if cur and u16(p, 15) == 0:
            out.append(cur)
            cur = []
        cur.append((us, p))
    return out + [cur] if cur else out


def linear_fit(xs, ys):
    n = len(xs)
    mx, my = sum(xs) / n, sum(ys) / n
    sxx = sum((x - mx) ** 2 for x in xs)
    if sxx == 0:
        return 0.0, 0.0, float('inf')
    slope = sum((x - mx) * (y - my) for x, y in zip(xs, ys)) / sxx
    worst = max(abs(y - (my + slope * (x - mx))) for x, y in zip(xs, ys))
    return slope, my - slope * mx, worst


def main():
    caps = [Path(a) for a in sys.argv[1:]] or wire_captures()
    allp = []          # (capture, us, packet, role)
    sess_list = []
    for cap in caps:
        pk = app_video_packets(cap)
        roles = packet_roles([p for _, p in pk])
        allp += [(cap.name, us, p, r) for (us, p), r in zip(pk, roles)]
        sess_list += sessions(pk)
    print(f'{len(allp)} video packets, {len(sess_list)} sessions, from {", ".join(c.name for c in caps)}')
    pk = [p for _, _, p, _ in allp]
    done = set()
    for o in range(8, 67):
        if o in done:
            continue
        vals = [p[o] for p in pk]
        rule = None
        if len(set(vals)) == 1:
            rule = f'const {vals[0]:#04x}'
        if rule is None and o < 66:
            v16 = [u16(p, o) for p in pk]
            ks = {len(p) - v for p, v in zip(pk, v16)}
            if len(ks) == 1:
                rule, _ = f'u16 len-{ks.pop()}', done.add(o + 1)
        if rule is None:
            for src in range(8, o):
                if all(p[o] == p[src] for p in pk):
                    rule = f'copy@{src}'
                    break
        if rule is None:
            for end in range(9, o + 1):
                if all(p[o] == crc8(p[8:end]) for p in pk):
                    rule = f'crc8[8:{end}]'
                    break
        if rule is None and o < 66:
            ok = all(u16(b, o) == (u16(a, o) + 1) & 0xFFFF for s in sess_list for (_, a), (_, b) in zip(s, s[1:]))
            if ok:
                starts = Counter(u16(s[0][1], o) for s in sess_list)
                rule, _ = f'u16 +1/packet, session starts at {dict(starts)}', done.add(o + 1)
        if rule is None and o < 64:
            fits = []
            for s in sess_list:
                if len(s) > 2:
                    xs = [(us - s[0][0]) / 1e6 for us, _ in s]
                    fits.append(linear_fit(xs, [u32(p, o) for _, p in s]))
            if fits and all(abs(f[0]) > 1 and f[2] < abs(f[0]) * 2 for f in fits):
                desc = ', '.join(f'{f[0]:.1f}/s (worst residual {f[2]:.0f})' for f in fits)
                rule, _ = f'u32 time-like: {desc}', done.update({o + 1, o + 2, o + 3})
        if rule is None:
            table = defaultdict(set)
            for _, _, p, r in allp:
                table[r].add(p[o])
            if all(len(v) == 1 for v in table.values()):
                rule = 'role ' + ', '.join(f'(first={int(r[0])},last={int(r[1])},idr={int(r[2])})->{next(iter(v)):#04x}'
                                           for r, v in sorted(table.items()))
        if rule is None:
            rule = 'NO RULE, top values ' + ', '.join(f'{v:#04x}x{n}' for v, n in Counter(vals).most_common(4))
        print(f'  byte {o:2d}: {rule}')


if __name__ == '__main__':
    main()
