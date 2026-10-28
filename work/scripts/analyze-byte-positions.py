#!/usr/bin/env python3
"""Analyze which byte POSITIONS have low variance across all frames.

Key insight from stride analysis: positions 0-72 (header) are unencrypted/structural.
We need to understand what varies at each header position and whether the encryption
transforms H.264 data into something that starts at a specific offset."""

import math
import re
import sys
from collections import Counter, defaultdict
from pathlib import Path


def parse_frames(path):
    raw = Path(path).read_text()
    blocks = re.split(r'(?=\[(?:VID|CTRL)#\d+\])', raw)
    frames = []
    for block in blocks:
        if not ('[VID#' in block or '[CTRL#' in block):
            continue
        m = re.match(r'\[(VID|CTRL)#(\d+)\].*?len=(\d+).*?dlid=(.*?)$', block, re.MULTILINE)
        if not m:
            continue
        kind, num, length = m.group(1), int(m.group(2)), int(m.group(3))
        if kind != 'VID':
            continue

        lines = block.split('\n')
        hex_bytes = bytearray()
        for i, line in enumerate(lines):
            if 'bytes' in line.lower():
                for j in range(i + 1, len(lines)):
                    tokens = lines[j].strip().split()
                    if not tokens:
                        continue
                    try:
                        for t in tokens:
                            if len(t) == 2:
                                hex_bytes.append(int(t, 16))
                    except ValueError:
                        break
                break

        if not hex_bytes:
            continue
        frames.append({'num': num, 'len': length, 'bytes': bytes(hex_bytes)})
    return frames


def variance_profile(frames):
    """For each byte position, count unique values and compute variance.
    Low unique-count = structural/metadata field."""
    print("=" * 80)
    print("BYTE POSITION VARIANCE PROFILE — unique value count per position")
    print("=" * 80)

    max_pos = 256
    for pos in range(max_pos):
        values = set()
        total = len(frames)
        for f in frames:
            if pos < len(f['bytes']):
                values.add(f['bytes'][pos])

        freq = Counter(f['bytes'][pos] for f in frames if pos < len(f['bytes']))
        top3 = freq.most_common(3)
        top_str = ', '.join(f"0x{b:02x}({c})" for b, c in top3)

        # Classify
        n_unique = len(values)
        if n_unique == 1:
            classif = "CONSTANT"
        elif n_unique <= 4:
            classif = "METADATA (tiny)"
        elif n_unique <= 20:
            classif = "METADATA (limited)"
        elif n_unique <= 100:
            classif = "TRANSITION"
        else:
            classif = "ENCRYPTED PAYLOAD"

        marker = ""
        if classif == "CONSTANT":
            marker = " <<<"
        elif classif in ("METADATA (tiny)", "METADATA (limited)"):
            marker = " <<"

        print(f"  @{pos:3d}: unique={n_unique:3d}/{total:>4d} top=[{top_str:>50s}] {classif}{marker}")


