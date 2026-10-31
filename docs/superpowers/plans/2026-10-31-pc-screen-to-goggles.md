# PC Screen → DJI Goggles 2 (Step One) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Show the live Linux desktop in DJI Goggles 2 through the XIAO ESP32-S3 bridge, within the owner's safety rules.

**Architecture:**
- **PC:** a Python program captures the screen (GNOME ScreenCast portal → PipeWire) and encodes
  H.264 on NVENC with the app's stream settings. It wraps each frame in DJI video packets, using a
  packer proven byte-exact against the app's captured packets, and sends them to the XIAO over TCP.
- **XIAO:** the firmware plays the phone for the goggles and replays the app's session-start and
  keep-alive bytes. It forwards only well-formed video packets to USB, in pieces of at most 8,128
  bytes.
- **Desk rig:** a script on the PC plays the goggles, so every change is tested before it reaches
  them.

**Tech Stack:**
- Python 3.14: stdlib `unittest`, `struct`, `socket`, `termios`; PyGObject with GStreamer 1.28;
  pyusb for the rig.
- GStreamer nvcodec (NVENC) from `gstreamer1.0-plugins-bad`.
- PlatformIO `espressif32@6.5.0` (Arduino-ESP32 2.0.14, TinyUSB) on the Seeed XIAO ESP32-S3.

**Spec:** `docs/superpowers/specs/2026-10-31-pc-screen-to-goggles-design.md`. Read it first; this
plan argues from it. The owner's brief is `QWEN.md`.

## Global Constraints

- Every byte sent to the goggles is either (a) the app's own bytes, unchanged, or (b) a video packet
  built by our packer. Case (b) is allowed only after the owner has reviewed PROTOCOL.md's video
  packet section (Task 3 checkpoint).
- A header field counts as "documented" when either:
  - its meaning is established with evidence; or
  - a stated rule reproduces it exactly in every captured video packet, tagged
    `HYPOTHESIS (unverified)` as to meaning.

  Otherwise: stop and ask the owner.
- Never send firmware-update, reset, calibration, pairing or settings-write commands. No test or
  filler traffic to the goggles. Throughput tests run only against the PC desk rig, and only with
  app bytes.
- XIAO USB IN transfers are at most 8,128 B (127 × 64). A write whose length is a multiple of 64 is
  followed by a ZLP.
- The Wi-Fi name and password live only in `src/bridge_xiao/include/wifi_secrets.h`, which the
  owner writes. They are never printed, logged or copied.
- **Stream settings:**
  - constrained Baseline, level 4.0, 1920×1080, no B-frames, SPS+PPS ahead of every IDR;
  - start near 14 fps and 0.3 MB/s;
  - an IDR at session start, after any skipped frame, and periodically within 12–17 s.
- **PC↔bridge link:** TCP with `TCP_NODELAY`, frames `u32 LE length | u8 type | payload`, where
  length = 1 + len(payload).
- **Notes:**
  - `work/NOTES.md` is append-only and dated.
  - Every protocol fact in `work/PROTOCOL.md` carries evidence (capture file + packet/record index,
    or lib:function), or is marked `HYPOTHESIS (unverified)` or "unknown".
- **APK:** static tools only (Ghidra/rizin). Nothing from it is executed.
- **DJI-derived data** (captures, `session.bin`) stays on this machine. The project isn't a git
  repository, so each task ends by logging to `work/NOTES.md` instead of committing.
- **Desk first:** every change is desk-tested with `work/scripts/fake_goggles.py` before it goes to
  the goggles. Every checkpoint or milestone ends with a report in QWEN.md §6 format and a stop for
  the owner.
- **Python layout:** product code lives under `src/` and is run from there. Tests:
  `cd src && python3 -m unittest discover -s tests -v`. Tests that need captures skip when
  `work/captures/wire-20261031-151408.bin` is missing.

**Facts already verified** on `work/captures/wire-20261031-151408.bin`, all 1,541 app video packets.
Tests pin them:
- Bytes 0–7 are `55 CC 4A 57`, then u16 LE = len − 8, then `00 00`.
- Byte 8 is `0x55`, byte 9 is `0x18`, and u16 LE at 11 = len − 8.
- Byte 31 = DJI crc8 (init 0x77) over bytes 8–30.
- The last 2 bytes are a DJI crc16 (init 0x3692), LE, over bytes 8 to len − 3.
- u16 LE at 55 = len − 69. The H.264 data is bytes 67 to len − 3 and starts with `00 00 00 01`.
- IDR access units are NAL types [7, 8, 5] (9 of them); all others are [1] (1,531). There is no
  AUD or SEI.
- Byte 59 is 1 on a frame's first packet and 0 on a continuation packet.
- The largest packet is 65,473 B.
- After video starts, the app's control writes are only REQ 02→0e 00/00, 02→1c 00/00, 02→2d 00/4f
  and the 1-byte `60`.

## Review Focus

1. **Idle desktop.** pipewiresrc delivers no frames while the screen is idle. Frames must keep
   flowing at the set fps, so the goggles don't time out. Covered by Task 7
   `test_screen_source_has_keepalive_and_videorate` and a desk idle check.
2. **Bridge reboots mid-stream** (goggles unplugged, XIAO loses power). The sender reconnects by
   itself, and the first frame after "ready" is an IDR with the counters restarted. Covered by
   Task 6 `test_reconnects_after_server_closes` and `test_ready_rise_resets_and_requests_idr`, plus a
   desk unplug check.
