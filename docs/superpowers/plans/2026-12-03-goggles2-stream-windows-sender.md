# Goggles 2 Stream, part 1: Windows sender to first picture — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A Rust command-line sender on Windows that captures a window or monitor, encodes it on NVENC without leaving the GPU, and streams it over USB to stock DJI Goggles 2, logging its own capture-to-USB delay.

**Architecture:**
- A platform-free library crate `goggles` holds the protocol: checksums, DUML v1, the video packetizer, H.264 helpers, the handshake/heartbeat session and flow control. It is a port of `src/pc_sender` (Python), checked against golden vectors that the Python code generates.
- A Windows binary crate `goggles-stream` adds USB (nusb on WinUSB), Windows Graphics Capture, a D3D11 video processor (scale, letterbox and BGRA→NV12 on the GPU), and NVENC fed D3D11 textures.
- One thread runs capture → convert → encode → send at a fixed fps tick, with nothing queued. A reader thread drains the goggles' bulk IN.

**Scope:** part 1 of 3.
- Part 2: the app window, tray and settings, the one-click WinUSB setup, the DJI Assistant (libusb0) path and the installer.
- Part 3: Linux.

Until part 2, the driver on the developer PC is bound once with Zadig (Task 4). That is a developer step, not the pilot's.

**Tech Stack:**
- Rust stable (MSVC toolchain, edition 2024), Cargo workspace.
- `nusb` (USB, WinUSB) and `windows` (D3D11, DXGI, WinRT Graphics.Capture, Win32).
- `libloading` (for `nvEncodeAPI64.dll`).
- NVENC API from FFmpeg's `nv-codec-headers` tag `n12.1.14.0` (MIT), through bindgen output that is committed.
- Python 3 (Windows) only to generate golden vectors.

**Spec:** `docs/superpowers/specs/2026-12-03-goggles2-stream-app-design.md`. Read it first; it is approved as of 2026-12-03. Protocol background: `work/NOTES.md` (2026-12-03 entry), reference code `src/pc_sender/usb_link.py`, `flow.py`, `src/common/h264.py`, `crc.py`.

## Global Constraints

- **Licence:** GPL-3.0-or-later. Every dependency must be GPL-compatible (MIT, Apache-2.0, ISC, BSD, LGPL). No DJI binary, firmware or app code in the repo. `work/captures/` (DJI-derived) stays out of git. Golden vectors come from our Python code on synthetic input only.
- **Device:** goggles `2ca3:0020`, interface 4 (class ff/43/01), bulk OUT `0x04`, bulk IN `0x85`. The PC is the USB host (USB-A to USB-C cable).
- **DUML:** the PC is `0x2A`, the goggles `0x1C` and `0x3C`.
  - Heartbeat `00/00` → 1C every 0.5 s, payload `000020000000`.
  - Identity `00/ff` → 3C, payload `00`.
  - Simulator mode `0b/1a` → 1C, payload `01010000`.
  - The session is up when `0b/1a` is answered with status `00`.
  - Video: v1 `0b/53` from 2A to 3C, ack 0, pieces ≤ 978 bytes, each behind the 32-byte video header.
  - One u16 sequence counter is shared by control and video.
- **Frame cap:** a frame over **56,000 bytes** is never sent. Skip it, request an IDR, and send nothing until that IDR.
- **No queue:** send each frame as soon as it's encoded; never let frames queue up behind the sender. IDR requests at most once per second.
- **Stream:** H.264 constrained Baseline, 1920×1080, no B-frames, one slice, **one reference frame**, SPS/PPS before every IDR, 100 fps, 25,000 kbit/s CBR, VBV of one frame (`kbps*1000/fps` bits), an IDR every 15 s plus on demand.
- **GPU only:** capture, scaling, letterboxing and colour conversion stay on the GPU. No CPU readback on the frame path.
- **Disk:** no disk writes on the frame path. The per-frame trace is off by default and is written by another thread, never blocking.
- **Targets:** Windows 10/11 x64, NVIDIA GPUs only. AMD and Intel encoders and macOS are out of scope.
- **Errors:** no error crates. Windows calls use `windows::core::Result`; module boundaries return `Result<T, String>` with a message a pilot could read.
- **Notes:** `work/NOTES.md` is append-only and dated, and every claim carries its evidence (log file or test).
- **Tests:** `cargo test --workspace`. GPU, capture and USB tests live in `goggles-stream` and need this PC (RTX 3080, a desktop session). The goggles are needed only where a step says so.

## Review Focus