def frame_counter_analysis(frames):
    """Analyze byte 72 progression to determine DJI's frame numbering scheme."""
    print("\n" + "=" * 80)
    print("BYTE 72 — DETAILED COUNTER ANALYSIS")
    print("=" * 80)

    # Collect b72 values in order
    seq = [(f['num'], f['bytes'][72]) for f in frames]

    # Print first 40 pairs
    print("\n  Frame pairs (odd, even) — byte 72 values:")
    for i in range(min(20, len(seq) // 2)):
        odd = seq[2 * i]
        even = seq[2 * i + 1]
        print(f"    Pair {i:3d}: #{odd[0]:>4d}(b72=0x{odd[1]:02x}) ↔ "
              f"#{even[0]:>4d}(b72=0x{even[1]:02x})  delta={(even[1]-odd[1])%256}")

    # Check transitions across pairs
    print("\n  Cross-pair b72 progression:")
    pair_b72 = {}
    for i in range(len(seq) // 2):
        pair_num, b72 = seq[2 * i]
        pair_b72[i] = b72

    prev_val = None
    transitions = []
    print(f"    {'Pair':>5s} | {'b72':>4s} | {'Expected (prev+2)':>20s} | {'Actual delta':>13s} | match")
    print("    " + "-" * 70)
    for i in range(min(50, len(pair_b72))):
        b72 = pair_b72[i]
        if prev_val is not None:
            delta = (b72 - prev_val) % 256
            expected = (prev_val + 2) % 256
            match = "✓" if delta == 2 else f"✗({delta})"
            print(f"    {i:5d} | 0x{b72:02x} | {expected:>20d} | {delta:>13d} | {match}")
        else:
            print(f"    {i:5d} | 0x{b72:02x} | {'FIRST':>20s} | {'—':>13s} | {'—':>5s}")
        prev_val = b72


def byte73_frame_type_mapping(frames):
    """Try to map byte-73 values to H.264 NAL types by correlating with frame sizes."""
    print("\n" + "=" * 80)
    print("BYTE 73 — FRAME TYPE CLASSIFICATION BY SIZE")
    print("=" * 80)

    b73_groups = defaultdict(list)
    for f in frames:
        if len(f['bytes']) > 73:
            b73_groups[f['bytes'][73]].append(f)

    # H.264 theory: I-frames (IDR) are much larger than P-frames
    # SPS/PPS are tiny but come at start of stream
    print(f"\n  {'b73':>6s} | {'Count':>5s} | {'AvgLen':>7s} | {'MinLen':>7s} | {'MaxLen':>7s} | {'SizeRange':>12s}")
    print("  " + "-" * 75)

    for b73_val in sorted(b73_groups.keys(), key=lambda x: -len(b73_groups[x])):
        group = b73_groups[b73_val]
        sizes = [f['len'] for f in group]
        avg_len = sum(sizes) // len(sizes)
        min_len = min(sizes)
        max_len = max(sizes)
        range_str = f"{min_len}-{max_len}"
        if max_len / max(avg_len, 1) > 3:
            range_str += " *"

        print(f"  0x{b73_val:02x} | {len(group):5d} | {avg_len:>7d} | "
              f"{min_len:>7d} | {max_len:>7d} | {range_str:>12s}")


def byte74_entropy_analysis(frames):
    """Byte 74 has entropy 5.7 — the first non-trivial transition zone entry."""
    print("\n" + "=" * 80)
    print("BYTE 74 — TRANSITION ZONE ANALYSIS (H=5.7, rising to H=7.2)")
    print("=" * 80)

    freq = Counter(f['bytes'][74] for f in frames if len(f['bytes']) > 74)
    sorted_bytes = sorted(freq.items(), key=lambda x: -x[1])

    print(f"\n  Byte 74 value distribution (top 30):")
    print(f"  {'Value':>6s} | {'Count':>6s} | {'%':>5s} | Histogram")
    print("  " + "-" * 60)
    for val, cnt in sorted_bytes[:30]:
        bar = '#' * (cnt // 20)
        print(f"  0x{val:02x}({val:3d}) | {cnt:6d} | {100*cnt/len(frames):5.1f} | {bar}")


def payload_start_inference(frames):
    """Try to find where the encrypted payload truly begins by looking for
    positions that first achieve H > 7.0."""
    print("\n" + "=" * 80)
    print("PAYLOAD START INFERENCE — entropy ramp analysis")
    print("=" * 80)

    # For each position, compute entropy and find where it crosses 7.0
    for threshold in [3.0, 5.0, 6.0, 7.0, 7.5]:
        first_pos = None
        for pos in range(256):
            values = [f['bytes'][pos] for f in frames if pos < len(f['bytes'])]
            freq = Counter(values)
            total = len(values)
            ent = -sum((c / total) * math.log2(c / total) for c in freq.values())
            if ent > threshold:
                first_pos = pos
                break

        print(f"  First position with H > {threshold:.1f}: offset @{first_pos}")


def odd_even_detail(frames):
    """Deep dive into why ALL odd-even pairs have XOR=0 in first 80 bytes.
    This is the key to extracting the keystream."""
    print("\n" + "=" * 80)
    print("ODD-EVEN PAIR DETAILED ANALYSIS — exact byte comparison")
    print("=" * 80)

    # Compare all frames against frame 1 (odd pair 0)
    ref = None
    for f in frames:
        if f['num'] == 1:
            ref = f
            break

    if not ref:
        return

    print(f"\n  XOR of each frame against Frame #{ref['num']} (first odd pair member):")
    print(f"  {'Frame':>5s} | {'b73':>4s} | {'b72':>4s} | {'XOR[0:80]==0':>12s} | "
          f"{'XOR[80:256]==0':>13s} | {'Full payload match?':>16s}")
    print("  " + "-" * 70)

    for f in frames[:40]:
        b73 = f['bytes'][73] if len(f['bytes']) > 73 else '??'
        b72 = f['bytes'][72] if len(f['bytes']) > 72 else '??'
        b73_s = f'{b73:02x}' if isinstance(b73, int) else '??'
        b72_s = f'{b72:02x}' if isinstance(b72, int) else '??'

        xor_hdr = all(f['bytes'][i] ^ ref['bytes'][i] == 0 for i in range(min(80, len(f['bytes']), len(ref['bytes']))))
        xor_mid = all(f['bytes'][i] ^ ref['bytes'][i] == 0
                      for i in range(80, min(256, len(f['bytes']), len(ref['bytes']))))

        # For full payload comparison, check if same frame length and first 256 match
        if f['len'] == ref['len'] and f['len'] > 256:
            payload_match = all(f['bytes'][i] ^ ref['bytes'][i] == 0 for i in range(256))
            match_str = "FULL MATCH" if payload_match else "PARTIAL"
        elif f['len'] != ref['len']:
            match_str = f"LEN_DIFF({f['len']}vs{ref['len']})"
        else:
            match_str = "SAME_LEN_256"

        xor_hdr_s = "YES" if xor_hdr else "NO "
        xor_mid_s = "YES" if xor_mid else "NO "
        print(f"  #{f['num']:>4d} | {b73_s:>4s} | {b72_s:>4s} | {xor_hdr_s:>12s} | "
              f"{xor_mid_s:>13s} | {match_str:>16s}")


def within_pair_detail(frames):
    """Compare odd member vs even member of each pair — are they TRULY identical?"""
    print("\n" + "=" * 80)
    print("WITHIN-PAIR DETAILED COMPARISON (first 50 pairs)")
    print("=" * 80)

    for i in range(min(50, len(frames) // 2)):
        odd = frames[2 * i]
        even = frames[2 * i + 1]

        b73_odd = odd['bytes'][73] if len(odd['bytes']) > 73 else 0
        b73_even = even['bytes'][73] if len(even['bytes']) > 73 else 0

        # Check if lengths match
        len_match = "✓" if odd['len'] == even['len'] else f"✗({odd['len']}vs{even['len']})"

        # Check first 80 bytes identical
        hdr_same = all(odd['bytes'][j] == even['bytes'][j] for j in range(min(80, len(odd['bytes']), len(even['bytes']))))

        # Check 80-256
        mid_same = all(odd['bytes'][j] == even['bytes'][j]
                       for j in range(80, min(256, len(odd['bytes']), len(even['bytes'])))) if odd['len'] > 256 else "?"

        # Check full payload match
        if odd['len'] == even['len']:
            all_same = all(odd['bytes'][j] == even['bytes'][j] for j in range(min(len(odd['bytes']), len(even['bytes']))))
            full_str = "IDENTICAL" if all_same else f"DIVERGE@{next((j for j in range(256, min(len(odd['bytes']), len(even['bytes']))) if odd['bytes'][j] != even['bytes'][j]), '?')}"
        else:
            full_str = f"LEN_{len_match}"

        status = "SAME" if hdr_same and mid_same else "DIFFERENT"
        print(f"  Pair {i:3d}: #{odd['num']:>3d}(b73=0x{b73_odd:02x}) ↔ "
              f"#{even['num']:>3d}(b73=0x{b73_even:02x}) len={len_match} "
              f"hdr={hdr_same!s:>5s} mid={mid_same!s:>5s} {full_str[:15]:>15s} [{status}]")


def main():
    path = sys.argv[1] if len(sys.argv) > 1 else 'captures/session-v3-full-output.txt'
    frames = parse_frames(path)
    print(f"Parsed {len(frames)} video frames\n")

    variance_profile(frames)
    frame_counter_analysis(frames)
    byte73_frame_type_mapping(frames)
    byte74_entropy_analysis(frames)
    payload_start_inference(frames)
    odd_even_detail(frames)
    within_pair_detail(frames)

    print("\n" + "=" * 80)
    print("ANALYSIS COMPLETE")
    print("=" * 80)


if __name__ == "__main__":
    main()
