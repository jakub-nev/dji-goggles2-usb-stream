#!/usr/bin/env python3
"""Analyze full-payload DJI capture (DJIFULL binary format)."""
import struct, sys, os
from collections import defaultdict

def parse_frames(path):
    frames = {}
    frame_order = []
    with open(path, 'rb') as f:
        magic = f.read(8)
        assert magic == b'DJIFULL\x01', f"Bad magic: {magic}"
        print(f"[V5] Magic OK")
        while True:
            hdr = f.read(8)
            if len(hdr) < 8:
                break
            fn, flen = struct.unpack('<II', hdr)
            payload = f.read(flen)
            if len(payload) < flen:
                break
            frames[fn] = payload
            frame_order.append(fn)
    print(f"[V5] Parsed {len(frames)} frames")
    return frames, frame_order

def find_h264_nals(payload):
    results = []
    for start_code in (b'\x00\x00\x01', b'\x00\x00\x00\x01'):
        length = len(start_code)
        i = 0
        while i < len(payload) - length:
            idx = payload.find(start_code, i)
            if idx == -1:
                break
            nal_byte = payload[idx + length]
            nal_type = nal_byte & 0x1f
            results.append((idx, nal_type, length))
            i = idx + 1
    return sorted(results, key=lambda x: x[0])

def analyze_b73_distribution(frames):
    dist = defaultdict(list)  # b73 -> [(fn, len), ...]
    for fn, payload in frames.items():
        if len(payload) > 73:
            b73 = payload[73]
            dist[b73].append((fn, len(payload)))

    print("\n=== Byte 73 (Frame Type) Distribution ===")
    for b73 in sorted(dist.keys()):
        fn_list = dist[b73]
        avg_len = sum(l for _, l in fn_list) / len(fn_list)
        sizes = [l for _, l in fn_list]
        print(f"  b73=0x{b73:02x}: {len(fn_list):6d} frames, avg={avg_len:.0f}, min={min(sizes)}, max={max(sizes)}")
    return dist

def search_h264_in_frames(dist):
    print("\n=== H.264 NAL Unit Search by b73 ===")
    results = {}
    for b73 in sorted(dist.keys()):
        fn_list = dist[b73]
        # Sample up to 10 largest frames
        samples = sorted(fn_list, key=lambda x: x[1], reverse=True)[:10]

        nal_counts = []
        for fn, _ in samples:
            payload = frames[fn]
            nals = find_h264_nals(payload)
            nal_counts.append(len(nals))

        results[b73] = {'counts': nal_counts, 'max': max(nal_counts) if nal_counts else 0}
        status = "HAS H.264" if max(nal_counts) > 0 else "NO H.264"
        print(f"  b73=0x{b73:02x}: {status} avg_NALs={sum(nal_counts)/max(len(nal_counts),1):.1f} max={max(nal_counts)}")

        if max(nal_counts) > 0:
            for fn, _ in samples[:3]:
                payload = frames[fn]
                nals = find_h264_nals(payload)
                names = {0:'UNUSED',1:'Slice',2:'SPS',3:'PPS',4:'SEI',5:'IDR'}
                print(f"    Frame {fn}: {[f'off={o} t={t}({names.get(t,'?')})' for o,t,_ in nals[:6]]}")
    return results

def xor_analysis(dist):
    print("\n=== XOR Analysis (Same b73 + Same Length) ===")
    # Group by (b73, length)
    groups = defaultdict(list)
    for b73 in dist:
        for fn, length in dist[b73]:
            groups[(b73, length)].append(fn)

    matches_total = 0
    diffs_total = 0
    for key in sorted(groups.keys()):
        fns = groups[key]
        if len(fns) < 2:
            continue
        p1, p2 = frames[fns[0]], frames[fns[1]]
        min_len = min(len(p1), len(p2))
        diffs = sum(1 for i in range(min_len) if p1[i] != p2[i])
        matches_total += (min_len - diffs)
        diffs_total += diffs

    total = matches_total + diffs_total
    print(f"  Groups: {len(groups)}")
    print(f"  Overall match rate: {100*matches_total/max(total,1):.2f}%")

    # Show top groups by count
    sorted_groups = [(k, len(v)) for k,v in groups.items() if len(v) >= 2]
    sorted_groups.sort(key=lambda x: x[1], reverse=True)

    print(f"  Top 15 same-length groups:")
    for (b73, length), count in sorted_groups[:15]:
        fns = groups[(b73, length)]
        p1, p2 = frames[fns[0]], frames[fns[1]]
        min_len = min(len(p1), len(p2))
        diffs = sum(1 for i in range(min_len) if p1[i] != p2[i])
        match_pct = 100 * (min_len - diffs) / min_len
        print(f"    b73=0x{b73:02x} len={length:6d} count={count:3d} match={match_pct:.1f}%")

def byte_variance_profile(frames_list, b73_filter=None):
    """Check per-byte variance for filtered frames."""
    if b73_filter is not None:
        filtered = [(fn, p) for fn, p in frames_list.items() if len(p) > 73 and p[73] == b73_filter]
    else:
        filtered = list(frames_list.items())

    if not filtered:
        print("  (none)")
        return

    # Sort by length descending, take top 50
    filtered.sort(key=lambda x: len(x[1]), reverse=True)
    sample = filtered[:50]
    max_len = min(max(len(p) for _, p in sample), 1024)

    constant = []
    restricted = []
    variable = []

    for pos in range(max_len):
        vals = set(payload[pos] for _, payload in sample if pos < len(payload))
        n = len(vals)
        if n <= 2:
            constant.append((pos, n, sorted(vals)))
        elif n <= 16:
            restricted.append((pos, n, sorted(vals)[:20]))
        else:
            variable.append(pos)

    print(f"\n  Byte variance for b73={hex(b73_filter) if b73_filter else 'all'} ({len(sample)} frames, max_len={max_len})")
    print(f"    CONSTANT (≤2 values): {len(constant)} positions")
    print(f"    RESTRICTED (3-16 values): {len(restricted)} positions")
    print(f"    VARIABLE (>16 values): {len(variable)} positions")

    if constant[:5]:
        print(f"    Constant examples: pos={constant[0][0]} val=0x{constant[0][2][0]:02x}, pos={constant[1][0]} val=0x{constant[1][2][0]:02x}")
    if restricted[:5]:
        print(f"    Restricted examples:")
        for pos, n, vals in restricted[:5]:
            print(f"      pos={pos}: {n} unique -> {[hex(v) for v in vals]}")

# Main
path = sys.argv[1] if len(sys.argv) > 1 else '/home/jakub/Downloads/dji-virtual-flight/work/captures/dji-v5-full.bin'
frames = {}
frame_order = []

if not os.path.exists(path):
    print(f"Not found: {path}")
    sys.exit(1)

print(f"Loading {path}...")

# Parse in streaming mode to save memory
frames_raw = {}  # fn -> payload
count = 0
with open(path, 'rb') as f:
    magic = f.read(8)
    while True:
        hdr = f.read(8)
        if len(hdr) < 8:
            break
        fn, flen = struct.unpack('<II', hdr)
        payload = f.read(flen)
        if len(payload) < flen:
            break
        frames_raw[fn] = payload
        count += 1

print(f"Parsed {count} frames")

# Rebuild frames dict for random access
frames = frames_raw

dist = analyze_b73_distribution(frames)
search_h264_in_frames(dist)
xor_analysis(dist)

# Variance profiles per major b73 type
for b73 in [0x00, 0x02, 0x05, 0x06, 0x07]:
    if b73 in dist:
        byte_variance_profile(frames, b73)
