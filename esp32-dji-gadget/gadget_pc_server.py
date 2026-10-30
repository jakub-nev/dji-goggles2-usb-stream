#!/usr/bin/env python3
"""
gadget_pc_server.py — PC-side companion server for ESP32-S3 DJI Gadget Box

USB-ONLY mode (no WiFi, no TCP).  Communicates with the ESP32-S3 over its
native USB CDC serial port (/dev/ttyACM*).  Relays data bidirectionally:

  - ESP32 → PC (video frames, telemetry, heart beats) → parsed and logged
  - PC → ESP32 (injected video frames, control commands) via Serial.write()

Uses frame structure from Frida analysis of DJI Virtual Flight APK:
  - 11,547 captured frames mapped
  - Raw H.264 at offset 67 (P-Slice NAL units)
  - DUML framing with magic 0x55CC4A57
  - SW_Checksum = XOR, CRC-16 via SW_Alg_Send_Check

Usage:
    python3 gadget_pc_server.py                  # auto-detect /dev/ttyACM*
    python3 gadget_pc_server.py --port /dev/ttyACM0
    python3 gadget_pc_server.py --inject captured_frames.bin
"""

import serial
import struct
import sys
import threading
import time
import argparse
import glob
from collections import deque


# =============================================================================
# Constants from DJI protocol analysis
# =============================================================================

USB_EP_MAX_SIZE = 512  # Bulk endpoint max packet size

# Video frame magic bytes (confirmed in capture-dji-v2.js)
FRAME_MAGIC = b'\x55\xCC\x4A\x57'
DUML_SYNC = 0x55       # DUML framing sync byte

# Heart beat JSON format (from Frida probing AppHeartBeatInfo::fromJson)
HEARTBEAT_STATES = {
    0: "FOREGROUND",
    1: "BACKGROUND",
    10: "UNKNOWN",
}


def find_serial_port() -> str:
    """Auto-detect ESP32-S3 CDC serial port."""
    ports = sorted(glob.glob('/dev/ttyACM*'))
    if not ports:
        print("[server] ERROR: No /dev/ttyACM* device found!")
        print("  Check: ls -la /dev/ttyACM*")
        print("  Try: sudo chmod 660 /dev/ttyACM0")
        sys.exit(1)
    print(f"[server] Using serial port: {ports[0]}")
    return ports[0]


# =============================================================================
# Video Frame Parser
# =============================================================================

