#!/usr/bin/env python3
import re, sys
from collections import Counter, defaultdict

lines = open(sys.argv[1]).readlines() if len(sys.argv) > 1 else open('/tmp/compact-frames.txt').readlines()

frames = []
for line in lines:
    line = line.strip()
    if not line.startswith('FRAME'): continue
    
    d = {}
    # Parse: FRAME len=NNN magic=XXXXXXXX b73_le=0xXXXX b73_be=0xXXXX dl=0xXX fc=0xXX inner=NN szf=NNN |xxxxxx...|
    m = re.search(r'len=(\d+)', line)
    d['len'] = int(m.group(1)) if m else 0
    
    m = re.search(r'magic=([0-9a-f]+)', line)
    d['magic_bytes'] = m.group(1) if m else ''
    
    m = re.search(r'b73_le=0x([0-9a-f]+)', line)
    d['b73_le'] = int(m.group(1), 16) if m else 0
    
    m = re.search(r'b73_be=0x([0-9a-f]+)', line)
    d['b73_be'] = int(m.group(1), 16) if m else 0
    
    m = re.search(r'dl=0x([0-9a-f]+)', line)
    d['dl'] = int(m.group(1), 16) if m else 0
    
    m = re.search(r'fc=0x([0-9a-f]+)', line)
    d['fc'] = int(m.group(1), 16) if m else 0
    
    m = re.search(r'inner=(\d+)', line)
    d['inner'] = int(m.group(1)) if m else 0
    
    m = re.search(r'szf=(\d+)', line)
    d['szf'] = int(m.group(1)) if m else 0
    
    m = re.search(r'\|(.+)\|', line)
    d['first10'] = m.group(1) if m else ''
    
    frames.append(d)

print(f"Total frames: {len(frames)}")

# Magic byte analysis (bytes 0-3 as hex string)
magic_counter = Counter(d['magic_bytes'][:8] for d in frames)
print("\n=== MAGIC BYTES (offset 0-3) ===")
for magic, count in magic_counter.most_common(15):
    print(f"  {magic}: {count:>4} frames ({100*count/len(frames):.0f}%)")

# Size distribution
sizes = Counter(d['len'] for d in frames)
print("\n=== SIZE DISTRIBUTION ===")
for size, count in sizes.most_common(25):
    bar = '#' * min(count * 3, 60)
    print(f"  {size:>8}: {count:>3} ({100*count/len(frames):.1f}%) {bar}")

# b73 type distribution (both interpretations)
print("\n=== B73 TYPE DISTRIBUTION (LE interpretation) ===")
le_types = Counter(d['b73_le'] for d in frames)
for t, c in le_types.most_common(20):
    print(f"  0x{t:04x}: {c:>3} ({100*c/len(frames):.1f}%)")

print("\n=== B73 TYPE DISTRIBUTION (BE interpretation) ===")
be_types = Counter(d['b73_be'] for d in frames)
for t, c in be_types.most_common(20):
    print(f"  0x{t:04x}: {c:>3} ({100*c/len(frames):.1f}%)")

# Datalink ID
print("\n=== DATALINK ID ===")
dl = Counter(d['dl'] for d in frames)
for val, count in dl.most_common(10):
    print(f"  0x{val:04x}: {count:>3} ({100*count/len(frames):.1f}%)")

# Frame counter increment pattern
fcs = [d['fc'] for d in frames]
print("\n=== FRAME COUNTER ===")
print(f"  Values seen: {len(set(fcs))} unique")
print(f"  Range: 0x{min(fcs):02x} - 0x{max(fcs):02x}")
diffs = []
for i in range(min(30, len(fcs)-1)):
    diffs.append(fcs[i+1] - fcs[i])
print(f"  First 20 increments: {diffs[:20]}")
# Check if always +2
plus2_count = sum(1 for d in diffs if d == 2)
wrap_around = sum(1 for d in diffs if d < -100)  # ff -> 02 wraps
print(f"  +2 increments: {plus2_count}/{len(diffs)}, wrap-arounds: {wrap_around}")

# Size by b73 type (LE)
print("\n=== SIZE BY B73 TYPE (top types, LE) ===")
type_sizes = defaultdict(list)
for d in frames:
    type_sizes[d['b73_le']].append(d['len'])
for t, sizes_list in sorted(type_sizes.items(), key=lambda x: -len(x[1]))[:15]:
    avg = sum(sizes_list) / len(sizes_list)
    print(f"  0x{t:04x}: {len(sizes_list):>3} frames, avg={avg:.0f}, range={min(sizes_list)}-{max(sizes_list)}")

# Inner header size distribution
print("\n=== INNER HEADER SIZE ===")
inner = Counter(d['inner'] for d in frames)
for val, count in inner.most_common(5):
    print(f"  {val}: {count:>3} ({100*count/len(frames):.1f}%)")

# Size field distribution (bytes 4-7 as U32 LE)
print("\n=== SIZE FIELD (bytes 4-7, U32 LE) ===")
szf = Counter(d['szf'] for d in frames)
for val, count in szf.most_common(10):
    print(f"  {val}: {count:>3}")

# Check correlation: does size field == actual length?
match_count = sum(1 for d in frames if d['szf'] == d['len'])
print(f"\n=== SIZE FIELD ACCURACY ===")
print(f"  szf == len: {match_count}/{len(frames)} ({100*match_count/len(frames):.1f}%)")

# First byte pattern analysis
first_bytes = Counter(d['magic_bytes'][0] for d in frames)
print(f"\n=== FIRST BYTE (hex->dec) ===")
for mb, count in first_bytes.most_common(5):
    print(f"  0x{mb}: {count:>3}")

