#!/usr/bin/env python3
"""Focused analysis of bytes 55-56 (remaining unknown header bytes)"""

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

def analyze_remaining_header_bytes(frames):
    """Analyze the last unknown bytes in header: 55 and 56"""

    # Group by b73 type
    b73_groups = defaultdict(list)
    for fn, payload in frames.items():
        if len(payload) > 73:
            b73 = payload[73]
            b73_groups[b73].append((fn, payload))

    print("\n=== Remaining Header Bytes Analysis (Bytes 55-56) ===")

    # Analyze byte 55
    print("\n--- Byte 55 Analysis ---")
    byte55_values = defaultdict(list)
    for b73 in sorted(b73_groups.keys()):
        samples = b73_groups[b73][:10]  # Take up to 10 samples per type
        for fn, payload in samples:
            if 55 < len(payload):
                val = payload[55]
                byte55_values[b73].append(val)

    # Show unique values per b73 type
    total_unique = set()
    for b73 in sorted(byte55_values.keys()):
        vals = byte55_values[b73]
        unique_vals = set(vals)
        total_unique.update(unique_vals)
        print(f"b73=0x{b73:02x}: {len(unique_vals)} unique values - {sorted(unique_vals)}")

    print(f"\nTotal unique values across all b73 types: {len(total_unique)}")

    # Analyze byte 56
    print("\n--- Byte 56 Analysis ---")
    byte56_values = defaultdict(list)
    for b73 in sorted(b73_groups.keys()):
        samples = b73_groups[b73][:10]  # Take up to 10 samples per type
        for fn, payload in samples:
            if 56 < len(payload):
                val = payload[56]
                byte56_values[b73].append(val)

    # Show unique values per b73 type
    total_unique = set()
    for b73 in sorted(byte56_values.keys()):
        vals = byte56_values[b73]
        unique_vals = set(vals)
        total_unique.update(unique_vals)
        print(f"b73=0x{b73:02x}: {len(unique_vals)} unique values - {sorted(unique_vals)}")

    print(f"\nTotal unique values across all b73 types: {len(total_unique)}")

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

# Run analysis
analyze_remaining_header_bytes(frames)