3. **Link slower than the encoder.** No IDR storm and no growing delay: after a skip, everything up
   to the next IDR is skipped, and IDRs are requested at most once per second. Covered by Task 6
   `test_skip_until_idr_and_rate_limit_requests`.
4. **Desktop not 16:9 or not 1080p.** The output is letterboxed to 1920×1080 with square pixels.
   Covered by Task 7 `test_non_16_9_source_is_letterboxed_to_1080p`.
5. **Video before the session is up.** The bridge discards it and reports not-ready, and the
   sender sends nothing until ready. Covered by Task 5 desk run B and Task 6
   `test_not_ready_sends_nothing`.

---

### Task 1: Notes catch-up

**Files:**
- Modify: `work/NOTES.md` (append only), `work/PROTOCOL.md`

**Interfaces:** Produces the updated PROTOCOL.md sections that Task 3 extends:
- "AOA bulk framing"
- "Session start"
- "Keep-alive"
- "Goggles→app messages"
- "Video packets"

- [ ] **Step 1: Read** `work/NOTES.md`, `work/PROTOCOL.md`, `QWEN.md` §0, and the memory notes in
  `~/.claude/projects/-home-jakub-Documents-dji-virtual-flight/memory/`:
  `wire-capture-findings.md`, `esp32-aoa-test-results.md` and `capture-reanalysis-findings.md`.
- [ ] **Step 2: Append to NOTES.md** dated entries for 2026-10-29 to 2026-10-31. Each fact gets its
  source.
  - Frida Gadget access and `capture_wire.py`.
  - The wire capture's summary (`wire-20261031-151408.log`).
  - `esp32-aoa-test` runs 1–3 with their log files.
  - The ESP32-S3 127-packet root cause (GHWCFG3, `dcd_edpt_xfer` disassembly).
  - The `fake_goggles.py` results.
  - The owner seeing the replayed video.
- [ ] **Step 3: Update PROTOCOL.md.**
  - Add the five sections above, using the facts in Global Constraints, each with its capture/packet
    evidence.
  - Mark the "byte transformation" sections (Phase 5C/6/7 plan items) as superseded, with a dated
    note: video is plain H.264 Baseline inside the packets, with the SPS at byte 71 of IDR packets.
- [ ] **Step 4: Verify.** Run `grep -c 'wire-20261031-151408' work/PROTOCOL.md`.
  Expected: ≥ 5. Every new paragraph names a source or carries `HYPOTHESIS (unverified)`.

### Task 2: New captures (owner + phone)

**Files:**
- Create: `work/captures/wire-<stamp>.bin` and `.log`, two or three of them, using the existing
  `work/scripts/capture_wire.py`.

**Interfaces:** Produces the captures that Tasks 3 and 5 read, through `common.capture.wire_captures()`.

- [ ] **Step 1 (owner):** phone on Wi-Fi, DJI app open, goggles cabled to the phone but not yet in
  Virtual Flight mode. Confirm the phone's IP (`<phone-ip>`).
- [ ] **Step 2: Start the capture.** In the background:
  `cd work/scripts && python3 capture_wire.py [--host IP:27042]`. Stop it only with
  `kill -INT <pid>`, because a forced stop crashed the app once.
- [ ] **Step 3 (owner):**
  1. Switch the goggles to Virtual Flight and keep video running for at least 16 minutes.
  2. Unplug the goggles' cable for 10 s, replug, and wait for video again (a second session start).
  3. Run 2 more minutes, then stop the capture.
- [ ] **Step 4: Verify.** Run `grep 'REQ 02->1c 0b/1a' work/captures/wire-<stamp>.log | tail -1`.
  Expected: the summary line shows count 2. The `.log`'s video second-lines span at least 900 s.
- [ ] **Step 5 (owner, only if the app offers a 60 fps setting):** set it and repeat steps 2–4
  with about 3 minutes of video.
- [ ] **Step 6: Log** the files, durations and app settings to NOTES.md.

### Task 3: Video packet analysis, packer, and CHECKPOINT

**Files:**
- Create:
  - `src/common/__init__.py`, `src/common/capture.py`, `src/common/crc.py`, `src/common/h264.py`,
    `src/common/video.py`
  - `src/tests/__init__.py`, `src/tests/test_h264.py`, `src/tests/test_video.py`
  - `work/scripts/analyze_video_header.py`
- Modify: `work/PROTOCOL.md`. Fill in the "Video packets" table (offset, size, rule or meaning,
  evidence, tag) and add an "App encoder settings" table.

**Interfaces:**

- **Produces `common.capture`:**
  - `CAPTURES: Path` (= repo `work/captures`)
  - `wire_captures() -> list[Path]`
  - `read_wire(path: Path) -> Iterator[tuple[str, int, int, bytes]]` yielding (type 'W'/'R'/'E',
    tid, us, data); DJIWIRE1 format as in `capture_wire.py`
  - `class Stream` with `feed(data: bytes) -> list[tuple[str, bytes]]`; kinds are 'mux', 'duml' and
    'junk', same behaviour as `capture_wire.Stream`
  - `app_video_packets(path: Path) -> list[tuple[int, bytes]]` returning (us, packet) for app→goggles
    mux packets on channel 0x4A
- **Produces `common.crc`:**
  - `crc8(data: bytes, init: int = 0x77) -> int`
  - `crc16(data: bytes, init: int = 0x3692) -> int`

  These are DJI DUML CRCs, the same as `work/scripts/replay_pc_mode.py`.
