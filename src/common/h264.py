"""Minimal H.264 Annex-B helpers: NAL splitting, IDR detection, the app's NAL layout, SPS fields."""

START = b'\x00\x00\x00\x01'
APP_NAL_TYPES = {1, 5, 7, 8}   # what the app sends: P/IDR slices, SPS, PPS (work/PROTOCOL.md §9.5)


def split_nals(data: bytes) -> list[bytes]:
    """NAL units of an Annex-B byte string, without start codes."""
    starts, i = [], data.find(b'\x00\x00\x01')
    while i >= 0:
        starts.append(i + 3)
        i = data.find(b'\x00\x00\x01', i + 3)
    nals = []
    for k, s in enumerate(starts):
        end = starts[k + 1] - 3 if k + 1 < len(starts) else len(data)
        nal = data[s:end].rstrip(b'\x00')   # drops a 4-byte start code's leading zero and trailing zeros
        if nal:
            nals.append(nal)
    return nals


def nal_type(nal: bytes) -> int:
    return nal[0] & 0x1F


def is_idr_au(au: bytes) -> bool:
    return any(nal_type(n) == 5 for n in split_nals(au))


def app_layout(au: bytes) -> bytes:
    """Keep only the NAL types the app sends, each behind a 4-byte start code."""
    return b''.join(START + n for n in split_nals(au) if nal_type(n) in APP_NAL_TYPES)


class _Bits:
    def __init__(self, rbsp: bytes):
        self.data, self.pos = rbsp, 0

    def bit(self) -> int:
        b = self.data[self.pos >> 3] >> (7 - (self.pos & 7)) & 1
        self.pos += 1
        return b

    def bits(self, n: int) -> int:
        v = 0
        for _ in range(n):
            v = v << 1 | self.bit()
        return v

    def ue(self) -> int:
        zeros = 0
        while self.bit() == 0:
            zeros += 1
        return (1 << zeros) - 1 + self.bits(zeros)

    def se(self) -> int:
        k = self.ue()
        return (k + 1) // 2 if k & 1 else -(k // 2)


def _rbsp(nal: bytes) -> bytes:
    out, zeros = bytearray(), 0
    for b in nal:
        if zeros >= 2 and b == 3:
            zeros = 0
            continue
        out.append(b)
        zeros = zeros + 1 if b == 0 else 0
    return bytes(out)


def parse_sps(nal: bytes) -> dict[str, int]:
    if nal_type(nal) != 7:
        raise ValueError('not an SPS')
    r = _Bits(_rbsp(nal[1:]))
    sps = {'profile_idc': r.bits(8), 'constraint_flags': r.bits(8), 'level_idc': r.bits(8)}
    r.ue()                                              # seq_parameter_set_id
    chroma = 1
    if sps['profile_idc'] in (100, 110, 122, 244, 44, 83, 86, 118, 128, 138, 139, 134, 135):
        chroma = r.ue()
        if chroma == 3:
            r.bit()
        r.ue(), r.ue(), r.bit()                         # bit depths, qpprime_y_zero_transform_bypass
        if r.bit():
            raise NotImplementedError('SPS scaling matrices')
    sps['log2_max_frame_num'] = r.ue() + 4
    sps['pic_order_cnt_type'] = r.ue()
    if sps['pic_order_cnt_type'] == 0:
        r.ue()
    elif sps['pic_order_cnt_type'] == 1:
        r.bit(), r.se(), r.se()
        for _ in range(r.ue()):
            r.se()
    sps['num_ref_frames'] = r.ue()
    r.bit()                                             # gaps_in_frame_num_value_allowed_flag
    w_mbs, h_units = r.ue() + 1, r.ue() + 1
    sps['frame_mbs_only_flag'] = r.bit()
    if not sps['frame_mbs_only_flag']:
        r.bit()
    r.bit()                                             # direct_8x8_inference_flag
    crop = [r.ue() for _ in range(4)] if r.bit() else [0, 0, 0, 0]
    unit_x = 2 if chroma in (1, 2) else 1
    unit_y = (2 if chroma == 1 else 1) * (2 - sps['frame_mbs_only_flag'])
    sps['width'] = w_mbs * 16 - unit_x * (crop[0] + crop[1])
    sps['height'] = (2 - sps['frame_mbs_only_flag']) * h_units * 16 - unit_y * (crop[2] + crop[3])
    sps['vui_parameters_present_flag'] = r.bit()
    return sps
