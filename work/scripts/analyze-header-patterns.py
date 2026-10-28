#!/usr/bin/env python3
"""Analyze header patterns in DJI capture to map unknown bytes."""

import struct, sys, os
from collections import defaultdict, Counter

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

def analyze_header_bytes(frames, start_pos=0, end_pos=73):
    """Analyze byte patterns in header area."""

    # Group by b73 type
    b73_groups = defaultdict(list)
    for fn, payload in frames.items():
        if len(payload) > 73:
            b73 = payload[73]
            b73_groups[b73].append((fn, payload))

    print(f"\n=== Header Byte Analysis (bytes {start_pos}-{end_pos-1}) ===")

    # Analyze each byte position in header
    for pos in range(start_pos, min(end_pos, 1024)):
        print(f"\n--- Byte {pos} ---")

        # Get values for this position from all frames
        values = []
        b73_counts = defaultdict(list)  # b73 -> list of values

        for b73 in sorted(b73_groups.keys()):
            samples = b73_groups[b73][:5]  # Take up to 5 samples per type
            for fn, payload in samples:
                if pos < len(payload):
                    val = payload[pos]
                    values.append(val)
                    b73_counts[b73].append(val)

        print(f"Total unique values: {len(set(values))}")
        if len(set(values)) <= 10:
            print(f"Value distribution: {sorted(Counter(values).items())}")

        # Show how each b73 type varies this byte
        if len(b73_counts) > 1:
            print("Per-b73 variations:")
            for b73 in sorted(b73_counts.keys()):
                vals = b73_counts[b73]
                unique_vals = set(vals)
                print(f"  b73=0x{b73:02x}: {len(unique_vals)} unique values")
                if len(unique_vals) <= 5:
                    print(f"    Values: {sorted(unique_vals)}")

def analyze_inner_header(frames):
    """Analyze the inner header area (bytes 45-72)."""

    # Group by b73 type
    b73_groups = defaultdict(list)
    for fn, payload in frames.items():
        if len(payload) > 73:
            b73 = payload[73]
            b73_groups[b73].append((fn, payload))

    print("\n=== Inner Header Analysis (bytes 45-72) ===")

    # Analyze bytes 45-72
    for pos in range(45, 73):
        print(f"\n--- Byte {pos} ---")

        values = []
        b73_counts = defaultdict(list)

        for b73 in sorted(b73_groups.keys()):
            samples = b73_groups[b73][:10]  # Take up to 10 samples per type
            for fn, payload in samples:
                if pos < len(payload):
                    val = payload[pos]
                    values.append(val)
                    b73_counts[b73].append(val)

        print(f"Total unique values: {len(set(values))}")
        if len(set(values)) <= 20:
            print(f"Value distribution: {sorted(Counter(values).items())}")

        # Check for constant patterns
        const_vals = []
        for b73 in sorted(b73_counts.keys()):
            vals = b73_counts[b73]
            unique_vals = set(vals)
            if len(unique_vals) == 1:
                const_vals.append((b73, list(unique_vals)[0]))

        if const_vals:
            print(f"Constant across b73 types: {const_vals}")

def find_repeating_patterns(frames):
    """Look for repeating patterns in payload."""

    print("\n=== Payload Pattern Analysis ===")

    # Check bytes around H.264 start code at offset 67
    h264_start_positions = []
    for fn, payload in frames.items():
        if len(payload) > 80:
            # Look for 00 00 01 pattern (H.264 start code)
            for i in range(len(payload) - 3):
                if payload[i:i+3] == b'\x00\x00\x01':
                    h264_start_positions.append((i, fn))
                    break

    print(f"Found H.264 start codes at positions: {sorted(set([pos for pos, _ in h264_start_positions]))}")

# Main
path = sys.argv[1] if len(sys.argv) > 1 else '/home/jakub/Downloads/dji-virtual-flight/work/captures/dji-v6-full.bin'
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

# Run analyses
analyze_header_bytes(frames, 0, 73)
analyze_inner_header(frames)
find_repeating_patterns(frames)
