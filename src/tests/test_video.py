"""DJI video packets, checked against the app's own packets from the raw wire captures."""
import unittest

from common.capture import CAPTURES, app_video_packets, wire_captures
from common.crc import crc8, crc16
from common.video import (TIME_UNITS_PER_SECOND, VideoPacker, build_video_packet, frames_from_packets,
                          is_wellformed_video_packet, packet_counter, parse_video_packet)

CAP = CAPTURES / 'wire-20261031-151408.bin'


@unittest.skipUnless(CAP.exists(), 'capture missing')
class CapturedPackets(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.pkts = [p for _, p in app_video_packets(CAP)]

    def test_count(self):
        self.assertEqual(len(self.pkts), 1541)

    def test_known_lengths_and_crcs(self):
        for p in self.pkts:
            self.assertEqual(p[:4], b'\x55\xcc\x4a\x57')
            self.assertEqual(int.from_bytes(p[4:6], 'little'), len(p) - 8)
            self.assertEqual(p[31], crc8(p[8:31]))
            self.assertEqual(int.from_bytes(p[-2:], 'little'), crc16(p[8:-2]))
            self.assertEqual(int.from_bytes(p[55:57], 'little'), len(p) - 69)

    def test_roundtrip_every_packet(self):
        for path in wire_captures():
            for i, (_, p) in enumerate(app_video_packets(path)):
                self.assertEqual(build_video_packet(parse_video_packet(p)), p, f'{path.name} packet {i}')

    def test_packer_reproduces_every_session(self):
        for path in wire_captures():
            for n, sess in enumerate(sessions([p for _, p in app_video_packets(path)])):
                packer = VideoPacker()
                packer.reset()
                out = [q for au, hdr in frames_from_packets(sess) for q in packer.pack(au, hdr.t)]
                self.assertEqual(len(out), len(sess), f'{path.name} session {n}')
                for i, (a, b) in enumerate(zip(out, sess)):
                    if a != b:
                        at = next((k for k in range(min(len(a), len(b))) if a[k] != b[k]), min(len(a), len(b)))
                        self.fail(f'{path.name} session {n} packet {i}: first difference at byte {at}')

    def test_time_field_rate(self):
        pk = app_video_packets(CAP)
        xs = [us / 1e6 for us, _ in pk]
        ys = [parse_video_packet(p).t for _, p in pk]
        mx, my = sum(xs) / len(xs), sum(ys) / len(ys)
        slope = sum((x - mx) * (y - my) for x, y in zip(xs, ys)) / sum((x - mx) ** 2 for x in xs)
        self.assertAlmostEqual(slope / TIME_UNITS_PER_SECOND, 1.0, delta=0.02)

    def test_wellformed(self):
        for p in self.pkts:
            self.assertTrue(is_wellformed_video_packet(p))
        p = self.pkts[0]
        self.assertFalse(is_wellformed_video_packet(p[:2] + b'\x49' + p[3:]))
        self.assertFalse(is_wellformed_video_packet(p[:-1]))
        self.assertFalse(is_wellformed_video_packet(p[:40] + bytes([p[40] ^ 0xFF]) + p[41:]))


def sessions(pkts):
    """Split a capture's packets where the packet counter restarts at 0."""
    out = []
    for p in pkts:
        if not out or packet_counter(p) == 0:
            out.append([])
        out[-1].append(p)
    return out


if __name__ == '__main__':
    unittest.main()