class VideoFrameParser:
    """Parse DJI video frames from the captured data stream.

    Frame structure (from Phase 5B deep capture, byte-by-byte through offset 71):

    Offset  Size  Field
    ------  ----  -----
    0       4     Magic: 0x55CC4A57 ('U\\xCCJW')
    2       2     Frame payload size (uint16 LE)
    4       4     Outer timestamp (uint32 LE)
    55-56   2     Frame type discriminator
    67      4     H.264 NAL start code: 0x000001xx (P-Slice confirmed)
    Inner              inner_ts = outer_ts - 61 (constant offset, verified on all frames)
    """

    def __init__(self):
        self.frame_count = 0
        self.total_bytes = 0
        self.frames_by_type = {}
        self._buffer = bytearray()
        self._seeking_magic = True

    def feed(self, data: bytes) -> list:
        """Feed raw bytes and return any complete frames found."""
        self._buffer.extend(data)
        frames = []

        while len(self._buffer) >= 68:  # Minimum frame size (through offset 67)
            if self._seeking_magic:
                idx = self._buffer.find(FRAME_MAGIC)
                if idx == -1:
                    self._buffer.clear()
                    continue
                elif idx > 0:
                    self._buffer = self._buffer[idx:]
                    self._seeking_magic = False

            if len(self._buffer) < 68:
                break

            # Parse frame header
            magic = self._buffer[0:4]
            if magic != FRAME_MAGIC:
                self._buffer = self._buffer[1:]
                continue

            frame_size = struct.unpack_from('<H', self._buffer, 2)[0]
            outer_ts = struct.unpack_from('<I', self._buffer, 4)[0]
            nal_start = self._buffer[67:71]

            # Determine H.264 NAL type from byte at offset 67
            nal_unit_type = nal_start[3] & 0x1F  # NAL unit type = last 5 bits
            slice_type = "P-Slice" if nal_unit_type == 1 else f"Type {nal_unit_type}"

            frame_info = {
                'index': self.frame_count,
                'outer_ts': outer_ts,
                'inner_ts': outer_ts - 61,  # Constant offset proven for all frames
                'frame_size': frame_size,
                'nal_type': slice_type,
                'total_header': bytes(self._buffer[0:67]),
            }

            self.frames_by_type[slice_type] = \
                self.frames_by_type.get(slice_type, 0) + 1
            self.frame_count += 1
            self.total_bytes += frame_size

            # Extract full payload (frame_size bytes starting from magic)
            if len(self._buffer) >= 4 + frame_size:
                payload = bytes(self._buffer[4:4 + frame_size])
                nal_payload = bytes(self._buffer[67:4 + frame_size])

                frames.append({
                    'info': frame_info,
                    'payload': payload,
                    'nal_payload': nal_payload,  # Raw H.264 NAL units
                })

                # Remove consumed bytes
                del self._buffer[0:4 + frame_size]
            else:
                break  # Need more data for full frame

        return frames

    def stats(self) -> str:
        """Return summary statistics."""
        lines = [
            f"Video Frame Parser: {self.frame_count} frames, "
            f"{self.total_bytes / 1024 / 1024:.1f} MB total",
        ]
        if self.frames_by_type:
            lines.append("Frame types:")
            for ftype, count in sorted(self.frames_by_type.items(),
                                       key=lambda x: -x[1]):
                lines.append(f"  {ftype}: {count}")
        return '\n'.join(lines)


# =============================================================================
# Heart Beat Handler
# =============================================================================

class HeartBeatHandler:
    """Parse and generate heart beat packets.

    Format from Frida AppHeartBeatInfo probing:
      JSON:   {"runningState": N}  where N ∈ {0, 1, 10}
      Binary: LE int32 — same encoding as toBytes()
    """

    def __init__(self):
        self.state_count = {}

    def parse_json(self, data: bytes):
        """Try to parse a heart beat JSON packet."""
        try:
            text = data.decode('utf-8', errors='ignore').strip()
            if text.startswith('{') and '"runningState"' in text:
                import re
                match = re.search(r'"runningState":(\d+)', text)
                if match:
                    state = int(match.group(1))
                    state_name = HEARTBEAT_STATES.get(state, f"UNKNOWN({state})")
                    self.state_count[state] = self.state_count.get(state, 0) + 1
                    return {'state': state, 'state_name': state_name}
        except Exception:
            pass
        return None

    def generate(self, state: int = 0) -> tuple:
        """Generate a heart beat packet in both JSON and binary formats.

        Returns: (json_bytes, binary_bytes)
        """
        json_data = f'{{"runningState":{state}}}'.encode('utf-8')
        binary_data = struct.pack('<I', state)  # LE int32
        return json_data, binary_data


# =============================================================================
# Checksum Utilities (from Phase 9/10 analysis)
# =============================================================================

def compute_xor_checksum(data: bytes) -> int:
    """Compute SW_CheckSum — simple 8-bit XOR of all bytes.

    Confirmed by disassembly of DJI APK libdjisdk_jni.so (offset 0x3b81a9):
    SW_CheckSum iterates over data bytes with a simple XOR accumulator.
    This is the checksum at offset +0x1ef9 in control packets.
    """
    result = 0
    for byte in data:
        result ^= byte
    return result


