# PC screen → DJI Goggles 2, step one: the live desktop through the XIAO

Date: 2026-10-31. Status: approved by the owner on 2026-10-31.

## 1. Intent

The owner trains FPV in a PC simulator (Liftoff or Uncrashed) on Linux and wants the picture in
their DJI Goggles 2 over a USB-C cable, with no phone in between. The radio is plugged into the PC
by USB, so only video has to reach the goggles. Lower latency is always better, but **step one only
has to show that a live picture from the PC reaches the goggles**. No sim is installed right now, so
step one mirrors the PC desktop.

Step one uses the hardware already on the desk (the XIAO ESP32-S3 and a USB-serial adapter). A
faster bridge, such as a Raspberry Pi with Ethernet and a high-speed USB-C gadget port, is expected
to replace the XIAO later. The PC side is built so that only its "send to bridge" part changes then.

## 2. What already works (evidence)

| Fact | Evidence |
|---|---|
| The goggles accept the XIAO as a phone: AOA handshake, then 18d1:2d00 with one bulk IN/OUT pair | `work/captures/esp32-goggles-20261031-144818.log`, `-205051.log` |
| The app's real session start, both directions: the app's pings; the goggles' first ACK from 1c; the app's 00/ff and 00/4f; the goggles' REQ 1c 0b/51; the app's 0b/1a; video from an IDR with frame counter 0 | `work/captures/wire-20261031-151408.bin` / `.log` (Frida capture of the app on `/dev/usb_accessory`) |
| The XIAO's byte-exact replay of that session, gated on the goggles' two triggers, gets the same answers from the goggles | `esp32-goggles-20261031-205051.log` |
| ESP32-S3 IN transfers over 127 packets (8,128 B) fail with this TinyUSB (`dcd_esp32sx.c`). Sending in 8,128-byte pieces fixes it | GHWCFG3 in the SDK's `usb_reg.h`; disassembly of `dcd_edpt_xfer`; desk test |
| With that fix, **the goggles display the app's replayed video** | the owner saw it, 2026-10-31 21:06 (no serial log, the UART wire was loose) |
| Desk rig: the PC plays the goggles and reads the XIAO. 50 s, 498 frames in real time, every packet byte-identical to the app's | `work/scripts/fake_goggles.py`; `work/captures/fake-goggles-*.txt` |

The video packets as captured (offline look, not yet a spec):
- Every video packet is `55 CC 4A 57 <len16 LE = packet length − 8> 00 00`, then a video header, then
  H.264 Annex-B data. The largest packet is 65,473 B. Larger frames are split into consecutive
  packets, each with its own header.
- The header holds, among other things: the payload length, a per-packet counter (bytes 15–16 and
  again at 38–39), a 32-bit value at bytes 43–46 that rises like a timestamp, bytes that differ
  between whole and split frames (36–37), and a byte at 31 that changes per packet. **The meaning of
  most fields is unknown.**
- The H.264 stream is Baseline profile, level 4.0 (`67 42 00 28 …`). IDR packets begin with the SPS.
  It runs at about 13.5 frames/s, about 0.30 MB/s over the whole session, with an IDR every 12–17 s.
- After video starts, the app keeps writing only these control packets: REQ 02→0e 00/00, 02→1c
  00/00 and 02→2d 00/4f, plus a lone `0x60` byte about once a second. In 97 of its writes it put
  these in the same `write()` as video packets.

## 3. Goals for step one

1. A live picture of the PC desktop in the goggles: moving a window on the PC moves it in the goggles.
2. It runs for 10 minutes without freezing, and the delay stays flat instead of creeping up.
3. Both the PC program and the bridge report rates and timings, so we can see where the delay goes.
4. The PC side doesn't depend on the bridge. Moving to a Pi later changes only the "send to bridge" part.

## 4. Non-goals (step one)

- The sims themselves, stick input through the goggles, audio, a GUI.
- Squeezing out latency beyond sensible low-latency settings.
- Generating our own control messages, such as pings with fresh sequence numbers.
- Recovering when the goggles go to sleep. Re-plugging the cable is enough for now.
- The Raspberry Pi bridge.

## 5. Anti-goals: these would count as failure even if a picture appears

- Sending the goggles anything outside the rules in §6.1.
- A delay that keeps growing the longer it runs (queues filling up).
- DJI-derived material ending up anywhere public.

## 6. Constraints

### 6.1 The owner's rules (QWEN.md §0), applied to this design

Every byte sent to the goggles must be one of:

- **(a) The app's own bytes, unchanged:** the captured session start and the captured control
  packets that keep the session alive.
