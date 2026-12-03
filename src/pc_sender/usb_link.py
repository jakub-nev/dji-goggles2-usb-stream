"""Straight to the goggles: DJI Goggles 2 on a USB-A to USB-C cable, no bridge board.

With the PC as USB host the goggles enumerate as 2ca3:0020. In DJI Virtual Flight they take video
on interface 4 (vendor ff/43, bulk OUT 0x04, IN 0x85) as DUML v1 packets:
  - the PC is 0x2a (type 10, index 1), the address the goggles already used in our PC-mode logs;
    0x1c and 0x3c are the goggles (type 28, index 0 and 1);
  - handshake: the app's own messages (wire-20261031-151408), sent from 0x2a: heartbeat 00/00 -> 1c
    every 0.5 s, identity 00/ff -> 3c, simulator mode 0b/1a 01010000 -> 1c. The session is up when
    0b/1a is answered with status 00; no answer means Virtual Flight isn't open on the goggles;
  - video: each frame in pieces of at most 978 bytes, each piece behind the app's 32-byte video
    header (common.video, packet bytes 35-66), as 0b/53 from 0x2a to 0x3c with no ack requested.
The 0b/53 video command and the 0x2a address come from this project's own captures (work/PROTOCOL.md,
PROTOCOL_PC_MODE.md, since 2026-10-27). The 978-byte v1 pieces for this port and the frame-size limit were also
worked on in this project; github.com/Ammaar-Alam/goggles-bridge's documentation describes the same and was used
as a reference. This file is our own code. It has the same interface as LinkClient, so pc_sender's loop stays the same.
"""
import queue
import struct
import threading

from common.crc import crc8, crc16
from common.link import Status

PC, GOGGLES, GOGGLES_VIDEO = 0x2A, 0x1C, 0x3C
HEARTBEAT, IDENTITY, SIM_MODE, VIDEO = (0x00, 0x00), (0x00, 0xFF), (0x0B, 0x1A), (0x0B, 0x53)
VIDEO_HEADER = 32
PIECE = 1023 - 13 - VIDEO_HEADER      # v1's 10-bit length field leaves 978 H.264 bytes per packet
MAX_FRAME = 56_000                    # frames from ~65 KB up left goggles black until a power cycle (goggles-bridge)
INTERFACE, EP_OUT, EP_IN = 4, 0x04, 0x85
HEARTBEAT_S, LOST_S, RETRY_S, VF_HINT_S = 0.5, 2.0, 1.0, 3.0


def v1(sender: int, receiver: int, seq: int, cmd: tuple[int, int], payload: bytes = b'',
       ack: int = 2, response: bool = False) -> bytes:
    n = 13 + len(payload)
    head = bytes([0x55, n & 0xFF, n >> 8 | 0x04])
    p = (head + bytes([crc8(head), sender, receiver])
         + struct.pack('<HBBB', seq & 0xFFFF, response << 7 | ack << 5, *cmd) + payload)
    return p + crc16(p).to_bytes(2, 'little')


def split_v1(buf: bytearray) -> list[bytes]:
    """Take the complete, CRC-checked v1 packets off the front of buf, skipping garbage bytes."""
    out = []
    while len(buf) >= 4:
        n = (buf[1] | buf[2] << 8) & 0x3FF
        if buf[0] != 0x55 or buf[2] >> 2 != 1 or n < 13 or crc8(buf[:3]) != buf[3]:
            del buf[0]
            continue
        if len(buf) < n:
            break
        p = bytes(buf[:n])
        if crc16(p[:-2]) == int.from_bytes(p[-2:], 'little'):
            out.append(p)
            del buf[:n]
        else:
            del buf[0]
    return out


def video_header(piece_no: int, split: bool, last: bool, first: bool, t_ms: int, n: int) -> bytes:
    t = (t_ms + 2**31) % 2**32 - 2**31   # the app's t: Unix ms as a signed 32-bit number, widened to 64 bits
    return struct.pack('<xBBxIqII?7x', split, last, piece_no & 0xFFFFFFFF, t, VIDEO_HEADER, n, first)


class _Goggles:
    """Interface 4 through pyusb/libusb-1.0 (access: /etc/udev/rules.d/99-dji-goggles.rules)."""

    def __init__(self, dev):
        import usb.core
        import usb.util
        self.dev, self.core, self.util = dev, usb.core, usb.util
        intf = dev.get_active_configuration()[(INTERFACE, 0)]
        if (intf.bInterfaceClass, intf.bInterfaceSubClass) != (0xFF, 0x43):
            raise OSError(f'interface {INTERFACE} is not the DJI video interface; is this Goggles 2?')
        if dev.is_kernel_driver_active(INTERFACE):
            dev.detach_kernel_driver(INTERFACE)
        self.util.claim_interface(dev, INTERFACE)

    def read(self, timeout_ms: int) -> bytes:
        try:
            return bytes(self.dev.read(EP_IN, 4096, timeout_ms))
        except self.core.USBTimeoutError:
            return b''

    def write(self, data: bytes) -> None:
        try:
            self.dev.write(EP_OUT, data, timeout=500)
        except self.core.USBTimeoutError as e:
            raise TimeoutError(str(e)) from e

    def close(self) -> None:
        self.util.dispose_resources(self.dev)


def open_goggles():
    """The goggles' video interface, or None while no goggles are plugged in."""
    import usb.core
    dev = usb.core.find(idVendor=0x2CA3, idProduct=0x0020)
    return None if dev is None else _Goggles(dev)


