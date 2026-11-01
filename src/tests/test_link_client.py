"""The sender's TCP link to the bridge, against a local stand-in server."""
import socket
import struct
import threading
import time
import unittest

from common.link import NEED_KEYFRAME, STATUS, STATUS_FMT, VIDEO, FrameReader, encode_frame
from pc_sender.link_client import LinkClient


class FakeBridge:
    """Accepts connections on 127.0.0.1; records VIDEO payloads; can send frames or close."""

    def __init__(self, read=True, rcvbuf=None):
        self.srv = socket.create_server(('127.0.0.1', 0))
        if rcvbuf:
            self.srv.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, rcvbuf)   # accepted sockets inherit it
        self.port = self.srv.getsockname()[1]
        self.read, self.videos, self.conn = read, [], None
        self.accepted = threading.Event()
        threading.Thread(target=self._serve, daemon=True).start()

    def _serve(self):
        while True:
            try:
                conn, _ = self.srv.accept()
            except OSError:
                return
            self.conn = conn
            self.accepted.set()
            r = FrameReader()
            while self.read:
                try:
                    data = conn.recv(65536)
                except OSError:
                    break
                if not data:
                    break
                self.videos += [p for t, p in r.feed(data) if t == VIDEO]

    def send(self, ftype, payload=b''):
        self.conn.sendall(encode_frame(ftype, payload))

    def drop_client(self):
        self.accepted.clear()
        self.conn.shutdown(socket.SHUT_RDWR)
        self.conn.close()


def poll_until(client, cond, seconds=3.0):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        client.poll(time.monotonic())
        if cond():
            return True
        time.sleep(0.01)
    return False


class LinkClientTests(unittest.TestCase):
    def test_sends_frames_and_reads_status(self):
        srv = FakeBridge()
        c = LinkClient('127.0.0.1', srv.port)
        self.addCleanup(c.close)
        self.assertTrue(poll_until(c, lambda: c.connected and srv.accepted.is_set()))
        c.send_frame([b'one', b'two'])
        self.assertTrue(poll_until(c, lambda: srv.videos == [b'one', b'two']))
        srv.send(STATUS, struct.pack(STATUS_FMT, 1, 0, 0, 0, 0, 0, 0, 0))
        self.assertTrue(poll_until(c, lambda: c.status is not None and c.status.ready))

    def test_can_send_false_while_backlog_is_large(self):
        srv = FakeBridge(read=False)
        c = LinkClient('127.0.0.1', srv.port, sndbuf=4096)
        self.addCleanup(c.close)
        self.assertTrue(poll_until(c, lambda: c.connected))
        c.send_frame([bytes(65000)] * 16)
        c.poll(time.monotonic())
        self.assertFalse(c.can_send())

    def test_can_send_with_a_small_backlog_behind_a_big_frame(self):
        # An IDR can be larger than the link moves in one frame time (the app's reach 128 KB); the
        # next frame may queue behind its tail, or every IDR would force a skip and another IDR.
        srv = FakeBridge(read=False, rcvbuf=4096)     # small buffers: the backlog drains in small steps
        c = LinkClient('127.0.0.1', srv.port, sndbuf=4096, max_pending=65536)
        self.addCleanup(c.close)
        self.assertTrue(poll_until(c, lambda: c.connected and srv.accepted.is_set()))
        c.send_frame([bytes(65000)] * 4)
        c.poll(time.monotonic())
        self.assertGreater(len(c.pending), 65536)
        self.assertFalse(c.can_send())
        srv.conn.settimeout(2.0)
        while len(c.pending) > 65536:
            srv.conn.recv(65536)
            c.poll(time.monotonic())
        self.assertGreater(len(c.pending), 0)
        self.assertTrue(c.can_send())

    def test_reconnects_after_server_closes(self):
        srv = FakeBridge()
        c = LinkClient('127.0.0.1', srv.port)
        self.addCleanup(c.close)
        self.assertTrue(poll_until(c, lambda: c.connected and srv.accepted.is_set()))
        srv.send(STATUS, struct.pack(STATUS_FMT, 1, 0, 0, 0, 0, 0, 0, 0))
        self.assertTrue(poll_until(c, lambda: c.status is not None))
        srv.drop_client()
        self.assertTrue(poll_until(c, lambda: not c.connected))
        self.assertIsNone(c.status)
        self.assertTrue(poll_until(c, lambda: c.connected and srv.accepted.is_set(), seconds=3.0))

    def test_need_keyframe(self):
        srv = FakeBridge()
        c = LinkClient('127.0.0.1', srv.port)
        self.addCleanup(c.close)
        self.assertTrue(poll_until(c, lambda: c.connected and srv.accepted.is_set()))
        srv.send(NEED_KEYFRAME)
        self.assertTrue(poll_until(c, c.take_need_keyframe))
        self.assertFalse(c.take_need_keyframe())

    def test_silent_bridge_is_dropped(self):
        # A bridge that loses power can't close the TCP connection; it just goes quiet.
        srv = FakeBridge()
        c = LinkClient('127.0.0.1', srv.port)
        self.addCleanup(c.close)
        self.assertTrue(poll_until(c, lambda: c.connected and srv.accepted.is_set()))
        srv.send(STATUS, struct.pack(STATUS_FMT, 1, 0, 0, 0, 0, 0, 0, 0))
        self.assertTrue(poll_until(c, lambda: c.status is not None))
        srv.accepted.clear()
        self.assertTrue(poll_until(c, lambda: not c.connected, seconds=4.5))
        self.assertIsNone(c.status)
        self.assertTrue(poll_until(c, lambda: c.connected and srv.accepted.is_set(), seconds=3.0))


if __name__ == '__main__':
    unittest.main()
