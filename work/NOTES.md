# Reverse Engineering Notes — DJI Virtual Flight Video Streaming Protocol

Append-only log. Date every entry. Back every claim with evidence.

---

## 2025-01-XX Static Analysis Phase

### APK Summary
- Package: `com.dji.virtual_flight`, version 1.4.0
- Engine: Unreal Engine 4.26 ( IMPLEMENT_MODULE_DJIEncoder, IMPLEMENT_MODULE_UnrealBridge )
- Native ABI: armeabi-v7a only (32-bit ARM Thumb-2)
- OBB: assets/main.obb.png (1.9 GB — game assets, ignored for protocol analysis)

### Native Libraries Extracted

| Library | Size | Role |
|---|---|---|
| libUE4.so | 140 MB | Game + DJIEncoder + DjiRemoteController |
| libdjisdk_jni.so | 6.5 MB | JNI bindings (single USB entry: JNI_LoadUsbAccessory) |
| libdjisdk_datalink.so | 1.1 MB | Transport layer: AOA, TCP, UDP, WiFi |
| libunrealbridge.so | 53 KB | Bridge between UE4 and DJI datalink |
| libavcodec.so | 12 MB | FFmpeg codecs (includes H.264 decoder; encoder is external) |
| libx264_164.so | 1.5 MB | x264 H.264 encoder |
| libmediandk.so | 16 KB | Android MediaCodec wrapper |

### Evidence Source: libunrealbridge.so rodata (.rodata at 0xba20, 0x86f bytes)

**VID/PID USB accessory filter strings:**
- `#VID_2CA3&PID_1004#` — DJI Goggles 2 (base device ID)
- `#VID_2CA3&PID_1020&MI_00#` / `&MI_02#` — alternate interface 0 and 2
- `#VID_2CA3&PID_001F&MI_03#` / `&MI_04#` — another device, interfaces 3 and 4
- `#VID_2CA3&PID_1006&MI_02#` / `&MI_04#` — yet another variant

All VID 0x2CA3 = DJI Inc. PID suffixes distinguish different functional modes/interfaces.

**Class structure (from demangled symbols):**
```
dji::unrealbridge::AsyncIO                      // abstract base
  └── dji::unrealbridge::ServiceportAsyncIO     // concrete USB bridge
        inherits: IServicePort, IDataLinkDataObserver,
                IServicePortConnectionObserver, enable_shared_from_this

dji::unrealbridge::GetAsyncIO(ServiceType, ServiceManifest const&) → shared_ptr<AsyncIO>
dji::unrealbridge::InitUnrealBridge()
dji::unrealbridge::UnInitUnrealBridge()
```

**ServiceportAsyncIO methods (evidence: symbol addresses 0x7381-0x9141):**
| Method | Offset | Size | Args |
|---|---|---|---|
| Open() | 0x75e9 | 22 B | void |
| Close() | 0x7459 | 104 B | void |
| Write(buf, len) | 0x77f7 | 32 B | (const void*, unsigned int) |
| Read(callback) | 0x74fd | 40 B | (callback: fn(ptr, uint)) |
| GetServiceType() | 0x79a7 | 56 B | returns ServiceType |
| Status() | 0x82d5 | 66 B | returns AsyncIOStatus |
| SetStatusCallback(cb) | 0xdb84 | 48 B | (void*, function<void(AsyncIOStatus)>) |
| OnServicePortAdded(id, port) | 0x7ae1 | 66 B | (string id, shared_ptr<IServicePort>) |
| OnServicePortRemoved(id, port) | 0x7c05 | 48 B | (string id, shared_ptr<IServicePort>) |
| OnRecvData(id, seq, buffer) | 0x7c81 | 124 B | (string id, int, const Buffer&) |
| OnRecvMediaData(type, id, seq, buffer) | 0x79a7 | 56 B | (MediaStreamType, string id, u8, const Buffer&) |
| OnRecvCompositeData(id, buffer, seq) | 0x78fb | 56 B | (string id, const Buffer&, u8) |

### Evidence Source: libdjisdk_datalink.so rodata (.rodata at 0xf6830, ~0xe2a5 bytes)

**ServicePortFactory (static analysis of .text + rodata):**
```cpp
// Called once at app init
dji::core::ServicePortFactory::Initialize();

// Get AOA port (VID/PID filtered by Android AOA framework → /dev/usb_accessory)
auto port = ServicePortFactory::GetInstance()->GetServicePort(ServicePortType_AOA);

// Wire up observers
port->SetDataObserver(weak_ptr<IDataLinkDataObserver>);       // general data callbacks
port->SetConnectionObserver(weak_ptr<IServicePortConnectionObserver>);  // connect/disconnect
port->SetConnectionVideoObserver(weak_ptr<IServicePortConnectionVideoObserver>);  // video events
```

**AoaServicePort::Impl — key methods (from symbols):**
| Method | Offset | Size | Args |
|---|---|---|---|
| Start() | 0x753 | 156 B | starts USB datalink manager, spawns read/write threads |
| Stop() | 0x88b | 16 B | stops threads |
| SendData(datalink_id, data*, size) | 0xad5 | 404 B | core send function |
| AddDevice(DjiBaseDevInfo*) | 0xe9d | 1052 B | device discovered callback |
| RemoveDevice(DjiBaseDevInfo*) | 0x315 | 396 B | device removed |
| FindDevice(id) | 0x54d | 132 B | lookup by datalink_id string |
| GetDevice(id) | 0x4b3 | 98 B | get active device info |
| PrintRate(id) | 0x95d | 560 B | bandwidth reporting callback |
| Initialize() | 0x65d | 14 B | setup internals |

**Log strings reveal data flow:**
```
"start usb datalinmgr"              // Start() begins
"Aoa-ServicePort]SendData pinfo is null,datalink_id:"  // checks port info exists
"[Aoa-ServicePort]SendData buf_send_size + pinfo->buffer_out_len > buffer_out_size"  // overflow check
"Unity UsbDatalinkMgr::onDeviceAdd model_name ="     // device connected (has model name!)
"UsbDatalinkMgr::fd"               // tracks USB file descriptor
"g_pModuleMediator->OnDataLinkAdded start->datalink_id:"  // registers with mediator
"Aoa-ServicePort]get data error back to normal"  // recovery from errors
"[AOA] Rate: MB/s KB/s"            // throughput monitoring
```

**Device tracking (static analysis):**
`std::map<std::string datalink_id, shared_ptr<AoaServicePortInfo>>` — maps each device by ID.
AoaServicePortInfo stores: string + unsigned long long (likely model + firmware or serial).

**Transport options:**
- `ServicePortType_AOA` — USB accessory (primary for goggles)
- `ServiceType_WIFI` — WiFi datalink (OcuSync etc.)
- TcpServicePort — TCP transport (127.0.0.1 default, separate cmd/video ports)
- UdpSocketForVideo — UDP video streaming
- LocalSocketForVideo — Android local socket (`/dev/socket/...`)
- WifiServicePort — WiFi datalink

**Component/Service types from rodata:**
Camera, Gimbal, Battery, FlightController, RemoteController, Airlink, Payload, Datalink, Shoot, Record, Media, Playback, Thermal, Control, Calibrate, Voltage, Temperature, Channel, RCMode, SecondaryVideo, WifiLink, OcuSyncLink, LBAirLink, QXRTK, BaseStation, ProductConnect, ProductDisconnect

These are the `datalink_id` values that SendData can target.

**FEC (Forward Error Correction):**
Jerasure library included: Cauchy and Reed-Solomon erasure coding matrices.
Used for video stream resilience — FEC packets generated from data blocks.
Evidence: `cauchy_*_coding_matrix`, `gf_*`, `jerasure_matrix_encode()`, `w=8/16/32` GF operations.

