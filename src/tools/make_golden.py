"""Golden vectors for the Rust port (crates/goggles/tests/golden.txt), from this Python reference.

Synthetic input only, no captured DJI data. Usage: cd src && python -m tools.make_golden > ../crates/goggles/tests/golden.txt
"""
from common.crc import crc8, crc16
from pc_sender.usb_link import GOGGLES, GOGGLES_VIDEO, HEARTBEAT, IDENTITY, PC, SIM_MODE, UsbLink, v1, video_header

T = 1_793_000_000_000


def packets(au: bytes, seq: int) -> bytes:
    link, out = UsbLink(), []
    link.seq, link._write = seq, out.append
    link.send_au(au, T)
    return b''.join(out)


vectors = {
    'crc8_123456789': bytes([crc8(b'123456789')]),
    'crc16_123456789': crc16(b'123456789').to_bytes(2, 'little'),
    'heartbeat_seq0': v1(PC, GOGGLES, 0, HEARTBEAT, bytes.fromhex('000020000000')),
    'identity_seq1': v1(PC, GOGGLES_VIDEO, 1, IDENTITY, b'\0'),
    'simmode_seq65535': v1(PC, GOGGLES, 0xFFFF, SIM_MODE, bytes.fromhex('01010000')),
    'sim_reply': v1(GOGGLES, PC, 7, SIM_MODE, b'\0', ack=0, response=True),
    'vh_plain': video_header(0, False, True, True, T, 978),
    'vh_wrap': video_header(2**32 + 2, True, False, False, 2**31 + 5, 17),
    'au_3072_seq65534': packets(bytes(range(256)) * 12, 65534),
    'au_1956_seq0': packets((bytes(range(256)) * 8)[:1956], 0),
    'au_979_seq0': packets(bytes(979), 0),
}
for name, data in vectors.items():
    print(name, data.hex())
