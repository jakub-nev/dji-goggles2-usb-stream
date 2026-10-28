#!/usr/bin/env python3
"""Deep Phase 6 analysis of DJI capture data — exhaustive byte-level statistics,
pattern detection at multiple strides, entropy profiling, and frame-type classification."""

import math
import re
import sys
from pathlib import Path
from collections import defaultdict, Counter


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

        # Extract hex bytes from first non-empty data line after "N bytes" marker
        lines = block.split('\n')
        hex_bytes = bytearray()
        hex_done = False
        for i, line in enumerate(lines):
            if 'bytes' in line.lower():
                # Next non-empty line is hex dump
                for j in range(i + 1, len(lines)):
                    tokens = lines[j].strip().split()
                    if not tokens:
                        continue
                    # Try both spaced and unspaced formats
                    try:
                        for t in tokens:
                            if len(t) == 2:
                                hex_bytes.append(int(t, 16))
                    except ValueError:
                        break
                hex_done = True
                break

        if not hex_bytes:
            continue

        frames.append({
            'num': num,
            'len': length,
            'bytes': bytes(hex_bytes),
        })

    return frames


def shannon_entropy(data):
    if not data:
        return 0.0
    freq = Counter(data)
    total = len(data)
    return -sum((c / total) * math.log2(c / total) for c in freq.values())


def chi_squared(data):
    """Chi-squared test against uniform distribution."""
    if len(data) < 10:
        return float('inf')
    freq = Counter(data)
    expected = len(data) / 256
    if expected == 0:
        return float('inf')
    chi2 = sum((c - expected) ** 2 / expected for c in range(256) for c_val in [freq.get(c, 0)])
    return chi2


def xor_between(a, b):
    """XOR two byte sequences (shorter one determines length)."""
    length = min(len(a), len(b))
    return bytes(a[i] ^ b[i] for i in range(length))


def stride_pattern_analysis(frames, max_stride=64):
    """For each stride s and offset o < s, extract every s-th byte starting at o.
    If the cipher uses a position-independent key (like CTR mode with position counter),
    XOR of same-stride positions across frames should cancel out the plaintext."""
    print("\n" + "=" * 80)
    print("STRIDE PATTERN ANALYSIS — looking for repeating keystream structure")
    print("=" * 80)

    # Collect payloads (first 256 bytes, padded to same length)
    payload_len = min(256, min(f['bytes'][-1] if f['bytes'] else 0 for f in frames)) if frames else 0
    payload_len = max(payload_len, 64)  # at least 64

    print(f"\nAnalyzing {len(frames)} frames, payload length per frame: {payload_len}")
    print(f"Strides to test: 1-{max_stride}\n")

    best_results = []

    for stride in range(1, max_stride + 1):
        # For each offset within stride, collect the byte values at that position
        offset_stats = {}
        for offset in range(stride):
            values = []
            for f in frames:
                idx = offset
                while idx < payload_len:
                    if idx < len(f['bytes']):
                        values.append(f['bytes'][idx])
                    idx += stride
            if values:
                offset_stats[offset] = {
                    'values': values,
                    'entropy': shannon_entropy(values),
                    'unique': len(set(values)),
                    'chi2': chi_squared(values),
                }

        # Find the worst entropy across all offsets for this stride
        worst_entropy = max(s['entropy'] for s in offset_stats.values()) if offset_stats else 0
        avg_entropy = sum(s['entropy'] for s in offset_stats.values()) / len(offset_stats) if offset_stats else 0

        best_results.append((stride, worst_entropy, avg_entropy))

        # Print strides where any offset has < 7.5 bits (suspiciously non-random)
        low_entropy_offsets = [(o, s) for o, s in offset_stats.items() if s['entropy'] < 7.0]
        if low_entropy_offsets:
            print(f"  Stride {stride:3d}: worst_ent={worst_entropy:.2f} avg_ent={avg_entropy:.2f}")
            for offset, stats in sorted(low_entropy_offsets, key=lambda x: -x[1]['entropy']):
                print(f"    offset {offset:4d}: H={stats['entropy']:.2f} unique={stats['unique']}/256 chi2={stats['chi2']:.0f}")