**Authentication/Crypto (libtomcrypt):**
RSA verify, HMAC, `dji_image_verify`, `invalid auth key: 0x%08x` referenced in QWEN.md.
Present as static references in libdjisdk_datalink.so but not directly visible in rodata strings.

### Evidence Source: libUE4.so

**DJI integration (symbol cross-references):**
```cpp
// UE4 calls into unrealbridge to get async IO for datalink
dji::unrealbridge::GetAsyncIO(ServiceType, ServiceManifest const&)  // UND symbol
dji::unrealbridge::InitUnrealBridge()  // called once
dji::unrealbridge::UnInitUnrealBridge()  // cleanup

// UE4 has its own DJI classes:
IMPLEMENT_MODULE_DJIEncoder         // video encoder module
IMPLEMENT_MODULE_UnrealBridge       // bridge module
IMPLEMENT_MODULE_DjiRemoteController // stick/data module
```

**Video codec support:**
- `AMediaCodec_*` — Android hardware encoder (H.264 via `video/avc`)
- `x264_encoder_open_164`, `x264_param_default_preset`, `x264_param_apply_profile` — software fallback
- Audio: Opus, AAC codecs present
- FFmpeg libs included for any software fallback

**VideoStreamIQMsg (from libdjisdk_datalink.so):**
```cpp
dji::sdk::VideoStreamIQMsg::FromJson(string) → configuration
dji::sdk::CameraVideoStream::FromJson(string)
dji::sdk::CameraVideoStreamTypeMsg::FromJson(string)
```
These JSON-parsable messages carry camera/encoder settings (resolution, bitrate, etc.).

### Data Flow Summary (from static analysis)

```
UE4 Render → DJIEncoder module → AMediaCodec(H.264) or x264
  ↓
AMediaCodec_dequeueOutputBuffer → Buffer with H.264 NAL units
  ↓
ServiceportAsyncIO::Write() [via GetAsyncIO(Media, manifest)]
  ↓
dji::core::AoaServicePort::Impl::SendData(datalink_id, data, size)
  ↓
DJI internal framing (unknown format — NEEDS DYNAMIC ANALYSIS)
  ↓
Bulk OUT on /dev/usb_accessory → goggles

Reverse path:
goggles → Bulk IN → read thread → callback → OnRecvMediaData() / OnRecvData()
```

### Key Unresolved Questions

1. **Wire framing:** What header does SendData add? (magic bytes, length, channel id, CRC?)
2. **ServiceType enum values:** What numeric values map to what streams? (need source code)
3. **MediaStreamType enum values:** VIDEO vs AUDIO vs DATA types?
4. **Session handshake:** Who speaks first after AOA START? Version negotiation? Auth challenge?
5. **Encoder settings:** Resolution, fps, profile, level — set at runtime via AMediaFormat, not visible statically
6. **DUML presence:** DJI's internal command protocol starts with 0x55; not confirmed on USB wire
7. **Encryption:** Is there an XOR cipher or other obfuscation on the transport layer?

---

### Next Steps (Dynamic Analysis Required)

- Phase 5A: Frida script to intercept reads/writes on `/dev/usb_accessory`
- Phase 5A: Hook AMediaCodec_configure to capture encoder settings
- Phase 5A: Hook AoaServicePort::Impl::SendData to see pre-framing data + datalink_id strings
- Phase 5A: Hook ServiceportAsyncIO::Write to see data just before wire transmission

---

## 2026-10-29 (note added 2026-10-31)

No NOTES.md entry was written that day. The Phase 5A–5C capture analysis from 2026-10-28/29 is in PROTOCOL.md §5. Parts of it are wrong; see the 2026-10-30 entry and PROTOCOL.md §9.

## 2026-10-30 Capture re-analysis and the PC-mode replay test

- Re-parsed `captures/dji-v6-full.bin`: 11,547 records from a Frida hook on `AoaServicePort[::Impl]::SendData`, every record doubled because both symbols are hooked. Findings:
  - bytes 4–5 of a video packet = packet length − 8, in 11,547/11,547 records;
  - bytes 15–16 (repeated at 39–40) = u16 LE frame counter;
  - the payload is standard H.264. The SPS at byte 67 is `67 42 00 28 da 01 e0 08 9f 95`: Baseline, level 4.0, 1920×1080 with crop from 1088, POC type 2, 1 reference frame. It is followed by a PPS and an IDR slice.
  - PROTOCOL.md's "byte transformation", "AUD/SEI" and "pseudo-random field_a" readings are wrong (corrected in PROTOCOL.md §9).
- App→goggles control packets are DUML v1. CRC8 uses init 0x77 with reflected poly 0x8C; CRC16 uses init 0x3692 with reflected poly 0x8408. Both checked against the capture.
- `libunrealbridge.so` `_INIT_0` @0x16b20 builds the VID/PID → endpoint tables. Goggles 2's PC-mode PID 0x0020 isn't in them. The datalink has only the Wifi/Tcp/Aoa service ports, so the app never drives the goggles as a USB device.
- PC-mode replay test (`scripts/replay_pc_mode.py`, owner-approved, byte-exact app packets): no picture. Logs: `captures/replay-pc-mode-20261030-114546.log`, `-115028.log`. IF3/5/6/7 time out; IF4 accepts the data and ignores it. Conclusion: a USB device-capable bridge is needed.

## 2026-10-31 Raw wire capture, XIAO bridge spike, first video in the goggles

- **Phone:** an Android phone, not rooted. The installed `com.dji.virtual_flight` is a repackaged debuggable build with Frida Gadget 17.23.3 listening on 0.0.0.0:27042 with a token. The token was taken from the app's own `libfrida-gadget.config.so` and stored in `work/.frida-token`, mode 600.
- **Capture tool:** `scripts/capture_wire.py` + `scripts/capture-wire-v7.js` hook libc read/write/readv/writev on the fd whose link is `/dev/usb_accessory`. The hooks are passive. Captures are written in DJIWIRE1 format. Stop only with SIGINT: a forced stop crashed the app once (SIGSEGV 15:10:41).
- **Capture `captures/wire-20261031-151408.bin` / `.log`** (124 s, from the session start, 4,469 records):
  - the goggles' first ACK from 1c to the app's 00/00 ping is at record 262 (t = 10.486 s);
  - the app reacts with REQ 02→3c 00/ff (rec 263) and 02→bc 00/4f (rec 265);
  - the goggles send REQ 1c→02 0b/51 (rec 276), and the app replies 02→1c 0b/1a, payload `01 01 00 00` (rec 277);
  - the first video packet is an 11,141 B IDR with frame counter 0 (rec 283, t = 11.236 s).

  The app never ACKs the goggles' REQs. Details are in PROTOCOL.md §9.
- **esp32-aoa-test runs** (XIAO ESP32-S3 acting as the phone):
  - **Run 1** (`captures/esp32-goggles-20261031-144818.log`, open-loop clip): AOA handshake OK; the stream stopped after the first video frame.
  - **Run 2** (`esp32-goggles-20261031-205051.log`, byte-exact replay of the wire capture with two gates): both gates opened, and the goggles ACKed 00/ff ("E3T ZV900 AC Feb 26 2025|12:39:57"), 00/4f and 0b/1a. Same stall after the first keyframe.
- **Root cause of the stall:**
  - The ESP32-S3 USB core counts at most 127 packets per transfer (GHWCFG3 PktSizeWidth code 3; SDK `soc/esp32s3/include/soc/usb_reg.h`).
  - Arduino-esp32 2.0.14's TinyUSB `dcd_esp32sx.c` `dcd_edpt_xfer` writes `(packets << 19) | len` without clamping, as seen in the disassembly of `libarduino_tinyusb.a`.
  - So IN transfers over 8,128 B were cut short and reported done. The fix is `PIECE_SIZE 8128`.
