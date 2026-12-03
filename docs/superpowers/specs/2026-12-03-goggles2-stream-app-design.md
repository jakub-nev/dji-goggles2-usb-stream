# Goggles 2 Stream: app design

Date: 2026-12-03. Status: **approved by the owner on 2026-12-03.** Plan, part 1: `docs/superpowers/plans/2026-12-03-goggles2-stream-windows-sender.md`.

Project location (shared by Windows and Linux on the owner's PC): the DATA drive, folder `Documents/dji-virtual-flight` (Linux: `/run/media/jakub/DATA/Documents/dji-virtual-flight`). GitHub: private `jakub-nev/dji-goggles2-usb-stream`.

## Intent

Turn this project into an app FPV pilots can use to fly their PC simulator in stock DJI Goggles 2 with minimal effort. They install it, plug the goggles in with a USB-A to USB-C cable, start the simulator, and see it in the goggles. No terminal, and no knowledge of resolutions, window sizes or protocols.

Why build it when goggles-bridge (Windows/macOS, Python + FFmpeg) exists: **a smoother picture and lower latency**. Extra features may come later. It runs on **Windows and Linux**; on Linux nothing else exists.

## Success

- A pilot gets from "installed" to "flying in the goggles" without reading anything beyond the app window.
- The picture is smooth at 100 fps, the goggles' panel rate: no repeated or skipped frames during normal flying, as shown by the app's own log.
- The app measures its own PC-side delay per frame, from capture to the USB write being done, and shows it. That number must beat the Python reference (`src/pc_sender`). A camera-based monitor-to-lens comparison with goggles-bridge (their published median is ~10–12 ms) is out of scope for now, by the owner's decision.

## Goals, non-goals, anti-goals

- **Goals:** Windows first, then Linux. NVIDIA GPUs (NVENC). DJI Goggles 2 (identity `E3T ZV900`). Capture of a window (the simulator) or the whole screen. Automatic start, stop and reconnect. A small installer.
- **Non-goals for the first version:** AMD and Intel encoders, macOS, other goggles (Integra and Goggles 3 are untested), features beyond streaming, and the camera latency test.
- **Anti-goals (a failure even if it works):**
  - A setup that needs a terminal or manual driver tools.
  - Frames over the goggles' size limit: about 65 KB left goggles black until a power cycle, so 56 KB is a hard cap.
  - Any DJI binary, firmware or app code in the repo or the installer.
  - A latency or smoothness regression compared with the Python reference.

## Approaches

| | Approach | Trade-off | Outcome |
|---|---|---|---|
| A | Grow the Python app (GStreamer + Python, add a GUI) | Fastest to a usable app. But a ~150 MB Windows bundle, and a few ms of Python in each frame's path | Not chosen |
| **B** | **Native core in Rust**, one small program per OS | Frames stay on the GPU from capture to encoder (zero-copy) and the installer is small. On Linux it can do PipeWire's explicit-sync DMA-BUF handshake that GStreamer lacks. Several times the work of A | **Chosen by the owner** for performance |
| C | Python + FFmpeg as the engine | This is goggles-bridge's design, so little room to be faster or smoother | Dropped |

## What already exists: the reference implementation

`src/pc_sender` (Python) works and is the protocol reference; see `work/NOTES.md`, 2026-12-03. Key facts:

- **USB:** goggles `2ca3:0020`, interface 4 (class ff/43/01), bulk OUT 0x04, bulk IN 0x85, high speed. The PC is the USB host, through a USB-A to USB-C cable. With a C-to-C cable the goggles take the host role instead.
- **Protocol** (`src/pc_sender/usb_link.py`, ~230 lines, with tests in `src/tests/test_usb_link.py`). DUML v1 with checksums from `src/common/crc.py`. The PC is 0x2a, the goggles 0x1c and 0x3c.
  - Handshake: heartbeat `00/00` to 1c every 0.5 s, payload `000020000000`; identity `00/ff` to 3c; simulator mode `0b/1a` to 1c, payload `01010000`. The session is up when `0b/1a` is answered with status `00`. No answer means Virtual Flight isn't open on the goggles.
  - Video: v1 `0b/53` from 2a to 3c, ack 0. Each frame is cut into ≤978-byte pieces, each behind the 32-byte video header (`video_header()`).
  - One 16-bit sequence counter is shared by control and video.
- **Stream:** H.264 constrained Baseline, 1920×1080, no B-frames, one slice, SPS/PPS before every IDR. On the goggles that works at 100 fps, 25 Mbit/s, CBR, with a VBV of about one frame.
- **Lessons that must carry over:**
  - **Frame cap:** a frame over 56 KB is never sent. Skip it, request an IDR, and send nothing until that IDR.
  - **No pacing backlog:** holding frames back to even out the sends made things worse, because each forced IDR then arrived 7–16 frames late. Never let frames queue up behind the sender.
  - **Fast scaling and conversion:** scaling a 3440×1440 screen on the CPU capped the chain at ~60 fps and caused judder. Scale and convert on the GPU.
  - **Linux monitor casts freeze on fullscreen apps:** with direct scanout, mutter 50.1 records only into DMA-BUF streams, and GStreamer's DMA-BUF import read back black on NVIDIA because it has no explicit sync. Window casts don't freeze. A window cast keeps its starting size; handle resizes by renegotiating, not by restarting the app.
  - **Debug recording:** writing debug output to a nearly full SSD stalled the whole PC. Keep disk writes off the frame path and off by default.

## Design

### Shape

A Rust workspace with these crates. Names are the builder's call.

- **protocol:** DUML v1 build and parse, the handshake/heartbeat state machine, and the video packetizer. A straight port of `usb_link.py`, with no OS code. Test it against golden vectors generated from the Python reference, plus the Python tests' cases.
- **usb:** opens the goggles' interface 4, a reader thread for bulk IN, and bulk OUT writes with a timeout. It reports unplugs.
- **capture:** per OS.
  - Windows: Windows Graphics Capture (window or monitor), delivering D3D11 textures.
  - Linux: the ScreenCast portal and PipeWire, with DMA-BUF and explicit sync (SPA_META_SyncTimeline) imported into the GPU. That fixes the black frames and the monitor-cast freezes.
- **encode:** NVENC fed GPU surfaces directly (D3D11 on Windows; CUDA or EGL interop on Linux). Scaling and letterboxing to 1920×1080 and the colour conversion run on the GPU. On-demand IDR. Settings as in the stream line above.
- **app:** the window, the settings store and the tray.

### Frame path (per frame, nothing queued)

```
capture (GPU texture) → GPU scale/letterbox 1920×1080 + convert → NVENC → AU
  → if > 56 KB: drop, force IDR, wait for IDR → packetize (978-byte pieces) → USB bulk write
```

- Send each frame as soon as it's encoded; never build a queue behind the USB.
- If capture delivers nothing new for about one frame time, re-encode or repeat the last frame so the goggles keep getting a steady stream. The Python version used a keepalive for this.
- Timestamp each frame at capture and when its USB write completes. The difference is the "PC delay" shown in the app and logged.

### USB on Windows

Windows needs a driver bound to interface 4 (MI_04) before user code can open it. Pilots come in two groups, and **the app supports both** (owner's decision: "depends on if people have DJI Assistant on their computer"):

- **DJI Assistant 2 installed:** DJI's USB driver (libusb0-based, 5.0.0.7) is already bound. **Use it and don't replace it**, so DJI Assistant and its firmware updates keep working.
  - goggles-bridge's documentation notes a quirk: DJI's x64 libusb0 DLL adds a 512-byte location field to the device structure, so a stock libusb0 binding misreads it. Verify this before relying on it.
- **No DJI Assistant:** nothing is bound to MI_04. The app offers a one-click setup of the generic **WinUSB** driver for MI_04 only, the way Zadig does with libwdi. This needs admin rights once.

The app detects which case applies and explains it in one line. **Builder:** first check on the owner's PC which driver is bound (Device Manager or `pnputil /enum-devices /connected`) and pick a USB library that can open both libusb0.sys and WinUSB.

### App behaviour (owner agreed)

- The app starts and waits. When the goggles are plugged in and Virtual Flight is open, the status turns green. If the goggles answer but Virtual Flight isn't open, say so ("open More > DJI Virtual Flight").
- The pilot picks what to show: the simulator's window or the whole screen. The app remembers it. Streaming starts by itself when goggles and source are ready, stops on unplug, and resumes on replug.
- "Advanced" holds frame rate (default 100) and quality (default 25 Mbit/s).
- A window size or resolution change is handled without the pilot restarting anything.

```
┌ Goggles 2 Stream ──────────────────────┐
│ ● Goggles 2 connected · Virtual Flight │
│ Showing: Liftoff (window)     [Change] │
│ ● Streaming · 100 fps · PC delay 6 ms  │
│                  [Stop]   Advanced ▸   │
└────────────────────────────────────────┘
```

"Goggles 2 Stream" is a placeholder name; the owner chooses the final one.

### Order of work

1. **Windows:**
   - port the protocol;
   - USB, with the driver setup;
   - WGC capture, then the GPU scale/convert and NVENC path;
   - first picture in the goggles;
   - self-timing;
   - app window;
   - installer.
2. **Linux:** PipeWire with DMA-BUF and explicit sync, then the NVENC path, then packaging (AppImage or Flatpak, the builder's call).
3. **Later, not in this design:** AMD and Intel encoders, more goggles, features.

## Testing

- `protocol` has unit tests against golden vectors from the Python reference: handshake packets, `video_header`, and packetized frames. These need no goggles.
- The rest is tested on the owner's PC with the goggles: Windows and Linux on the same machine (RTX 3080). Measure the self-timed PC delay, plus skipped and repeated frames, against the Python reference on Linux.

## Left to the builder

The Rust crates for USB, D3D11/NVENC, PipeWire and the GUI; the installer technology; how frames are kept alive on a still screen; the log format; and crate layout and naming.

## Licence

GPL-3.0-or-later (owner's choice). NVIDIA's NVENC header is MIT-licensed. Any library used must be GPL-compatible, and the installer must not bundle DJI software.
