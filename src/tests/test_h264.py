"""H.264 helpers, checked against the app's own stream."""
import unittest

from common.capture import CAPTURES, app_video_packets
from common.h264 import app_layout, is_idr_au, nal_type, parse_sps, split_nals

CAP = CAPTURES / 'wire-20261031-151408.bin'


@unittest.skipUnless(CAP.exists(), 'capture missing')
class AppStream(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        pkts = [p for _, p in app_video_packets(CAP)]
        cls.idr_au, cls.p_au = pkts[0][67:-2], pkts[3][67:-2]   # packet 3: a whole P frame

    def test_split_nals_on_app_idr(self):
        self.assertEqual([nal_type(n) for n in split_nals(self.idr_au)], [7, 8, 5])

    def test_app_sps(self):
        sps = parse_sps(split_nals(self.idr_au)[0])
        self.assertEqual((sps['profile_idc'], sps['level_idc'], sps['width'], sps['height']), (66, 40, 1920, 1080))

    def test_is_idr_au(self):
        self.assertTrue(is_idr_au(self.idr_au))
        self.assertFalse(is_idr_au(self.p_au))

    def test_app_layout_drops_sei_and_aud(self):
        self.assertEqual(app_layout(b'\0\0\0\x01\x09\xf0' + self.idr_au), self.idr_au)
        sei = b'\0\0\x01\x06\x05\x01\x00\x80'
        self.assertEqual(app_layout(sei + self.p_au), self.p_au)


if __name__ == '__main__':
    unittest.main()