- **Desk test** with `scripts/fake_goggles.py` (the PC plays the goggles): 50 s, 498 frames, in real time, every packet byte-identical to the app's (`captures/fake-goggles-*.txt`).
- **Run 3 (fixed firmware, 21:06): the owner saw the app's replayed video in the goggles.** No serial log for this run: the UART wire was loose and `esp32-goggles-20261031-210513.log` is empty.
- **Design and plan for step one** (the PC desktop in the goggles) approved: `docs/superpowers/specs/2026-10-31-pc-screen-to-goggles-design.md` and `docs/superpowers/plans/2026-10-31-pc-screen-to-goggles.md`.

## 2026-10-31 Step-one Task 3 CHECKPOINT report (video packet header)

Done:
- Analysed every header byte of the app's 1,541 video packets: `scripts/analyze_video_header.py` on `captures/wire-20261031-151408.bin`.
- Wrote the field table into PROTOCOL.md §9.5 and the encoder settings into §9.5a.
- Built `src/common/video.py` (parser, builder, packer) and `src/common/h264.py`. Tests: `cd src && python3 -m unittest discover -s tests`, 14/14 OK at the time of this report.

Confirmed:
- Every byte 8–66 follows a rule that holds in all 1,541 packets (no "NO RULE").
- Our packer rebuilds all 1,541 packets byte for byte from just the H.264 frame and the time value, with the counter starting at 0 (`test_packer_reproduces_every_session`).
- Lengths at bytes 4, 11 and 55; header crc8 at byte 31; crc16 at the end.
- The packet counter is at bytes 15–16, copied at 39–40.
- The time field `t` at bytes 43–46 is Unix time in ms (slope 1000.0/s).
- The stream is H.264 Baseline, level 4.0, 1920×1080, with 4-byte start codes and no AUD/SEI.

Hypotheses (case 2: a rule reproduces the value, meaning unverified):
- 14 constant bytes at 17–30, plus constants at 13–14, 32–35 and 47–54; they are copied unchanged.
- t = epoch ms mod 2³². The capture start fits the wall clock to 48.7 s.
- The split-frame flags (bytes 36, 37, 59) and "continuation t = t + 1" come from a **single** split frame.

Next:
- Re-run the analyzer and tests on the ≥15-min and 60 fps captures (Task 2).
- Read the app's framing code statically (Step 8).
- Meanwhile: link measurements and the bridge desk tests, which send nothing generated to the goggles.

Need owner:
- Review PROTOCOL.md §9.5/§9.5a and approve generated video packets going to the goggles.
- Until then, only the app's own bytes go to the goggles.

## 2026-11-01 Step-one Task 4: link measurements (desk only)

Setup: XIAO with the link-test firmware (`src/bridge_xiao`, env linktest), Wi-Fi RSSI −42 dBm. The first attempt joined the wrong, distant network at −85/−90 dBm and stalled for seconds; the owner fixed the SSID. Tool: `src/tools/linktest.py`. Results files: `captures/linktest-20261101-000135.txt`, `-000404.txt`, `-000623.txt`.

| link | throughput | round trip (echo) |
|---|---|---|
| Wi-Fi, idle | n/a | p50 3.7–4.1 ms, p99 9–20 ms, max 12–75 ms |
| Wi-Fi sink (saturated) | 0.89–0.94 MB/s | p50 76–92 ms, p99 118–156 ms, max 0.36–1.2 s while saturated |
| UART 3 Mbaud | 0.293 MB/s, 0 errors | n/a |
| UART 4 Mbaud | 0.376 MB/s, 0 errors | n/a |

Decision (plan Task 4 step 6): **Wi-Fi.** It carries about 2.4× the best clean UART rate, and its idle p99 echo is ≤ 50 ms. The saturated-link spikes come from deliberate queueing; real streaming sits near 0.3 MB/s with frame skipping. The Task 5/6 desk runs measure real delay.

## 2026-11-01 Step-one Task 5: bridge desk runs (fake_goggles plays the goggles on the PC)

Firmware: `src/bridge_xiao` env xiao. Session data: `session.bin` from wire-20261031-151408, whose start part is byte-identical to the goggles-proven clip.bin records 0–77. Logs: `captures/esp32-bridge-desk-*.log`; rig outputs: `captures/fake-goggles-*-run{A,B2,C2,D}.txt`.

- **Finding and fix:** a USB port reset did not restart the bridge session. The goggles reconfigure within ~100 ms and the sender checked "open" only once a second, so runs B/C ran on run A's session. Fix: a USB epoch, bumped on every reset and every open; the session ends as soon as it changes. Rig check: `--reset` flags any video that arrives before the session start finished.
- **A** (no sender, 60 s): both gates opened on the goggles' trigger bytes; the keep-alive loop ran (548×0e, 272×2d, 207×1c, 69×`60`); no video; every packet matches the app.
- **B2** (fresh session + `push_capture --malformed-test`):
  - the session restarted after the reset, and the sender waited for it;
  - the bridge dropped a flipped-byte packet and a channel-0x49 packet, answering 2 NEED_KEYFRAME;
  - every packet reaching the rig was the app's.
- **C2** (app video at recorded timing, 120 s):
  - first keyframe only after both gates;
  - 1,668 frames, against ≈1,674 expected;
  - longest pause 0.41 s, failed 0, queue 0, every packet matches the app.
- **D** (app video as fast as possible, 30 s): end-to-end Wi-Fi → XIAO → USB averages **813 kB/s** (max 859, min 381) over 33 active seconds, failed 0.

Step-one defaults: `--fps 14`, `--kbps` = min(2400, 0.7 × 813 × 8 = 4552) = **2400**.

## 2026-11-01 Step-one Task 5 milestone report: app video through the new bridge, on the goggles

Done:
- XIAO with the bridge firmware plugged into the goggles in Virtual Flight mode.
- The PC sent the app's own recorded video packets, unchanged, over Wi-Fi (`src/tools/push_capture.py`, recorded timing). Log: `captures/esp32-bridge-desk-*.log` (last session); sender output: `captures/push-capture-goggles-*.txt`.

Confirmed:
- The goggles ran the session start: both gates opened on their real replies.
- The owner saw the video ("smooth ish").
- Bridge stats over 81 two-second lines: goggles read on average 194 kB/s, queue ≤ 1, 0 failed transfers, no resets, no dropped packets. 32.3 MB of video delivered.

Hypotheses:
- The slight unevenness is the recording's own timing (~13.5 fps, uneven write times), not the bridge. Unverified.

Next:
- Task 2: long phone capture.
- Task 3: re-check the header rules and get owner approval.
- Task 6: desk run with our own encoder; after approval, the test pattern on the goggles.

Need owner: the phone capture; the review of PROTOCOL.md §9.5.

## 2026-11-01 Step-one Task 2: long capture; Task 3 re-check

- **Capture** `captures/wire-20261101-010432.bin` / `.log` (434 MB; tool output `captures/capture-wire-run-*.txt`): one session with 17.3 min of video (52 s → 1,087 s), 19,738 video packets.
  - It ended when the goggles' cable was unplugged: the app process ended, the gadget port closed, and Frida reported "connection-terminated". So no second session start was captured.
  - No 60 fps capture yet. It's optional in the plan.
- **New facts** (PROTOCOL.md §9.2): the app can start video before the goggles' 0b/51, and answers that later with 0b/1a bundled with pings. The app's one-byte write is `e0` in this session (it was `60` before).
- **`src/tools/make_session.py`** now handles both orders. The 0b/1a packet is split out unchanged behind gate 2, and video waits for it, as in the first capture.
  - `session.bin` is rebuilt from this capture: 118 start records, 8,210 keep-alive records looping every 1,034.6 s, so a 10-minute run never repeats.
  - Flashed with `src/bridge_xiao/reflash.sh session`, no BOOT button. Desk check `captures/fake-goggles-*-session2.txt`: both gates, keep-alive including `e0`, every packet the app's.