- **(b) A video packet built by our packer.** This is allowed only after every header field is
  documented in `work/PROTOCOL.md` with evidence and the owner has reviewed that section. This is the
  checkpoint before anything generated goes to the goggles (QWEN.md Phase 5).

  **What "documented" means for a header field.** The owner left this to my recommendation; this is
  the practical reading. Each field must be one of:
  1. its meaning is established, with evidence; or
  2. a stated rule reproduces its value exactly in every captured video packet. Examples: "always
     this value", "+1 per packet", "equals the payload length", "this checksum over these bytes",
     "this formula over the frame time". The rule is tagged `HYPOTHESIS (unverified)` as to meaning,
     and the packer only produces values the rule produced for the app.

  A field that neither covers blocks generated video: stop and ask the owner. Going beyond the app's
  own stream settings (frame rate, bitrate, resolution) also needs case 1 for every field that
  might encode those settings.

Also:
- Nothing else. Never firmware-update, reset, calibration, pairing or settings-write commands.
- No test or filler traffic to the goggles. Throughput tests run only against the PC desk rig, and
  only with app bytes.
- `work/NOTES.md` and `work/PROTOCOL.md` are kept as the brief requires. Both are behind: the last
  updates were on 2026-10-27 and 2026-10-28.
- Every protocol fact carries evidence (capture file and record number, or `library:function`).
  Otherwise it is tagged `HYPOTHESIS (unverified)`, or written as "unknown".
- DJI-derived data (captured session bytes, clips) stays on this machine and out of any public
  repo. The step-one bridge carries captured app control bytes as data, which is fine for personal
  use. A public release would need those built from documented formats instead. This is a known
  limitation, not step-one work.

### 6.2 Hardware and software on hand

- **Bridge:** Seeed XIAO ESP32-S3.
  - Full-speed USB (64-byte packets) to the goggles. IN transfers are kept at ≤127 packets (8,128 B).
  - Logs on UART0 (D6 = TX) at 921,600 baud through the CH343 USB-serial adapter (1a86:55d3).
  - Flashing needs the BOOT-button procedure, because the firmware owns the USB port.
- **PC → bridge:** Wi-Fi. The XIAO joins the home 2.4 GHz network. The PC has only wired Ethernet
  (`eno1`) and no Wi-Fi of its own. The Wi-Fi name and password live in a local file that the owner
  fills in. They are never printed, logged or copied anywhere else.
  - The alternative is the CH343 serial adapter run at a few Mbaud. The owner agreed to use Wi-Fi
    if it's faster than that. Task 4 measures both.
  - Wi-Fi is kept if it sustains more throughput than the serial link and its worst delay spikes
    stay short enough not to freeze the picture. The builder sets the threshold from the
    measurements.
  - Otherwise the serial link carries the video and the log moves to a second channel, which the
    builder chooses.
  - The bridge's "receive from PC" part is written so either link can sit behind it.
- **PC:**
  - Ubuntu, GNOME on Wayland, RTX 3080 (NVIDIA driver 580, `libnvidia-encode` present).
  - GStreamer 1.28.2 with Python bindings (`gi`), `pipewiresrc`, and `xdg-desktop-portal-gnome`.
  - **Missing:** GStreamer's NVENC plugin (`gstreamer1.0-plugins-bad`, which also provides
    `h264parse`). The owner installs it with apt.
- **Desk rig:** with the XIAO plugged into the PC, it switches itself to 18d1:2d00 after 8 s. The
  Android udev rules give the owner's user access to 2d00 but not to 4ee1.

### 6.3 Speed budget (estimates until task 4 measures them)

- **The app's stream:** about 0.30 MB/s on average, frames up to about 100 KB. The replayed clip
  averaged about 0.22 MB/s.
- **The XIAO's USB link:** full speed is at most about 1.2 MB/s in theory. The practical maximum
  with this driver is unknown. At least 0.25 MB/s has been shown.
- **Wi-Fi to the XIAO:** unknown. My guess is 1–2 MB/s, with occasional delay spikes.

## 7. How it works

```
PC                                                      XIAO ESP32-S3                       Goggles 2
screen ─ portal/PipeWire ─ scale 1920x1080 ─ NVENC ─┐
                                                    packer (DJI video packets)
                                                    └─ TCP over Ethernet → router → Wi-Fi ─→ video queue ─┐
                                                                                     session start (app bytes, gates)
                                                                                     keep-alive loop (app bytes) ┴→ USB IN ≤8128 B ─→ decode, display
                                                       ←── "session ready" / "need keyframe" ───────────────── goggles' messages (logged)
```