- **Produces `common.h264`:**
  - `split_nals(data: bytes) -> list[bytes]`: NAL units without start codes
  - `nal_type(nal: bytes) -> int`
  - `is_idr_au(au: bytes) -> bool`
  - `app_layout(au: bytes) -> bytes`: keeps only NAL types 1, 5, 7 and 8, joined with 4-byte start
    codes
  - `parse_sps(nal: bytes) -> dict[str, int]` with keys `profile_idc`, `constraint_flags`,
    `level_idc`, `width`, `height`, `num_ref_frames`, `pic_order_cnt_type`, `frame_mbs_only_flag`
- **Produces `common.video`:**
  - `VIDEO_CHANNEL = 0x4A`
  - `MAX_PACKET = 65473`, unless Step 3 finds a larger app packet in the new captures
  - `TIME_UNITS_PER_SECOND: int`, from Step 3
  - `@dataclass VideoPacket`: one field per PROTOCOL.md table row, snake_case names as in the
    table, plus `h264: bytes`. The time-like field is named `t`.
  - `parse_video_packet(pkt: bytes) -> VideoPacket`: raises `ValueError` if not well-formed
  - `build_video_packet(vp: VideoPacket) -> bytes`: computes both lengths and both CRCs
  - `frames_from_packets(pkts: list[bytes]) -> list[tuple[bytes, VideoPacket]]`: each access unit
    with the header of its first packet
  - `class VideoPacker` with `reset() -> None` and `pack(au: bytes, t: int) -> list[bytes]`. `t` is
    the time-like field's value in `TIME_UNITS_PER_SECOND`.
  - `packet_counter(pkt: bytes) -> int`
  - `is_wellformed_video_packet(pkt: bytes) -> bool`. It checks: len ≥ 71; bytes 0–3 =
    `55 CC 4A 57`; u16 at 4 = len − 8; byte 8 = 0x55; u16 at 11 = len − 8; the crc8 at byte 31;
    and the crc16 at the end.

**Steps:**

- [ ] **Step 1: Write the failing tests for capture and CRC** in `src/tests/test_video.py`:

```python
CAP = CAPTURES / 'wire-20261031-151408.bin'

@unittest.skipUnless(CAP.exists(), 'capture missing')
class CapturedPackets(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.pkts = [p for _, p in app_video_packets(CAP)]

    def test_count(self):
        self.assertEqual(len(self.pkts), 1541)

    def test_known_lengths_and_crcs(self):
        for p in self.pkts:
            self.assertEqual(p[:4], b'\x55\xcc\x4a\x57')
            self.assertEqual(int.from_bytes(p[4:6], 'little'), len(p) - 8)
            self.assertEqual(p[31], crc8(p[8:31]))
            self.assertEqual(int.from_bytes(p[-2:], 'little'), crc16(p[8:-2]))
            self.assertEqual(int.from_bytes(p[55:57], 'little'), len(p) - 69)
```

- [ ] **Step 2: Implement** `common/capture.py` and `common/crc.py`. Port the code from
  `work/scripts/capture_wire.py` and `replay_pc_mode.py`; it's this project's own code. Run the
  tests. Expected: PASS.
- [ ] **Step 3: Write and run the header analyzer.**
  - Write `work/scripts/analyze_video_header.py` (`python3 analyze_video_header.py [captures…]`,
    default: all wire captures). For every byte offset 8–66, and for u16/u32 LE at each offset, it
    prints the best rule that matches every packet: constant; equals len − k; +1 per packet;
    linear in capture time (slope per second, max residual); crc8 over 8..k; equals another offset;
    or "NO RULE" with the top values.
  - Run it.
  - Write the PROTOCOL.md "Video packets" table from its output. Each row gives the rule, evidence
    (capture + packet count) and tag.
  - Set `TIME_UNITS_PER_SECOND` from the time-like field's slope.
  - **If any offset prints "NO RULE", or no field is time-like: STOP and report to the owner.**
- [ ] **Step 4: Write failing tests** in `src/tests/test_h264.py`:
  - `test_split_nals_on_app_idr`: NAL types of the first captured access unit == [7, 8, 5].
  - `test_app_sps`: `parse_sps(sps)` gives `profile_idc` 66, `level_idc` 40, `width` 1920,
    `height` 1080.
  - `test_is_idr_au`: True for the first AU, False for the second.
  - `test_app_layout_drops_sei_and_aud`: `app_layout(b'\0\0\0\x01\x09\xf0' + idr_au)` == `idr_au`.

  Copy the SPS fields that `parse_sps` returns into PROTOCOL.md's "App encoder settings" table.
- [ ] **Step 5: Implement** `common/h264.py` (exp-Golomb SPS parser, frame cropping applied to the
  width and height). Run `test_h264`. Expected: PASS.
- [ ] **Step 6: Write failing tests** in `test_video.py`:
  - `test_roundtrip_every_packet`: for every path in `wire_captures()` and every packet `p`,
    `build_video_packet(parse_video_packet(p)) == p`.
  - `test_packer_reproduces_every_session`:
    1. For every capture, split its packets into sessions where `packet_counter` returns to the
       first session's starting value.
    2. Per session: `packer.reset()`, then
       `[q for au, hdr in frames_from_packets(s) for q in packer.pack(au, hdr.t)] == s`.
  - `test_time_field_rate`: over `CAP`, the least-squares slope of the time field against capture
    seconds is within 2% of `TIME_UNITS_PER_SECOND`.
  - `test_wellformed`: True for every captured packet; False for `p[:2] + b'\x49' + p[3:]`, for
    `p[:-1]`, and for `p` with byte 40 flipped (CRC mismatch).