- **Task 3 re-check** across both captures (21,279 packets):
  - every header byte still has a rule;
  - the packer rebuilds all 21,279 byte for byte;
  - the split-frame flags and "t + 1 on the continuation" hold in all 9 split frames (8 new, including keyframes);
  - the largest packet is still 65,473 B;
  - t fits the write times to within 9 ms.

## 2026-11-01 Step-one Task 7: screen capture desk runs (desk rig, not the goggles)

Sender: `python3 -m pc_sender --source screen`, using the GNOME ScreenCast portal, 14 fps, 2400 kbit/s. Outputs: `captures/pc-sender-*-screen*.txt`, `captures/fake-goggles-*-screen*.txt`.

- **Run 1** (240 s; the owner clicked Share, moved windows ~1 min, then left the desktop idle ~1 min):
  - the rig got 139–142 frames per 10 s throughout, including the idle minute (pipewiresrc keepalive + videorate work);
  - one skip event at ~65 s: 15 frames skipped in total, recovered with an IDR;
  - every video packet rebuilds exactly, every other packet is the app's;
  - delay PC→rig p50 20.8 ms, p99 118.8 ms, max 423 ms. Screen frames are larger than the test pattern's: IDRs 30–38 KB.
- **Run 2** (180 s, no prompt: the portal restore token in `~/.config/goggles-bridge/screencast-token` worked):
  - delay per minute: p50 21.5 / 23.2 / 23.0 ms; p99 152.8 / 75.8 / 77.6 ms. Flat, no creep.
  - One packet in minute 1 shows a 5.0 s delay, while the rig's longest arrival gap was 0.44 s. Unexplained; probably a matching artefact at session start, where counters restart. To watch.

## 2026-11-01 Task 3 CHECKPOINT: owner approval

- The owner approved sending packer-built video packets to the goggles ("sure", answering "Do you approve sending generated video to the goggles?").
- The basis: the PROTOCOL.md §9.5 rules, which rebuild all 21,279 captured packets byte for byte.
- Every other byte sent stays the app's own, from `session.bin`.
- Next: the test pattern in the goggles (Task 6 Step 9), then the desktop (Task 7 Step 4), then the 10-minute run.

## 2026-11-01 Step-one Task 6 Step 9: test pattern in the goggles (MILESTONE)

- **Setup:** `python3 -m pc_sender --source test --bridge <xiao-ip>` (output `captures/pc-sender-20261101-024952-goggles-test.txt`). The XIAO was moved from the PC to the goggles while the sender ran; the serial log is `captures/esp32-bridge-desk-20261101-010705.log`.
- **Owner:** "i see the test pattern".
- **Bridge log:**
  - AOA strings as before; START; accessory mode;
  - gate 1 (ACK 1c 00/00) and gate 2 (REQ 1c 0b/51) passed; "session up";
  - dropped 0 malformed / 0 not ready / 0 queue full; failed 0.
- **Sender, goggles session only (54 s at the check):**
  - 13.7–14.7 fps; queued=0 and failed=0 in every status line;
  - skipped stayed at 246, all from the minutes on the PC desk with no USB reader;
  - the test pattern needs only 6–14 kB/s.
- **Goggles' messages** were the same kinds as in the app sessions (REQ 0e 09/43, 09/08, 09/75; bc 00/81; 1c 06/1e; 2e/3c 00/f1; …). Nothing new.
- **Gap found:** the sender resets its packet counter to 0 whenever the bridge reports ready after a TCP reconnect, even if the goggles session didn't change.
  - The app's counter starts at 0 once per session, so a mid-session restart is outside the documented rule.
  - Until it's fixed, a new sender means a replug of the XIAO.

## 2026-11-01 Step-one Task 7 Step 4: desktop in the goggles (MILESTONE), then a stall at 6.5 min

- **Milestone:** the owner said "i see the desktop".
  - Sender: `--source screen`, output `captures/pc-sender-20261101-025254-goggles-screen.txt`.
  - It started after the XIAO was replugged, so the session was fresh: counter 0, both gates.
- **Stall (owner: "it crashed"):** ~6.5 min in (~03:00:24), the goggles stopped reading the AOA bulk-IN endpoint.
  - Bridge log `captures/esp32-bridge-desk-20261101-010705.log`: "goggles haven't read for N s" from line 9260 on; usb stuck at 48.3 MB; failed 0; epoch unchanged.
  - The goggles stayed alive: USB stayed configured, and the periodic REQs (09/08, 09/75, 09/43, 00/81, 06/1e, 0b/51) kept coming.
  - The ACK 1c 00/00 count stopped. That is expected, because the keep-alive pings were stuck behind the blocked write.
  - 0e 09/11 came every 20 s after the stall. It also came before the session start, with no video, so it looks like a "no video" status: an effect, not the cause (meaning unknown).
  - Before the stall: two short slowdowns, at ~373 s and ~389 s (skip → IDR → recovered); then at ~394 s skip → IDR → no more reads.
- **Stream difference found** (scratchpad compare script; app = wire-20261101-010432, 19,730 AUs):

  | | num_ref_frames | PPS default active refs | log2_max_frame_num | constraint flags | VUI |
  |---|---|---|---|---|---|
  | app | 1 | 1 | 4 | 0 | no |
  | nvh264enc | 3 | 3 | 8 | 0xC0 | yes |

  - The PPS also differs: nvh264enc has the deblocking-control flag, the app doesn't.
  - Frame sizes are not the cause. Ours: P max 39.6 KB, IDR ≤ 32.5 KB. The app's: P max 75 KB, IDR max 128.6 KB.
- **HYPOTHESIS (unverified):** the goggles' decoder is set up for the app's stream (1 reference frame). Our 3-reference stream eventually starves its buffers, so the decoder stops and the reader stops reading.
- GStreamer's NVENC elements have no ref-frame control. openh264enc (installed) gives num_ref_frames 1, POC type 2 and Baseline 66.
  - It differs from the app's stream in log2_max_frame_num (15), constraint flags (0xC0), VUI and the deblocking-control flag.
  - It is single-threaded with one slice: test pattern at 36 fps on this Xeon; screen content is not measured yet.

## 2026-11-01 Step-one Task 7: OpenH264 (one reference frame) and the IDR backlog fix, desk runs

