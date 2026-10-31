"""Skip, don't queue: which encoded frames go to the bridge, and when to ask the encoder for an IDR."""
import unittest

from pc_sender.flow import FlowControl


class Flow(unittest.TestCase):
    def test_not_ready_sends_nothing(self):
        f = FlowControl(); f.reset(0.0)
        self.assertEqual(f.decide(False, True, True, 0.1), (False, False))

    def test_first_frame_after_reset_must_be_idr(self):
        f = FlowControl(); self.assertTrue(f.reset(0.0))
        self.assertEqual(f.decide(True, False, True, 0.1), (False, False))
        self.assertEqual(f.decide(True, True, True, 0.2), (True, False))

    def test_skip_until_idr_and_rate_limit_requests(self):
        f = FlowControl(); f.reset(0.0); f.decide(True, True, True, 0.0)
        self.assertEqual(f.decide(True, False, False, 1.0), (False, True))
        self.assertEqual(f.decide(True, False, True, 1.1), (False, False))
        self.assertEqual(f.decide(True, False, True, 2.1), (False, True))
        self.assertEqual(f.decide(True, True, True, 2.2), (True, False))
        self.assertEqual(f.decide(True, False, True, 2.3), (True, False))

    def test_ready_rise_resets_and_requests_idr(self):
        f = FlowControl(); f.reset(0.0); f.decide(True, True, True, 0.0)
        self.assertTrue(f.reset(5.0))
        self.assertFalse(f.reset(5.5))
        self.assertEqual(f.decide(True, False, True, 5.6), (False, False))


if __name__ == '__main__':
    unittest.main()