def entropy_profile(frames, start=70, end=300):
    """Compute per-position entropy across all frames."""
    print("\n" + "=" * 80)
    print("ENTROPY PROFILE — per-byte Shannon entropy (offsets 70+)")
    print("=" * 80)

    max_len = min(end, min(f['len'] for f in frames)) if frames else 256

    for pos in range(start, min(max_len, end)):
        values = [f['bytes'][pos] for f in frames if pos < len(f['bytes'])]
        if not values:
            continue
        entropy = shannon_entropy(values)
        unique = len(set(values))
        freq = Counter(values)
        top3 = freq.most_common(3)
        top_str = ', '.join(f"0x{b:02x}({c})" for b, c in top3)
        marker = ""
        if entropy < 4.0:
            marker = " *** LOW ***"
        elif entropy < 6.0:
            marker = " * low *"
        print(f"  @{pos:4d}: H={entropy:.3f} unique={unique}/256 top=[{top_str}]{marker}")


def byte72_counter_analysis(frames):
    """Verify byte 72 is a +2 counter across all frames."""
    print("\n" + "=" * 80)
    print("BYTE 72 — COUNTER ANALYSIS")
    print("=" * 80)

    b72_values = [(f['num'], f['bytes'][72] if len(f['bytes']) > 72 else None)
                  for f in frames if len(f['bytes']) > 72]

    # Check progression
    diffs = []
    for i in range(1, len(b72_values)):
        prev_val = b72_values[i - 1][1]
        curr_val = b72_values[i][1]
        if prev_val is not None and curr_val is not None:
            expected = (prev_val + 2) % 256
            actual_diff = (curr_val - prev_val) % 256
            diffs.append(actual_diff)

    diff_counter = Counter(diffs[:200])  # sample first 200 transitions
    print(f"\n  Total frames with b72: {len(b72_values)}")
    print(f"  Unique b72 values: {len(set(v for _, v in b72_values if v is not None))}")
    print(f"  Transition distribution: {dict(sorted(diff_counter.items()))}")

    # Check if it's always +2
    all_plus_two = all(d == 2 for d in diffs)
    print(f"\n  All transitions are +2? {all_plus_two}")

    # Check frame size correlation with b73
    print("\n  Frame sizes by byte-73 group:")
    b73_groups = defaultdict(list)
    for f in frames:
        if len(f['bytes']) > 73:
            b73_groups[f['bytes'][73]].append(f)

    for b73_val in sorted(b73_groups.keys(), key=lambda x: -len(b73_groups[x]))[:15]:
        group = b73_groups[b73_val]
        sizes = [f['len'] for f in group]
        print(f"    b73=0x{b73_val:02x} ({len(group):3d} frames): "
              f"min_len={min(sizes)}, max_len={max(sizes)}, avg_len={sum(sizes)//len(sizes)}")


def byte73_classification(frames):
    """Analyze byte 73 as a frame type indicator."""
    print("\n" + "=" * 80)
    print("BYTE 73 — FRAME TYPE CLASSIFICATION")
    print("=" * 80)

    b73_groups = defaultdict(list)
    for f in frames:
        if len(f['bytes']) > 73:
            b73_groups[f['bytes'][73]].append(f)

    print(f"\n  Total unique byte-73 values: {len(b73_groups)}")
    print(f"  {'b73':>6s} | {'Count':>6s} | {'%':>5s} | {'AvgLen':>7s} | {'MinLen':>7s} | {'MaxLen':>7s} | {'Ent[80-256]':>11s}")
    print("  " + "-" * 90)

    for b73_val in sorted(b73_groups.keys(), key=lambda x: -len(b73_groups[x]))[:20]:
        group = b73_groups[b73_val]
        sizes = [f['len'] for f in group]
        avg_len = sum(sizes) // len(sizes)
        min_len = min(sizes)
        max_len = max(sizes)

        # Compute entropy of payload bytes 80-256 across the group
        all_payload_bytes = bytearray()
        for f in group:
            if len(f['bytes']) > 256:
                all_payload_bytes.extend(f['bytes'][80:256])
            elif len(f['bytes']) > 80:
                all_payload_bytes.extend(f['bytes'][80:])

        ent = shannon_entropy(bytes(all_payload_bytes))

        print(f"  0x{b73_val:02x} | {len(group):6d} | {100*len(group)/len(frames):5.1f} | {avg_len:>7d} | "
              f"{min_len:>7d} | {max_len:>7d} | {ent:>11.2f}")