- [ ] **Step 7: Implement** `common/video.py` with the table's rules. Frames split like the app:
  payload chunks so that no packet exceeds `MAX_PACKET`; byte 59 and bytes 36–37 per the table. Run
  all tests. Expected: PASS.
- [ ] **Step 8: Read the app's framing code (alongside; this doesn't block Step 9).** Using Ghidra
  or rizin on `work/extracted` (nothing executed), start from `libunrealbridge.so`
  `ServiceportAsyncIO::Write` and the `libdjisdk_datalink.so` send path. Where code confirms a rule,
  change that row's tag to an established meaning with lib:function evidence.
- [ ] **Step 9: CHECKPOINT.** Write a QWEN.md §6 report covering the video table and the test
  results. **Stop. Nothing generated goes to the goggles until the owner approves.**
- [ ] **Step 10: Log** to NOTES.md.

### Task 4: Bridge link layer and link measurements (desk only)

**Files:**
- Create:
  - `src/bridge_xiao/platformio.ini`. Env `xiao` copies `esp32-aoa-test/platformio.ini` (no
    `extra_scripts` yet). Env `linktest` extends it with `-DLINKTEST=1`.
  - `src/bridge_xiao/partitions.csv`, the spike's layout with the data partition renamed `session`,
    subtype `0x41`, at `0x200000`, size `0x600000`.
  - `src/bridge_xiao/include/wifi_secrets.example.h`
  - `src/bridge_xiao/src/link_proto.h`, `src/bridge_xiao/src/pc_link.h`,
    `src/bridge_xiao/src/pc_link.cpp`, `src/bridge_xiao/src/main.cpp`
  - `src/common/link.py`, `src/tests/test_link.py`, `src/tools/__init__.py`, `src/tools/linktest.py`

**Interfaces:**

- **Produces `common.link`:**
  - `PORT = 5700`, `MDNS_NAME = 'goggles-bridge'`
  - `VIDEO = 0x01`, `ECHO = 0x02`, `SINK = 0x03`, `UART_BAUD = 0x04`, `STATUS = 0x81`,
    `ECHO_REPLY = 0x82`, `NEED_KEYFRAME = 0x83`
  - `MAX_PAYLOAD = 65543`
  - `encode_frame(ftype: int, payload: bytes = b'') -> bytes`
  - `class FrameReader` with `feed(data: bytes) -> list[tuple[int, bytes]]`. Raises `ValueError` when
    the length field is 0 or > `MAX_PAYLOAD + 1`.
  - `STATUS_FMT = '<BBHIIIII'`
  - `@dataclass Status(ready: bool, queued: int, rx_bytes: int, usb_video_bytes: int, usb_failed: int, sink_bytes: int, sink_errors: int)`.
    The reserved u16 is dropped.
  - `parse_status(payload: bytes) -> Status`
- **Produces `link_proto.h`:** the same constants (`LINK_PORT`, `FT_VIDEO` … `FT_NEED_KEYFRAME`,
  `LINK_MAX_PAYLOAD`), plus
  `struct __attribute__((packed)) LinkStatus { uint8_t ready, queued; uint16_t reserved; uint32_t rx_bytes, usb_video_bytes, usb_failed, sink_bytes, sink_errors; };`
- **Produces `pc_link.h`:**
  - `struct LinkHooks { bool (*video)(const uint8_t *p, uint32_t n); void (*status)(LinkStatus &s); void (*uart_baud)(uint32_t baud); };`
  - `void pc_link_begin(const LinkHooks &h);`. It starts Wi-Fi as a station from `wifi_secrets.h`
    (`#error` if missing) with `WIFI_PS_NONE`, mDNS `goggles-bridge`, a TCP server on `LINK_PORT`
    that serves one client at a time with `TCP_NODELAY`, and a task.
  - `void pc_link_need_keyframe();` sends at most one NEED_KEYFRAME per 500 ms.
  - pc_link fills `sink_bytes` and `sink_errors` itself. It sends STATUS every 200 ms and answers
    ECHO with ECHO_REPLY carrying the same payload.
  - Frame parsing and dispatch sit in `void link_serve(const LinkIo &io)`, with
    `struct LinkIo { int (*read)(uint8_t *buf, size_t max); bool (*write)(const uint8_t *buf, size_t n); };`.
    The TCP client is one `LinkIo`, so a UART transport (spec §6.2 fallback) can replace it without
    touching the parsing.
  - It logs the IP and RSSI, never the credentials.
- **Produces `tools.linktest`:** `cd src && python3 -m tools.linktest --bridge goggles-bridge.local --seconds 60 [--uart /dev/ttyACM0 --baud 3000000]`.
  - Echo: at 100 Hz with a 16-byte payload (sequence number and send time in ns); prints RTT p50,
    p99 and max.
  - Wi-Fi sink: 32 KB SINK frames as fast as possible; MB/s taken from STATUS `sink_bytes` deltas.
  - With `--uart`: sends UART_BAUD, opens the adapter with `termios` at the baud, and writes the byte
    pattern `i & 0xFF`. The UART rate comes from `sink_bytes`, and `sink_errors` must stay at 0.
  - Writes `work/captures/linktest-<stamp>.txt`.

**Steps:**

- [ ] **Step 1: Write failing tests** in `src/tests/test_link.py`:

```python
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
```

- [ ] **Step 2: Implement** `common/link.py`. Run `test_link`. Expected: PASS.
- [ ] **Step 3: Implement the linktest firmware.** Write `link_proto.h`, `pc_link.*` and a
  `main.cpp` whose `LINKTEST` build:
  - leaves USB unused;
  - uses UART0 as the sink: RX on D7/GPIO44 at the baud from UART_BAUD, checking the `i & 0xFF`
    pattern;
  - provides hooks with `video` returning false.

  Run `cd src/bridge_xiao && pio run -e linktest`. Expected: SUCCESS.