### 7.1 PC sender (Python; `src/pc_sender/`, shared protocol code in `src/common/`)

- **Capture.** The desktop is captured through GNOME's ScreenCast portal into PipeWire. The owner
  clicks "Share" once.
- **Encode.**
  - The picture is scaled to 1920×1080 and letterboxed if the desktop isn't 16:9.
  - Encoding uses NVENC with the app's stream settings: constrained Baseline, level 4.0, no
    B-frames, and SPS and PPS ahead of every IDR, laid out as the app lays them out.
  - Low-latency encoder settings (QWEN.md 6.4).
  - The frame rate and bitrate start near the app's own (about 14 fps, about 0.3 MB/s). Raising
    them is a later, measured experiment.
- **IDRs.** An IDR goes out when a session starts, after any skipped frame, and otherwise
  periodically within the app's observed 12–17 s range.
- **Packer.** It turns one encoded frame into one or more DJI video packets: the mux header, the
  video header and the H.264 bytes. It splits frames the way the app does. Its field rules come
  from task 3. It is unit-tested against the capture: unpacking and repacking every captured video
  packet must reproduce it byte for byte.
- **Skip, don't queue.** When the bridge can't take a frame right away, the PC drops it **before**
  packing it, so the packet sequence the goggles see has no gaps, and forces the next frame to be an
  IDR. The delay can never build up.
- **Session ready.** The PC sends video only while the bridge reports "session ready". Each new
  session restarts the packer's counters and begins with an IDR, as the app's session did.
- **Link to the bridge.** TCP with `TCP_NODELAY`, carrying a small framing of our own (length and
  type). The framing carries video packets from the PC to the bridge, and status, "session ready"
  and "need keyframe" from the bridge to the PC.
- **Stats** once a second: fps, kB/s, frames skipped, encode time, send backlog.

### 7.2 Bridge firmware (XIAO; `src/bridge_xiao/`, PlatformIO, built from the `esp32-aoa-test` spike)

**Kept from the spike:**
- the AOA phone/accessory switching;
- the USB class driver with the 8,128-byte piece rule and the failed-transfer count;
- the gated replay of the session start;
- the logging of what the goggles send.

**New:**
- **Session data in flash,** built by a script from the wire capture (like `make_clip.py`):
  1. the app's writes up to and including the 0b/1a reply, with the two gates, exactly as now;
  2. the control packets the app sent after video began, in order and on their recorded schedule,
     played as a loop.

  The app's video is no longer stored. The loop repeats the app's sequence numbers. That worked in
  the spike, but only minutes of it have been seen.
- **Two sources share the USB IN pipe after the session starts:** the keep-alive loop and the video
  packets from the PC. A packet is never split by another packet: control goes between video packets.
  The app sometimes put pings and video in one `write()`, while the bridge sends them as separate
  transfers. The bytes are the same; only the transfer boundaries differ. `HYPOTHESIS (unverified)`:
  the goggles parse a byte stream and don't care where transfers end.
- **Defence in depth.** The bridge forwards only well-formed video packets from the PC (the
  `55 CC 4A 57` mux header with a consistent length). It drops and logs anything else. So even a
  buggy PC program can't send the goggles something new.
- **Session state.** Until the session start has completed, the bridge discards PC video and tells
  the PC it isn't ready. When the session is up, it says "session ready". When its video queue is
  full, it stops reading from TCP. The PC sees this and skips frames.
- **Wi-Fi.** The XIAO joins the home network as a station with power saving off. It is reachable
  under a fixed mDNS name, and also logs its IP.
- **Log.** As today, plus Wi-Fi and TCP state, queue depth, USB kB/s, failed transfers and frames
  received.

### 7.3 Desk rig (`work/scripts/fake_goggles.py`, extended)

The PC plays the goggles, using the goggles' own trigger bytes from the capture. The whole chain
(PC sender → Wi-Fi → XIAO → USB → PC) then runs without the goggles. Both ends share one clock, so
the rig can:
- measure the network-plus-bridge delay exactly;
- check that every video packet arrives unchanged;
- check that the keep-alive loop runs.

Every change is desk-tested before it goes to the goggles.

## 8. Order of work and checkpoints

1. **Notes catch-up.**
   - Bring `NOTES.md` and `PROTOCOL.md` up to date with the evidence from 2026-10-29 to 2026-10-31:
     the wire capture, the session start and gates, the goggles' messages, the ESP32-S3 127-packet
     limit, and the replay result.
   - Correct PROTOCOL.md's outdated "byte transformation" sections. Video is plain H.264 (see
     memory and the capture).
