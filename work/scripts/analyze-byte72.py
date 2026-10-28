#!/usr/bin/env python3
"""Targeted deep analysis: byte 72 pattern, offset-58 region, and AUD frames."""

import math
import re
import sys
from pathlib import Path


def parse_frames(path):
    raw = Path(path).read_text()
    blocks = re.split(r'(?=\[(?:VID|CTRL)#\d+\])', raw)
    frames, ctrl = [], []

    for block in blocks:
        if not ('[VID#' in block or '[CTRL#' in block):
            continue
        m = re.match(r'\[(VID|CTRL)#(\d+)\].*?len=(\d+).*?dlid=(.*?)\n', block)
        if not m:
            continue

        kind, num, length = m.group(1), int(m.group(2)), int(m.group(3))
        dlid_bytes = m.group(4).encode('latin-1')

        lines = block.strip().split('\n')
        hex_str = ''
        for i, line in enumerate(lines):
            if 'bytes' in line and 'more' not in line:
                if i+1 < len(lines) and lines[i+1].strip() and not lines[i+1].strip().startswith('...'):
                    hex_str = lines[i+1].strip().replace(' ', '')
                break

        hex_bytes = bytes(int(hex_str[i:i+2], 16) for i in range(0, min(len(hex_str), 512), 2))

        if kind == 'VID':
            frames.append((num, dlid_bytes, hex_bytes, length))
        else:
            ctrl.append((num, dlid_bytes, hex_bytes, length))

    return frames, ctrl


