"""DJI video packets, as the app writes them to the goggles (work/PROTOCOL.md §9.5, field table).

A packet is the mux header (bytes 0-7), the inner header (8-66), the H.264 bytes of one frame
or part of one, and a crc16. Every rule here reproduces the app's captured packets byte for byte
(src/tests/test_video.py); the constant fields carry the app's values.
"""
from dataclasses import dataclass

from .crc import crc8, crc16

VIDEO_CHANNEL = 0x4A
MUX_HEAD = b'\x55\xcc\x4a\x57'
MAX_PACKET = 65473                 # the app's largest packet; larger frames are split
TIME_UNITS_PER_SECOND = 1000       # field t: Unix time in ms, mod 2**32
HEADER = 67                        # bytes before the H.264 data
OVERHEAD = HEADER + 2              # header + crc16


@dataclass
class VideoPacket:
    counter: int                   # bytes 15-16 (copied at 39-40): +1 per packet, 0 at session start
    split: int                     # byte 36: 1 if the frame spans more than one packet
    last_part: int                 # byte 37
    first_part: int                # byte 59
    t: int                         # bytes 43-46
    h264: bytes
    header_len: int = 0x18         # byte 9
    version: int = 0x08            # byte 10
    b13_14: bytes = b'\x60\x00'
    b17_30: bytes = bytes.fromhex('00000000020001010001' '1c000009')
    b32_35: bytes = bytes.fromhex('0b530000')
    b38: int = 0
    b41_42: bytes = b'\x00\x00'
    b47_54: bytes = bytes.fromhex('ffffffff20000000')
    b57_58: bytes = b'\x00\x00'
    b60_66: bytes = bytes(7)


def _u16(p: bytes, o: int) -> int:
    return p[o] | p[o + 1] << 8


def is_wellformed_video_packet(pkt: bytes) -> bool:
    n = len(pkt)
    return (n >= 71 and pkt[:4] == MUX_HEAD and _u16(pkt, 4) == n - 8 and pkt[8] == 0x55
            and _u16(pkt, 11) == n - 8 and pkt[31] == crc8(pkt[8:31])
            and _u16(pkt, n - 2) == crc16(pkt[8:n - 2]))


def packet_counter(pkt: bytes) -> int:
    return _u16(pkt, 15)


def parse_video_packet(pkt: bytes) -> VideoPacket:
    if not is_wellformed_video_packet(pkt):
        raise ValueError('not a well-formed video packet')
    if pkt[39:41] != pkt[15:17] or _u16(pkt, 55) != len(pkt) - OVERHEAD:
        raise ValueError('video packet fields disagree')
    return VideoPacket(counter=_u16(pkt, 15), split=pkt[36], last_part=pkt[37], first_part=pkt[59],
                       t=int.from_bytes(pkt[43:47], 'little'), h264=pkt[HEADER:-2],
                       header_len=pkt[9], version=pkt[10], b13_14=pkt[13:15], b17_30=pkt[17:31],
                       b32_35=pkt[32:36], b38=pkt[38], b41_42=pkt[41:43], b47_54=pkt[47:55],
                       b57_58=pkt[57:59], b60_66=pkt[60:67])


def build_video_packet(vp: VideoPacket) -> bytes:
    n = OVERHEAD + len(vp.h264)
    if n > 0xFFFF + 8:
        raise ValueError('video packet too large')
    counter = vp.counter.to_bytes(2, 'little')
    b = bytearray(n)
    b[0:4] = MUX_HEAD
    b[4:6] = (n - 8).to_bytes(2, 'little')
    b[8:11] = bytes([0x55, vp.header_len, vp.version])
    b[11:13] = (n - 8).to_bytes(2, 'little')
    b[13:15] = vp.b13_14
    b[15:17] = counter
    b[17:31] = vp.b17_30
    b[31] = crc8(b[8:31])
    b[32:36] = vp.b32_35
    b[36:39] = bytes([vp.split, vp.last_part, vp.b38])
    b[39:41] = counter
    b[41:43] = vp.b41_42
    b[43:47] = (vp.t & 0xFFFFFFFF).to_bytes(4, 'little')
    b[47:55] = vp.b47_54
    b[55:57] = len(vp.h264).to_bytes(2, 'little')
    b[57:59] = vp.b57_58
    b[59] = vp.first_part
    b[60:67] = vp.b60_66
    b[HEADER:n - 2] = vp.h264
    b[n - 2:] = crc16(b[8:n - 2]).to_bytes(2, 'little')
    return bytes(b)


def frames_from_packets(pkts: list[bytes]) -> list[tuple[bytes, VideoPacket]]:
    """Each frame's H.264 access unit, with the header of its first packet."""
    frames = []
    for p in pkts:
        vp = parse_video_packet(p)
        if vp.first_part or not frames:
            frames.append([vp.h264, vp])
        else:
            frames[-1][0] += vp.h264
    return [(au, vp) for au, vp in frames]


class VideoPacker:
    """Turns encoded frames into video packets the way the app does."""

    def __init__(self):
        self.counter = 0

    def reset(self) -> None:
        self.counter = 0

    def pack(self, au: bytes, t: int) -> list[bytes]:
        room = MAX_PACKET - OVERHEAD
        parts = [au[i:i + room] for i in range(0, len(au), room)] or [b'']
        out = []
        for k, part in enumerate(parts):
            out.append(build_video_packet(VideoPacket(
                counter=self.counter, split=int(len(parts) > 1), last_part=int(k == len(parts) - 1),
                first_part=int(k == 0), t=t + k, h264=part)))
            self.counter = (self.counter + 1) & 0xFFFF
        return out