1. **The captured window is closed or minimized mid-flight.** If closed, the capture reports it and the sender stops with "the captured window was closed". If minimized, frames stop, the stream keeps repeating the last picture, and nothing errors. Pinned by Task 5 `window_resize_minimize_close`.
2. **The source size changes mid-stream** (window resize, resolution change). The next frames arrive at the new size and are letterboxed correctly, with no restart. Pinned by Task 5 `window_resize_minimize_close` and Task 6 `size_change_rebuilds_processor`.
3. **Every IDR is oversize** (busy scene). No P-frame is sent before an IDR that fits, IDR requests stay ≤ 1/s, and nothing over 56,000 bytes reaches USB. Pinned by Task 2 `oversize_idr_is_not_sent_and_requests_are_rate_limited` and Task 3 `frame_cap_is_56000_inclusive`.
4. **Counter wraparound** (the u16 sequence wraps every ~20 s at 100 fps). It wraps to 0 inside a frame without breaking it; `piece_no` wraps at 2³²; `t` is Unix ms as a signed 32-bit value. Pinned by Task 1 golden `au_3072_seq65534` and `vh_wrap`.
5. **The goggles' interface is held by another program** (DJI Assistant, goggles-bridge, a second copy). Opening fails with a readable message, the sender retries every 1 s without crashing, and it connects once the interface is free. Pinned by Task 3 `open_error_then_retry` and a manual check in Task 4.

## Prerequisites (this PC)

- Rust (rustup, `stable-x86_64-pc-windows-msvc`) and the VS 2022 C++ build tools: installed via winget on 2026-12-03.
- LLVM, needed only to regenerate the NVENC bindings in Task 7: `winget install LLVM.LLVM`, then `cargo install bindgen-cli`.
- Python 3: already installed. Used for the golden-vector generator.

## File map

```
Cargo.toml                                 workspace: members crates/goggles, crates/goggles-stream
crates/goggles/src/lib.rs                  pub mod crc, duml, h264, session, flow
crates/goggles/src/{crc,duml,h264,session,flow}.rs
crates/goggles/tests/golden.txt            generated by src/tools/make_golden.py: "<name> <hex>" per line
crates/goggles/tests/{duml,h264,session,flow}.rs
crates/goggles-stream/src/main.rs          CLI, fps loop, stats, trace writer
crates/goggles-stream/src/{usb,d3d,capture,convert}.rs
crates/goggles-stream/src/nvenc/{mod.rs,sys.rs,guids.rs}
src/tools/make_golden.py                   golden vectors from the Python reference
```

---

### Task 1: Workspace, checksums and DUML packets, golden vectors

**Files:**
- Create: `Cargo.toml`, `crates/goggles/Cargo.toml`, `crates/goggles/src/{lib,crc,duml}.rs`, `crates/goggles/tests/duml.rs`, `src/tools/make_golden.py`, `crates/goggles/tests/golden.txt` (generated)
- Modify: `.gitignore` (add `/target/`), spec status line (`draft, waiting for the owner's approval` → `approved by the owner on 2026-12-03`)

**Interfaces:**
- Produces, in `goggles::crc`:
  - `crc8(data: &[u8]) -> u8`: init 0x77, reflected poly 0x8C.
  - `crc16(data: &[u8]) -> u16`: init 0x3692, reflected poly 0x8408.
- Produces, in `goggles::duml`:
  - `pub const PC: u8 = 0x2A, GOGGLES: u8 = 0x1C, GOGGLES_VIDEO: u8 = 0x3C`
  - `pub type Cmd = (u8, u8)`; `HEARTBEAT = (0x00,0x00)`, `IDENTITY = (0x00,0xFF)`, `SIM_MODE = (0x0B,0x1A)`, `VIDEO = (0x0B,0x53)`
  - `pub const VIDEO_HEADER: usize = 32, PIECE: usize = 978, MAX_FRAME: usize = 56_000`
  - `v1(sender: u8, receiver: u8, seq: u16, cmd: Cmd, payload: &[u8], ack: u8, response: bool) -> Vec<u8>`
  - `split_v1(buf: &mut Vec<u8>) -> Vec<Vec<u8>>`: takes complete, CRC-checked packets off the front and skips garbage, as in Python `split_v1`.
  - `video_header(piece_no: u32, split: bool, last: bool, first: bool, t_ms: i64, n: u32) -> [u8; 32]`. Layout (little endian):
    - byte 0 = 0; 1 split; 2 last; 3 = 0;
    - 4..8 piece_no; 8..16 `t_ms as i32 as i64`; 16..20 = 32; 20..24 n;
    - 24 first; 25..32 = 0.
  - `video_packets(au: &[u8], t_ms: i64, seq: &mut u16, piece_no: &mut u32) -> Vec<u8>`: all pieces of one frame, concatenated. Seq and piece_no advance by one per piece, wrapping.

