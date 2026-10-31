"""PC <-> bridge framing: u32 LE length | u8 type | payload."""
import struct
import unittest

from common.link import MAX_PAYLOAD, STATUS, STATUS_FMT, VIDEO, FrameReader, Status, encode_frame, parse_status


class Framing(unittest.TestCase):
    def test_frame_roundtrip_bytewise(self):
        data = encode_frame(VIDEO, b'abc') + encode_frame(STATUS, bytes(24))
        r = FrameReader()
        self.assertEqual([f for b in data for f in r.feed(bytes([b]))], [(VIDEO, b'abc'), (STATUS, bytes(24))])

    def test_rejects_bad_length(self):
        for n in (0, MAX_PAYLOAD + 2):
            with self.assertRaises(ValueError):
                FrameReader().feed(struct.pack('<IB', n, VIDEO))

    def test_status(self):
        self.assertEqual(parse_status(struct.pack(STATUS_FMT, 1, 2, 0, 3, 4, 5, 6, 7)), Status(True, 2, 3, 4, 5, 6, 7))


if __name__ == '__main__':
    unittest.main()
