"""Writes goggles-stream.ico (Windows) and goggles2stream.png (Linux): the app's icon (a green disc, a darker ring, a white "play" triangle).

Python standard library only. Run from this folder: python make_icon.py
The window's own icon (gui.rs, icon_rgba) draws the same shape.
"""
import struct
import zlib

SIZES = (16, 24, 32, 48, 64, 128, 256)
GREEN, RING, WHITE = (40, 190, 90), (24, 130, 60), (255, 255, 255)


def pixel(x: float, y: float) -> tuple[int, int, int, int]:
    """Colour at (x, y) in a unit square, (0.5, 0.5) at the centre."""
    dx, dy = x - 0.5, y - 0.5
    r = (dx * dx + dy * dy) ** 0.5
    if r > 0.47:
        return (0, 0, 0, 0)
    # play triangle: points at (0.40, 0.30), (0.40, 0.70), (0.72, 0.50)
    if x >= 0.40 and abs(y - 0.5) <= (0.72 - x) * (0.20 / 0.32):
        return (*WHITE, 255)
    return (*(RING if r > 0.41 else GREEN), 255)


def image(size: int) -> bytes:
    """RGBA rows, 4x4 supersampled for smooth edges."""
    rows = []
    for py in range(size):
        row = bytearray()
        for px in range(size):
            acc = [0, 0, 0, 0]
            for sy in range(4):
                for sx in range(4):
                    c = pixel((px + (sx + 0.5) / 4) / size, (py + (sy + 0.5) / 4) / size)
                    a = c[3]
                    for i in range(3):
                        acc[i] += c[i] * a
                    acc[3] += a
            a = acc[3] / 16
            row += bytes((round(acc[0] / acc[3]) if acc[3] else 0, round(acc[1] / acc[3]) if acc[3] else 0,
                          round(acc[2] / acc[3]) if acc[3] else 0, round(a)))
        rows.append(bytes(row))
    return b''.join(rows)


def png(size: int) -> bytes:
    rgba = image(size)
    raw = b''.join(b'\0' + rgba[y * size * 4:(y + 1) * size * 4] for y in range(size))
    chunk = lambda kind, data: struct.pack('>I', len(data)) + kind + data + struct.pack('>I', zlib.crc32(kind + data))
    return (b'\x89PNG\r\n\x1a\n' + chunk(b'IHDR', struct.pack('>IIBBBBB', size, size, 8, 6, 0, 0, 0))
            + chunk(b'IDAT', zlib.compress(raw, 9)) + chunk(b'IEND', b''))


def ico(sizes=SIZES) -> bytes:
    images = [png(s) for s in sizes]
    out = struct.pack('<HHH', 0, 1, len(images))
    offset = 6 + 16 * len(images)
    for s, data in zip(sizes, images):
        out += struct.pack('<BBBBHHII', s % 256, s % 256, 0, 0, 1, 32, len(data), offset)
        offset += len(data)
    return out + b''.join(images)


if __name__ == '__main__':
    with open('goggles-stream.ico', 'wb') as f:
        f.write(ico())
    with open('goggles2stream.png', 'wb') as f:
        f.write(png(256))