- [ ] **Step 1: Write `src/tools/make_golden.py`.** It imports `common.crc` and `pc_sender.usb_link` and prints one `name hex` line per vector. Lengths are hex of the bytes; CRCs are their little-endian bytes.
  - `crc8_123456789`, `crc16_123456789` (input `b'123456789'`).
  - `heartbeat_seq0 = v1(PC, GOGGLES, 0, HEARTBEAT, bytes.fromhex('000020000000'))`
  - `identity_seq1 = v1(PC, GOGGLES_VIDEO, 1, IDENTITY, b'\0')`
  - `simmode_seq65535 = v1(PC, GOGGLES, 0xFFFF, SIM_MODE, bytes.fromhex('01010000'))`
  - `sim_reply = v1(GOGGLES, PC, 7, SIM_MODE, b'\0', ack=0, response=True)`
  - `vh_plain = video_header(0, False, True, True, 1_793_000_000_000, 978)`
  - `vh_wrap = video_header(2**32 + 2, True, False, False, 2**31 + 5, 17)`
  - Three AU vectors, each with `t = 1_793_000_000_000`, from `link = UsbLink(); link.seq = S; out = []; link._write = out.append; link.send_au(au, t)`:
    - `au_3072_seq65534` = `bytes(range(256)) * 12`, S = 65534;
    - `au_1956_seq0` = `(bytes(range(256)) * 8)[:1956]` (exactly 2 × 978), S = 0;
    - `au_979_seq0` = `bytes(979)`, S = 0.

  Run: `cd src && python -m tools.make_golden > ../crates/goggles/tests/golden.txt`
  Run it from the Bash tool (PowerShell 5 redirection would write UTF-16). The Rust parser uses `str::lines`, so CRLF is fine.
  Expected: 11 lines, none empty.
- [ ] **Step 2: Write the failing tests** in `crates/goggles/tests/duml.rs`. A helper `golden(name) -> Vec<u8>` parses `include_str!("golden.txt")`; hex decoding is hand-written, no crate.
  - `crc_check_values`: `[crc8(b"123456789")] == golden("crc8_123456789")`, and `crc16(..).to_le_bytes()` likewise.
  - `handshake_packets_match_python`: the three handshake goldens and `sim_reply`, built with `v1`.
  - `video_header_matches_python`: `vh_plain`, and `vh_wrap` with `piece_no = 2` (2³² + 2 wrapped) and `t_ms = 2_147_483_653`.
  - `video_packets_match_python`: each `au_*` golden equals `video_packets(au, 1_793_000_000_000, &mut seq, &mut 0)`. After `au_3072_seq65534`: `seq == 2`, piece_no == 4.
  - `split_v1_skips_garbage_and_keeps_partial`: `buf = [0x00, 0x55] + heartbeat_seq0 + identity_seq1[..5]` → returns `[heartbeat_seq0]`, and `buf == identity_seq1[..5]`.
- [ ] **Step 3: Run** `cargo test -p goggles`. Expected: FAIL (functions missing).
- [ ] **Step 4: Implement** `crc.rs` (256-entry tables built by a `const fn`) and `duml.rs`, following `usb_link.py` lines 33–63 and 238–250.
- [ ] **Step 5: Run** `cargo test -p goggles`. Expected: 5 passed.
- [ ] **Step 6: Commit**: `git add Cargo.toml .gitignore crates src/tools/make_golden.py docs/superpowers/specs` then `git commit -m "goggles crate: DUML v1, video packetizer, golden vectors from the Python reference"`.

### Task 2: H.264 helpers and flow control

**Files:**
- Create: `crates/goggles/src/{h264,flow}.rs`, `crates/goggles/tests/{h264,flow}.rs`

**Interfaces:**
- Produces, in `goggles::h264`:
  - `split_nals(data: &[u8]) -> Vec<&[u8]>`, `nal_type(nal: &[u8]) -> u8`, `is_idr_au(au: &[u8]) -> bool`
  - `app_layout(au: &[u8]) -> Vec<u8>`: keeps NAL types {1, 5, 7, 8}, each behind `00 00 00 01`.
  - `pub struct Sps { profile_idc: u8, constraint_flags: u8, level_idc: u8, num_ref_frames: u32, width: u32, height: u32 }` and `parse_sps(nal: &[u8]) -> Result<Sps, String>`, a port of `h264.py` `parse_sps`.
- Produces, in `goggles::flow`:
  - `FlowControl::new(idr_interval: Duration) -> Self`
  - `reset(&mut self, now: Instant) -> bool`
  - `decide(&mut self, ready: bool, is_idr: bool, can_send: bool, now: Instant) -> (bool /*send*/, bool /*request IDR*/)`
  - Same semantics as `src/pc_sender/flow.py`.

