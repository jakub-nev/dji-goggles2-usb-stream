#!/usr/bin/env python3
"""Parse SendData capture output and summarize frame types/sizes."""
import re
import sys
from collections import Counter, defaultdict

def parse(filename):
    with open(filename) as f:
        content = f.read()

    frames = []
    current_frame = None

    for line in content.split('\n'):
        if line.startswith('[#]'):
            m = re.search(r'SendData #(\d+)', line)
            if m and current_frame:
                frames.append(current_frame)
            current_frame = {'id': int(m.group(1)) if m else len(frames)}
        elif 'len=' in line and 'data=' in line:
            m = re.search(r'data=0x([0-9a-f]+)\s+len=(\d+)', line)
            if m and current_frame:
                current_frame['data'] = int(m.group(1), 16)
                current_frame['length'] = int(m.group(2))
        elif line.startswith('  payload:'):
            if current_frame:
                hex_bytes = line.split(':', 1)[1].strip().split()
                current_frame['hex'] = [int(b, 16) for b in hex_bytes[:200]]
        elif '>>> FRAME PACKET' in line:
            if current_frame:
                current_frame['is_frame'] = True
        elif 'datalink@' in line:
            m = re.search(r'datalink@\d+,\d+\s*=\s*0x([0-9a-f]+)', line)
            if m and current_frame:
                current_frame['datalink'] = int(m.group(1), 16)
        elif 'b73@' in line:
            m = re.search(r'b73@\d+,\d+\s*=\s*0x([0-9a-f]+)', line)
            if m and current_frame:
                current_frame['b73'] = int(m.group(1), 16)
        elif 'frame_counter@' in line:
            m = re.search(r'frame_counter@\d+\s*=\s*0x([0-9a-f]+)', line)
            if m and current_frame:
                current_frame['fc'] = int(m.group(1), 16)
        elif 'inner_size@' in line or 'inner_header_size@' in line:
            m = re.search(r'(?:inner[_ ]?size)\@\d+,\d+\s*=\s*0x([0-9a-f]+)', line)
            if m and current_frame:
                current_frame['inner_size'] = int(m.group(1), 16)
        elif '>>> VIDEO MAGIC' in line:
            if current_frame:
                current_frame['has_video_magic'] = True
        elif 'RAW H.264' in line or 'H.264 NAL' in line:
            if current_frame:
                current_frame['h264'] = True

    if current_frame:
        frames.append(current_frame)

    print(f"Total frames parsed: {len(frames)}")
    frames_with_data = [f for f in frames if 'length' in f]
    frame_packets = [f for f in frames if f.get('is_frame')]
    h264_frames = [f for f in frames if f.get('h264')]

    print(f"  with length: {len(frames_with_data)}")
    print(f"  frame packets (0x55+): {len(frame_packets)}")
    print(f"  H.264 detected: {len(h264_frames)}")

    if frames_with_data:
        sizes = Counter(f['length'] for f in frames_with_data)
        print("\n=== SIZE DISTRIBUTION ===")
        for size, count in sizes.most_common(20):
            print(f"  {size:>8} bytes: {count:>4} frames")

    if frame_packets:
        b73_types = Counter(f.get('b73', 0) for f in frame_packets)
        print("\n=== FRAME TYPE (b73) DISTRIBUTION ===")
        for b73, count in b73_types.most_common(20):
            print(f"  0x{b73:04x}: {count:>4} frames")

        datalink = Counter(f.get('datalink', 0) for f in frame_packets)
        print("\n=== DATALINK ID DISTRIBUTION ===")
        for dl, count in datalink.most_common(10):
            print(f"  0x{dl:04x}: {count:>4} frames")

        fcs = [f.get('fc', 0) for f in frame_packets if 'fc' in f]
        if fcs:
            print(f"\n=== FRAME COUNTER ===")
            print(f"  Range: 0x{min(fcs):02x} - 0x{max(fcs):02x}")
            diffs = [fcs[i+1] - fcs[i] for i in range(min(20, len(fcs)-1))]
            print(f"  Sample increments: {[hex(d) for d in diffs[:15]]}")

        print("\n=== SIZE BY FRAME TYPE ===")
        type_sizes = defaultdict(list)
        for f in frame_packets:
            b73 = f.get('b73', 0)
            type_sizes[b73].append(f['length'])
        for b73, sizes_list in sorted(type_sizes.items(), key=lambda x: -len(x[1]))[:10]:
            avg = sum(sizes_list) / len(sizes_list)
            print(f"  0x{b73:04x}: {len(sizes_list)} frames, avg={avg:.0f}, range={min(sizes_list)}-{max(sizes_list)}")

        video_frames = [f for f in frame_packets if f.get('has_video_magic')]
        print(f"\n=== VIDEO MAGIC (0x55CC4A57) ===")
        if frame_packets:
            print(f"  Found in {len(video_frames)} / {len(frame_packets)} frames ({100*len(video_frames)/len(frame_packets):.0f}%)")

if __name__ == '__main__':
    parse(sys.argv[1] if len(sys.argv) > 1 else '/tmp/full-senda.txt')