- [ ] **Step 4 (owner):**
  1. Copy `include/wifi_secrets.example.h` to `include/wifi_secrets.h` and fill it in.
  2. Wire the adapter's TX to XIAO D7. The adapter must be set to 3.3 V logic.
  3. Put the XIAO in bootloader mode (hold BOOT and plug it in).
- [ ] **Step 5: Flash and measure.**
  1. Run `pio run -e linktest -t upload --upload-port /dev/ttyACM1`. The owner then replugs the
     XIAO normally into the PC.
  2. Run linktest for 60 s on Wi-Fi only, then with `--uart` at 3000000, then at 4000000.
  3. Expected: a results file with RTT percentiles and MB/s for each link.
- [ ] **Step 6: Decide.** Wi-Fi is kept if its sink MB/s is greater than the best clean UART MB/s
  (`sink_errors` = 0) **and** the echo RTT p99 is ≤ 50 ms. **If Wi-Fi loses: STOP and report.** The
  plan then gains a UART transport task.
- [ ] **Step 7: Log** the numbers and the decision to NOTES.md.

### Task 5: Bridge firmware — session, keep-alive, forwarding; app video through the bridge

**Files:**
- Create:
  - `src/bridge_xiao/src/aoa_usb.h`, `src/bridge_xiao/src/aoa_usb.cpp`
  - `src/bridge_xiao/src/session.h`, `src/bridge_xiao/src/session.cpp`
  - `src/bridge_xiao/src/video_queue.h`, `src/bridge_xiao/src/video_queue.cpp`
  - `src/bridge_xiao/src/dji_crc.h`, `src/bridge_xiao/src/dji_crc.cpp`
  - `src/bridge_xiao/upload_session.py`
  - `src/tools/make_session.py`, `src/tools/push_capture.py`
  - `src/tests/test_make_session.py`
- Modify:
  - `src/bridge_xiao/src/main.cpp` (the full bridge in env `xiao`)
  - `src/bridge_xiao/platformio.ini` (`extra_scripts = upload_session.py`)
  - `src/common/capture.py`
  - `work/scripts/fake_goggles.py`

**Interfaces:**

- **Consumes:** `common.capture`, `common.crc`, `common.video.is_wellformed_video_packet`,
  `packet_counter` (Task 3); `common.link` and `pc_link.h` (Task 4).
- **Produces `common.capture`:** `app_writes(path: Path) -> list[tuple[int, bytes]]` returning
  (us, data) for every 'W' record.
- **Produces `session.bin` "AOASESS1":**
  - Header: `b'AOASESS1' + struct.pack('<III', start_count, keep_count, keep_period_us)`.
  - Then `start_count` records, then `keep_count` records.
  - The record format is AOACLIP2's: `<BBBBII>` (kind, a, b, c, t_us, len) + data, zero-padded to 4.
    Kind `'W'` is a write. Kind `'G'` is a gate with `a/b/c` = trigger src/set/id and data
    `<B3xI>` (want_ack, wait_from).
  - Keep records are `'W'` with `t_us` counted from the first keep record.
- **Produces `tools.make_session`:** `build_session(cap: Path) -> bytes`. CLI:
  `cd src && python3 -m tools.make_session [capture] [-o bridge_xiao/session.bin]`. The default is
  the longest wire capture.
  - **Start part:** the app's writes from the first one up to, not including, the first write with
    a video packet. Gate 1 goes before the write holding REQ 02→3c 00/ff (trigger ACK 1c 00/00,
    wait_from 0). Gate 2 goes before the write holding REQ 02→1c 0b/1a (trigger REQ 1c 0b/51,
    wait_from = the record after the 02→bc 00/4f write). Same as `work/scripts/make_clip.py`.
  - **Keep part:** the app's control packets from its first video write up to the next session
    start or the end of the capture, bytes unchanged.
    - A control-only write stays one record.
    - Control packets taken out of a mixed write become one record at that write's time.
    - `keep_period_us` = the last keep `t_us` + the median gap between keep records.
  - Exits with an error if the keep part contains anything besides REQ 02→0e 00/00, 02→1c 00/00,
    02→2d 00/4f and junk `60`, or if the output exceeds `0x600000`.
- **Produces `aoa_usb.h`:**
  - `void aoa_usb_begin();`: phone/accessory switching through the RTC flag and the 8 s fallback, as
    in the spike
  - `bool aoa_usb_is_accessory();`, `bool aoa_usb_open();`
  - `bool aoa_usb_send(const uint8_t *buf, uint32_t len);`: blocking; 8,128-byte pieces plus the ZLP
    rule; counts transfers whose result isn't `XFER_RESULT_SUCCESS`
  - `size_t aoa_usb_read(uint8_t *buf, size_t max, TickType_t wait);`
  - `uint32_t aoa_usb_failed();`, `uint32_t aoa_usb_bytes();`
- **Produces `video_queue.h`:**
  - `VIDEO_QUEUE_SLOTS 2`
  - `void vq_begin();`
  - `bool vq_push(const uint8_t *p, uint32_t n, TickType_t wait);`
  - `bool vq_peek(const uint8_t **p, uint32_t *n, TickType_t wait);`
  - `void vq_pop();`, `void vq_clear();`, `uint8_t vq_count();`
