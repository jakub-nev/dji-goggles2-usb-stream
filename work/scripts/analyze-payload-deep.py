#!/usr/bin/env python3
"""Deep analysis of visible bytes (first ~256) from DJI video frame captures."""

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

        kind, num, length, dlid_bytes = m.group(1), int(m.group(2)), int(m.group(3)), m.group(4).encode('latin-1')

        # Get hex from first data line after "N bytes"
        lines = block.split('\n')
        hex_str = ''
        for i, line in enumerate(lines):
            if 'bytes' in line:
                # Next non-empty line is hex
                if i+1 < len(lines) and lines[i+1].strip() and not lines[i+1].strip().startswith('...'):
                    hex_str = lines[i+1].strip().replace(' ', '')
                break

        hex_bytes = bytes(int(hex_str[i:i+2], 16) for i in range(0, min(len(hex_str), 512), 2))

        if kind == 'VID':
            frames.append((num, dlid_bytes, hex_bytes, length))
        else:
            ctrl.append((num, dlid_bytes, hex_bytes, length))

    return frames, ctrl


def find_start_codes(payload, start=0, end=None):
    end = end or len(payload)
    results = []
    for i in range(start, end - 3):
        if payload[i:i+4] == b'\x00\x00\x00\x01':
            nt = payload[i+4] if i+4 < end else None
            results.append((i, nt))
    return results


def find_3byte_sc(payload, start=0, end=None):
    end = end or len(payload)
    results = []
    for i in range(start, end - 2):
        if payload[i:i+3] == b'\x00\x00\x01' and (i <= start or payload[i-1] != 0):
            nt = payload[i+3] if i+3 < end else None
            results.append((i, nt))
    return results


def nal_info(nt):
    if nt is None:
        return 'N/A'
    names = {0:'Undf',1:'P-Slc',2:'DPA',3:'DPB',4:'DPC',5:'SPS',6:'PPS',7:'AUD',8:'EOS',9:'EoS',10:'Fill'}
    return f"{names.get(nt, 'U?')} t={nt} r={(nt>>5)&3}"


