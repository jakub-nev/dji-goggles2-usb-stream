"""Reading raw wire captures (DJIWIRE1, written by work/scripts/capture_wire.py).

DJIWIRE1 (little endian): b'DJIWIRE1', then records of
  u8 type ('W' app->goggles, 'R' goggles->app, 'E' event text), 3 x u8 0,
  u32 thread id, u64 phone CLOCK_MONOTONIC in us, u32 len, data
"""
import struct
from pathlib import Path
from typing import Iterator

from .crc import crc8, crc16

CAPTURES = Path(__file__).resolve().parents[2] / 'work' / 'captures'
MAGIC = b'DJIWIRE1'
REC = struct.Struct('<B3xIQI')


def wire_captures() -> list[Path]:
    return sorted(CAPTURES.glob('wire-*.bin'))


def read_wire(path: Path) -> Iterator[tuple[str, int, int, bytes]]:
    d = Path(path).read_bytes()
    if d[:8] != MAGIC:
        raise ValueError(f'{path}: not a DJIWIRE1 file')
    p = 8
    while p + REC.size <= len(d):
        typ, tid, us, n = REC.unpack_from(d, p)
        p += REC.size
        yield chr(typ), tid, us, d[p:p + n]
        p += n


class Stream:
    """Reassembles one direction into packets: ('mux', bytes) / ('duml', bytes) / ('junk', bytes)."""

    def __init__(self):
        self.buf = bytearray()

    def feed(self, data: bytes) -> list[tuple[str, bytes]]:
        self.buf += data
        b, i, out, junk = self.buf, 0, [], bytearray()
        while len(b) - i >= 4:
            if b[i] == 0x55 and b[i + 1] == 0xCC:   # 55 CC <chan> <57|75> <len16> 00 00 + payload
                if len(b) - i < 8:
                    break
                n = 8 + (b[i + 4] | b[i + 5] << 8)
                if len(b) - i < n:
                    break
                kind = 'mux'
            elif b[i] == 0x55 and b[i + 2] >> 2 == 1 and crc8(b[i:i + 3]) == b[i + 3]:
                n = b[i + 1] | (b[i + 2] & 3) << 8
                if n < 13:
                    junk.append(b[i])
                    i += 1
                    continue
                if len(b) - i < n:
                    break
                kind = 'duml'
            else:
                junk.append(b[i])
                i += 1
                continue
            if junk:
                out.append(('junk', bytes(junk)))
                junk = bytearray()
            out.append((kind, bytes(b[i:i + n])))
            i += n
        if junk:
            out.append(('junk', bytes(junk)))
        del b[:i]
        return out


def app_video_packets(path: Path) -> list[tuple[int, bytes]]:
    """(write time in us, packet) for every app->goggles mux packet on the video channel."""
    stream, out = Stream(), []
    for typ, _, us, data in read_wire(path):
        if typ == 'W':
            out += [(us, p) for kind, p in stream.feed(data) if kind == 'mux' and p[2] == 0x4A]
    return out


def app_writes(path: Path) -> list[tuple[int, bytes]]:
    """(write time in us, bytes) for every app->goggles write() in the capture."""
    return [(us, data) for typ, _, us, data in read_wire(path) if typ == 'W']


def _duml_label(p: bytes) -> str | None:
    if len(p) < 13 or (p[1] | (p[2] & 3) << 8) != len(p) or crc8(p[:3]) != p[3] \
            or crc16(p[:-2]) != int.from_bytes(p[-2:], 'little'):
        return None
    return f'{"ACK" if p[8] & 0x80 else "REQ"} {p[4]:02x}->{p[5]:02x} {p[9]:02x}/{p[10]:02x}'


def packet_labels(data: bytes) -> list[str]:
    """One label per packet in a single write: 'REQ 02->1c 00/00', 'video', 'video IDR', 'junk 60'."""
    stream, out = Stream(), []
    for kind, p in stream.feed(data):
        if kind == 'mux' and p[2] == 0x4A:
            out.append('video IDR' if len(p) > 72 and p[71] == 0x67 else 'video')
        elif kind == 'junk':
            out.append('junk ' + p.hex())
        else:
            out.append(_duml_label(p[8:] if kind == 'mux' else p) or 'bad DUML')
    if stream.buf:                     # too short to parse, e.g. the app's 1-byte writes
        out.append('junk ' + bytes(stream.buf).hex())
    return out