- **`pc_sender --encoder openh264`** is now the default; nvenc stays selectable.
  - SPS on the wire (rig `--save-h264`): Baseline 66, level 40, 1920×1080, POC type 2, **num_ref_frames 1**, one slice per frame; nvh264dec decodes it.
  - On the real screen it holds 14.0 fps; capture → encoded p50 78 ms, p99 216 ms (this includes videorate's one-frame hold).
  - Its IDRs are larger: 55.9 KB on the desk runs, up to 118.6 KB on an idle desktop full of text. The app's own reach 128.6 KB.
- **Desk run 1** (`captures/*-20261101-162731-screen-openh264.txt`): every packet rebuilt exactly, but each 55 KB IDR overran one frame time on the link (~0.9 MB/s).
  - The sender skipped the next frame, and that forced another IDR: 2–3 cycles at 2–4 fps, twice in 150 s.
  - With 118 KB IDRs this would loop at ~1 fps.
- **Fix:** `LinkClient` allows up to 64 KB of backlog behind the socket buffer before skipping (was: nothing pending). The test `test_can_send_with_a_small_backlog_behind_a_big_frame` fails with the old rule and passes now; suite 34/34.
- **Desk run 2** (`captures/*-20261101-163711-screen-openh264-run2.txt`):
  - 0 skips once the session was up, 2,056 frames in 150 s, IDRs every 15 s as set;
  - longest pause 0.44 s; every video packet rebuilds; every other packet is the app's.

## 2026-11-04 Step-one Task 7: goggles run with OpenH264, ended by a display resolution change

- The 2026-11-01 goggles run never started: that Claude session ended while the sender was still waiting for the XIAO to be unplugged. Today the owner saw black. The bridge log showed the goggles session up (`accessory open=1 ready=1`) with no PC connected (`client=0`); the black screen was simply no sender.
- **Run** (`captures/pc-sender-20261104-164553-goggles-screen-openh264.txt`, bridge `captures/esp32-bridge-goggles-20261104-164532.log`), from 16:45:53 for 1 min 50 s:
  - ~14 fps, failed 0, queued ≤ 1, usb bytes rising: the goggles read every frame;
  - at 16:47:09–13 a big screen change ran at 230–469 kB/s, above the ~300 kB/s target. The sender skipped 43 frames and made 4 IDR requests over ~4 s, then recovered. This is an OpenH264 rate overshoot; not fixed yet.
- **End:** the owner changed the display resolution in GNOME Settings (opened 16:47:28; owner: "i changed the display resolution").
  - At 16:47:44 pipewiresrc failed with `not-negotiated` and the sender exited.
  - The portal log: "Failed to close GNOME screen cast session: … Object does not exist at path /org/gnome/Mutter/ScreenCast/Session/u1". Mutter had already ended the session.
- **CONFIRMED in mutter 50.1 source** (gitlab tag 50.1, the installed version):
  - `src/backends/meta-screen-cast-monitor-stream.c`: `update_monitor()` returns FALSE when the shared monitor's logical rectangle changes; `on_monitors_changed()` then calls `meta_screen_cast_stream_close()`. Any resolution, scale or position change on the shared monitor ends the cast.
  - GNOME's "stop sharing" ends it the same way. The DisplayConfig serial cannot tell the two apart: it is only bumped in `read_current_state` (hardware re-read), not when a config is applied (`meta_monitor_manager_rebuild`).
- **Fix:** `pc_sender.capture.Capture`. When the pipeline fails, it compares GNOME's display layout (each monitor's current mode, each logical monitor's position/scale/rotation, from `org.gnome.Mutter.DisplayConfig.GetCurrentState`) with the layout when the cast opened.
  - Changed → open a new cast through the portal (restore token, no dialog), keep the packet counter (same goggles session), wait for the new cast's IDR.
  - Unchanged or unreadable → the error stands and the sender exits as before.
  - `portal.open_screencast()` now closes the previous portal session and PipeWire fd first and uses a fresh session token.
  - Tests `tests/test_capture.py` (3): RED (module missing), then GREEN. A live check opened, closed and reopened the real cast in one process: 0.04 s each, no dialog, 43 frames per 3 s, each starting with an IDR, fd reused (old one closed).
- Still unverified: a reopen after a real resolution change (needs the owner to change it during a run). The 10-minute goggles run is still pending.
- 17:25: the run2 sender (`captures/pc-sender-20261104-170002-goggles-screen-openh264-run2.txt`) never reached the bridge: "bridge: no status" for the whole 1500 s.
  - The bridge serial log ends mid-line at 16:55:48 with no USB event on the PC; the XIAO lost power then (its power comes from the goggles). Cause unknown: goggles off or asleep, or the cable pulled; the owner has not said.
  - The wait-for-unplug wrapper saw it already gone at 17:00:03 and started at once. Nothing was sent to the goggles.
  - A run3 sender now waits up to 3 h for the XIAO to come back on Wi-Fi; its next session is fresh, so the counter starts at 0.
- 20:26: the run3 sender gave up after 3 h; the XIAO never came back on Wi-Fi and the serial log stayed silent (still nothing after 16:55:48). Nothing was sent. Serial logger stopped. Pending: the 10-minute goggles run with openh264, and a live resolution change during a run to verify `Capture`.

## 2026-12-03 Direct cable route: PC → Goggles 2 with no bridge board

- **The owner wants no XIAO, ESP32 or Pi**: the PC should send straight to the goggles over a USB cable.
- **Public proof**: github.com/Ammaar-Alam/goggles-bridge (GPL-3.0, Windows/macOS) streams to stock Goggles 2 in Virtual Flight. The PC is the USB host (USB-A→C cable; goggles = 2ca3:0020).
  - We read its docs and code. **We did not copy it**: the owner wants our own version.
- **Why our 2026-10-30 PC-mode replay showed nothing:** the cable and interface were right (IF4 accepted the bytes); the content was wrong.
  - We sent the AOA-format video (mux / V2 / raw H.264) with almost no control traffic.
  - Over this port the goggles want the handshake, then DUML **v1** video packets.
- **Protocol, and where each piece comes from:**
  - Our own capture wire-20261031-151408 already confirms the handshake. The app sent:
    - heartbeat 00/00 → 1c, payload `000020000000`, ack 2;
    - identity 00/ff → 3c, payload `00`;
    - simulator mode 0b/1a → 1c, payload `01010000`;
    - the goggles answered each with status 00.
  - On the cable the sender is `0x2a` (type 10, index 1). The goggles already addressed 0x2a in the 2026-10-30 PC-mode logs.
  - Video is v1 0b/53, 0x2a → 0x3c, ack 0. Each packet carries the app's own 32-byte video header (our packet bytes 35–66), then at most 978 H.264 bytes (v1's 10-bit length).
  - `video_header()` reproduces bytes 35–66 of all 1,541 app packets (tests/test_usb_link.py).
  - Credit: the video command `0b 53` (PROTOCOL.md, bytes 32–33) and `0x2A` (PROTOCOL_PC_MODE.md) were already in this project's own notes from 2026-10-27, before goggles-bridge existed (2026-11-06).
  - The owner says the 978-byte v1 repacking and the frame-size limit were also worked on with Qwen; that work isn't in the saved files. goggles-bridge's docs describe the same and served as the reference for this code: frames of ~65 KB or more left their goggles black until a power cycle, so we cap frames at 56 KB.
- **Code:**
  - `src/pc_sender/usb_link.py`: pyusb on interface 4 (bulk OUT 0x04, IN 0x85), same interface as LinkClient.
  - `python3 -m pc_sender --bridge usb [--source screen]`; defaults become nvenc, 60 fps, 16 Mbit/s, which keeps frames near 33 KB.
  - Frames over 56 KB are skipped like a busy link, then an IDR is requested.
- **Pending:** the first run on the goggles. Test pattern first, then the desktop.
- **19:31 MILESTONE: test pattern in the goggles over the plain cable, our own code.** Owner: "i see the ball".
  - Goggles enumerated as `2ca3:0020` at 480 Mb/s through the PC's hub (3-10.3.2); interface 4 = ff/43/01, no kernel driver.
  - Log `captures/pc-sender-20261203-193103-usb-test.txt`:
    - connected → identity `E3T ZV900 AC Feb 26 2025|12:39:57` → "Virtual Flight session up";
    - 60.0 fps, failed 0, skipped 3 (only before the first IDR); nvenc, 16 Mbit/s.
- **19:33 MILESTONE: desktop in the goggles over the plain cable.** Owner: "yes I see my desktop".
  - Log `captures/pc-sender-20261203-193243-usb-screen.txt`: `--source screen`, nvenc, 60 fps, 16 Mbit/s.
  - 56–60 fps sent, 340–600 kB/s, failed 0, queued 0.
  - A few skips/IDR requests in the first minute. The reason isn't logged yet; oversize frames (>56 KB) are suspected.
  - 10-minute run in progress.