def main():
    frames, ctrl = parse_frames(sys.argv[1])
    print(f"Parsed {len(frames)} video frames, {len(ctrl)} control packets\n")

    # ==================================================================
    # 1. BYTE-71 (NAL TYPE) DISTRIBUTION
    # ==================================================================
    print("=" * 80)
    print("BYTE AT OFFSET 71 (H.264 NAL TYPE)")
    print("=" * 80)
    b71 = {}
    for num, dlid, p, total_len in frames:
        if len(p) > 71:
            v = p[71]
            b71.setdefault(v, []).append((num, total_len))

    for val, entries in sorted(b71.items(), key=lambda x: -len(x[1])):
        sizes = set(t for _, t in entries)
        print(f"\n  0x{val:02x} ({val:3d}) — {nal_info(val)}")
        print(f"    Count: {len(entries)} frames")
        print(f"    Total frame sizes: {sorted(sizes)}")
        print(f"    Examples: #{', #'.join(str(n) for n, _ in entries[:8])}")

    # ==================================================================
    # 2. H.264 NAL TYPE VALIDITY CHECK
    # ==================================================================
    print("\n" + "=" * 80)
    print("NAL HEADER VALIDITY CHECK")
    print("=" * 80)
    print(f"\n{'Frame':>5} | TotalLen | byte71 | nal_F | ref_idc | nal_type | byte72 | slice_type | verdict")
    print("-" * 110)

    for num, dlid, p, total_len in frames[:30]:
        if len(p) < 73:
            continue
        b71_val = p[71]
        b72_val = p[72]

        nal_F = (b71_val >> 7) & 1
        ref_idc = (b71_val >> 5) & 3
        nal_type = b71_val & 0x1F

        # byte72 as first byte of slice_data for P-slice: {first_mb_in_frame(1), slice_type(7)}
        slc_first_mb = (b72_val >> 7) & 1
        slc_type = b72_val & 0x7F

        verdicts = []
        if nal_F == 1:
            verdicts.append("F=BAD")
        if ref_idc > 3:
            verdicts.append("REF>3")

        # For nal_type=1 (P-slice), valid slice_type in data should be 0-7
        # (bits 6-0 of first byte = slice_type for P-slice)
        if nal_type == 1 and slc_type > 7:
            verdicts.append(f"SLC_TYPE={slc_type}(bad)")

        if nal_type not in (0,1,2,3,4,5,6,7,8,9,10):
            verdicts.append(f"NAL_TYPE_UNUSUAL")

        v = "; ".join(verdicts) if verdicts else "OK"
        print(f"  {num:4d} | {total_len:>8d} | 0x{b71_val:02x}({nal_type}) |   {nal_F} |    {ref_idc}  |     {nal_type}    | "
              f"0x{b72_val:02x} | slc={slc_type:>2d} mb={slc_first_mb} | {v}")

    # ==================================================================
    # 3. START CODE SCAN IN VISIBLE REGION (offsets 67-256)
    # ==================================================================
    print("\n" + "=" * 80)
    print("4-BYTE START CODE SCAN: offsets 67–end_of_visible_data")
    print("=" * 80)

    for num, dlid, p, total_len in frames[:12]:
        if len(p) < 72:
            continue
        starts = find_start_codes(p, 67)
        scs = [(o, nal_info(t)) for o, t in starts]
        print(f"\n  Frame #{num} (total={total_len}, visible={len(p)}): {len(starts)} start codes")
        for offset, info in scs:
            ctx = " ".join(f'{b:02x}' for b in p[offset:min(offset+5, len(p))])
            print(f"    @{offset:3d}: {' '.join(f'{b:02x}' for b in p[offset:min(offset+4,len(p))])} + nal={ctx.split()[-1]} ({info})")

    # ==================================================================
    # 4. STRUCTURAL PREFIX (bytes 34-66) ANALYSIS
    # ==================================================================
    print("\n" + "=" * 80)
    print("STRUCTURAL PREFIX REGION (offsets 34–66)")
    print("=" * 80)

    sc34 = sum(1 for _,_,p,_ in frames if len(p)>37 and p[34:38]==b'\x00\x00\x00\x01')
    sc58 = sum(1 for _,_,p,_ in frames if len(p)>61 and p[58:62]==b'\x00\x00\x00\x01')
    print(f"\n  Bytes 34-37 == 0x00000001: {sc34}/{len(frames)}")
    print(f"  Bytes 58-61 == 0x00000001: {sc58}/{len(frames)}")

    b38 = {}
    for _,_,p,_ in frames:
        if len(p) > 38:
            b38[p[38]] = b38.get(p[38], 0) + 1
    print(f"  Byte 38: {dict(sorted(b38.items(), key=lambda x:-x[1]))}")

    # Bytes 45-46 LE word
    b45_46 = {}
    for _,_,p,_ in frames:
        if len(p) > 46:
            w = p[45] | (p[46] << 8)
            b45_46[w] = b45_46.get(w, 0) + 1
    print(f"  Bytes 45-46 LE word:")
    for w, c in sorted(b45_46.items(), key=lambda x: -x[1])[:5]:
        print(f"    0x{w:04x}: {c}/{len(frames)} frames")

    # Show sample prefix bytes
    print(f"\n  Sample region [34:67] (first 10 frames):")
    for num, dlid, p, tl in frames[:10]:
        if len(p) > 66:
            print(f"    #{num}: {' '.join(f'{b:02x}' for b in p[34:67])}")

    # ==================================================================
    # 5. CODING COMPLEXITY (bytes 43-44) ACROSS FRAMES
    # ==================================================================
    print("\n" + "=" * 80)
    print("CODING COMPLEXITY BYTES (43-44)")
    print("=" * 80)
    print(f"\n  {'Frame':>5} | b43(10) | b44(10) | word16(LE) | delta")
    prev = None
    for num, dlid, p, tl in frames[:80]:
        if len(p) <= 44:
            continue
        w = p[43] | (p[44] << 8)
        d = (w - prev) if prev is not None else '—'
        print(f"    {num:4d} | {p[43]:7d} | {p[44]:7d} | {w:10d} | {d:>6}")
        prev = w

    # ==================================================================
    # 6. PAYLOAD BYTE ENTROPY (offsets 72-191)
    # ==================================================================
    print("\n" + "=" * 80)
    print("PAYLOAD BYTE DISTRIBUTION (offset 72+) — Shannon entropy")
    print("=" * 80)

    for num, dlid, p, tl in frames[:5]:
        if len(p) < 200:
            continue
        payload = p[72:200]

        freq = {}
        for b in payload:
            freq[b] = freq.get(b, 0) + 1

        unique = len(freq)
        total = len(payload)
        entropy = -sum((c/total) * math.log2(c/total) for c in freq.values())

        # Most common bytes
        top = sorted(freq.items(), key=lambda x: -x[1])[:8]
        top_str = ', '.join(f"0x{b:02x}({b})={c}" for b, c in top)

        print(f"\n  Frame #{num} (total={tl}):")
        print(f"    Entropy: {entropy:.2f} bits/byte ({unique}/{total})")
        print(f"    Top bytes: {top_str}")

    # ==================================================================
    # 7. FRAME PAIR SIMILARITY CHECK
    # ==================================================================
    print("\n" + "=" * 80)
    print("FRAME PAIR IDENTICAL-BYTES CHECK")
    print("=" * 80)

    diff_count = 0
    total_pairs = 0
    for i in range(0, len(frames) - 1, 2):
        _, _, p1, l1 = frames[i]
        _, _, p2, l2 = frames[i+1]
        total_pairs += 1
        if p1 != p2:
            diff_count += 1
            n1, n2 = frames[i][0], frames[i+1][0]
            for j in range(min(len(p1), len(p2))):
                if p1[j] != p2[j]:
                    print(f"    Frame #{n1} vs #{n2}: DIFF at offset {j}")
                    break

    print(f"\n  Pairs checked: {total_pairs}, Different visible bytes: {diff_count} ({100*diff_count/max(total_pairs,1):.1f}%)")

    # ==================================================================
    # 8. H.264 FIRST_MB_IN_FRAME ANALYSIS
    # ==================================================================
    print("\n" + "=" * 80)
    print("FIRST_MB_IN_FRAME ANALYSIS (bit 7 of byte 72)")
    print("=" * 80)

    print(f"\n  {'Frame':>5} | byte71(nal_t) | byte72 | first_mb | slice_type | notes")
    for num, dlid, p, tl in frames[:30]:
        if len(p) < 73:
            continue
        b71, b72 = p[71], p[72]
        nal_t = b71 & 0x1F
        first_mb = (b72 >> 7) & 1
        slice_type_data = b72 & 0x7F

        notes = []
        # For a P-slice nal_type=1, slice_type in data should be 0-7
        if nal_t == 1 and first_mb == 1:
            notes.append("NOT_FIRST_MB_GROUP")
        elif nal_t == 1 and first_mb == 0:
            notes.append("FIRST_OF_FRAME?")

        # If nal_type is AUD (7), byte72 has pic_order_cnt_lsb bits
        if nal_t == 7:
            notes.append(f"AUD, poc_lsb_low={slice_type_data}")

        note_str = "; ".join(notes) if notes else ""
        print(f"    {num:4d} | 0x{b71:02x}(t={nal_t})    | 0x{b72:02x}({b72:3d})   | "
              f"{first_mb:<8} | {slice_type_data:<10} | {note_str}")


if __name__ == "__main__":
    main()