def frame_pair_xor(frames, max_pairs=20):
    """XOR odd-even pairs and analyze the result."""
    print("\n" + "=" * 80)
    print("FRAME PAIR XOR ANALYSIS — looking for key reuse")
    print("=" * 80)

    video_frames = [f for f in frames if f['bytes']]
    xor_count = 0
    total_pairs = min(max_pairs, len(video_frames) // 2)

    print(f"\n  {'Pair#':>5s} | {'OddFrm':>6s} | {'EvenFrm':>7s} | {'b73(odd)':>8s} | "
          f"{'b73(even)':>9s} | {'XORdiffs':>8s} | {'%diff':>6s} | notes")
    print("  " + "-" * 95)

    for i in range(total_pairs):
        odd = video_frames[2 * i]
        even = video_frames[2 * i + 1]

        if len(odd['bytes']) < 74 or len(even['bytes']) < 74:
            continue

        b73_odd = odd['bytes'][73]
        b73_even = even['bytes'][73]

        # XOR payloads up to shorter length
        min_len = min(len(odd['bytes']), len(even['bytes']))
        xor_result = xor_between(odd['bytes'], even['bytes'])

        diffs = sum(1 for b in xor_result if b != 0)
        pct_diff = 100 * diffs / min_len

        # Check header bytes 0-72
        header_xor_diffs = sum(1 for j in range(min(73, len(odd['bytes']), len(even['bytes'])))
                               if odd['bytes'][j] != even['bytes'][j])

        note = ""
        if b73_odd == b73_even:
            note += "same_b73"
        else:
            note += "diff_b73"

        if diffs < min_len * 0.1:
            note += " LOW_XOR"

        print(f"  {i:5d} | {odd['num']:6d} | {even['num']:7d} | 0x{b73_odd:02x}{' '*(7)} | "
              f"0x{b73_even:02x}{' '*(8)} | {diffs:>8d} | {pct_diff:>5.1f}% | {note}")

        # Print XOR of first 80 bytes for first few pairs
        if i < 5:
            xor_hex = ' '.join(f'{b:02x}' for b in xor_result[:80])
            print(f"         Pair {i}: XOR[0:80] = {xor_hex}")


def cross_frame_xor(frames, max_pairs=100):
    """Try XOR across ALL pairs within same byte-73 groups.
    If DJI reuses keystream for same frame type, this reveals it."""
    print("\n" + "=" * 80)
    print("CROSS-FRAME XOR WITHIN BYTE-73 GROUPS — key reuse detection")
    print("=" * 80)

    b73_groups = defaultdict(list)
    for f in frames:
        if len(f['bytes']) > 256:
            b73_groups[f['bytes'][73]].append(f)

    # For each group with >= 2 frames, XOR adjacent pairs and measure match rate
    print(f"\n  {'b73':>6s} | {'Frames':>6s} | {'Pairs':>5s} | {'AvgXORdiff%':>12s} | "
          f"{'MinXOR%':>9s} | {'Match%':>7s}")
    print("  " + "-" * 60)

    for b73_val in sorted(b73_groups.keys(), key=lambda x: -len(b73_groups[x]))[:10]:
        group = b73_groups[b73_val]
        if len(group) < 2:
            continue

        # Sort by frame number
        group.sort(key=lambda f: f['num'])

        xor_pcts = []
        match_count = 0
        total_checked = 0

        for i in range(len(group) - 1):
            a, b = group[i], group[i + 1]
            min_len = min(len(a['bytes']), len(b['bytes']))
            if min_len < 256:
                continue

            total_checked += 1
            diffs = sum(a['bytes'][j] ^ b['bytes'][j] for j in range(256))
            # Count byte positions where XOR result is zero (identical after transform)
            xor_zero = sum(1 for j in range(256) if a['bytes'][j] ^ b['bytes'][j] == 0)
            match_pct = 100 * xor_zero / 256

            # XOR diff percentage (how many bytes differ)
            byte_diffs = sum(1 for j in range(256) if a['bytes'][j] != b['bytes'][j])
            diff_pct = 100 * byte_diffs / 256
            xor_pcts.append(diff_pct)

            if match_pct > 90:
                match_count += 1

        avg_xor = sum(xor_pcts) / len(xor_pcts) if xor_pcts else 0
        min_xor = min(xor_pcts) if xor_pcts else 0

        print(f"  0x{b73_val:02x} | {len(group):6d} | {total_checked:>5d} | "
              f"{avg_xor:>12.1f} | {min_xor:>8.1f}% | {100*match_count/max(total_checked,1):>6.1f}%")


def position_autocorrelation(frames, max_offset=50):
    """Check if bytes at position P correlate with bytes at position P+autoffset.
    This would reveal a sliding window cipher or LFSR."""
    print("\n" + "=" * 80)
    print("POSITION AUTO-CORRELATION — looking for internal cipher structure")
    print("=" * 80)

    # Pick the most common byte value at each position, compute correlation
    pos_0_common = None
    for pos in [73, 80, 100, 200]:
        values = [f['bytes'][pos] for f in frames if len(f['bytes']) > pos]
        if not values:
            continue

        freq = Counter(values)
        most_common = freq.most_common(1)[0][0]

        # Count how often pos X matches pos X+offset
        matches = []
        for offset in range(1, min(max_offset + 1, len(f['bytes']) if 'f' in dir() else 50)):
            match_count = 0
            total = 0
            for f in frames:
                if pos < len(f['bytes']) and (pos + offset) < len(f['bytes']):
                    match_count += (1 if f['bytes'][pos] == f['bytes'][pos + offset] else 0)
                    total += 1
            if total > 0:
                matches.append((offset, 100 * match_count / total))

        # Find peaks above baseline
        baseline = sum(m[1] for m in matches) / len(matches) if matches else 0
        peaks = [(o, p) for o, p in matches if p > baseline * 3]  # 3x baseline

        print(f"\n  Position {pos} (most common byte: {freq.most_common(1)[0][0]:02x}):")
        print(f"    Baseline match rate: {baseline:.3f}%")
        if peaks:
            print(f"    Peaks (>3x baseline):")
            for offset, pct in sorted(peaks, key=lambda x: -x[1])[:10]:
                print(f"      offset +{offset}: {pct:.2f}% match ({100/baseline:.0f}x baseline)")
        else:
            print(f"    No significant peaks (flat distribution — consistent with random/encrypted data)")


def main():
    path = sys.argv[1] if len(sys.argv) > 1 else 'captures/session-v3-full-output.txt'
    frames = parse_frames(path)
    print(f"Parsed {len(frames)} video frames\n")

    # Run all analyses
    byte72_counter_analysis(frames)
    byte73_classification(frames)
    entropy_profile(frames, start=70, end=300)
    stride_pattern_analysis(frames, max_stride=64)
    frame_pair_xor(frames, max_pairs=50)
    cross_frame_xor(frames, max_pairs=100)
    position_autocorrelation(frames, max_offset=30)

    print("\n" + "=" * 80)
    print("ANALYSIS COMPLETE")
    print("=" * 80)


if __name__ == "__main__":
    main()