- **19:36–20:20 Freezes and judder, debugged** (systematic; evidence via the new `--timing-log` frame/goggles trace and `--save-h264` recordings checked with ffmpeg freezedetect):
  1. **Freezes of several seconds during fullscreen video were in the captured picture itself.** USB and goggles were fine: failed=0, the goggles answered throughout, the recorded stream repeated identical frames.
     - Cause, in mutter 50.1 source: during direct scanout of a fullscreen window, a **monitor** cast records frames only into DMA-BUF streams; ours is shared memory.
     - With an embedded cursor, scanout is refused while the pointer is over the monitor. YouTube hides the pointer, so the video froze, then played again when the mouse moved.
     - DMA-BUF capture (glupload) read back **all black** on this NVIDIA 580 setup: tried 2D and external-oes textures, uncompressed modifiers only; GStreamer's pipewiresrc has no explicit sync. Reverted.
     - The Looking Glass `Meta.add_debug_paint_flag(DISABLE_DIRECT_SCANOUT)` test didn't help, but it's unknown whether the command ran. (`MUTTER_DEBUG_PAINT=disable-direct-scanout` at login is untested.)
     - **Fix: `--source window`.** Mutter records window casts on the window's own damage. Owner: "it doesnt freeze like before".
  2. **Judder** ("jittery, not smooth"):
     - Frames left in bursts: 12.6 ms apart, then a 57 ms gap; PTS were a perfect 16.67 ms grid.
     - Pacing the sends made it **worse**: the backlog delayed each forced IDR by 7–16 frames. Reverted.
     - The trace showed repeated identical frame sizes before each oversize (75–91 KB) frame, i.e. the capture stalled and then jumped.
     - **Root cause:** a single-threaded CPU colour conversion of the 3440×1440 screen *before* scaling; the whole chain topped out at 61 frames/s.
     - **Fix:** `videoscale n-threads=8` first, then `videoconvert n-threads=8`, with nvenc taking BGRx (GPU colour conversion): 91 frames/s on the same input. Pending: goggles check.
  - At 20:12:47 the owner unplugged the goggles (EIO in the log is just that).
- **20:30 RESULT: smooth.** Owner: "loks good now".
  - Setup: monitor set to 1920×1080 by the owner, `--source window` on the browser window, 100 fps, 25 Mbit/s.
  - Log `captures/pc-sender-20261203-*-usb-window-100fps.txt`: 99.7 fps sent, failed 0, frames avg 20.5 KB / max 37 KB, no oversize.
  - With 1080p input the chain manages 265 frames/s; with 3440×1440 input only 87.
  - A window cast keeps its starting size: after a resize the window is drawn into the top-left of the old-size picture. Restart the sender after resolution or window changes.
  - USB defaults are now nvenc, 100 fps, 25000 kbit/s.
  - Still open:
    - a 10+ minute soak at 100 fps;
    - the remaining send burstiness (5–32 ms intervals at 60 fps), not re-measured at 100 fps;
    - GPU scaling (needs libnvrtc for cudaconvertscale) for full-ultrawide capture at 100 fps.

## 2026-12-04 Windows: Rust sender (goggles-stream), first picture, 10-minute run

Plan: `docs/superpowers/plans/2026-12-03-goggles2-stream-windows-sender.md` (part 1 of 3), branch `windows-sender`. Same PC (RTX 3080, driver 610.88), Windows 11.

- **Driver:** Windows had never seen the goggles and DJI Assistant isn't installed. Plugged in (USB-A to USB-C, Virtual Flight open), `pnputil` showed interface 4 (`USB\VID_2CA3&PID_0020&MI_04`, "BULK Interface") with no driver (problem code 28); interfaces 3, 5, 6, 7 the same; MI_00 is RNDIS, MI_02 the goggles' storage.
  - Bound **Windows' own WinUSB** (winusb.inf, generic "WinUsb Device" node, Microsoft-signed) through SetupAPI `DiInstallDevice`, as Device Manager's "Let me pick" does. No Zadig, no self-signed certificate.
  - nusb also needs `DeviceInterfaceGUIDs` in the device's `Device Parameters` key (a vendor INF writes it): set to `{6990E3ED-001A-4873-985E-CCDBEEF076AE}`, then a device restart.
  - Both steps: `work/scripts/bind-winusb.ps1 -Install` (admin). This is the basis for part 2's one-click setup.
- **Handshake** (`goggles-stream --handshake`): `connected on USB` → `identity E3T ZV900 AC Feb 26 2025|12:39:57` → `Virtual Flight session up`. A second copy at the same time: `can't open: failed to open device (error 5) (...another copy...)`, retried, no crash.
- **First picture** (monitor 0, 3440×1440 letterboxed, 120 s; `work/captures/goggles-stream-20261204-*-monitor.txt` and `-trace.txt`): 100 fps sent, failed 0, dropped 0, oversize 0. Owner: "yes I see my desktop, it's smooth". The pointer was off by design; turned on: "yes I see the pointer".
- **Window and resize** (Brave window, 90 s, owner resizing): failed 0, dropped 0; each resize cost one 22–36 ms stall (frame pool and converter rebuilt), ~88 fps during a continuous drag. Owner: "the picture in goggless kept resizing with the window".
  - Known limit: the frame that reveals a resize is still clipped to the old size; a window that then stays still shows it clipped until it redraws (comment in `capture.rs`).
- **Measuring the PC delay** (from Windows handing over the frame to the end of its USB write):
  - The frame's own timestamp (`SystemRelativeTime`) is, for a window, when the monitor will show it: frames reach us ~6–7 ms before that, and a delay measured from it came out negative. The delay now starts at `FrameArrived`; "vs monitor" (USB done minus that timestamp) is printed beside it: about +3–5 ms for the browser window.
  - Fix: without a `Flush()` after the GPU copy and conversion, NVENC waited for the driver to submit them: a new frame's encode fell from ~9 to ~5 ms with it.
  - Frames are encoded as they arrive (at most one per 10 ms; the last one repeated after 20 ms with nothing new) instead of on a fixed 100 Hz tick.
  - Per new frame (monitor, moving): wait for pick-up 3.5, convert 0.15, encode 5.1, USB 0.25 ms; PC delay p50 9.8, p99 15.0 ms. Not tuned yet: the GPU likely clocks down at this light load.