- **Produces `session.h`:**
  - `bool session_load();`, `void session_start_task();`, `bool session_ready();`
  - **The writer loop:**
    1. It runs the start part with gates (the spike's player logic). After the last start record,
       `session_ready` becomes true.
    2. Then it loops: send the keep record if it's due, otherwise one queued video packet, otherwise
       wait until the next keep record is due or a packet arrives.
    3. It never splits a packet.
    4. On USB close, it clears ready and the queue.
- **Produces `dji_crc.h`:**
  - `uint8_t dji_crc8(const uint8_t *p, size_t n);`
  - `uint16_t dji_crc16(const uint8_t *p, size_t n);`
  - `bool video_packet_wellformed(const uint8_t *p, uint32_t n);`, with the same checks as the
    Python version.
- **Bridge video hook:**
  - A packet that is well-formed while the session is ready goes to `vq_push(…, portMAX_DELAY)`.
    While the queue is full, pc_link stops reading TCP.
  - Otherwise the packet is dropped and logged, and `pc_link_need_keyframe()` is called.
- **Produces `tools.push_capture`:**
  `cd src && python3 -m tools.push_capture [--bridge goggles-bridge.local] [--capture PATH] [--fast] [--seconds N] [--malformed-test]`.
  - It waits for STATUS ready, then sends the capture's app video packets as VIDEO frames, starting
    at the first IDR (counter 0). It keeps the recorded timing, or goes as fast as the bridge accepts
    with `--fast`.
  - When ready falls and rises again, it restarts from the first IDR.
  - `--malformed-test` sends one packet with byte 40 flipped and one with channel 0x49, then expects
    two NEED_KEYFRAME.
- **Modifies `fake_goggles.py`:**
  - The app-packet hashes now cover the union of all wire captures:
    `from_captures(caps: list[Path]) -> tuple[dict[str, bytes], set[bytes]]` replaces
    `from_capture`, returning the trigger bytes from the first capture and the hashes from all of
    them.
  - `--generated`: video packets are checked by `build_video_packet(parse_video_packet(p)) == p`
    instead of by hash.
  - `--save-h264 PATH`: writes each packet's H.264 bytes, in order.
  - `--pc-timing PATH`: joins its receive times with the sender's `"{counter} {monotonic_ns}"` lines
    and prints the delay p50, p99 and max.
  - It prints the first keyframe's counter of every session.

**Steps:**

- [ ] **Step 1: Write the failing test** in `src/tests/test_make_session.py`:

```python
def test_session_from_first_capture(self):
    blob = build_session(CAPTURES / 'wire-20261031-151408.bin')
    start_count, keep_count, period = struct.unpack_from('<III', blob, 8)
    self.assertEqual(blob[:8], b'AOASESS1')
    self.assertEqual(start_count, 78)                          # 76 app writes + 2 gates, as clip.bin
    recs = parse_records(blob)                                 # test helper: list of (kind, a, b, c, t_us, data)
    self.assertEqual(recs[70][:4], (ord('G'), 0x1C, 0x00, 0x00))
    self.assertEqual(struct.unpack('<B3xI', recs[70][5]), (1, 0))
    self.assertEqual(recs[75][:4], (ord('G'), 0x1C, 0x0B, 0x51))
    self.assertEqual(struct.unpack('<B3xI', recs[75][5]), (0, 73))
    self.assertGreater(keep_count, 0)
    self.assertLess(len(blob), 0x600000)
    allowed = {'REQ 02->0e 00/00', 'REQ 02->1c 00/00', 'REQ 02->2d 00/4f', 'junk 60'}
    for rec in recs[start_count:]:
        self.assertLessEqual(set(labels(rec[5])), allowed)     # labels = make_clip.packets equivalent
```

- [ ] **Step 2: Implement** `capture.app_writes` and `tools/make_session.py`. Run the test.
  Expected: PASS. Build `src/bridge_xiao/session.bin` from the longest capture.
- [ ] **Step 3: Write the full bridge.**
  - Port the spike into `aoa_usb`, `session`, `video_queue` and `dji_crc`. Write `main.cpp`
    (env `xiao`): session load, AOA, and pc_link with the video and status hooks, started in
    accessory mode only.
  - Keep the spike's log line format. Add `ready`, `wifi`, `client`, `rx kB/s`, `usb kB/s`,
    `queue`, `failed` and `keep sent` to it.
  - Write `upload_session.py` (target `uploadsession`, writing `session.bin` at `0x200000`; same
    pattern as `esp32-aoa-test/upload_clip.py`).
  - Run `pio run -e xiao`. Expected: SUCCESS.
- [ ] **Step 4: Update `fake_goggles.py`** as described in Interfaces. Run
  `python3 -c "import fake_goggles as f; from replay_pc_mode import CAPTURES; print(len(f.from_captures(sorted(CAPTURES.glob('wire-*.bin')))[1]))"`
  from `work/scripts`.
  Expected: more hashes than the 2,298 from the single capture.
- [ ] **Step 5: Flash.** The owner puts the XIAO in BOOT mode. Run
  `pio run -e xiao -t uploadsession --upload-port /dev/ttyACM1`, then `-t upload`. The owner replugs
  the XIAO into the PC normally. Start the serial log on the adapter port.
- [ ] **Step 6: Desk runs.** Each run saves its rig output to `work/captures/fake-goggles-*.txt`.
  - **A** (60 s, no sender): both gates open; REQ 02→0e/1c/2d counts > 0 after ready; no video;
    "every packet matches one the app wrote".
  - **B:** start `push_capture` before plugging in the XIAO. It waits and sends nothing; the bridge
    log shows no video before ready. After ready, run `push_capture --malformed-test`: it reports 2
    NEED_KEYFRAME, and the rig reports no foreign packet.
  - **C** (120 s, recorded timing): every packet matches the app; frames ≈ 13.5 × seconds ± 10%;
    longest pause < 0.5 s; bridge `failed` = 0.
  - **D** (30 s, `--fast`): record the rig's kB/s. Set the step-one defaults to `--fps 14` and
    `--kbps min(2400, floor(0.7 × kB/s × 8))`.
- [ ] **Step 7 (owner): goggles run.** XIAO into the goggles, Virtual Flight mode, and
  `push_capture` at recorded timing, which sends the app's bytes unchanged. Expected: the app's
  video appears through the new bridge. Keep the serial log.
- [ ] **Step 8: Log and report.** Write to NOTES.md, then a §6 report for the bridge milestone.

### Task 6: PC sender with a test pattern; the test-pattern milestone

Requires the Task 3 checkpoint approval before Step 8.

**Files:**
- Create:
  - `src/pc_sender/__init__.py`, `src/pc_sender/__main__.py`, `src/pc_sender/encode.py`,
    `src/pc_sender/link_client.py`, `src/pc_sender/flow.py`
  - `src/tests/test_flow.py`, `src/tests/test_link_client.py`, `src/tests/test_encode.py`

**Interfaces:**

- **Consumes:** `common.video.VideoPacker`, `packet_counter`, `TIME_UNITS_PER_SECOND`;
  `common.h264.is_idr_au`, `app_layout`, `split_nals`, `parse_sps`; `common.link`.
- **Produces `flow.FlowControl(idr_request_interval_s: float = 1.0)`:**
  - `reset(now: float) -> bool`: marks "waiting for IDR" and returns True if an IDR may be requested
    now (rate-limited).
  - `decide(ready: bool, is_idr: bool, can_send: bool, now: float) -> tuple[bool, bool]` returns
    (send, request_idr). The rules, in order:
    1. Not ready → (False, False).
    2. Waiting and not an IDR → (False, rate-limited request).
    3. Can't send → skip, set waiting → (False, rate-limited request).
    4. Otherwise (True, False); an IDR clears waiting.
  - It starts out waiting.
- **Produces `link_client.LinkClient(host: str, port: int = PORT, sndbuf: int = 32768)`:**
  - attributes `connected: bool` and `status: Status | None`
  - `poll(now: float) -> None`: when down, connects at most once per second; flushes pending bytes;
    reads frames
  - `can_send() -> bool`: False while any byte of the previous frame is unsent
  - `send_frame(packets: list[bytes]) -> None`: one VIDEO frame per packet
  - `take_need_keyframe() -> bool`
  - On disconnect, `status` becomes None and pending bytes are dropped.
- **Produces `encode`:**
  - `pipeline_description(source: str, fps: int, kbps: int, gop_frames: int, pw_fd: int | None = None, pw_node: int | None = None) -> str`.
    `source` is `'test'`, `'screen'` (Task 7), or `'gst:<source description>'` for tests.
  - `class Encoder(description: str)` with `start()`, `stop()`, `force_idr()` (a force-key-unit
    event) and `pull(timeout_s: float) -> tuple[bytes, int] | None` returning (AU, pts_ns).
  - **The pipeline pinned:**
    1. The source; the `test` source is `videotestsrc is-live=true pattern=ball`.
    2. `videorate ! video/x-raw,framerate={fps}/1 ! videoconvert ! videoscale add-borders=true ! video/x-raw,width=1920,height=1080,pixel-aspect-ratio=1/1`
    3. The NVENC H.264 element that `gst-inspect-1.0 nvcodec` lists, with its lowest-latency
       preset/tune, `bframes=0`, CBR at `kbps`, and `gop-size=gop_frames`.
    4. `video/x-h264,profile=constrained-baseline,stream-format=byte-stream,alignment=au`
    5. `h264parse config-interval=-1`
    6. `appsink name=out sync=false max-buffers=2 drop=false`
- **Produces the CLI:**
  `cd src && python3 -m pc_sender --source {test,screen} [--bridge goggles-bridge.local] [--port 5700] [--fps 14] [--kbps <Task 5 value>] [--gop-seconds 15] [--timing-log PATH] [--seconds N]`.
  - When ready rises: `packer.reset()`, and `force_idr()` if `flow.reset(now)` returns True.
  - NEED_KEYFRAME: the same handling as a ready rise.
  - Every AU first passes through `app_layout`.
  - `t` comes from `pts_ns` in `TIME_UNITS_PER_SECOND`.
  - It writes one timing-log line per packet.
  - Once a second it prints: fps sent, kB/s, skipped, IDR requests, the bridge's ready/queued, and
    USB kB/s.

**Steps:**

- [ ] **Step 1 (owner):** `sudo apt install gstreamer1.0-plugins-bad`. Verify with
  `gst-inspect-1.0 nvcodec | grep -E 'h264enc|h264dec'`. Expected: an NVENC H.264 encoder and
  `nvh264dec`.
- [ ] **Step 2: Write failing tests** in `src/tests/test_flow.py`:

```python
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
```

- [ ] **Step 3: Implement** `flow.py`. Run `test_flow`. Expected: PASS.
- [ ] **Step 4: Write failing tests** in `src/tests/test_link_client.py`, against a local TCP server
  thread on `127.0.0.1:0`:
  - `test_sends_frames_and_reads_status`: the server receives VIDEO payloads equal to the packets;
    the server sends `STATUS` with ready=1; after `poll`, `status.ready` is True.
  - `test_can_send_false_while_previous_frame_pending`: the server never reads, and the client gets
    a 1 MB frame; after `poll`, `can_send()` is False.
  - `test_reconnects_after_server_closes`: the server closes the connection and accepts again;
    within 3 s of polling, `connected` is True again, with `status` None in between.
  - `test_need_keyframe`: the server sends NEED_KEYFRAME; `take_need_keyframe()` returns True once,
    then False.
- [ ] **Step 5: Implement** `link_client.py` (non-blocking socket, `TCP_NODELAY`, `SO_SNDBUF`).
  Run the tests. Expected: PASS.
- [ ] **Step 6: Write failing tests** in `src/tests/test_encode.py`, skipped unless the NVENC element
  exists:
  - `test_description_has_settings`: `pipeline_description('test', 14, 2400, 210)` contains
    `bframes=0`, `gop-size=210`, `config-interval=-1`, `constrained-baseline` and
    `width=1920,height=1080`.
  - `test_encoded_stream_matches_app_layout`: run 3 s of `test`. After `app_layout`, the first AU's
    NAL types are [7, 8, 5] and every non-IDR AU is [1]. `parse_sps` gives profile_idc 66,
    level_idc 40, 1920×1080.
  - `test_force_idr`: after `force_idr()`, an IDR arrives within 3 AUs.
- [ ] **Step 7: Implement** `encode.py` and `__main__.py`. Run all tests. Expected: PASS.
- [ ] **Step 8: Desk run (60 s).**
  1. Run `python3 -m pc_sender --source test --timing-log /tmp/...` (scratch path), with the bridge
     and `fake_goggles.py --generated --save-h264 <scratch>/test.h264 --pc-timing <log>`.
  2. Expected: every video packet round-trips and the first keyframe counter is 0;
     `gst-launch-1.0 filesrc location=<scratch>/test.h264 ! h264parse ! nvh264dec ! fakesink` exits
     0; the delay p99 is printed; fps is steady.
  3. Then unplug the XIAO for 10 s and replug. The sender logs the disconnect and reconnects on its
     own, and the rig (restarted) shows the next session starting at keyframe counter 0.
- [ ] **Step 9 (owner, only after the Task 3 approval): goggles.** The XIAO goes into the goggles,
  with `python3 -m pc_sender --source test`. **Milestone:** the moving test pattern appears. Keep
  the serial log and the sender stats.
- [ ] **Step 10: Log and report.** Write to NOTES.md, then a §6 report.

### Task 7: The desktop in the goggles and the 10-minute run

**Files:**
- Create: `src/pc_sender/portal.py`
- Modify: `src/pc_sender/encode.py` (the `screen` source), `src/pc_sender/__main__.py`
  (`--source screen`), `src/tests/test_encode.py`

**Interfaces:**

- **Consumes:** `encode.pipeline_description` and `Encoder` (Task 6).
- **Produces `portal.open_screencast(token_path: Path = Path.home() / '.config/goggles-bridge/screencast-token') -> tuple[int, int]`:**
  - It returns (pw_fd, node_id) through `org.freedesktop.portal.ScreenCast`, using Gio D-Bus:
    CreateSession → SelectSources (types=1 monitor, multiple=False, cursor_mode=2 embedded,
    persist_mode=2, restore_token if one is saved) → Start → OpenPipeWireRemote.
  - It saves the new restore token.
  - It raises `RuntimeError` if the user cancels.
- **The screen source:**
  `pipewiresrc fd={pw_fd} path={node} do-timestamp=true keepalive-time={max(1, 1000 // fps)} always-copy=true`

**Steps:**

- [ ] **Step 1: Write failing tests** in `test_encode.py`:
  - `test_screen_source_has_keepalive_and_videorate`:
    `pipeline_description('screen', 14, 2400, 210, pw_fd=3, pw_node=42)` contains
    `keepalive-time=71`, `videorate` and `framerate=14/1`.
  - `test_non_16_9_source_is_letterboxed_to_1080p`: run 2 s of
    `'gst:videotestsrc is-live=true ! video/x-raw,width=2560,height=1080'`. The first SPS parses to
    1920×1080, and the description contains `add-borders=true`.
- [ ] **Step 2: Implement** `portal.py` and the `screen` source. Run all tests. Expected: PASS.
- [ ] **Step 3: Desk run.**
  1. Run `python3 -m pc_sender --source screen` with the rig, for 2 minutes. The owner clicks
     "Share" once. Move windows, then leave the desktop idle for 60 s.
  2. Expected: the rig's fps stays at the set rate while idle, every packet round-trips, and the
     delay p99 stays flat between the first and last minute.
  3. Run it a second time. Expected: no "Share" prompt, thanks to the restore token.
- [ ] **Step 4 (owner): goggles.** The XIAO goes into the goggles, with `--source screen`.
  **Milestone (goal 1):** moving a window on the PC moves it in the goggles.
- [ ] **Step 5 (owner): a 10-minute run**, with the serial log and sender stats saved to
  `work/captures/`.
  - **Pass:** no freeze; the bridge's `queued` ≤ 2 and `failed` = 0 throughout; the skipped count
    doesn't keep climbing; the owner notices no growing lag.
  - Optional: glass-to-glass delay, by filming a millisecond timer on the PC next to the goggles'
    lens (QWEN.md 6.6).
- [ ] **Step 6: Final step-one report** in §6 format (goals 1–3 with evidence), plus a NOTES.md entry.
