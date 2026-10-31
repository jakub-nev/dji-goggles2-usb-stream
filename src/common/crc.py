"""DJI DUML v1 checksums (parameters verified on captured app packets, see work/PROTOCOL.md §9.1)."""


def _table(poly):
    out = []
    for n in range(256):
        c = n
        for _ in range(8):
            c = (c >> 1) ^ poly if c & 1 else c >> 1
        out.append(c)
    return out


_T8 = _table(0x8C)
_T16 = _table(0x8408)


def crc8(data: bytes, init: int = 0x77) -> int:
    c, t = init, _T8
    for b in data:
        c = t[c ^ b]
    return c


def crc16(data: bytes, init: int = 0x3692) -> int:
    c, t = init, _T16
    for b in data:
        c = (c >> 8) ^ t[(c ^ b) & 0xFF]
    return c