- **10-minute run** (Brave window playing a YouTube FPV video, `work/captures/goggles-stream-20261204-022439-soak.txt` and `-soak-trace.txt`):
  - 600 s, failed 0, dropped 0, oversize 0, largest frame 31.9 KB, session up throughout.
  - 25–85 new frames/s (the video's rate), PC delay per minute p50 8.6–11.0 ms, p99 14.9–18.5 ms.
  - Spikes: a few bursts where **NVENC took 28–71 ms** for consecutive frames (57, 84, 254, 356, 393 s); the other stages stayed normal. HYPOTHESIS (unverified): GPU contention with the browser's own video decode and rendering.
- Comparison with the Python reference: deferred to part 3 (Linux), where that reference runs.
- 10-minute run, owner afterwards: "i dont think i noticed any significant hitches" (asked about the NVENC bursts above).

## 2026-12-04 Correction and fixes after the whole-branch review

- **Correction to the entry above:** the 100.0 fps of the first-picture and 90 s Brave runs came from the fixed-tick loop (builds up to 34d02fc). The arrival-driven loop (087d8f6), used in the 10-minute run, could not pass ~95 fps: it counted the 10 ms cap from each pick-up time, so sleep overshoot added up (soak maximum 94.9 fps, back-to-back new frames 10–11 ms apart). Repeats on a still screen came every ~31 ms, not 20, because `recv_timeout` waits on Windows' 15.6 ms timer tick. The owner's "it's smooth" was given on the fixed-tick build.
- **Fixed in 4a4b374:**
  - the cap now stays on a 10 ms grid (test `slots_stay_on_the_frame_grid`);
  - `timeBeginPeriod(1)`: a desk run on a still monitor gave repeats every 19.7 ms on average;
  - a 5-sample desk check gave back-to-back new frames 10.2 ms apart.
  - Still to confirm on the goggles: a run with continuous motion reaching ~100 fps sent.
- Also fixed: a dropped Session now lets go of the goggles; strict command-line options; `--window` skips the terminal and prints the window it matched; a message when the window is minimized; the driver script refuses an interface that already has another driver.

## 2026-12-04 Windows app (part 2): owner's first run, fixes, DJI Assistant's driver

Plan: `docs/superpowers/plans/2026-12-04-goggles2-stream-windows-app.md`, branch `windows-app`. App window (eframe/egui), driver setup, engine, installer (Inno Setup, per-user, 4.2 MB).

- **Correction to the part-1 entry:** monitor 0 on this PC is **1920×1080** (WGC and `GetMonitorInfoW`, per-monitor DPI aware), not 3440×1440. The 3440×1440 came from the Linux notes.
- **Fresh-PC run:** WinUSB removed from interface 4 (`pnputil /remove-device`), app installed from the setup exe.
  - The owner got a picture using only the window. Owner, on the second try: "works now, top line turned green after set up".
  - Fixed after the first try:
    - the top line said "Plug in the goggles" before anything was chosen (no session ran without a choice);
    - raising quality to 50 Mbit/s froze the picture: at 100 fps that means ~62 KB frames, all over the 56 KB cap. The quality ceiling is now `max_kbps(fps)` = 80 % of the cap (35.8 Mbit/s at 100 fps).
- **"Maybe even 30 seconds" until the picture:** the goggles ignore the IDR sent right as the session comes up.
  - The next one came from NVENC's frame-counted GOP (1,500 frames), which is 30 s on a still page encoded at ~50 fps. App log: IDRs at 09:31:16, :45 and 09:32:14; the owner's "now" right after the second.
  - Fix: IDRs repeated 0.5 s and 1.5 s after session up, then every 15 s of clock time. After a restart, the owner answered "now" 11 s later, including the reply time.
- **Closing the window** hid the app to the tray and it kept streaming (owner: "when I close the app, the video still runs in the goggless"). Owner's choice: Close quits; tray removed.
- **Brave "quits" by hiding its window** and opens a new one later, so the picture froze on the old window. A hidden window now ends the capture and the engine finds the program's window again. Owner: "yes" (picture came back after reopening Brave).
- **New goggles session after a settings change: refused.**
  - After one fps change the goggles answered heartbeat and identity but refused simulator mode with **status d6**, every second for minutes, until a replug (`work/captures/goggles-stream-20261204-095226-app5.txt`). Whole-app restarts were accepted at once.
  - HYPOTHESIS (unverified): the goggles keep the old session's simulator mode, and d6 means "already in a session".
  - Fix: one session for the app's life; settings changes only restart capture and encoder. Eight fps changes afterwards, no refusal. Owner: "looks ok now".
- **Capture-test hang:** releasing a WGC capture of a window owned by the releasing thread waits for that thread, which is blocked in the release. It was seen only in tests; the app captures other programs' windows. Test windows now run on their own message-loop thread.
- **DJI Assistant 2 (Consumer Drones Series) V2.1.42**, installed at the owner's request:
  - Source and signature: from `dl.djicdn.com` via DJI's download page; Authenticode valid, signed by "Shanghai Feilai Information Technology Co., Ltd." (GlobalSign EV).
  - Driver: its `DriverSetup64.bat` adds INFs listing `VID_2CA3&PID_0020&MI_03`..`MI_07`. Interface 4 then got `oem52.inf` (provider libusb-win32, 5.0.0.7), service `libusb0_device`, kernel file `libusb0_device.sys` 1.2.6.0, with devices `\.\libusb0-0001..0005`.
  - The app talks to that driver directly (`DeviceIoControl`, `driver_api.h` layout), never replacing it: handshake OK; 30 s of Brave with failed 0, dropped 0, PC delay p50 8.2 ms, USB write p50 0.23 ms (as WinUSB).
  - Owner, starting the app from the Start menu with DJI's driver: "looks good".

## 2026-12-04 AMD and Intel graphics cards (0.3.0): Windows' hardware encoder

Spec `docs/superpowers/specs/2026-12-04-other-graphics-cards-design.md`, plan `docs/superpowers/plans/2026-12-04-other-graphics-cards.md`, branch `other-gpus`.

- **What was built:**
  - the device is created on the high-performance adapter (`EnumAdapterByGpuPreference`);
  - NVENC on NVIDIA; otherwise Media Foundation's hardware H.264 encoder on that adapter (`MFTEnum2` with the adapter LUID), fed the NV12 texture directly and driven through its event queue;
  - the output is checked against the goggles' rules (`h264::goggles_rules`), and SPS/PPS repaired (`ParamSets`);
  - the encoder's name shows in Advanced and in the log; `--encoder auto|nvenc|mf` forces one.
- **This PC can only run NVIDIA's MFT** ("NVIDIA H.264 Encoder MFT"): the Xeon E5-2673 v3 has no integrated graphics. AMD, Intel and dual-chip laptops are untested.
- **NVIDIA's MFT and the settings:**
  - it rejects `CODECAPI_AVEncMPVDefaultBPictureCount` (harmless: Baseline has no B-frames);
  - it accepts but ignores min/max QP, `AVEncVideoEncodeQP` (in CBR, VBR and Quality modes) and the `DisplayRemoting` scenario;
  - other rate modes (peak-constrained, low-delay VBR) and max bitrate change nothing; buffer in/out level aren't taken.
- **Goggles run 1 (MF, Brave video on screen 2): froze after ~20 s.**
  - Frames came out 60–150 KB (the cap is 56 KB). Each was dropped, every requested IDR was too big as well, and 50–90 frames a second were dropped.
  - Cause: `CODECAPI_AVEncCommonBufferSize` is **in bytes**. Given in bits, it was 8 frames' worth.
  - With one frame in bytes, keyframes after the first are 45 KB on 16-pixel test detail, as NVENC's. The encoder's first keyframe was still 97 KB (no rate-control history), so the first frame now goes out at 3 Mbit/s, and the full bitrate returns after it.
  - The plan's 64-pixel test blocks compressed too easily to show this. `mf_keyframes_fit_on_detailed_content` (16-pixel) reproduced it, failing first; NVENC passes the same test.
- **Goggles run 1 again (MF, fixed, 120 s with a replug):**
  - 9 frames dropped in 120 s, each oversize. After each one the stream went on within 10–30 ms: the next keyframe fit.
  - Largest frame sent 55.7 KB; PC delay p50 9.0 ms; encode p50 6.2 ms.
  - The replug (~108 s) reconnected, and the session was back at ~114 s.
  - Owner: "looked good".
- **Run 2 (NVENC, 60 s, same screen):** 0 dropped, largest frame 31 KB (its one-frame buffer holds tightly), PC delay p50 10.0 ms, encode p50 6.6 ms. Owner: "looked good".
- **Run 3:** installed 0.3.0 from the Start menu picked NVENC by itself: session up, ~68 fps, PC delay ~11 ms. Owner: "looked good".
- **Seen in passing:** `sources::tests::list_has_the_primary_monitor_first_and_not_ourselves` matched "ourselves" by exe name, so it failed whenever a parallel capture-test process of the same exe had a window up. It now matches by process ID, as `list()` does.
- **Final review fixes (branch `other-gpus`):**
  - `parse_sps` now reads SPS of POC types 0 and 1. Before, it read them as 16×7680 or the wrong reference count.
  - An ignored keyframe request ends the run after 5 frames; the engine's restart gives a new encoder, whose first frame is a keyframe.
  - Three oversize keyframes in a row show a plain-words error. log.txt counts frames too big each second.
  - The MF path is strictly one frame in, one out (held-back frame support removed: it could lose a frame).
  - `IMFActivate::ShutdownObject` runs on every exit.
  - `mfplat.dll` is delay-loaded, because Windows N without the Media Feature Pack couldn't start the app at all.
  - **Found while checking imports:** every build since part 1 imported `VCRUNTIME140.dll` (the Visual C++ runtime, not part of Windows). On a PC without that redistributable, the app couldn't start. The C runtime is now linked in (`+crt-static`, `.cargo/config.toml`). `dumpbin /imports`: no VCRUNTIME, no api-ms-win-crt, mfplat only in the delay-load section.

## 2026-12-04 Fit or Fill

Spec `docs/superpowers/specs/2026-12-04-fit-fill-design.md`, branch `fit-fill`.

- **What it does:** Advanced has a Picture choice: Fit (default, black bars) or Fill (the centred 16:9 part of the source, scaled to the whole screen). It's saved as `picture=fit|fill`. Fill is the video processor's source rectangle (`fill_rect`), so it costs no extra GPU work.
- **Goggles, square Notepad window (900×900):** Fit showed the whole square with bars at the sides; Fill covered the screen, with the top and bottom cut off. Both 19 s, 0 dropped. Owner: "yes".
- **Live switching in the app** (Change to the Notepad window, then toggling Fit and Fill): owner "looks ok". The owner then streamed Whole screen 1 (3440×1440, ultrawide) in Fill.
- **Back-to-back sessions:** a CLI run started the moment the previous one ended was refused, with "simulator mode refused, status d6", until a replug. It's the same refusal as after part 2's settings change. The app never does this, since it keeps one session for its life. For tests: replug, or don't start a new process right after one ends.

## 2026-12-06 Linux spike: portal + PipeWire DMA-BUF with explicit sync → EGL → NVENC → goggles

Spec `docs/superpowers/specs/2026-12-05-linux-app-design.md`, plan `docs/superpowers/plans/2026-12-05-linux-part1-spike.md`. The spike is `goggles-stream --spike` on branch `linux-spike`: pushed, never merged. Ubuntu 26.04, GNOME 50.1, PipeWire 1.6.2, RTX 3080 with driver 580. Logs were in the session's scratch folder and are gone; the numbers are kept here.

- **What GNOME gives, window or monitor:** DMA-BUF, modifier `0x300000000e08014`, with `SPA_META_SyncTimeline` (three datas: the DMA-BUF, then the acquire and release syncobjs). Its first offer is modifier 0; ours is picked on the second. EGL imports all `0x3000000006060xx` and `0x300000000e080xx` modifiers as `GL_TEXTURE_2D` (not external-only). Shared memory works too when asked for (`--shm`): upload ~12 ms at 3440×1440.
- **Not black:** yes, correct orientation and colours, in a window cast and a monitor cast.
- **NVENC takes the GL texture directly:** `NV_ENC_DEVICE_TYPE_OPENGL` with the current context, `NV_ENC_INPUT_RESOURCE_TYPE_OPENGL_TEX`, `ABGR`. No CUDA needed. Per frame: wait + import + blit to 1920×1080 ~1.0 ms, encode ~2.7 ms, USB ~1.0 ms. `ffprobe`: Constrained Baseline 1920×1080, one reference frame.
- **Frame rates:** a window cast is capped at 60 fps by GNOME (`max 60/1`), even on the 100 Hz monitor. A monitor cast gives up to 100.
- **Fullscreen video in a monitor cast (the case that froze the Python reference):** no freeze. New frames kept coming with the pointer still. Owner: "looked ok".
- **PC delay against the Python reference, same browser window, same 60 fps video, 30 s each:**
  - spike: ~50 new frames/s (the video's rate), PC delay p50 4.8 ms, p99 5.5–11.6 ms per second;
  - Python (`--timing-log`, a `delay_ms` field added on `linux-spike`): p50 ~32 ms, p99 ~75 ms over its last 7 s. Its `videorate` re-stamps frames, so this is approximate, but the gap is wide. Windows 0.3.0: 8–11 ms.
- **Stutter, and its cause:** the first window run into the goggles stuttered (each picture clean, motion hitching). A trace showed GNOME delivering on a 10/20 ms beat, while the loop's 20 ms repeat landed on the same slots and pushed 269 of 1,428 new frames back by 10 ms. With the repeat at 45 ms the cadence follows the arrivals (arrival → send p90 5.5 ms) and the owner said "looked ok". **Windows `stream.rs` has the same 20 ms repeat;** part 2's shared loop fixes it for both.
- **Window casts come in a monitor-sized buffer:** the buffer is the size of the monitor the window is on (3440×1440 or 1920×1080), and `SPA_META_VideoCrop` gives the window's area (Calculator: 410×666 at 0,0). Without the crop, a small window shows small, in a corner, in black. Some buffers carry a 0×0 crop; not confirmed why (likely buffers without a new picture). OBS skips buffers whose chunk size is 0 and only uses a valid crop: part 2 does the same.
- **Restore token** (`persist_mode` 2, a new token saved after each start):
  1. the same window, after the spike restarts, even moved to the other monitor: no dialog (0.0 s);
  2. the program closed and reopened in between: no dialog, and the new window is found;
  3. the program not running: **GNOME shows the dialog** (the owner cancelled it, and the spike exited "nothing picked").
  So the app restores quietly at start and when the pilot clicks Start, but never by itself after the window goes away: that would pop up the dialog.
- **Not checked:** resizing or minimising the window mid-run, unplugging mid-run, KDE.

## 2026-12-29 Goggles 2 Stream on Linux: the app in the goggles

Plan `docs/superpowers/plans/2026-12-06-linux-part2-app.md`, branch `linux-app`. The locally built AppImage 0.4.0 on the PC of the 2026-12-06 entry: Ubuntu 26.04, GNOME 50.1, RTX 3080, a window on the 3440×1440 monitor.

- **Window, 50 minutes in one run:** no interruption, no error, no gap in the log. PC delay: median of the per-second p50 4.5 ms, worst second 11.1 ms, no growth. 33–39 fps on average: the app sends what the window draws, and GNOME caps a window at 60. Memory and open files stayed level at the end of the run (249 MB, 142; 8 buffers, each a DMA-BUF and two syncobjs).
- **An earlier run, 285 s, with the settings changed about ten times** (30–100 fps, 11–35 Mbit/s, Fit/Fill): no dialog, 0 frames dropped, 0 too big at 35 Mbit/s (average 40 KB a frame).
- **Closing the shared window:** the app said "The window was closed" and nothing opened by itself in the 37 s until Start, which streamed again. This needs `node.dont-fallback=true` on the PipeWire stream. Without it the session manager only pauses the stream, so the last picture stays frozen, or it links the stream to a camera (measured in a separate headless GNOME 50.1 with WirePlumber 0.5.13 and a synthetic camera). With it, the stream ends with "defined target not found". The portal session's `Closed` signal is a second source.
- **Quit, replug, start again:** streamed by itself within about a second, without a dialog.
- **Still screen:** GNOME sends no new frames; the app repeats the last one, ~22 fps.
- **Set up**, with the PC's older rule moved away: "USB access needed", one password, and the session was up 3 s after the click, without a replug. The device then has `uaccess` and an ACL for the logged-in user only.
- **Goggles unplugged mid-stream** (after 73 minutes of the same run): the app went back to waiting for them and kept running.
- **AppImage:** built on Ubuntu 24.04 by the GitHub workflow, 5.2 MB. 22.04's PipeWire headers (0.3.48) are too old for the `pipewire` crate.
- **Release 0.5.0** has the Linux AppImage and the unchanged 0.4.0 Windows installer. The shared loop is only compile-checked on Windows. Before the next Windows installer: `cargo test -p goggles -p goggles-stream`, and a 60 s window run in the goggles, because the repeat went from 20 to 45 ms there too.