class UsbLink:
    def __init__(self, open_device=open_goggles, trace=None):
        self.open_device = open_device
        self.trace = trace                 # text file: one line per packet from the goggles
        self.dev = None
        self.connected = False
        self.ready = False
        self.status: Status | None = None
        self.identity = None
        self.seq = self.piece_no = 0
        self.rx = self.video_bytes = self.failed = 0
        self._need_keyframe = False
        self._next_try = 0.0
        self._said = None

    def _say(self, msg: str) -> None:
        if msg != self._said:
            print(f'goggles: {msg}', flush=True)
            self._said = msg

    def _send(self, receiver: int, cmd: tuple[int, int], payload: bytes) -> None:
        self._write(v1(PC, receiver, self.seq, cmd, payload))
        self.seq = (self.seq + 1) & 0xFFFF

    def _write(self, data: bytes) -> None:
        try:
            self.dev.write(data)
        except TimeoutError:
            self.failed += 1               # goggles not reading; the frames since are lost
            self._need_keyframe = True
        except OSError as e:
            self._say(f'USB error: {e}')
            self._disconnect()

    def _connect(self, now: float) -> None:
        self._next_try = now + RETRY_S
        try:
            dev = self.open_device()
        except OSError as e:
            self._say(f"can't open: {e}")
            return
        if dev is None:
            self._say('waiting for the goggles on USB (USB-A to USB-C cable)')
            return
        self.dev, self.connected, self._stop, self._rxq = dev, True, threading.Event(), queue.Queue()
        self._reader = threading.Thread(target=self._read_loop, args=(dev, self._stop, self._rxq), daemon=True)
        self._reader.start()
        self._buf = bytearray()
        self._last_beat = self._last_reply = self._sim_sent = None
        self._up_since = now
        self._say('connected on USB')

    @staticmethod
    def _read_loop(dev, stop, rxq) -> None:
        try:
            while not stop.is_set():
                data = dev.read(500)
                if data:
                    rxq.put(data)
        except Exception as e:             # unplugged: hand the error to poll()
            rxq.put(e)

    def _disconnect(self) -> None:
        if self.dev is not None:
            self._stop.set()
            self._reader.join(1)
            try:
                self.dev.close()
            except OSError:
                pass
        self.dev, self.connected, self.ready = None, False, False

    def poll(self, now: float) -> None:
        if self.dev is None:
            if now >= self._next_try:
                self._connect(now)
            self._update_status()
            return
        while self.dev is not None and not self._rxq.empty():
            item = self._rxq.get_nowait()
            if isinstance(item, Exception):
                self._say(f'disconnected ({item})')
                self._disconnect()
                break
            self.rx += len(item)
            self._buf += item
            for p in split_v1(self._buf):
                self._on_packet(p, now)
        if self.dev is not None:
            self._keep_alive(now)
        self._update_status()

    def _on_packet(self, p: bytes, now: float) -> None:
        if self.trace:
            self.trace.write(f'{now:.3f} rx {p[4]:02x}->{p[5]:02x} {p[9]:02x}/{p[10]:02x} '
                             f'{"resp" if p[8] & 0x80 else "req"} {p[11:-2].hex()}\n')
        if not p[8] & 0x80:                # the goggles' own requests; the app never answers them either
            return
        cmd, payload = (p[9], p[10]), p[11:-2]
        if cmd == HEARTBEAT and p[4] == GOGGLES:
            self._last_reply = now
        elif cmd == IDENTITY and payload[:1] == b'\0' and self.identity is None:
            self.identity = payload[1:].rstrip(b'\0').decode('ascii', 'replace')
            self._say(f'identity {self.identity}')
        elif cmd == SIM_MODE and p[4] == GOGGLES:
            if payload[:1] == b'\0':
                self.ready = True
                self._say('Virtual Flight session up')
            else:
                self._say(f'simulator mode refused, status {payload.hex()}')

    def _keep_alive(self, now: float) -> None:
        if self._last_beat is None or now - self._last_beat >= HEARTBEAT_S:
            self._last_beat = now
            self._send(GOGGLES, HEARTBEAT, bytes.fromhex('000020000000'))
        alive = self._last_reply is not None and now - self._last_reply < LOST_S
        if not alive:
            if self.ready:
                self._say('heartbeat lost')
            self.ready = False
            return
        if not self.ready and (self._sim_sent is None or now - self._sim_sent >= RETRY_S):
            if self.identity is None:
                self._send(GOGGLES_VIDEO, IDENTITY, b'\0')
            self._send(GOGGLES, SIM_MODE, bytes.fromhex('01010000'))
            if self._sim_sent is not None and now - self._up_since >= VF_HINT_S:
                self._say('goggles answer but are not in Virtual Flight: open More > DJI Virtual Flight')
            self._sim_sent = now

    def _update_status(self) -> None:
        self.status = Status(self.ready, 0, self.rx, self.video_bytes, self.failed, 0, 0)

    def can_send(self) -> bool:
        return self.ready

    def send_au(self, au: bytes, t_ms: int) -> None:
        """One encoded frame. The caller keeps frames at or under MAX_FRAME."""
        if len(au) > MAX_FRAME:
            raise ValueError(f'{len(au)}-byte frame: the goggles stall on frames this big')
        pieces = [au[i:i + PIECE] for i in range(0, len(au), PIECE)]
        out = []
        for k, piece in enumerate(pieces):
            head = video_header(self.piece_no, len(pieces) > 1, k == len(pieces) - 1, k == 0, t_ms, len(piece))
            out.append(v1(PC, GOGGLES_VIDEO, self.seq, VIDEO, head + piece, ack=0))
            self.seq, self.piece_no = (self.seq + 1) & 0xFFFF, self.piece_no + 1
        data = b''.join(out)
        self._write(data)
        self.video_bytes += len(data)

    def take_need_keyframe(self) -> bool:
        need, self._need_keyframe = self._need_keyframe, False
        return need

    def close(self) -> None:
        self._disconnect()
