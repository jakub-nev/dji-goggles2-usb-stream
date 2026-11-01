"""PC <-> bridge link: TCP frames of u32 LE length | u8 type | payload, length = 1 + len(payload).

Mirrored in src/bridge_xiao/src/link_proto.h; keep the two in step.
"""
import struct
from dataclasses import dataclass

PORT = 5700
MDNS_NAME = 'goggles-bridge'

VIDEO = 0x01           # PC -> bridge: one DJI video packet for the goggles
ECHO = 0x02            # PC -> bridge: answered with ECHO_REPLY, same payload (link test)
SINK = 0x03            # PC -> bridge: counted and dropped (link test)
UART_BAUD = 0x04       # PC -> bridge: u32 LE baud for the UART sink (link-test build only)
REBOOT_DOWNLOAD = 0x05 # PC -> bridge (desk): restart into the ROM bootloader, so flashing needs no BOOT button
STATUS = 0x81          # bridge -> PC, every 200 ms
ECHO_REPLY = 0x82
NEED_KEYFRAME = 0x83   # bridge -> PC: a video packet was dropped; send an IDR

MAX_PAYLOAD = 65543    # the largest possible DJI packet: 8 + 0xFFFF
STATUS_FMT = '<BBHIIIII'
_HEAD = struct.Struct('<IB')


@dataclass
class Status:
    ready: bool
    queued: int
    rx_bytes: int
    usb_video_bytes: int
    usb_failed: int
    sink_bytes: int
    sink_errors: int


def encode_frame(ftype: int, payload: bytes = b'') -> bytes:
    return _HEAD.pack(1 + len(payload), ftype) + payload


def parse_status(payload: bytes) -> Status:
    ready, queued, _, rx, usb, failed, sink, errors = struct.unpack(STATUS_FMT, payload)
    return Status(bool(ready), queued, rx, usb, failed, sink, errors)


class FrameReader:
    def __init__(self):
        self.buf = bytearray()

    def feed(self, data: bytes) -> list[tuple[int, bytes]]:
        self.buf += data
        out = []
        while len(self.buf) >= 4:
            n = int.from_bytes(self.buf[:4], 'little')
            if n == 0 or n > MAX_PAYLOAD + 1:
                raise ValueError(f'bad link frame length {n}')
            if len(self.buf) < 4 + n:
                break
            out.append((self.buf[4], bytes(self.buf[5:4 + n])))
            del self.buf[:4 + n]
        return out
