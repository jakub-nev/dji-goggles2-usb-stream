"""The direct USB link to the goggles, against the app's captured packets and a stand-in for the goggles."""
import queue
import time
import unittest

from common.capture import CAPTURES, app_video_packets
from common.video import parse_video_packet
from pc_sender.usb_link import (GOGGLES, GOGGLES_VIDEO, HEARTBEAT, IDENTITY, MAX_FRAME, PC, PIECE, SIM_MODE,
                                VIDEO, VIDEO_HEADER, UsbLink, split_v1, v1, video_header)

CAP = CAPTURES / 'wire-20261031-151408.bin'


@unittest.skipUnless(CAP.exists(), 'capture missing')
class VideoHeader(unittest.TestCase):
    def test_matches_every_app_packet(self):
        for _, p in app_video_packets(CAP):
            vp = parse_video_packet(p)
            head = video_header(int.from_bytes(p[39:43], 'little'), vp.split, vp.last_part, vp.first_part,
                                vp.t, len(vp.h264))
            self.assertEqual(head, p[35:67])


class FakeGoggles:
    """Answers the handshake like the goggles did in the app session; records the video packets."""

    def __init__(self, virtual_flight=True):
        self.virtual_flight = virtual_flight
        self.replies, self.video, self.unplugged = queue.Queue(), [], False

    def read(self, timeout_ms):
        if self.unplugged:
            raise OSError('No such device')
        try:
            return self.replies.get(timeout=timeout_ms / 1000)
        except queue.Empty:
            return b''

    def write(self, data):
        for p in split_v1(bytearray(data)):
            src, dst, seq, cmd = p[4], p[5], int.from_bytes(p[6:8], 'little'), (p[9], p[10])
            answer = {HEARTBEAT: b'\0\0\0\x20\0\0\0', IDENTITY: b'\0E3T ZV900 AC Feb 26 2025\0',
                      SIM_MODE: b'\0' if self.virtual_flight else None}.get(cmd)
            if cmd == VIDEO:
                self.video.append(p)
            elif answer is not None:
                self.replies.put(v1(dst, src, seq, cmd, answer, ack=0, response=True))

    def close(self):
        pass


def run_until(link, cond, seconds=3.0):
    end = time.monotonic() + seconds
    while time.monotonic() < end and not cond():
        link.poll(time.monotonic())
        time.sleep(0.01)
    return cond()


class Link(unittest.TestCase):
    def test_handshake_then_video(self):
        fake = FakeGoggles()
        link = UsbLink(lambda: fake)
        self.assertTrue(run_until(link, lambda: link.status and link.status.ready))
        self.assertEqual(link.identity, 'E3T ZV900 AC Feb 26 2025')
        au = bytes(range(256)) * 12                    # 3,072 bytes: 4 pieces
        link.send_au(au, 1_793_000_000_000)
        pkts = fake.video
        self.assertEqual(len(pkts), 4)
        for k, p in enumerate(pkts):
            self.assertEqual((p[4], p[5], p[8], p[9], p[10]), (PC, GOGGLES_VIDEO, 0, *VIDEO))
            head = p[11:11 + VIDEO_HEADER]
            self.assertEqual((head[1], head[2], head[24]), (1, int(k == 3), int(k == 0)))
            self.assertLessEqual(len(p) - 13 - VIDEO_HEADER, PIECE)
        self.assertEqual(b''.join(p[11 + VIDEO_HEADER:-2] for p in pkts), au)
        numbers = [int.from_bytes(p[15:19], 'little') for p in pkts]
        self.assertEqual(numbers, list(range(numbers[0], numbers[0] + 4)))
        with self.assertRaises(ValueError):
            link.send_au(bytes(MAX_FRAME + 1), 0)
        link.close()

    def test_not_ready_outside_virtual_flight(self):
        link = UsbLink(lambda: FakeGoggles(virtual_flight=False))
        self.assertFalse(run_until(link, lambda: link.status and link.status.ready, 1.5))
        self.assertTrue(link.connected)
        link.close()

    def test_unplug_then_reconnect(self):
        fakes = [FakeGoggles(), FakeGoggles()]
        link = UsbLink(lambda: fakes[0] if not fakes[0].unplugged else fakes[1])
        self.assertTrue(run_until(link, lambda: link.status and link.status.ready))
        fakes[0].unplugged = True
        self.assertTrue(run_until(link, lambda: not link.connected))
        self.assertTrue(run_until(link, lambda: link.status and link.status.ready))
        link.close()


if __name__ == '__main__':
    unittest.main()
