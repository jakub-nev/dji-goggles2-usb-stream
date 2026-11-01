"""The sender's TCP link to the bridge (frames per common.link). Non-blocking: poll() it often.

A bridge that loses power can't close the connection, so one that stays silent for SILENCE_S is
dropped and reconnected. The delay stays bounded: can_send() is False while more than max_pending
bytes wait behind the small socket buffer, and the caller then skips frames (pc_sender.flow)
instead of queueing them. The allowance lets the next frame follow the tail of a large IDR (the
app's reach 128 KB, more than the link moves in one frame time) instead of forcing another IDR.
"""
import errno
import select
import socket

from common.link import NEED_KEYFRAME, PORT, STATUS, VIDEO, FrameReader, Status, encode_frame, parse_status

RETRY_S = 1.0
SILENCE_S = 3.0   # the bridge sends STATUS every 200 ms; this long without a byte means it's gone


class LinkClient:
    def __init__(self, host: str, port: int = PORT, sndbuf: int = 32768, max_pending: int = 65536):
        self.host, self.port, self.sndbuf, self.max_pending = host, port, sndbuf, max_pending
        self.sock = None
        self.connected = False
        self.status: Status | None = None
        self.pending = bytearray()
        self.reader = FrameReader()
        self.need_keyframe = False
        self.last_try = None
        self.last_heard = 0.0

    def _connect(self, now):
        self.last_try = now
        try:
            addr = socket.getaddrinfo(self.host, self.port, socket.AF_INET, socket.SOCK_STREAM)[0][4]
        except OSError:
            return
        s = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        s.setsockopt(socket.SOL_SOCKET, socket.SO_SNDBUF, self.sndbuf)
        s.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        s.setblocking(False)
        if s.connect_ex(addr) not in (0, errno.EINPROGRESS):
            s.close()
            return
        self.sock = s

    def _disconnect(self):
        if self.sock:
            self.sock.close()
        self.sock, self.connected, self.status = None, False, None
        self.pending.clear()
        self.reader = FrameReader()

    def poll(self, now: float) -> None:
        if self.sock is None:
            if self.last_try is None or now - self.last_try >= RETRY_S:
                self._connect(now)
            return
        if not self.connected:
            _, writable, _ = select.select([], [self.sock], [], 0)
            if not writable:
                return
            if self.sock.getsockopt(socket.SOL_SOCKET, socket.SO_ERROR):
                self._disconnect()
                return
            self.connected = True
            self.last_heard = now
        if now - self.last_heard > SILENCE_S:
            self._disconnect()
            return
        try:
            self._flush()
            while True:
                data = self.sock.recv(65536)
                if not data:
                    self._disconnect()
                    return
                self.last_heard = now
                for ftype, payload in self.reader.feed(data):
                    if ftype == STATUS:
                        self.status = parse_status(payload)
                    elif ftype == NEED_KEYFRAME:
                        self.need_keyframe = True
        except BlockingIOError:
            pass
        except (OSError, ValueError):
            self._disconnect()

    def _flush(self):
        while self.pending:
            n = self.sock.send(self.pending)
            del self.pending[:n]

    def can_send(self) -> bool:
        return self.connected and len(self.pending) <= self.max_pending

    def send_frame(self, packets: list[bytes]) -> None:
        if not self.connected:
            return
        self.pending += b''.join(encode_frame(VIDEO, p) for p in packets)
        try:
            self._flush()
        except BlockingIOError:
            pass
        except OSError:
            self._disconnect()

    def close(self) -> None:
        self._disconnect()

    def take_need_keyframe(self) -> bool:
        v, self.need_keyframe = self.need_keyframe, False
        return v
