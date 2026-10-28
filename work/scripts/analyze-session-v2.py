#!/usr/bin/env python3 -I
"""Analyze DJI DUML capture from session-v2-output.txt"""
import re, sys
from collections import Counter

with open("/home/jakub/Downloads/dji-virtual-flight/work/captures/session-v2-output.txt") as f:
    lines = f.readlines()

# Parse packets
packets = []
i = 0
while i < len(lines):
    m = re.match(r'\[(VID|CTRL)#(\d+)\]', lines[i])
    if not m:
        i += 1
        continue
    kind = m.group(1)
    num = int(m.group(2))

    # Get full length
    plen = int(re.search(r'len=(\d+)', lines[i]).group(1))

    # Get datalink_id
    dlid_match = re.search(r'dlid=(\S+)', lines[i])
    dlid = dlid_match.group(1) if dlid_match else "?"

    # Get hex dump - read lines until we hit an empty line or a [ bracket
    i += 1
    hex_pairs = []
    while i < len(lines):
        hl = lines[i].strip()
        if not hl or hl.startswith("["):
            break
        # Extract space-separated 2-char hex byte pairs only
        parts = re.findall(r'(?<![:\w])([0-9a-f]{2})(?!\w)', hl)
        if len(parts) >= 4:
            hex_pairs.extend(parts)
        i += 1

    hex_data = "".join(hex_pairs)

    if hex_data:
        raw = bytes.fromhex(hex_data[:64])  # first 32 bytes as bytes
        packets.append({
            "kind": kind,
            "num": num,
            "len": plen,
            "dlid": dlid,
            "hex_first16": raw[:16].hex(" "),
            "hex_all": hex_data[:64]
        })
    continue

    i += 1

print(f"Total packets: {len(packets)}")
video = [p for p in packets if p["kind"] == "VID"]
ctrl = [p for p in packets if p["kind"] == "CTRL"]
print(f"Video frames: {len(video)}, Control packets: {len(ctrl)}")

# Check duplication pattern
print("\n=== Duplication Analysis ===")
dup_count = 0
for k in ["VID", "CTRL"]:
    pkts = [p for p in packets if p["kind"] == k]
    for j in range(1, len(pkts)):
        if pkts[j]["hex_first16"] == pkts[j-1]["hex_first16"] and pkts[j]["len"] == pkts[j-1]["len"]:
            dup_count += 1
print(f"Duplicate pairs: {dup_count}/{len(packets)-1} consecutive packets are identical")

# Video frame analysis
print("\n=== Video Frame Headers ===")
sizes = []
for p in video:
    sizes.append(p["len"])
    raw = bytes.fromhex(p["hex_all"][:64])

    # Parse header fields
    magic = raw[0]  # always 0x55
    sub = raw[1:4]   # e.g. cc 4a 57 or (for ctrl) different
    ts_low = raw[4]
    ts_mid = raw[5]
    ts_high = raw[6:8]

    # Second header at offset 8
    if len(raw) >= 16:
        magic2 = raw[8]  # always 0x55
        sub2 = raw[9:13]

    print(f"  #{p['num']:2d} {p['len']:6d}B  [{raw[0]:02x} {raw[1]:02x} {raw[2]:02x} {raw[3]:02x}] "
          f"ts=0x{ts_low:02x}{ts_mid:02x}0000 [{raw[8]:02x} {raw[9]:02x} {raw[10]:02x} {raw[11]:02x}] "
          f"[{raw[12]:02x} {raw[13]:02x} {raw[14]:02x} {raw[15]:02x}]")

print(f"\nVideo size range: {min(sizes)}-{max(sizes)} bytes, avg={sum(sizes)//len(sizes)}")

# Control packet analysis
print("\n=== Control Packet Headers ===")
ctrl_types = Counter()
for p in ctrl:
    raw = bytes.fromhex(p["hex_all"][:64])
    key = f"{raw[1]:02x} {raw[2]:02x}"
    ctrl_types[key] += 1

    print(f"  #{p['num']:2d} {p['len']:3d}B  [{raw[0]:02x} {raw[1]:02x} {raw[2]:02x} {raw[3]:02x}] "
          f"[{raw[4]:02x} {raw[5]:02x} {raw[6]:02x} {raw[7]:02x}] [{raw[8]:02x}] "
          f"[{raw[14:16].hex(' ')}] [CRC?]")

print(f"\nControl packet types: {dict(ctrl_types)}")

# Protocol header hypothesis
print("\n=== DUML Header Hypothesis ===")
print("All packets start with 0x55 sync byte")
if len(video) >= 2:
    raw1 = bytes.fromhex(video[0]["hex_all"][:64])
    print(f"\nVideo magic: {' '.join(f'{b:02x}' for b in raw1[:4])}")
    print(f"  Byte 0: 0x55 = DUML sync")
    print(f"  Byte 1: 0xCC = ? (packet type flag)")
    print(f"  Bytes 2-3: 0x4A57 = ? (stream/channel ID?)")
    print(f"  Bytes 4-7: Variable (timestamp/frame counter?)")
    print(f"\nSecond header at byte 8:")
    print(f"  Byte 8: 0x55 = inner DUML sync")
    print(f"  Byte 9: 0x18 = ? (video subtype)")
    print(f"  Byte 10: 0x08 = ? (payload type?)")
    print(f"  Bytes 11-12: Match bytes 4-5 of outer header (cross-reference)")
