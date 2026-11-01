"""session.bin for the bridge: the app's session start (with gates) and keep-alive writes."""
import struct
import unittest

from common.capture import CAPTURES, packet_labels
from tools.make_session import build_session

CAP = CAPTURES / 'wire-20261031-151408.bin'
REC = struct.Struct('<BBBBII')


def parse_records(blob):
    """(kind, a, b, c, t_us, data) for every record after the 20-byte header."""
    out, p = [], 20
    while p < len(blob):
        kind, a, b, c, t_us, n = REC.unpack_from(blob, p)
        p += REC.size
        out.append((kind, a, b, c, t_us, blob[p:p + n]))
        p += (n + 3) & ~3
    return out


@unittest.skipUnless(CAP.exists(), 'capture missing')
class SessionFromFirstCapture(unittest.TestCase):
    def test_session_from_first_capture(self):
        blob = build_session(CAP)
        start_count, keep_count, period = struct.unpack_from('<III', blob, 8)
        self.assertEqual(blob[:8], b'AOASESS1')
        self.assertEqual(start_count, 78)                      # 76 app writes + 2 gates, as clip.bin
        recs = parse_records(blob)
        self.assertEqual(len(recs), start_count + keep_count)
        self.assertEqual(recs[70][:4], (ord('G'), 0x1C, 0x00, 0x00))
        self.assertEqual(struct.unpack('<B3xI', recs[70][5]), (1, 0))
        self.assertEqual(recs[75][:4], (ord('G'), 0x1C, 0x0B, 0x51))
        self.assertEqual(struct.unpack('<B3xI', recs[75][5]), (0, 73))
        self.assertGreater(keep_count, 0)
        self.assertGreater(period, recs[-1][4])
        self.assertLess(len(blob), 0x600000)
        allowed = {'REQ 02->0e 00/00', 'REQ 02->1c 00/00', 'REQ 02->2d 00/4f', 'junk 60'}
        for rec in recs[start_count:]:
            self.assertEqual(rec[0], ord('W'))
            self.assertLessEqual(set(packet_labels(rec[5])), allowed)


CAP2 = CAPTURES / 'wire-20261101-010432.bin'


@unittest.skipUnless(CAP2.exists(), 'capture missing')
class SessionFromLongCapture(unittest.TestCase):
    """Here the app started video before the goggles' 0b/51; its 0b/1a reply went out later, bundled
    with pings. The session still holds video until the goggles ask, then sends exactly that packet."""

    def test_session_from_long_capture(self):
        blob = build_session(CAP2)
        start_count, keep_count, period = struct.unpack_from('<III', blob, 8)
        recs = parse_records(blob)
        start, keep = recs[:start_count], recs[start_count:]
        gates = [i for i, r in enumerate(start) if r[0] == ord('G')]
        self.assertEqual([start[i][1:4] for i in gates], [(0x1C, 0x00, 0x00), (0x1C, 0x0B, 0x51)])
        g2 = gates[1]
        self.assertEqual(packet_labels(start[g2 + 1][5]), ['REQ 02->1c 0b/1a'])   # the reply alone
        wait_from = struct.unpack('<B3xI', start[g2][5])[1]
        self.assertLess(wait_from, g2)                                         # pings repeat while waiting
        self.assertTrue(all(r[0] == ord('W') for r in start[wait_from:g2]))
        for r in start:
            self.assertFalse(any(l.startswith('video') for l in packet_labels(r[5]) if r[0] == ord('W')))
        allowed = {'REQ 02->0e 00/00', 'REQ 02->1c 00/00', 'REQ 02->2d 00/4f', 'junk e0'}
        for r in keep:
            self.assertLessEqual(set(packet_labels(r[5])), allowed)
        self.assertGreater(period, 15 * 60 * 1e6)                              # no repeats within a 10-min run


if __name__ == '__main__':
    unittest.main()