def generate_injected_frame(nal_payload: bytes, outer_ts: int = None) -> bytes:
    """Build a valid DJI video frame from raw H.264 NAL payload.

    Used for frame injection testing (Phase 4+ of development).
    The frame is structured exactly as the goggles expect.

    Args:
        nal_payload: Raw H.264 NAL units (starting with 0x000001 start code)
        outer_ts: Optional timestamp; generates new one if None

    Returns:
        Complete DJI video frame bytes (magic + header + payload)
    """
    if outer_ts is None:
        outer_ts = int(time.time() * 1000) & 0xFFFFFFFF  # ms since epoch

    # Calculate total frame size: magic(4) + size(2) + ts(4) + payload
    payload_len = len(nal_payload) + 63  # 63 bytes before NAL start (offset 0-66)
    total_len = 4 + 2 + payload_len       # magic + size field + rest

    header = bytearray()
    header.extend(FRAME_MAGIC)            # Offset 0-3: magic
    header.extend(struct.pack('<H', payload_len))  # Offset 2-3: frame size (LE)
    header.extend(struct.pack('<I', outer_ts))       # Offset 4-7: timestamp (LE)

    # Zero-fill offsets 8-66 (padding/reserved per our mapping)
    header.extend(b'\x00' * 63)

    return bytes(header) + nal_payload


# =============================================================================
# Frame Injection Queue
# =============================================================================

class InjectQueue:
    """Thread-safe queue for injecting frames back through the gadget."""

    def __init__(self):
        self._frames = deque()
        self._lock = threading.Lock()
        self.injected_count = 0

    def add(self, frame_bytes: bytes):
        """Add a frame to the injection queue."""
        with self._lock:
            self._frames.append(frame_bytes)

    def load_from_file(self, filepath: str):
        """Load captured frames from a binary file for replay.

        Expects the file format used by our Frida capture scripts:
        concatenated DJI video frames (magic + header + payload).
        """
        with open(filepath, 'rb') as f:
            data = f.read()

        # Parse frames using the VideoFrameParser
        parser = VideoFrameParser()
        parsed = parser.feed(data)
        print(f"[inject] Loaded {len(parsed)} frames from {filepath}")

        for frame in parsed:
            self.add(frame['payload'])  # Raw payload (with magic)

    def pop(self) -> bytes | None:
        """Get the next frame to inject, or None if empty."""
        with self._lock:
            if self._frames:
                frame = self._frames.popleft()
                self.injected_count += 1
                return frame
        return None


# =============================================================================
# Serial Server — Communicates with ESP32-S3 over USB CDC
# =============================================================================