- [ ] **Step 1: Write the failing tests.**
  - `h264.rs`:
    - `split_and_types`: on `00 00 00 01 67 42 00 28 | 00 00 00 01 68 ce | 00 00 01 65 88` the types are `[7, 8, 5]`, and `is_idr_au` is true.
    - `app_layout_drops_aud_and_sei`: `00 00 00 01 09 f0` + `00 00 01 06 05 01 00 80` + that IDR → only the 3 NALs, each with a 4-byte start code.
    - `parses_app_sps`: SPS `67 42 00 28 da 01 e0 08 9f 95` (the app's, NOTES 2026-10-30) → profile 66, level 40, 1920×1080, num_ref_frames 1.
  - `flow.rs`: port the four tests of `src/tests/test_flow.py` (times as `t0 + Duration::from_secs_f64(x)`), plus `oversize_idr_is_not_sent_and_requests_are_rate_limited`:
    - after `reset(t0)`, `decide(true, true, false, t0+0.1)` == `(false, false)`, because the reset requested within 1 s;
    - `decide(true, false, true, t0+0.5)` == `(false, false)`;
    - `decide(true, true, false, t0+1.2)` == `(false, true)`;
    - `decide(true, true, true, t0+1.3)` == `(true, false)`.
- [ ] **Step 2: Run** `cargo test -p goggles`. Expected: the new tests FAIL to compile.
- [ ] **Step 3: Implement** `h264.rs` and `flow.rs` as ports of `src/common/h264.py` and `src/pc_sender/flow.py`.
- [ ] **Step 4: Run** `cargo test -p goggles`. Expected: all pass.
- [ ] **Step 5: Commit**: `git commit -m "goggles crate: H.264 helpers and skip-don't-queue flow control"`.

### Task 3: Session: handshake, heartbeat, video send, reconnect

**Files:**
- Create: `crates/goggles/src/session.rs`, `crates/goggles/tests/session.rs`

**Interfaces:**
- Consumes: `duml::*` (Task 1).
- Produces, in `goggles::session`:
  - `pub enum UsbError { Timeout, Gone(String) }`
  - `pub trait Goggles: Send + Sync { fn read(&self, timeout: Duration) -> Result<Vec<u8>, UsbError>; fn write(&self, data: &[u8]) -> Result<(), UsbError>; }`. `read` returns `Ok(vec![])` on timeout.
  - `pub type Opener = Box<dyn FnMut() -> Result<Option<Arc<dyn Goggles>>, String> + Send>`. `Ok(None)` means no goggles plugged in.
  - `Session::new(open: Opener) -> Self`
  - `poll(&mut self, now: Instant)`, `connected(&self) -> bool`, `ready(&self) -> bool`, `identity(&self) -> Option<&str>`
  - `message(&self) -> &str`: the latest status line, for the CLI now and the GUI in part 2.
  - `send_au(&mut self, au: &[u8], t_ms: i64) -> Result<(), String>`: Err if `au.len() > MAX_FRAME`.
  - `take_need_keyframe(&mut self) -> bool`, `failed(&self) -> u64`, `close(&mut self)`
- Behaviour, as `UsbLink` in `usb_link.py`:
  - A reader thread per connection: `read(500 ms)` in a loop, handing data or `Gone` to `poll` over an mpsc channel.
  - Timing: HEARTBEAT 0.5 s, LOST 2.0 s, RETRY 1.0 s, VF_HINT 3.0 s.
  - A write `Timeout` → `failed += 1` and need-keyframe. `Gone` → disconnect, then retry.
- Messages, verbatim (spec: app behaviour):
  - `waiting for the goggles on USB (USB-A to USB-C cable)`
  - `can't open: {e}`
  - `connected on USB`
  - `identity {id}`
  - `Virtual Flight session up`
  - `goggles answer but are not in Virtual Flight: open More > DJI Virtual Flight`
  - `heartbeat lost`
  - `disconnected ({e})`
  - `simulator mode refused, status {hex}`

- [ ] **Step 1: Write the failing tests.**
  - A `FakeGoggles` in the test file ports the Python `FakeGoggles`:
    - replies go through a `Mutex<VecDeque>` + `Condvar`;
    - `video: Mutex<Vec<Vec<u8>>>`, `unplugged: AtomicBool`, `virtual_flight: bool`;
    - it answers HEARTBEAT with `00 00 00 20 00 00 00`, IDENTITY with `00` + `E3T ZV900 AC Feb 26 2025` + `00`, and SIM_MODE with `00` (only if virtual_flight), as `v1(dst, src, seq, cmd, answer, 0, true)`.
  - A helper `run_until(&mut Session, cond, secs) -> bool` polls every 10 ms.
  - Tests:
    - `handshake_then_video`: ready within 3 s; identity `E3T ZV900 AC Feb 26 2025`; `send_au` of a 3,072-byte AU → 4 video packets with `(src, dst, ack byte, cmd) == (0x2A, 0x3C, 0, 0x0B 0x53)`, split flags and payload as in the Python test, and consecutive piece numbers.
    - `not_ready_outside_virtual_flight`: not ready after 1.5 s, but `connected()`. Within 4 s, `message()` contains `open More > DJI Virtual Flight`.
    - `unplug_then_reconnect`: unplug the first fake → `!connected()` → ready again on the second.
    - `open_error_then_retry` (Review Focus 5): the opener returns `Err("in use")` twice, then a fake. `message()` starts with `can't open: in use`, there is no panic, and it's ready within 3 s.
    - `frame_cap_is_56000_inclusive`: once ready, `send_au(&[0; 56_000])` is Ok and `send_au(&[0; 56_001])` is Err.
- [ ] **Step 2: Run** `cargo test -p goggles --test session`. Expected: FAIL to compile.
- [ ] **Step 3: Implement** `session.rs`, porting `UsbLink`. The reader thread stops through an `Arc<AtomicBool>` and is joined on disconnect, with the 500 ms read timeout as the bound.
- [ ] **Step 4: Run** `cargo test -p goggles`. Expected: all pass, the session tests in under 15 s.
- [ ] **Step 5: Commit**: `git commit -m "goggles crate: goggles session (handshake, heartbeat, reconnect)"`.

### Task 4: USB on Windows, and the handshake on the real goggles (owner)

**Files:**
- Create: `crates/goggles-stream/Cargo.toml` (deps: `goggles` path, `nusb`; under `[target.'cfg(windows)'.dependencies]`: `windows`), `crates/goggles-stream/src/{main,usb}.rs`
- Modify: `work/NOTES.md` (append)

**Interfaces:**
- Consumes: `goggles::session::{Goggles, UsbError, Opener, Session}`.
- Produces, in `usb.rs`: `pub fn open_goggles() -> Result<Option<Arc<dyn Goggles>>, String>`.
  - It finds `2ca3:0020` and checks that interface 4 is class ff/43, failing with `interface 4 is not the DJI video interface; is this Goggles 2?` otherwise.
  - It claims interface 4; bulk OUT `0x04` has a 500 ms write timeout (→ `UsbError::Timeout`), bulk IN `0x85` takes reads of up to 4,096 bytes.
  - A claim failure returns `Err(format!("{e} (is DJI Assistant, goggles-bridge or another copy of this app using the goggles?)"))`.
  - Any other transfer error → `UsbError::Gone`.
  - Use nusb's blocking API with timeouts. If the nusb version in use has no timeout on a transfer, cancel it after the timeout.
- Produces, in `main.rs`: `goggles-stream --handshake [--seconds N]`. It runs only the session and prints `message()` whenever it changes. Default N = 10.
- Gate the Windows modules with `#[cfg(windows)]`, plus a non-Windows `main` that prints `goggles-stream: Windows only until part 3`. That way `cargo test --workspace` keeps working from the Linux side of the shared folder.

- [ ] **Step 1 (owner):** plug the goggles into the PC with a USB-A to USB-C cable, power them on and open More > DJI Virtual Flight.
- [ ] **Step 2: Check the driver.** Run `pnputil /enum-devices /connected /ids | Select-String -Context 2,8 'VID_2CA3'`.
  - Expected: a `USB\VID_2CA3&PID_0020&MI_04` device. Record its driver name, or the lack of one, in the NOTES entry (Step 6).
  - On 2026-12-03 there was no DJI Assistant and no 2CA3 device was ever seen here, so expect no driver on MI_04.
- [ ] **Step 3 (owner, developer-only):** if MI_04 has no driver, run Zadig (zadig.akeo.ie):
  - Options > List All Devices;
  - pick the `PID_0020` entry with "(Interface 4)";
  - WinUSB; Install Driver.

  Part 2 replaces this with the in-app one-click setup.
- [ ] **Step 4: Implement** `usb.rs` and the `--handshake` mode.
- [ ] **Step 5: Run** `cargo run -p goggles-stream -- --handshake --seconds 10`.
  - Expected, in order: `connected on USB`, `identity E3T ZV900 AC Feb 26 2025|12:39:57` (or the goggles' current firmware string), `Virtual Flight session up`.
  - Then two manual checks:
    - The owner closes Virtual Flight on the goggles: `heartbeat lost` or `goggles answer but are not in Virtual Flight: …`.
    - Review Focus 5: a second copy started while the first runs prints `can't open: … another copy of this app …` once a second, without crashing.
- [ ] **Step 6: Append to NOTES.md** a dated `2026-12-03 Windows: driver and handshake` entry: the driver state from Step 2, what Zadig did, and the handshake output (copied).
- [ ] **Step 7: Commit**: `git commit -m "goggles-stream: USB through WinUSB, handshake on the real goggles"`.

### Task 5: Windows Graphics Capture

**Files:**
- Create: `crates/goggles-stream/src/{d3d,capture}.rs` (tests in `#[cfg(test)] mod tests` in `capture.rs`)

**Interfaces:**
- Produces, in `d3d.rs`:
  - `pub fn create_device() -> windows::core::Result<ID3D11Device>`: hardware, `BGRA_SUPPORT | VIDEO_SUPPORT`, multithread protection on.
  - `pub fn init_process()`: per-monitor-v2 DPI awareness, plus `RoInitialize(MTA)`. Call it first in `main` and in each test.
- Produces, in `capture.rs`:
  - `pub enum Source { Window(HWND), Monitor(HMONITOR) }`
  - `pub fn find_window(title_part: &str) -> Option<HWND>`: the first visible top-level window whose title contains `title_part`, case-insensitive.
  - `pub fn monitor(index: usize) -> Option<HMONITOR>`: index 0 = primary.
  - `pub struct CapturedFrame<'a> { pub texture: &'a ID3D11Texture2D, pub width: u32, pub height: u32, pub time_100ns: i64 }`. width and height are the content size (≤ texture size); `time_100ns` is the frame's `SystemRelativeTime` (QPC-based, 100 ns units).
  - `Capture::start(device: &ID3D11Device, source: Source) -> Result<Capture, String>`
  - `Capture::latest(&mut self) -> Result<Option<CapturedFrame<'_>>, String>`:
    - drains the pool with `TryGetNextFrame`, keeps the newest frame, copies it on the GPU into the capture's own BGRA texture, and returns it;
    - `Ok(None)` means nothing new since the last call;
    - `Err("the captured window was closed")` after `GraphicsCaptureItem.Closed`.
- Decisions:
  - `Direct3D11CaptureFramePool::CreateFreeThreaded`, B8G8R8A8, 2 buffers, polled from the sender thread: no FrameArrived handler, no locks.
  - When a frame's `ContentSize` differs from the pool size, call `Recreate` with the new size. The own texture is recreated when the surface size changes.
  - Session settings: cursor capture off; `IsBorderRequired(false)` and `MinUpdateInterval(1 ms)` where the API exists (ignore errors on older Windows).

- [ ] **Step 1: Write the failing tests.**
  - `captures_primary_monitor`: `Capture::start(monitor(0))`; within 2 s `latest()` returns a frame whose width × height equals the monitor's rectangle from `GetMonitorInfoW`.
  - `window_resize_minimize_close` (Review Focus 1, 2):
    - Setup: the test registers a window class, creates a visible 640×480 top-level window, and pumps messages while polling.
    - Capture it; first frame within 2 s.
    - `SetWindowPos` to 1000×700 → within 2 s a frame with width > the first width.
    - `ShowWindow(SW_MINIMIZE)` → `latest()` gives `Ok(None)` or `Ok(Some)` for 1 s, never `Err`.
    - `DestroyWindow` → within 2 s `latest()` == `Err("the captured window was closed")`.
- [ ] **Step 2: Run** `cargo test -p goggles-stream capture`. Expected: FAIL to compile.
- [ ] **Step 3: Implement** `d3d.rs` and `capture.rs`. Item creation goes through `IGraphicsCaptureItemInterop::CreateForWindow` / `CreateForMonitor`.
- [ ] **Step 4: Run** `cargo test -p goggles-stream capture -- --test-threads=1`. Expected: 2 passed.
- [ ] **Step 5: Commit**: `git commit -m "goggles-stream: Windows Graphics Capture with resize and close handling"`.

### Task 6: GPU scale, letterbox and BGRA→NV12

**Files:**
- Create: `crates/goggles-stream/src/convert.rs` (tests inline)

**Interfaces:**
- Consumes: `d3d::create_device`, `d3d::init_process` (Task 5).
- Produces:
  - `pub fn fit_rect(sw: u32, sh: u32, dw: u32, dh: u32) -> (u32, u32, u32, u32)` → `(x, y, w, h)`:
    - aspect-fit in integer arithmetic (u64): if `sw*dh >= dw*sh`, then `w = dw`, `h = sh*dw/sw`; otherwise `h = dh`, `w = sw*dh/sh`. Floats would round 1350 down to 1349;
    - `w`/`h` rounded down to even;
    - `x = ((dw - w) / 2) & !1`, `y = ((dh - h) / 2) & !1`.
  - `Converter::new(device: &ID3D11Device) -> Result<Converter, String>`: owns a 1920×1080 NV12 output texture (`BIND_RENDER_TARGET`).
  - `Converter::convert(&mut self, src: &ID3D11Texture2D, w: u32, h: u32) -> Result<&ID3D11Texture2D, String>`:
    - an `ID3D11VideoProcessor` Blt with source rect `(0,0,w,h)` and dest rect `fit_rect(w,h,1920,1080)`;
    - background black (YCbCr 16/128/128);
    - input colour space RGB full range, output YCbCr BT.709 limited (studio) range;
    - the enumerator and processor are rebuilt when the source texture size changes.

- [ ] **Step 1: Write the failing tests.**
  - `fit_rect_cases`:
    - `fit_rect(1920,1080,1920,1080) == (0,0,1920,1080)`
    - `fit_rect(2560,1440,1920,1080) == (0,0,1920,1080)`
    - `fit_rect(3440,1440,1920,1080) == (0,138,1920,802)`: h = 803.7 → 803 → even 802; y = 139 → & !1 = 138
    - `fit_rect(1280,1024,1920,1080) == (284,0,1350,1080)`
    - `fit_rect(1080,1920,1920,1080) == (656,0,606,1080)`: w = 607.5 → 606; x = 657 → 656
  - `red_ultrawide_is_letterboxed` (helper `luma_at(nv12, x, y)` copies the output to a staging texture and maps it, test-only):
    - Input: a 3440×1440 BGRA texture cleared to red via `ClearRenderTargetView`.
    - Y at (960, 540) = 63 ± 3.
    - Y at (960, 60) and (960, 1060) = 16 ± 1.
  - `size_change_rebuilds_processor` (Review Focus 2):
    - Same converter, then a 1280×1024 texture cleared to green.
    - Y at (960, 540) = 173 ± 3.
    - Y at (100, 540) = 16 ± 1.
- [ ] **Step 2: Run** `cargo test -p goggles-stream convert`. Expected: FAIL to compile.
- [ ] **Step 3: Implement** `convert.rs`.
- [ ] **Step 4: Run** `cargo test -p goggles-stream convert -- --test-threads=1`. Expected: 3 passed. Fix any `fit_rect` expectation only by re-deriving it from the rule above, never by loosening it.
- [ ] **Step 5: Commit**: `git commit -m "goggles-stream: GPU scale, letterbox and NV12 conversion"`.

### Task 7: NVENC on D3D11 textures

**Files:**
- Create: `crates/goggles-stream/src/nvenc/{mod,sys,guids}.rs` (tests inline in `mod.rs`)
- Modify: `crates/goggles-stream/Cargo.toml` (add `libloading`)

**Interfaces:**
- Consumes: `Converter` (Task 6) for test input, and `goggles::h264::{app_layout, split_nals, nal_type, parse_sps}`.
- Produces:
  - `pub struct EncoderSettings { pub fps: u32, pub kbps: u32 }`
  - `Encoder::new(device: &ID3D11Device, s: EncoderSettings) -> Result<Encoder, String>`
  - `Encoder::encode(&mut self, nv12: &ID3D11Texture2D, force_idr: bool) -> Result<Vec<u8>, String>`: one Annex-B access unit, synchronous. The texture is registered once and cached by its COM pointer.
- NVENC settings, pinned (spec "Stream"):
  - **Session:** `nvEncodeAPI64.dll` through `libloading`; `NvEncodeAPIGetMaxSupportedVersion` must be ≥ (12 << 4 | 1), else `Err("NVIDIA driver too old: update to 531.61 or newer")`. Device type DIRECTX; `enableEncodeAsync = 0`; `enablePTD = 1`.
  - **Codec and preset:** codec H264; preset P1, tuning ULTRA_LOW_LATENCY. Start from `NvEncGetEncodePresetConfigEx`, then set the rest.
  - **Profile and GOP:** profile BASELINE; `frameIntervalP = 1`; `gopLength = idrPeriod = 15 * fps`.
  - **Rate control:** CBR; `averageBitRate = maxBitRate = kbps*1000`; `vbvBufferSize = vbvInitialDelay = kbps*1000/fps`; `zeroReorderDelay = 1`; no lookahead.
  - **H.264 options:** `maxNumRefFrames = 1`; `repeatSPSPPS = 1`; `outputAUD = 0`; `sliceMode = 3, sliceModeData = 1`; level autoselect.
  - **Size and rate:** 1920×1080, `frameRateNum = fps`, `frameRateDen = 1`, input NV12.
  - **Forced IDR:** `encodePicFlags = FORCEIDR | OUTPUT_SPSPPS`.
- Bindings: `sys.rs` is bindgen output for `nvEncodeAPI.h` from `https://raw.githubusercontent.com/FFmpeg/nv-codec-headers/n12.1.14.0/include/ffnvcodec/nvEncodeAPI.h`. Its top comment carries the header's MIT notice and the exact bindgen command. The header's `static const GUID`s and `*_VER` macros don't survive bindgen: copy the ones used, verbatim, into `guids.rs` as consts.

- [ ] **Step 1: Generate `sys.rs`.**
  - Command: `bindgen nvEncodeAPI.h --allowlist-type "NV_ENC.*|NV_ENCODE_API_FUNCTION_LIST|_NV_ENC.*|GUID" --allowlist-function "NvEncodeAPI.*" --allowlist-var "NV_ENC.*|NVENCAPI.*" -o crates/goggles-stream/src/nvenc/sys.rs -- --target=x86_64-pc-windows-msvc`
  - Expected: the file compiles under `cargo build -p goggles-stream`.
- [ ] **Step 2: Write the failing tests.** Input: the converter from a 1920×1080 BGRA texture cleared mid-grey; `fps 100`, `kbps 25000`.
  - `first_frame_is_idr_with_app_settings`: `app_layout(encode(nv12, true))` has NAL types `[7, 8, 5]`; its SPS has profile_idc 66, num_ref_frames 1, 1920×1080.
  - `p_frames_then_forced_idr`: frames 2–4 without force → types `[1]`; frame 5 with force → `[7, 8, 5]`.
  - `static_p_frames_are_small`: frames 2–4 are each < 2,000 bytes. The repeat-frame cost has to stay negligible.
- [ ] **Step 3: Run** `cargo test -p goggles-stream nvenc`. Expected: FAIL to compile.
- [ ] **Step 4: Implement** `nvenc/mod.rs`.
  - Per frame: `MapInputResource` → `EncodePicture` → `LockBitstream` (copy out) → `UnlockBitstream` → `UnmapInputResource`.
  - `Drop` destroys the bitstream buffer, unregisters and destroys the encoder.
- [ ] **Step 5: Run** `cargo test -p goggles-stream nvenc -- --test-threads=1`. Expected: 3 passed.
- [ ] **Step 6: Commit**: `git commit -m "goggles-stream: NVENC on D3D11 textures with the goggles' stream settings"`.

### Task 8: The sender loop, self-timing, and the first picture (owner)

**Files:**
- Modify: `crates/goggles-stream/src/main.rs`, `work/NOTES.md` (append)

**Interfaces:**
- Consumes: everything above.
- Produces the CLI:
  - `goggles-stream [--window TITLE | --monitor N] [--fps 100] [--kbps 25000] [--seconds S] [--trace FILE] [--handshake]`
  - Default `--monitor 0`. Arguments are parsed by hand from `std::env::args`.
- Loop, one thread, with deadlines at `1/fps` via `std::thread::sleep` (high-resolution on Windows). When more than one period late, reset the deadline to `now + period`: no bursts.
  1. `session.poll(now)`; print `message()` when it changes. On a rise of `ready`, or `take_need_keyframe()`: if `flow.reset(now)`, set `force_idr`.
  2. `capture.latest()`.
     - `Some`: `convert` it and remember `time_100ns`; `new = true`.
     - `None`: `new = false`; re-encode the last NV12 (repeat). Before the first frame, do nothing.
     - `Err`: print it and exit with code 1.
  3. `au = app_layout(encoder.encode(nv12, force_idr))`, then clear `force_idr`. `fits = au.len() <= MAX_FRAME`.
     `(send, want) = flow.decide(session.ready(), is_idr_au(&au), session.ready() && fits, now)`; `want` sets `force_idr`.
  4. If `send`: call `session.send_au(&au, unix_ms)`. Then, if `new`, record `delay = qpc_100ns() - time_100ns` (as ms).
- Once a second, print exactly:
  `{fps:5.1} fps sent | new {n} repeat {r} dropped {d} oversize {o} | avg {a:.1} KB max {m:.1} KB | PC delay p50 {p50:.1} p99 {p99:.1} max {mx:.1} ms | IDR requests {i} failed {f}`
  - `dropped` = frames encoded but not sent while ready; `oversize` = the subset over 56,000 bytes.
  - Percentiles come from sorting that second's delays.
- `--trace FILE`:
  - one line per tick, `{ms_since_start:.3} frame {bytes} idr={0|1} new={0|1} sent={0|1} fits={0|1} delay_ms={x|-}`;
  - written by a writer thread through `sync_channel(1024)` + `BufWriter`; the loop uses `try_send` and drops lines when full.

- [ ] **Step 1: Write the failing test** `percentiles` in `main.rs`: for delays `1.0..=100.0`, step 1, `p50 == 50.0`, `p99 == 99.0`, `max == 100.0` (index `((n-1) * p / 100.0).round()`).
- [ ] **Step 2: Run** `cargo test -p goggles-stream percentiles`. Expected: FAIL.
- [ ] **Step 3: Implement** the loop, stats and trace as above. `qpc_100ns()` = `QueryPerformanceCounter * 10_000_000 / QueryPerformanceFrequency`, in 128-bit to avoid overflow.
- [ ] **Step 4: Run** `cargo test --workspace -- --test-threads=1`. Expected: all pass.
- [ ] **Step 5 (owner): first picture.** Goggles in Virtual Flight, a ≥ 100 Hz monitor if possible. Run `cargo run --release -p goggles-stream -- --monitor 0 --seconds 60`. Expected: the owner sees the desktop in the goggles; status lines show ~100 fps sent, `oversize 0`, `failed 0`, and PC delay numbers.
- [ ] **Step 6 (owner): window and resize.**
  - Run `--window "<simulator or browser title>"`, then resize that window during the run (Review Focus 2).
  - Expected: the picture follows the new size, with no restart.
  - Then close the window. Expected: `the captured window was closed`, exit code 1.
- [ ] **Step 7 (owner): 10-minute soak** at 100 fps on the simulator window, with `--trace` to the DATA drive (not the system SSD).
  - Expected: `failed 0` throughout, and `repeat` and `dropped` near 0 while the sim runs at ≥ 100 fps.
  - Record p50/p99/max PC delay per minute.
- [ ] **Step 8: Append to NOTES.md** a dated milestone entry: commands, the owner's words, per-minute stats, and the trace path. Comparing against the Python reference waits for part 3, because that reference runs only on Linux.
- [ ] **Step 9: Commit**: `git commit -m "goggles-stream: sender loop with self-timing; first picture in the goggles"`.