def main():
    frames, ctrl = parse_frames(sys.argv[1])
    print(f"Parsed {len(frames)} video frames, {len(ctrl)} control packets\n")

    # ==================================================================
    # 1. BYTE 72 MONOTONIC PATTERN — full analysis
    # ==================================================================
    print("=" * 80)
    print("BYTE 72 (FIRST PAYLOAD BYTE) MONOTONIC PATTERN")
    print("=" * 80)

    b72_values = []
    for num, dlid, p, tl in frames:
        if len(p) > 72:
            b72_values.append((num, p[72], p[73] if len(p) > 73 else None, tl))

    print(f"\n{'Frame#':>6} | byte72 | byte73 | byte74 | total_len | delta_b72")
    print("-" * 75)
    prev = None
    for num, b72, b73, tl in b72_values[:100]:
        d = (b72 - prev) if prev is not None else "—"
        print(f"  {num:5d} | 0x{b72:02x}({b72:3d}) | 0x{b73:02x}" + (" "*30 if b73 is None else f"({b73:3d})") +
              f" | {tl:>9d} | {d}")
        prev = b72

    print(f"\nbyte72 sequence (first 40): ", end="")
    seq = [f"0x{b:02x}" for _, b, _, _ in b72_values[:40]]
    print(", ".join(seq))

    # Analyze the pattern
    deltas = []
    for i in range(1, len(b72_values)):
        d = b72_values[i][1] - b72_values[i-1][1]
        if d != 0:  # skip duplicate pairs
            deltas.append(d)

    print(f"\nbyte72 deltas between unique frame pairs:")
    print(f"  Min delta: {min(deltas)}, Max delta: {max(deltas)}")
    from collections import Counter
    delta_counts = Counter(deltas)
    for d, c in sorted(delta_counts.items(), key=lambda x: -x[1]):
        print(f"  delta={d:+d} (0x{d:02x}): {c} times")

    # ==================================================================
    # 2. OFFSET 58-71 REGION ANALYSIS
    # ==================================================================
    print("\n" + "=" * 80)
    print("OFFSET 58-71: IS THERE A SECOND NAL START CODE?")
    print("=" * 80)

    region_vals = set()
    for num, dlid, p, tl in frames:
        if len(p) > 71:
            region_vals.add(p[58:72])

    print(f"\n  Unique byte sequences [58:72]: {len(region_vals)}")
    for val in sorted(region_vals)[:10]:
        frame_nums = [n for n, dlid, p, tl in frames if len(p) > 71 and p[58:72] == val][:3]
        print(f"    {' '.join(f'{b:02x}' for b in val)} → frames: #{', #'.join(str(n) for n in frame_nums)}")

    # Check: is byte 67 always the ONLY 4-byte start code after offset 58?
    print(f"\n  Scanning bytes 58-71 for embedded start codes:")
    for num, dlid, p, tl in frames[:6]:
        if len(p) > 71:
            region = p[58:72]
            # Check every position for 0x00000001 pattern
            for i in range(len(region) - 3):
                if region[i:i+4] == b'\x00\x00\x00\x01':
                    print(f"    Frame #{num}: match at local offset {i} (global {58+i})")
            print(f"    Frame #{num} [58:72]: {' '.join(f'{b:02x}' for b in region)} = no 4B start code in this range")

    # ==================================================================
    # 3. AUD FRAME ANALYSIS (byte 71 == 0x67)
    # ==================================================================
    print("\n" + "=" * 80)
    print("AUD FRAMES (byte 71 = 0x67, NAL type = AUD)")
    print("=" * 80)

    aud_frames = [(n, d, p, tl) for n, d, p, tl in frames if len(p) > 71 and p[71] == 0x67]
    print(f"\n  Found {len(aud_frames)} AUD frames out of {len(frames)} ({100*len(aud_frames)/max(len(frames),1):.1f}%)")

    # Check interval between AUD frames
    if len(aud_frames) > 1:
        intervals = []
        for i in range(1, len(aud_frames)):
            interval = aud_frames[i][0] - aud_frames[i-1][0]
            intervals.append(interval)
        print(f"\n  AUD frame intervals (in frame count): {intervals}")
        print(f"  Average interval: {sum(intervals)/len(intervals):.1f} frames")

    print(f"\n  {'Frame#':>6} | byte72 | byte73 | byte74 | byte75 | total_len")
    for num, dlid, p, tl in aud_frames[:6]:
        bytes_show = [p[i] if len(p) > i else 0 for i in [72, 73, 74, 75]]
        print(f"  {num:5d} | 0x{bytes_show[0]:02x}({bytes_show[0]:3d}) | "
              f"0x{bytes_show[1]:02x}({bytes_show[1]:3d}) | "
              f"0x{bytes_show[2]:02x}({bytes_show[2]:3d}) | "
              f"0x{bytes_show[3]:02x}({bytes_show[3]:3d}) | {tl:>9d}")

    # Show hex dump of AUD frame payload region (offsets 67-120)
    print(f"\n  AUD frame payload [67:120] first 4 frames:")
    for num, dlid, p, tl in aud_frames[:4]:
        if len(p) > 120:
            region = p[67:min(120, len(p))]
            print(f"    Frame #{num} ({tl}B):")
            for row in range(0, len(region), 16):
                hex_part = ' '.join(f'{b:02x}' for b in region[row:row+16])
                ctx_bytes = region[row:min(row+16, len(region))]
                markers = []
                for j, b in enumerate(ctx_bytes):
                    if b == 0 and j > 0 and row+j < len(region) and region[row+j-1] == 0:
                        # Check if part of start code
                        pass
                    if b == 1 and j >= 3:
                        if (ctx_bytes[j-3] == 0 and ctx_bytes[j-2] == 0 and ctx_bytes[j-1] == 0):
                            markers.append(f"[SC@{row+j}]")
                print(f"      @{row+67}: {hex_part:<208s} {' '.join(markers)}")

    # ==================================================================
    # 4. TIMESTAMP CROSS-CORRELATION WITH byte72
    # ==================================================================
    print("\n" + "=" * 80)
    print("TIMESTAMP vs BYTE 72 vs CODING COMPLEXITY")
    print("=" * 80)

    print(f"\n  {'Frame#':>6} | outer_ts | inner_ts | Δ(ts) | byte72 | complexity16 | total_len")
    for num, dlid, p, tl in frames[:30]:
        if len(p) < 57:
            continue
        outer = p[4] | (p[5] << 8)
        inner = p[55] | (p[56] << 8)
        delta_ts = outer - inner
        b72 = p[72]
        comp = p[43] | (p[44] << 8)
        print(f"  {num:5d} | {outer:>8d} | {inner:>8d} | {delta_ts:+6d} | "
              f"0x{b72:02x}({b72:3d}) | {comp:>12d} | {tl:>9d}")

    # ==================================================================
    # 5. byte72 BIT-PATTERN ANALYSIS
    # ==================================================================
    print("\n" + "=" * 80)
    print("BYTE 72 BIT PATTERN ANALYSIS")
    print("=" * 80)

    print(f"\n  {'b72':>6} | binary      | bits0-2 | bits3-4 | bit7 | frames_starting_here")
    print("-" * 85)
    unique_b72 = {}
    for num, dlid, p, tl in frames:
        if len(p) > 72 and p[71] == 0x21:  # only P-slice frames
            b = p[72]
            if b not in unique_b72:
                unique_b72[b] = num

    for val in sorted(unique_b72.keys())[:40]:
        binary = f'{val:08b}'
        bits0_2 = val & 0x07
        bits3_4 = (val >> 3) & 3
        bit7 = (val >> 7) & 1
        print(f"  0x{val:02x}({val:3d}) | {binary}      | {bits0_2:>7d} | {bits3_4:>7d} | "
              f"   {bit7} | frame #{unique_b72[val]}")

    # Check if byte 72 might be related to pic_order_cnt_lsb or macroblock count
    print(f"\n  Note: In H.264, for P-slice first_byte_of_slice_data:")
    print(f"    bit 7 = first_mb_in_frame (1 = not first MB group in AU)")
    print(f"    bits 6-0 = slice_type (for nal_unit_type=1: should be 0-7)")
    print(f"    All byte72 values are >> 7, suggesting payload is TRANSFORMED, not raw H.264")

    # ==================================================================
    # 6. CHECK FOR ENCODING/TRANSFORMATION OF SLICE DATA
    # ==================================================================
    print("\n" + "=" * 80)
    print("TRANSFORMATION DETECTION — IS PAYLOAD XORed/SUBTRACTED?")
    print("=" * 80)

    # If byte72 is NOT a valid H.264 slice_type (should be 0-7), what transformation?
    # Common transformations: XOR with key, subtract from max, add constant
    print("\n  Hypothesis: byte72 = some_function(actual_slice_header)")
    print(f"\n  {'b72':>6} | binary     | decoded_if_sub_0xE0 | decoded_if_XOR_0xF0")
    for val in sorted(unique_b72.keys())[:30]:
        sub_e0 = val - 0xE0
        xor_f0 = val ^ 0xF0
        print(f"  0x{val:02x} | {val:08b}   | {sub_e0:>25d} | {xor_f0:>21d}")

    # Check if byte73 has a complementary pattern
    print("\n  Looking at byte73 (second payload byte) paired with byte72:")
    b72_73_pairs = {}
    for num, dlid, p, tl in frames:
        if len(p) > 73 and p[71] == 0x21:
            key = (p[72], p[73])
            if key not in b72_73_pairs:
                b72_73_pairs[key] = num

    print(f"  {'b72':>5} | {'b73':>5} | binary(b72)   | binary(b73)   | diff | First at frame")
    for (b72, b73), first_frame in sorted(b72_73_pairs.items())[:30]:
        print(f"  0x{b72:02x}  | 0x{b73:02x}  | {b72:08b}   | {b73:08b}   | {(b72-b73):+4d} | #{first_frame}")


if __name__ == "__main__":
    main()