class GadgetServer:
    """Serial server that communicates with the ESP32-S3 gadget box."""

    def __init__(self, port: str = None):
        self.port_name = port or find_serial_port()
        self.ser = None
        self._running = False
        self._lock = threading.Lock()

        # Subsystems
        self.frame_parser = VideoFrameParser()
        self.heartbeat_handler = HeartBeatHandler()
        self.inject_queue = InjectQueue()

        # Stats
        self.bytes_received = 0
        self.packet_count = 0
        self.heartbeats_received = 0

    def start(self):
        """Open the serial port and start the data loop."""
        print(f"[server] Opening {self.port_name} at 115200 baud...")
        try:
            self.ser = serial.Serial(
                self.port_name, 115200, timeout=0.1
            )
            # Wait for connection to settle (ESP32 boot delay)
            time.sleep(0.5)
            print(f"[server] Serial port open — awaiting data from ESP32")
            print(f"[server] Press Ctrl+C to stop\n")
        except serial.SerialException as e:
            print(f"[server] ERROR: Cannot open {self.port_name}: {e}")
            sys.exit(1)

        self._running = True

        # Start the main receive/inject loop
        threading.Thread(target=self._receive_loop, daemon=True).start()

    def _receive_loop(self):
        """Main server loop: read serial data and process it."""
        while self._running:
            try:
                data = self.ser.read(4096)  # Read up to 4KB from serial buffer
                if len(data) > 0:
                    self.bytes_received += len(data)
                    self.packet_count += 1
                    self._process_data(data)

                    # Check for frames to inject back through ESP32
                    frame = self.inject_queue.pop()
                    if frame:
                        try:
                            self.ser.write(frame)
                        except serial.SerialException:
                            break

            except serial.SerialException:
                break

        print("[server] Serial connection lost")

    def _process_data(self, data: bytes):
        """Process incoming data from ESP32-S3."""
        i = 0
        buf = bytearray(data)
        while i < len(buf):
            # Look for video frame magic (0x55CC4A57)
            if i + 4 <= len(buf) and bytes(buf[i:i+4]) == FRAME_MAGIC:
                frames = self.frame_parser.feed(bytes(buf[i:]))
                for frame in frames:
                    info = frame['info']
                    nal_size = len(frame['nal_payload'])
                    print(
                        f"[frame #{info['index']}] ts={info['outer_ts']} "
                        f"size={info['frame_size']} B "
                        f"NAL={info['nal_type']} "
                        f"H.264 payload={nal_size} B"
                    )
                # Advance past processed data
                i = len(buf)
                continue

            # Check for heart beat JSON packet
            if buf[i] == ord('{'):
                start = i
                end = buf.find(b'}', start) + 1
                if end > start:
                    json_data = bytes(buf[start:end])
                    result = self.heartbeat_handler.parse_json(json_data)
                    if result:
                        self.heartbeats_received += 1
                        print(
                            f"[hb] runningState={result['state']} "
                            f"({result['state_name']}) "
                            f"[total: {self.heartbeats_received}]"
                        )
                    i = end
                    continue

            i += 1

    def stop(self):
        """Stop the server and close serial port."""
        self._running = False
        if self.ser and self.ser.is_open:
            self.ser.close()

    def stats(self) -> str:
        return (
            f"\n{'='*50}\n"
            f"Gadget Server Stats:\n"
            f"  Port:           {self.port_name}\n"
            f"  Bytes received: {self.bytes_received:,} ({self.bytes_received/1024/1024:.1f} MB)\n"
            f"  Packets:        {self.packet_count:,}\n"
            f"  Heart beats:    {self.heartbeats_received}\n"
            f"  Frames parsed:  {self.frame_parser.frame_count}\n"
            f"  Injected:       {self.inject_queue.injected_count}\n"
            f"  Injection queue:{len(self.inject_queue._frames)} pending\n"
            f"{self.frame_parser.stats()}\n"
            f"{'='*50}"
        )


# =============================================================================
# Frame Replay Mode — Send captured frames to ESP32 for injection
# =============================================================================

def replay_mode(server: GadgetServer, frames_file: str):
    """Send previously-captured video frames back through the gadget.

    Loads frames from our Frida capture and feeds them into the injection queue.
    The server will forward each frame to the ESP32-S3 which sends it to goggles.
    """
    print(f"[replay] Loading frames from {frames_file}...")
    server.inject_queue.load_from_file(frames_file)

    # Also do continuous replay (loop through all frames)
    print("[replay] Starting infinite replay loop... (Ctrl+C to stop)")
    try:
        while server._running:
            frame = server.inject_queue.pop()
            if frame:
                with server._lock:
                    if server.ser and server.ser.is_open:
                        server.ser.write(frame)
            time.sleep(1 / 30)  # ~30fps injection rate
    except KeyboardInterrupt:
        print("[replay] Stopped")


# =============================================================================
# Main
# =============================================================================

def main():
    parser = argparse.ArgumentParser(
        description='DJI Gadget Box PC Server — ESP32-S3 USB CDC relay'
    )
    parser.add_argument('--port', type=str, default=None,
                        help='Serial port (default: auto-detect /dev/ttyACM*)')
    parser.add_argument('--inject', type=str,
                        help='Binary file of captured DJI frames to replay/inject')

    args = parser.parse_args()

    server = GadgetServer(port=args.port)

    # Install signal handler for clean shutdown
    import signal
    def sigint_handler(sig, frame):
        print("\n[server] Shutting down...")
        server.stop()
        print(server.stats())
        sys.exit(0)
    signal.signal(signal.SIGINT, sigint_handler)

    server.start()

    if args.inject:
        replay_mode(server, args.inject)
    else:
        # Just show stats periodically
        try:
            while True:
                time.sleep(10)
                print(server.stats())
        except KeyboardInterrupt:
            server.stop()
            print(server.stats())


if __name__ == '__main__':
    main()