2. **New captures (the owner with the phone, using `capture_wire.py` as on 2026-10-31).**
   - A session of at least 15 minutes, so the keep-alive loop covers the 10-minute run without
     repeating.
   - If possible, a session at the app's 60 fps setting, to help explain the header.
   - A second session start, to see what resets.

   The keep-alive data is built from the longest capture.
3. **Video packet analysis, offline, with nothing sent to the goggles.**
   - Document every header field per §6.1(b), across all captures.
   - Document the H.264 layout: NAL order, SPS/PPS placement, whether there are AUDs.
   - Record the encoder settings that the SPS/PPS reveal.
   - A field with no established meaning and no reproducing rule is written "unknown". Stop and ask
     the owner. Don't guess.
   - Write the packer and its byte-exact tests against all captured video packets.
   - Alongside this, and not blocking the test pattern: read the app's video-framing code statically
     to confirm field meanings. Start from `libunrealbridge.so` `ServiceportAsyncIO::Write` and the
     `libdjisdk_datalink.so` send path (QWEN.md Phases 2–3), under the untrusted-APK rules: Ghidra
     or rizin only, nothing executed.
   - **CHECKPOINT (owner):** review PROTOCOL.md's video packet section. No generated packet goes to
     the goggles before this.
4. **Measure the links, desk only.**
   - Measure Wi-Fi throughput and delay spikes from the PC to the XIAO. Measure the same for the
     serial adapter at its highest reliable baud rate, then choose per §6.2.
   - Measure the XIAO's maximum USB rate to the PC rig, using app video packets.
   - Pick step one's frame rate and bitrate from the results.
5. **Bridge firmware and PC link, desk-tested end to end.** Push the captured app frames through the
   packer and the bridge, and check them byte for byte at the rig.
6. **Test pattern in the goggles** (QWEN.md 6.3). An encoded test pattern goes out with the app's
   stream settings. **Milestone:** a generated picture in the goggles.
7. **The desktop in the goggles:** portal capture with NVENC. **Milestone:** goal 1.
8. **A 10-minute run with timings** (goals 2 and 3). Optionally measure glass-to-glass delay by
   filming a millisecond timer next to the goggles' lens (QWEN.md 6.6).

Each checkpoint and milestone ends with a report in the brief's §6 format, then a stop for the
owner.

## 9. Left to the builder

- The libraries inside each part. GStreamer through Python is suggested for the PC; Arduino and
  PlatformIO for the XIAO, as in the spike.
- The PC↔bridge framing details, the port, and the mDNS name.
- Whether to use the portal's restore token (no "Share" prompt each time), and whether to show the
  cursor.
- How "skip, don't queue" is implemented, as long as the delay can't grow and the goggles always
  get a valid stream.
- Code structure, and any tests beyond the packer's byte-exact tests and the desk rig.

## 10. Unknowns and risks

- **Unexplained header fields.** Task 3 may find fields that can't be explained. Under the rules,
  that could block generated video until more evidence turns up, for example from the app's code.
- **Goggles' tolerances.** Unknown whether the goggles care about frame-counter gaps, timestamp
  values, frame rate or transfer boundaries.
- **The keep-alive loop.** Unknown whether a looping keep-alive with repeating sequence numbers holds
  up over long runs. Only minutes have been seen. The 15-minute capture (task 2) avoids repeats
  within the 10-minute run. If the loop still breaks a session, stop and ask the owner: generated
  pings are a non-goal and would need a rule decision.
- **Link speeds.** The real Wi-Fi and USB throughput are unknown. Below about 0.3 MB/s sustained, the
  picture gets softer or slower.
- **The "connect" message.** When video stalled, the goggles showed a "connect" message. How long
  they wait before showing it is unknown.

## 11. Calls I made (for the owner to check)

- Wi-Fi from the PC to the XIAO (the owner agreed to Wi-Fi if it's faster than the serial
  adapter), with TCP rather than UDP for step one. Both links are measured; the serial link is the
  fallback.
- The keep-alive is a byte-exact replay of the app's packets, not generated pings.
- "Documented" header fields use the practical reading in §6.1(b), at the owner's request for my
  recommendation. Reading the app's code runs alongside to confirm meanings.
- The bridge refuses anything from the PC that isn't a well-formed video packet.
- Counters restart at each session, and the first frame is an IDR.
- The frame rate and bitrate start at the app's own and go up later.
- The PC skips frames (and forces an IDR) rather than queuing them.
- New code goes in `src/` (`src/pc_sender`, `src/common`, `src/bridge_xiao`). `esp32-aoa-test`
  stays as the spike.
- The project folder isn't a git repository, so this document isn't committed.
