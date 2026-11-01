# DJI Goggles 2 USB Video Streaming Protocol — Best Spec

Generated from static analysis of `DJI_Virtual_Flight_1.4.0.apk` native libraries.
Every fact cites evidence (library:function, offset, or HYPOTHESIS tag).

---

## 1. Hardware/USB Layer

### 1.1 USB Roles
- **Goggles 2 = USB Host**, **Phone = USB Device** (Android Open Accessory mode)
- Evidence: `uses-feature android.hardware.usb.accessory` in manifest, AOA accessory filter matching DJI devices

### 1.2 VID/PID Combinations
All vendor ID 0x2CA3 (DJI Inc.):

| PID | Interfaces | Role (hypothesis) | Evidence |
|---|---|---|---|
| `0x1004` | — | Goggles2 primary | `#VID_2CA3&PID_1004#` in rodata |
| `0x1020` | 0, 2 | Goggles2 alt config | `#VID_2CA3&PID_1020&MI_00#`, `MI_02#` |
| `0x001F` | 3, 4 | Unknown DJI device | `#VID_2CA3&PID_001F&MI_03#`, `MI_04#` |
| `0x1006` | 2, 4 | Unknown DJI device | `#VID_2CA3&PID_1006&MI_02#`, `MI_04#` |

### 1.3 AOA Handshake (standard Android Open Accessory)
The goggles (host) send vendor-specific control transfers to the device:

| Step | Direction | Request | Data |
|---|---|---|---|
| 1 | Host→Device | `GET_PROTOCOL` (bmRequestType=0xC0, bRequest=51) | Device replies uint16 LE version (1 or 2) |
| 2-6 | Host→Device | `SEND_STRING` (bmRequestType=0x40, bRequest=52) | NUL-terminated strings: manufacturer(0), model(1), description(2), version(3), URI(4), serial(5) |
| 7 | Host→Device | `START` (bmRequestType=0x40, bRequest=53) | No data; triggers USB re-enumeration |
| 8 | — | Re-enumerate | Device appears as VID 0x18D1, PID 0x2D00 (accessory) or 0x2D01 (+adb) |

After START: bulk IN = phone→goggles (video). Bulk OUT = goggles→phone (controls). Both 512-byte max packet, high speed.

**HYPOTHESIS:** The goggles send specific manufacturer/model/description strings. Need dynamic capture to confirm exact values.

---

## 2. Transport Layer (Application Protocol over AOA)

### 2.1 Architecture
```
ServicePortFactory::GetServicePort(AOA)
  → AoaServicePort (wraps /dev/usb_accessory fd)
    → Impl::Start() spawns read thread + write thread
    → Impl::AddDevice(device_info) registers new device in map<string, AoaServicePortInfo>
    → Impl::SendData(datalink_id, data_ptr, size) sends data for a specific channel
    → Read thread dispatches to observers on incoming data
```

### 2.2 Device Map
`std::map<std::string datalink_id, shared_ptr<AoaServicePortInfo>>` — each connected device tracked by string ID.
- AoaServicePortInfo = `{string name, unsigned long long metadata}` (exact meaning unknown)
- Evidence: map operations at multiple symbol offsets, `FindDevice(id)` and `GetDevice(id)` functions

### 2.3 Observer Pattern (incoming data routing)
Three observer interfaces wired to AoaServicePort::Impl:

1. **IDataLinkDataObserver** — general data received callback
   - `OnData(DjiBaseDevInfo*, const Buffer&)` — data on a specific device
   - `OnData(DjiBaseDevInfo*, const Buffer&, bool)` — with more context

2. **IServicePortConnectionObserver** — connection events
   - Called when devices connect/disconnect

3. **IServicePortConnectionVideoObserver** — video-specific callbacks
   - Called for video stream state changes

### 2.4 IServicePortHandler (outgoing data)
```cpp
virtual bool Senddata(unsigned char* data, unsigned int size);
```
This is the callback that ultimately pushes data through USB bulk OUT. Evidence: `gset_service_port_handler()` and `DatalinkServicePortHanlderToCall`.

### 2.5 Buffer Management
- `Dji::Common::CircularBuffer` — ring buffer for flow control
  - Methods: Write(data, size), Read(count), BytesCanRead(), IsEmpty(), data()
- Per-device output buffers: `pinfo->buffer_out_len`, `buffer_out_size`
- SendData checks: `buf_send_size + pinfo->buffer_out_len > buffer_out_size`
- Evidence: log string `[Aoa-ServicePort]SendData buf_send_size + pinfo->buffer_out_len > buffer_out_size`

### 2.6 Bandwidth Monitoring
`PrintRate(id)` logs throughput as `MB/s` or `KB/s`.
Evidence: rodata strings `[AOA] Rate:` followed by `MB/s`, `KB/s`.

---

## 3. Service/Channel Layer (between transport and video)

### 3.1 AsyncIO Interface (Bridge)
```cpp
class AsyncIO {                    // abstract base in libunrealbridge.so
public:
    virtual void Open() = 0;
    virtual void Close() = 0;
    virtual int Write(const void*, unsigned int) = 0;
    virtual int Read(callback_fn) = 0;   // callback(ptr, size)
    virtual ServiceType GetServiceType() = 0;
    virtual AsyncIOStatus Status() = 0;
    virtual void SetStatusCallback(void*, function<void(AsyncIOStatus)>) = 0;

    // Data callbacks (from datalink layer):
    virtual void OnRecvData(string id, int seq, const Buffer&) = 0;
    virtual void OnRecvMediaData(MediaStreamType type, string id, u8 seq, const Buffer&) = 0;
    virtual void OnRecvCompositeData(string id, const Buffer&, u8 seq) = 0;
};

class ServiceportAsyncIO : public AsyncIO {  // concrete USB implementation
    // Holds: shared_ptr<IServicePort> (the AoaServicePort)
    // Methods: Open→port->Start(), Write→port->SendData()
};

// Factory function called by UE4:
shared_ptr<AsyncIO> GetAsyncIO(ServiceType type, ServiceManifest const& manifest);
```

### 3.2 Data Types (Callbacks)

| Callback | Args | Purpose | HYPOTHESIS |
|---|---|---|---|
| OnRecvData | `(id, seq, buffer)` | General bidirectional data (commands, config) | Control commands |
| OnRecvMediaData | `(type, id, seq, buffer)` | Video/audio streams | H.264 NAL units |
| OnRecvCompositeData | `(id, buffer, seq)` | Mixed data (sticks, telemetry, sensors) | Flight controls |

### 3.3 datalink_id Values
Each service/channel identified by a string key. The rodata lists component types:

**Known/likely datalink_ids:** Camera, Gimbal, Battery, FlightController, RemoteController, Airlink, Payload, Datalink, Media, Record, Control, Channel, RCMode, SecondaryVideo, ProductConnect, ProductDisconnect

**For goggles streaming:** Video likely uses id like `Media` or a specific video channel ID.
The `SetVideoChannelId(uint16_t)` method on IServicePort confirms per-channel video IDs.

---

## 4. Video Path (Hypothesis — needs dynamic confirmation)

### 4.1 Encoder Pipeline (from symbols and library names)
```
UE4 frame → DJIEncoder module
  → AMediaCodec_createEncoderByType("video/avc")   [primary: hardware encoder]
  → x264_encoder_open_164                            [fallback: software]
  → AMediaCodec_configure(format)                    // format set at runtime
  → AMediaCodec_start()
  → (render frames)
  → AMediaCodec_dequeueOutputBuffer() → gets H.264 bitstream
  → Buffer with NAL units passed to ServiceportAsyncIO::Write()
```

### 4.2 VideoStreamIQMsg (JSON configuration exchange)
```cpp
dji::sdk::VideoStreamIQMsg::FromJson(string json)    // parse config
dji::sdk::CameraVideoStream::FromJson(string json)   // camera state
dji::sdk::CameraVideoStreamTypeMsg::FromJson(json)   // stream type
```
These JSON messages carry encoder settings. The `VideoStreamIQType` enum and `CameraType` are parameters.

### 4.3 FEC (Forward Error Correction)
Jerasure library with Cauchy Reed-Solomon erasure coding.
- Configurable field width: w = 4, 8, 16, 32, 64, 128
- Matrices: Cauchy original, improved, and xy variants
- Used to generate parity packets from data blocks for video resilience

### 4.4 Video Format (educated guesses based on symbols)
| Parameter | HYPOTHESIS | Evidence |
|---|---|---|
| Codec | H.264/AVC | `video/avc`, x264, AMediaCodec |
| Profile | Main or High | x264_param_apply_profile |
| Level | ≤ 3.1 or 4.0 | ARM32 real-time needs |
| Resolution | 1280×720 or 1920×1080 | FFmpeg mentions "1920x1080" in rodata |
| FPS | 30 or 60 | EFPSSelection::Thirty_FPS, Sixty_FPS in libUE4.so |
| GOP | IDR every N frames | x264_maximum_delayed_frames referenced |

**These are NOT confirmed.** Need Frida hook on AMediaCodec_configure to get actual settings.

---

## 5. Live Capture Analysis (Phase 5A — Done 2025-10-28)

### 5.1 Capture Method
Hook: `AoaServicePort::Impl::SendData` in `libdjisdk_ddatalink.so` via `enumerateExports()` + `Interceptor.attach(e.address, ...)`
- ARM32 thiscall ABI: args[0]=this, args[1]=string(datalink_id), args[2]=uint8_t* data, args[3]=size_t len
- Custom Frida build API: use `ptr.add(i).readU8(0)` (not `Memory.readU8(addr)`) and `new NativePointer(str)` (not `new NativePointer(args[N])`)

### 5.2 datalink_id = "aoa_202" for ALL traffic
Every packet in the session used datalink_id `"aoa_202"`. No other channel IDs observed in this capture.

**CONCLUSION**: Video, controls, telemetry, and all other data share a single channel ("aoa_202") multiplexed at the protocol layer.

### 5.3 DUML Framing Confirmed
Every packet starts with `0x55` — DJI's DUML sync byte. This is the wire framing format (Q3 resolved).

**Packet duplication**: Every packet sent twice consecutively. In 17/17 unique packets, both copies are byte-identical. This is a reliability mechanism at the transport layer.

### 5.4 Video Frame Format (Phase 5B — Complete Byte-by-Byte Map)

> **SUPERSEDED 2026-10-31.** These readings came from a capture taken above the wire (SendData hook, every record doubled), and several of them are wrong. Bytes 4–5 are the length, not "pseudo-random field_a". Byte 71 = 0x67 is an SPS, not an AUD; it is followed by a PPS and an IDR slice (type 5), not an SEI. There is **no byte transformation**: the payload is standard H.264 Baseline. Use §9 instead.

Capture: `session-v3-full-output.txt` — 2132 video frames + control packets, analyzed 2026-10-29.

#### Outer Header + Inner Header (Offsets 0–71)

```
Offset  Size  Value                    Meaning
------  ----  -----                    -------
0-3     4   ± magic                  DJI video magic: `55 CC 4A 57` — invariant across all frames
4-5     2   ± field_a                  Variable uint16 BE — changes pseudo-randomly between frame pairs, IDENTICAL to bytes 11-12 (see note below)
6-7     2     0x0000                   Reserved zeros
8-9     2     0x5518                   DJI datalink protocol ID / marker
10      1     0x08                     Constant prefix byte
11-12   2   ± field_a_copy             EXACT COPY of bytes[4:6> — Field A value appears at TWO offsets in header
13      1     0x60                     Constant datalink framing byte
14      1     0x00                     Always zero
15      1   ± seq_counter              Frame sequence counter, starts at 0x3C (60), increments by 1 per pair
                                         IDENTICAL to byte 39 — DJI duplicates this counter in the header
16      1     0x1A-0x1E                Bitrate/quality tier — cycles among 5 values: 0x1a, 0x1b, 0x1c, 0x1d, 0x1e
                                         Distribution: ~389/510/508/512/201 frames respectively across 2130 frames
17-20   4     0x00000000               Reserved zeros
21      1     0x02                     Component/stream type constant
22      1     0x00                     Flags/variant
23      1     0x01                     Version
24      1     0x01                     Sub-version
25      1     0x00                     Padding
26      1     0x01                     Flag byte
27      1     0x1C (28)                Constant
28-29   2     0x0000                   Reserved zeros
30      1     0x09                     Prefix/delimiter — always 9
31      1     high_entropy             Varies 0–255, changes per frame (video data at this position)
32      1     0x0B (11)                Constant
33      1     0x53 ('S')              Constant (bytes 32-33: `0b 53`)
34-36   3     0x000000                 Reserved zeros
37      1     0x01                     Constant
38      1     0x00                     Zero
39      1   ± seq_counter              EXACT COPY of byte 15 — frame sequence counter (starts 60, wraps at 256)
40      1     same as byte 16          Bitrate/quality tier (duplicate of byte 16)
41-42   2     0x0000                   Reserved zeros
43-44   2   ± cumulative_counter       uint16 LE — monotonic, starts at 1065, increments ~55/pair
                                         NOT a byte offset (positions diverge from counter by tens of thousands)
                                         Possible meaning: cumulative encoding metric / NAL-level byte count
45      1     0x61                     Constant
46      1     0x83                     Constant — together with ff bytes below: DJI signature
47-50   4     0xFFFFFFFF               EOS/end-of-frame marker padding
51      1     0x20                     Constant
52-54   3     0x000000                 Reserved zeros
55-56   2   ± video_data               High entropy uint16 BE — NOT a timestamp (see correction below)
                                         Values oscillate randomly: increases=11, decreases=9, same=19 over 40 consecutive frames
                                         This is raw H.264 video data positioned where a timestamp might be expected
57-60   4     0x00000000               Reserved zeros
61      1     0x00                     Zero
62-63   2     0x0000                   Reserved zeros (part of `00 00 01` NAL start code)
64      1     0x01                     H.264 start code byte (bytes 57-64 = `00 00 01 00 00 00 00 00`)
65-68   4     `00 00 00 01`            Real H.264 NAL 32-bit start code prefix
69      1     0x00                     Zero before NAL marker
70      1     0x01                     NAL unit marker (bytes 68-71: `00 00 01 [NAL type]`) — H.264 start code
71      1   ± nal_type                 0x21 = P-Slice (99.4%), 0x67 = AUD (Access Unit Delimiter, 0.6%)
```

#### Timestamp Relationship — PHASE 5C CORRECTION

**Correction**: Phase 5A incorrectly identified bytes 55-56 as `inner_ts` based on parsing bugs that corrupted hex collection. Phase 5C verified with correct parsing: **bytes 55-56 are video data, not timestamps**. They oscillate randomly with no monotonic pattern.

The old "formula" `inner_ts = outer_ts − 61` was derived from corrupted byte values at offset 55-56 that happened to be actual H.264 payload bytes positioned in the header by DJI's framing scheme.

**What we actually know:**
- Bytes 4-5 (`field_a`) change pseudo-randomly between pairs, stay constant within odd-even frames
- They are duplicated at bytes 11-12 (same value appears twice)
- Byte 15 = byte 39: a frame sequence counter starting at 60, incrementing by 1 per pair
- Bytes 43-44 LE uint16: a cumulative counter starting at 1065, incrementing ~55/pair

**Byte 72 Analysis — DJI Transforms H.264 Slice Type:**
Byte 72 (first payload byte after NAL marker) is **NOT** the actual H.264 slice_type:
- For P-slice frames (99.4%), byte 72 has values in range 0xE0–0xFE — invalid for H.264 slice_type which must be 0-7
- Byte 72 increments by **+2 each pair** with wraparound at mod 256: `F0→F2→...→FE→E0→E2→...→EE`
- This is a DJI-specific encoding/obfuscation applied to the slice header
- AUD frames have byte 72 = **0x42** consistently (not in the 0xE0–0xFE range)

This proves DJI does NOT transmit raw H.264 — they apply a **byte-level transformation** to the bitstream before sending over USB.

#### H.264 NAL Unit Structure

**P-Slice frames** (99.4%): Single NAL unit at offset 67:
- Bytes 67–70: `0x00000001` — 32-bit H.264 start code (ANSI/ITU-T standard)
- Byte 71: `0x21` — type=1 (P-Slice), nal_ref_idc=1 (medium reference)

**AUD frames** (0.6%, every 360 frame pairs): Four NAL units in payload:
- Offset 71: `0x67` — type=7 (AUD), byte 72 = 0x42
- Offsets 72-81: AUD data `42 00 28 da 01 e0 08 9f 95`
- Offset 82: `00 00 00 01 68` — type=8 (PPS, Picture Parameter Set)
- Offset 90: `00 00 00 01 65` — type=5 (SEI, Supplemental Enhancement Info)

**Additional start code placeholders at offsets 34 and 58**: These are `0x00000001` but NOT actual H.264 NAL units — they are structural fields in the DUML wrapper header that happen to match the start code pattern.

#### Frame Payload Structure
```
Offset 0–71:    DJI video frame header (fixed structure, see complete map above)
Offset 72+:     H.264 NAL unit(s) payload — BUT byte-level transformation applied
                 P-Slice frames: single transformed P-Slice (~15-26KB, raw bitstream after transformation)
                 AUD frames: AUD+PPS+SEI triple (~30-52KB)

First payload byte (offset 72):
  - P-slice: values 0xE0–0xFE (incrementing +2 per pair, mod 256 wrap)
  - AUD:     always 0x42
  These are NOT valid H.264 slice_type values — DJI transforms the bitstream.
```

#### Variable Frame Sizes
Frames range from ~15KB (P-Slice) to ~52KB (AUD):
- P-Slice: variable VBR encoding — sizes depend on scene complexity
- AUD frames are significantly larger (~30-52KB) because they contain 4 NAL units vs 1

#### Frame Pairing Behavior
- Frames #1/#2: fully identical (both header and payload match byte-for-byte)
- Frame #3 is missing (gap between #2 and #4 — frame was dropped/not captured)
- From frame #4 onward: odd/even frames within each pair share the same seq_counter, NAL type, and byte 72 values BUT differ in ~184-193 bytes across the header
- First difference is always at offset 4 (field_a region), also differs at offsets 5, 11, 12, 15(at boundary)
- Only bytes 4-5/11-12, 15(boundary), 31, 43-44, 55-56, and payload differ between paired frames

#### Frame Index (Bytes 15 & 39 — always identical)
- Starts at `0x3C` (60 decimal) and increments by 1 per pair: `0x3C→0x3D→0x3E...`
- Values wrap at 256 (byte boundary)
- Starting offset of 60 suggests either delayed frame numbering or an offset from GOP start

#### Coding Complexity Bytes (43–44) — CORRECTED

**Correction**: Phase 5A incorrectly interpreted bytes 43-44 as non-monotonic complexity metrics (`41→21→85→...`) based on parsing bugs. Phase 5C verified: **bytes 43-44 form a LE uint16 that is monotonically INCREASING** (starts at 1065, increments ~55 per pair).

It is NOT a cumulative stream byte offset — positions diverge from counter by tens of thousands bytes. Possible meaning: cumulative encoding metric, frame number scaled, or NAL-level byte count within the transformed bitstream.

#### NAL Container Structure (Phase 5B Final)

Each "frame" contains one or more H.264 NAL units, each prefixed by a 32-bit start code (`0x00000001`). The DUML header (72 bytes) precedes the first NAL unit.

**Important correction**: Earlier analysis stated only ONE NAL per frame at offset 67. AUD frames revealed additional embedded NAL units in the payload, each with their own start codes.

**P-Slice frames** (99.4% of traffic):
- Contains exactly ONE H.264 NAL unit starting at offset 67:
  - Bytes 67–70: `0x00000001` — ANSI/ITU-T start code
  - Byte 71: `0x21` — type=1 (P-Slice), nal_ref_idc=1 (medium reference priority)
- Frame size: ~15-26KB (variable, depends on scene complexity)
- Payload: transformed P-Slice data (DJI applies byte-level transformation to H.264 bitstream)

**AUD frames** (0.6% of traffic — every 360 frame pairs = 720 individual frames):
- Contains FOUR H.264 NAL units:
  - Offset 71: `0x67` — type=7 (AUD), nal_ref_idc=3, byte 72 = 0x42
  - Offsets 72-81: AUD data bytes: `42 00 28 da 01 e0 08 9f 95`
  - Offset 82: `00 00 00 01 68` — type=8 (PPS, Picture Parameter Set)
  - Offset 90: `00 00 00 01 65` — type=5 (SEI, Supplemental Enhancement Info)
- Frame size: ~30-52KB (larger because of 4 NAL units vs 1)
- Both AUD pair frames are byte-identical (e.g., #249/250)

**GOP Structure:**
- AUD+PPS+SEI injected every **360 frame pairs** (= 720 individual frames)
- 6 AUD pairs observed at pair indices: 249, 609, 969, 1329, 1689, 2049
- Distance between consecutive AUD starts: exactly 360 pairs each time

**NAL Reference Priority:**
- P-Slice: nal_ref_idc=1 (inter prediction reference)
- AUD/PPS/SEI: nal_ref_idc=3 (must not be dropped)

**GOP Structure:**
- AUD+SPS injected every **720 frames** (360 frame pairs)
- 12 AUD pairs observed across the capture (covering ~8,640 frames total)
- Frame index cycles through: 0xB8→0x6C→0x20→0xD4→0x88→0x3C then repeats
- Each cycle is exactly 720 frames; 6 cycles per complete index rotation

**NAL Reference Priority:**
- P-Slice: nal_ref_idc=1 (can be used as reference for inter prediction)
- AUD/SPS/FILL: nal_ref_idc=3 (maximum priority — must not be dropped)

### 5.5 Control Packet Formats

**Type A — Short (0x16 = 22 bytes total):**
```
Offset  Value     Meaning
------  -----     -------
0       0x55      DUML sync byte
1       0x16      Total length including sync (22 decimal)
2       0x04      Inner packet type
3       0xFC      Component ID (camera/gimbal/config — used in heartbeat/wrapper packets)
4       0x02      Command subtype
5       0x2D      Command ID (? fixed per component)
6-7     LE uint16 Counter/timestamp: 0x0BD0, 0x0BD5 (incrementing ~every 2s)
8       0x40      Flags/status byte
9       0x00      Padding
10-11   LE uint16 Sub-command or data length: 0x044F in capture
12      0x00
13      0x00
14-15   Two bytes: 0x00FF (or varies) — possibly a checksum field
16-17   0xFFFFFFFF Constant
18-19   LE uint16 CRC/checksum (varies per packet)
20-21   CRC16 (last 2 bytes of packet)
```

**Type B — Long wrapper (outer `55 CC`, inner type varies):**
```
Offset  Size  Meaning
------  ----  -------
0       1     0x55 DUML sync
1       1     0xCC Outer packet type (wrapper for complex payloads)
2-3     2     Magic: 0x5749 = "IW" LE constant
4       1     Inner type: 0x16 (short wrapper), 0x13 (stick/control wrapper)
5-8     4     Zero padding
9+      Variable Inner DUML packet follows at offset 9+
```

**Type C — Control (0x13 = 19 bytes):**
```
Offset  Value     Meaning
------  -----     -------
0       0x55      DUML sync byte
1       0x13      Total length including sync (19 decimal)
2       0x04      Inner packet type
3       0x03      Component ID (FlightController — used in stick/pilot control packets)
4       0x02      Command subtype
5       0x0E or 0x1C Command ID (0x0E = basic control, 0x1C = variant)
6-7     LE uint16 Counter/timestamp: 0xBCE, 0xBD1, 0xBD3 (increments rapidly — ~every 20ms for stick data!)
8       0x40      Flags/status byte
9-12    0x00000000 Padding/zeros
13      0x20      Status flag byte
14      Varied    Stick/control data byte (differs per packet — this is the joystick!)
15      0x55 or other CRC/checksum
```

**Stick data analysis (Type C packets):**
- Component 0x03 = FlightController (confirmed via multiple instances)
- Packets [5-6], [9-12], [13-14] are Type C with component 0x03
- Bytes 14 is the variable stick/sensor value — this is the live pilot input
- Inter-packet interval: ~0.1s for type A heartbeat, ~0.02s for Type C stick data (50Hz rate)

### 5.6 Protocol Summary

```
┌─────────────────────────────────────────────────────┐
│  Datalink ServicePort (libdjisdk_datalink.so)       │
│    AoaServicePort::SendData(datalink_id, data, len) │
└──────────────────┬──────────────────────────────────┘
                   │ datalink_id = "aoa_202" for ALL packets
                   ▼
┌─────────────────────────────────────────────────────┐
│  DUML Wire Protocol (transport layer over AOA)       │
│                                                       │
│  Every packet: [0x55][DUML_header][payload][CRC16]   │
│  Sent twice for reliability                           │
│                                                       │
│  Video:  0x55 0xCC [0x4A57 + timestamp + nested_hdr][H.264_data]  │
│  Ctrl-A: 0x55 0x16 [cmd header for component 0xFC] [CRC16]        │
│  Ctrl-B: 0x55 CC [wrapper 0x5749 + inner_type][inner packet]      │
│  Ctrl-C: 0x55 0x13 [cmd header for component 0x03][stick_data]   │
└──────────────────┬──────────────────────────────────┘
                   │ USB Bulk OUT (goggles→phone, 512-byte packets)
                   ▼
┌─────────────────────────────────────────────────────┐
│  /dev/usb_accessory (Android Open Accessory gadget)  │
│    Bulk transfers with 0x55-framed DUML protocol     │
└─────────────────────────────────────────────────────┘

Incoming (Bulk IN, phone←goggles): NOT CAPTURED YET
  - Video frames from goggles' camera (if flying)
  - Telemetry/ACK responses
  - H.264 decode feedback
```

### 5.7 Packet Duplication Detail
Every captured packet is sent twice with **byte-identical** copies except the final CRC/checksum byte may differ:
- Pattern: `[sync][header][payload][checksum1]` → `[sync][header][payload][checksum2]`
- In our capture, even the checksum bytes were identical in all 17 pairs
- Purpose: Redundancy for unreliable wireless-like channel (AOA USB link is high-speed but may have packet loss)

### 5.8 Video Frame Rate Estimate
Captured ~21 video frames over the session duration. Timing analysis:
- Frames arrive in bursts separated by control packets
- Frame sizes vary: 18KB (P-frames?) to 31KB (I-frames/keyframes?)
- **Estimated 30-60 FPS** based on frame counter increment rate vs control packet intervals

---

## 6. Resolved Unknowns

| # | Question | Status | Answer |
|---|---|---|---|
| Q3 | What is the wire framing format? | **RESOLVED** | DUML: 0x55 sync byte + header + payload + CRC16, every packet sent twice |
| Q8 | Is there DUML framing (0x55 sync byte)? | **CONFIRMED** | Yes — every single packet starts with 0x55 |
| Q9 | What datalink_id strings for video vs controls? | **RESOLVED** | Single channel: `"aoa_202"` for ALL traffic |

---

## 7. Remaining Unknowns (Need Dynamic Analysis)

### Critical Gaps

| # | Question | Why It Matters |
|---|---|---|
| Q1 | What strings do goggles send during AOA handshake? | Must replicate exactly to enumerate as accessory |
| Q2 | What happens on the wire right after AOA START? | Need to know who speaks first, what's the greeting |
| Q4 | Is there encryption/obfuscation on the transport? | Must reverse any byte-level transformation — preliminary data looks raw DUML |
| Q5 | What are the exact ServiceType enum values? | Need to call GetAsyncIO with correct type |
| Q6 | What are the MediaStreamType enum values? | Needed for OnRecvMediaData callback routing |
| Q7 | Encoder settings (resolution, fps, profile, level, bitrate, GOP) | Must match exactly for goggles to decode |
| Q10 | Is authentication required before data flows? | libtomcrypt references suggest RSA/HMAC may be involved |

### Phase 5C Findings (Updated — Complete Header Map + Byte Transformation Discovery)

> **SUPERSEDED 2026-10-31.** These readings came from a capture taken above the wire (SendData hook, every record doubled), and several of them are wrong. Bytes 4–5 are the length, not "pseudo-random field_a". Byte 71 = 0x67 is an SPS, not an AUD; it is followed by a PPS and an IDR slice (type 5), not an SEI. There is **no byte transformation**: the payload is standard H.264 Baseline. Use §9 instead.

**Discovery: DJI applies a byte-level transformation to H.264 bitstream.** Byte 72 (first payload byte after NAL marker) for P-slice frames has values in range 0xE0–0xFE — these are NOT valid H.264 slice_type values (must be 0-7). Byte 72 increments by +2 per pair with mod-256 wraparound (`F0→F2→...→FE→E0→E2→...→EE`), and AUD frames have byte 72 = 0x42.

**This is the #1 priority for Phase 6** — we must determine what DJI does to transform the H.264 bitstream before transmission, because if we encode raw H.264 it won't decode on the goggles.

| # | Question | Status | Answer/Notes |
|---|---|---|---|
| Q17 | What is the transformation function applied to H.264 payload? | **CRITICAL OPEN** | Byte 72 pattern: P-slice increments by +2 (mod 256, range 0xE0-0xFE), AUD=0x42. Need full transform function — could be XOR, substitution cipher, or encoder-side bitstream modification |
| Q18 | Field A chain relationship? bytes[4:6> = bytes[11:13>? | **OPEN** | Same value at both offsets. Changes pseudo-randomly between pairs (~0x785c→0x804f→0x0956...), constant within odd-even pairs. Possible meaning: frame ID, random nonce, or encrypted counter |
| Q19 | What do bytes 16/40 (0x1a-0x1e) represent? | **PARTIAL** | Five values cycling with distribution ~389/510/508/512/201 over 2130 frames. Likely bitrate tier, scene complexity level, or GOP structure parameter |
| Q20 | What does cumulative counter (bytes 43-44 LE) actually measure? | **PARTIAL** | Starts at 1065, increments ~55/pair, monotonically increasing. NOT a byte offset — could be encoding complexity metric, scaled frame number, or NAL-level byte count |

### New Unknowns from Live Capture (Updated 2026-10-29)

| # | Question | Status | Answer/Notes |
|---|---|---|---|
| Q11 | Video payload structure: H.264 NAL unit layout inside each frame? | **RESOLVED** | Valid H.264 NAL at offset 67 (start code `0x00000001`, type=0x21 P-Slice). Two additional placeholder start codes at offsets 34, 58. Variable bit rate P-slices, 18-28KB per frame pair. |
| Q12 | CRC algorithm (16-bit at end of packets + per-byte checksum)? | **OPEN** | Need to generate valid packets for goggles |
| Q13 | Inner DUML header fields exact meaning? | **RESOLVED** | Full 72-byte header mapped byte-by-byte. Key fields: byte 15 = seq_counter (= byte 39), bytes 4-5/11-12 = Field A (pair-level variable, chain relationship), bytes 43-44 LE = cumulative counter (~55/pair increment), byte 72 = transformed slice_type value. |
| Q14 | What does Byte 5 of Type C control packets (0x0E vs 0x1C) indicate? | **OPEN** | Command subtype differentiation; affects stick data encoding |
| Q15 | Bulk IN data format (phone←goggles)? | **OPEN** | Only Bulk OUT captured; need to understand what goggles expect to receive and what they send back |
| Q16 | What is datalink_id variation (\x0eaoa_159 vs aoa_202)? | **OPEN** | Non-printable prefix byte (0x0e) observed in some captures; suffix differs between sessions |

### Resolved Unknowns (Updated)

| # | Question | Status | Answer |
|---|---|---|---|
| Q3 | What is the wire framing format? | **RESOLVED** | DUML: 0x55 sync byte + header + payload + CRC16, every packet sent twice |
| Q8 | Is there DUML framing (0x55 sync byte)? | **CONFIRMED** | Yes — every single packet starts with 0x55 |
| Q9 | What datalink_id strings for video vs controls? | **RESOLVED** | Single channel: `"aoa_202"` for ALL traffic (some captures show `\x0eaoa_159` prefix variation) |
| Q11 | Video payload NAL unit layout? | **RESOLVED** | H.264 P-Slice at offset 67 with standard start code; inner_ts = outer_ts - 61 |

---

## 8. Implementation Plan

### Phase 5A (Frida — Dynamic Capture) — ✅ COMPLETE
1. Hook `AoaServicePort::Impl::SendData` — datalink_id="aoa_202", DUML framing confirmed
2. Save all captures as binary record files ✅ DONE: session-v3-full-output.txt (2132 video frames)

### Phase 5B (Deep Capture) — ✅ COMPLETE
1. Full video frame payloads captured ✅ DONE: byte-by-byte header map complete through offset 71
2. H.264 NAL unit identification ✅ DONE: P-Slice at offset 67, AUD/PPS/SEI in re-sync frames
3. Frame structure fully mapped ✅ DONE: variable sizes (15-52KB), paired duplicate behavior confirmed
4. GOP structure decoded ✅ DONE: 360-frame-pair cycle with AUD+PPS+SEI every 720 frames

### Phase 5C (Complete Header Map + Byte Transformation Discovery) — ✅ COMPLETE
1. Corrected header map — fixed parsing bugs from Phase 5A/5B that misidentified video data as timestamps
2. **Byte 72 transformation discovered** — DJI transforms H.264 slice_type values (0xE0-0xFE, NOT valid H.264)
3. Byte 15 = byte 39 confirmed (sequence counter), bytes 4-5 = bytes 11-12 (Field A chain)
4. Bytes 43-44 LE cumulative counter verified (monotonic, ~55/pair increment, starts at 1065)

### Phase 6 (Decode Byte Transformation — CRITICAL PRIORITY)

> **SUPERSEDED 2026-10-31.** These readings came from a capture taken above the wire (SendData hook, every record doubled), and several of them are wrong. Bytes 4–5 are the length, not "pseudo-random field_a". Byte 71 = 0x67 is an SPS, not an AUD; it is followed by a PPS and an IDR slice (type 5), not an SEI. There is **no byte transformation**: the payload is standard H.264 Baseline. Use §9 instead.
**MUST COMPLETE BEFORE attempting to build.** DJI does NOT transmit raw H.264. The transformation function must be found.

1. **Reverse the byte-level transformation** applied to H.264 bitstream by DJI
   - Byte 72 (first payload byte after NAL marker): P-slice = +2n mod 256 range 0xE0-0xFE, AUD = 0x42
   - This could be: XOR mask, substitution table, encoder-side bitstream modification, or RCT-like cipher
   - **Approach**: Hook the encoder pipeline (libdjisdk_video.so or similar) to see H.264 output BEFORE and AFTER transformation
   - Alternative: Frida hook on `AMediaCodec_dequeueOutputBuffer` to get raw H.264 from encoder

2. Find DJI's encoding/transformation source in the APK
   - Search for symbols related to video processing, encoding, or bitstream manipulation
   - Look in `libdjisdk_video.so`, `libUE4.so`, or other native libraries

3. Once transformation is reversed: proceed with build
   - AOA device emulator on gadget box (Pi/PC)
   - Replicate session handshake from captured bytes
   - Implement DUML wire framing
   - Encode test pattern, apply same transformation, stream to goggles

### Phase 7 (Build — Post-Transformation Decode)

> **SUPERSEDED 2026-10-31.** These readings came from a capture taken above the wire (SendData hook, every record doubled), and several of them are wrong. Bytes 4–5 are the length, not "pseudo-random field_a". Byte 71 = 0x67 is an SPS, not an AUD; it is followed by a PPS and an IDR slice (type 5), not an SEI. There is **no byte transformation**: the payload is standard H.264 Baseline. Use §9 instead.
1. AOA device emulator on gadget box (Pi/PC)
2. Replicate session handshake from captured bytes
3. Implement DUML wire framing from captured patterns
4. Encode test pattern with exact recovered encoder settings
5. Apply reverse of DJI transformation to H.264 output
6. Stream to goggles — **MILESTONE: see a picture**

---

*Spec generated from static analysis only. All protocol details tagged CONFIRMED where there's direct symbol/string evidence, HYPOTHESIS elsewhere. Dynamic validation required before building.*

---

## 2026-10-28 Phase 1 — ADB WiFi Scan & APK Symbol Analysis

### KEY FINDING: Port 27042 TCP Server Confirmed
- **Port 27042** is a TCP LISTEN socket owned by `com.dji.virtual_flight` (uid=10249, PID 14080)
- Bound to `0.0.0.0:27042` (IPv4 only, no IPv6 listener)
- Accepts TCP connections but closes them immediately with **zero bytes** of data
- The app also shows TIME_WAIT entries for `127.0.0.1 → 127.0.0.1:27042` — it connects to its own port
- **HYPOTHESIS**: This is an internal localhost IPC bridge, likely used when running in "PC mode" (simulator on desktop, app just handles streaming). When connected to goggles, this socket may be inactive or serve a different protocol.

### AOA Communication Path — Confirmed from Symbols
```
UE4 Game Engine (com.epicgames.ue4.GameActivity)
  → DJIEncoder module (x264 + AMediaCodec hardware encoder)
    → ServiceportAsyncIO (dji::unrealbridge namespace)
      → IServicePort (AOA wrapper around /dev/usb_accessory fd)
        → USB Bulk transfers on AOA accessory
```

**Key confirmed symbols:**
- `JNI_LoadUsbAccessory` — JNI entry to open USB accessory
- `[AOA]onUsbConnected fd=` / `[AOA]onUsbDisconnected fd=` — USB lifecycle logs
- `[AOA]IsDataLinkAvailable write data len` — data link check before writing
- `ServiceportAsyncIO::OnRecvMediaData()` — receives video NAL units
- `ServiceportAsyncIO::OnRecvData()` — receives general control data
- `ServiceportAsyncIO::OnRecvCompositeData()` — receives flight controls/sensors
- `ServiceportAsyncIO::Write()` — sends data to goggles via USB bulk OUT
- `std::map<ServicePort_VIDPID, ServicePortUsbEndPoint>` — VID/PID → endpoint mapping

### USB Accessory Identity (from logcat)
```
UsbAccessory[mManufacturer=DJI, mModel=com.dji.logiclink, mDescription=DJI glass, mVersion=v0.0.0.0, mUri=www.dji.com, mSerial=000000000000000]
```

### WiFi-Related Code Path (confirmed but not active in phone→goggles mode)
- `dji::core::WifiServicePort::ConfigureIP()` — configures WiFi IP
- `bindWiFiSocket` (JNI method, class `dji/sdk/datalink/wifi/DJIWiFiReceiver`)
- **Note**: This WiFi path is for "WiFi Share" / live streaming features, NOT for phone→goggles video. The goggles always use USB AOA for video in Virtual Flight mode.

### Video Traffic Analysis
- Phone tx: 185MB+ (from WifiTrafficPoller — cumulative)
- Phone rx: 3.8GB (mostly system services, not DJI app)
- DJI foreground traffic: ~93KB TX, ~202KB RX in current session (control data only; video goes over USB, not WiFi)

### Critical Unknown #1: Wire Framing Format
Between the application data and USB bulk transfer, there MUST be a framing layer. The goggles expect specific byte patterns. Candidates:
1. **DUML** — DJI Unified Media Layer (0x55 sync + payload + CRC)
2. **Custom TLV** — type/length/value format
3. **Raw pipe** — no framing, just raw H.264 bitstream on one endpoint, control on another

### Critical Unknown #2: Endpoint/Channel Mapping
We know there are multiple channels (video, controls, telemetry, etc.) but don't know which datalink_id string maps to which channel. The `ServicePort_VIDPID` map likely contains theVID/PID→endpoint configuration, but we can't read it without runtime access.

### Next Steps (Priority Order)
1. **Root the phone** → access `/dev/usb_accessory` for raw AOA capture
2. **Deploy Frida server** → hook `ServiceportAsyncIO::Write`, `AMediaCodec_dequeueOutputBuffer`, USB reads/writes
3. **Dump runtime memory** from DJI app → extract VID/PID→endpoint mapping, datalink_id strings
4. **Capture /dev/usb_accessory** with tcpdump or custom reader → see raw bytes on the wire
5. **Analyze the stripped APK** → find how USB is accessed (Java UsbDevice API? Native libusb? Raw socket?)

---

*Protocol spec updated from static analysis + ADB scan. Dynamic validation still required.*

---

## 9. Wire-level protocol (from raw `/dev/usb_accessory` capture, 2026-10-31)

Primary evidence: `captures/wire-20261031-151408.bin`, where "rec N" is the record index (`.log` is the decoded timeline). The capture is of the real app's `read`/`write` on the accessory fd, taken with `scripts/capture_wire.py`, and runs from the session start. Secondary evidence: the XIAO logs `captures/esp32-goggles-20261031-*.log`.

### 9.1 AOA bulk framing

- **AOA handshake** (esp32-goggles-20261031-144818.log, -205051.log): the goggles send GET_PROTOCOL (51), SEND_STRING (52) with manufacturer "DJI", model "com.dji.logiclink", description "DJI glass", version "v0.0.0.0", URI "www.dji.com", serial "000000000000000", then START (53). The goggles then open interface 0 of 18d1:2d00, with one bulk IN and one bulk OUT endpoint. A full-speed device with 64-byte packets is accepted.
- **App → goggles** (bulk IN on the device side): a byte stream of
  - bare DUML v1 packets (`55 <len|ver> <crc8> …`);
  - mux-wrapped packets `55 CC <chan> 57 <u16 LE len = packet − 8> 00 00 <inner>`, with chan 0x4A = video and 0x49 = DUML control;
  - a lone byte `60`, about once a second, from app thread "dji_background_".

  One `write()` can hold several packets. In 97 writes, control packets share a write with video packets.
- **Goggles → app** (bulk OUT): `55 CC 30 75 <u16 LE len> 00 00` + one DUML packet (e.g. rec 5, rec 262).
- **DUML v1 CRCs:** crc8 with init 0x77 and reflected poly 0x8C over the first 3 bytes; crc16 with init 0x3692 and reflected poly 0x8408 over all but the last 2 bytes. Checked on every control packet in the capture.

### 9.2 Session start (rec numbers in wire-20261031-151408.bin)

| rec | t (s) | dir | message |
|---|---|---|---|
| 3 | 0.000 | app→ | first write: `60` |
| 5, 6 | 0.04 | →app | goggles start their periodic REQs (bc 00/81 "ZV900…", 0e 09/08, …) |
| 62 | 0.472 | app→ | first pings: REQ 02→0e 00/00 (bare) and 02→1c 00/00 (mux 0x49) |
| 69 | 0.948 | app→ | first REQ 02→2d 00/4f |
| 262 | 10.486 | →app | **first ACK 1c→02 00/00** (the goggles answer the ping; earlier pings got no answer) |
| 263 | 10.493 | app→ | REQ 02→3c 00/ff (7 ms after rec 262) |
| 264 | 10.494 | →app | ACK 3c→02 00/ff, payload `00` + "E3T ZV900 AC Feb 26 2025\|12:39:57" |
| 265 | 10.504 | app→ | REQ 02→bc 00/4f |
| 266 | 10.508 | →app | ACK bc→02 00/4f |
| 276 | 10.984 | →app | **REQ 1c→02 0b/51**, payload `01 00` |
| 277 | 10.993 | app→ | REQ 02→1c 0b/1a, payload `01 01 00 00` (9 ms after rec 276) |
| 278 | 10.996 | →app | ACK 1c→02 0b/1a, payload `00` |
| 283 | 11.236 | app→ | first video packet: IDR, 11,141 B, frame counter 0 |

- **Replay check:** a byte-exact replay of the app's writes, holding rec 263 until the goggles' ACK 1c 00/00 and rec 277 until their REQ 1c 0b/51, produces the same goggles answers (esp32-goggles-20261031-205051.log). With the transfer-size fix (§9.6), the goggles display the replayed video (owner observation, 2026-10-31 21:06; no log).
- **Second session** (wire-20261101-010432.bin, writes 110–120): the app sent REQ 02→3c 00/ff (w#110) and 02→bc 00/4f (w#111) as before, but its **first video write (w#112, an IDR) came about 0.3 s later, before the goggles' REQ 1c 0b/51**. The goggles sent 0b/51 at +1.106 s; the app replied 02→1c 0b/1a 9 ms later, bundled with pings in w#119. So video doesn't wait for the 0b/51 / 0b/1a exchange; 0b/1a answers the goggles' first 0b/51 whenever it comes. The goggles keep sending 0b/51 about every 0.5 s (2,071 times), and the app answered only the first.
- **The app's one-byte write** (1 Hz, thread "dji_background_") is `60` in the first session and `e0` in the second, constant within each session. Meaning: unknown.
- The app sends **no ACK** to any goggles REQ, including 00/81, which has the ACK-wanted bit set (wire-20261031-151408.bin, whole capture).
- **Meaning of 00/ff, 00/4f, 0b/51 and 0b/1a: unknown.** They are only replayed byte-exact.

### 9.3 Keep-alive (after video starts)

- In wire-20261031-151408.bin, from rec 283 to the end, the app's only non-video packets are REQ 02→0e 00/00, 02→1c 00/00 and 02→2d 00/4f, plus the `60` byte. Each ping is sent about every 0.5 s.
- Only 1c answers, with ACK 00/00.
- The app re-sends unanswered packets with their original sequence numbers, in batched writes.
- Meaning: `HYPOTHESIS (unverified)`: 00/00 is a ping. The meaning of 00/4f is unknown.

### 9.4 Goggles → app messages (wire-20261031-151408.bin, whole capture)

- **Periodic REQs, none answered by the app:**
  - bc 00/81: 64 B starting "ZV900", ACK-wanted bit set, ~1 Hz;
  - 0e 09/08 and 09/75: ~4 Hz;
  - 0e 09/43: payload `03`, ~2 Hz;
  - 1c 06/1e: 51 B, ~1 Hz;
  - 3c and 2e 00/f1: ~0.5 Hz;
  - 0e 09/11: occasional.
- **After the session start:** REQ 1c 0b/51 about every 0.5 s (227 in the capture), plus the ACKs to the app's pings and session-start requests.
- **Meanings: unknown.**

### 9.5 Video packets

Facts checked on all 21,279 video packets of wire-20261031-151408.bin (1,541) and wire-20261101-010432.bin (19,738, a 17-min session) (`src/tests/test_video.py`, `scripts/analyze_video_header.py`). The packer rebuilds every one byte for byte.

**Field table.** Each "rule" holds in every captured packet unless a count is given.

- **Tag** is case 1 (meaning established) or case 2 (a rule reproduces the value; meaning `HYPOTHESIS (unverified)`), per the step-one design §6.1(b).
- **Name** is the field name in `src/common/video.py`.
- `len` is the packet length. A *frame* is one H.264 access unit, which may span several packets.

| bytes | name | rule | tag / evidence |
|---|---|---|---|
| 0–1 | (mux sync) | `55 CC` | case 2, 1541/1541 |
| 2 | (channel) | `4A` = video | case 2; 0x49 carries DUML control (§9.1) |
| 3 | (mux direction) | `57` app→goggles (goggles→app uses `75`) | case 2 |
| 4–5 | (mux_len) | u16 LE = len − 8 | case 2, 1541/1541 |
| 6–7 | (mux pad) | `00 00` | case 2 |
| 8 | (sync) | `55` | case 2 |
| 9 | header_len | `18` (24: the inner header is bytes 8–31) | case 2; meaning "header length" HYPOTHESIS (unverified) |
| 10 | version | `08` | case 2 |
| 11–12 | (inner_len) | u16 LE = len − 8 | case 2, 1541/1541 |
| 13–14 | b13_14 | `60 00` | case 2, constant; meaning unknown |
| 15–16 | counter | u16 LE, +1 per packet, 0 at a session's first packet | case 2, 1541/1541 |
| 17–30 | b17_30 | `00 00 00 00 02 00 01 01 00 01 1c 00 00 09` | case 2, constant; meaning unknown |
| 31 | (header crc8) | DUML crc8 (init 0x77) over bytes 8–30 | case 2, 1541/1541 |
| 32–35 | b32_35 | `0b 53 00 00` | case 2, constant; meaning unknown |
| 36 | split | 1 if the frame spans more than one packet, else 0 | case 2; 9 split frames in 2 captures (wire-20261031-151408: 1, wire-20261101-010432: 8, including keyframes) |
| 37 | last_part | 1 on the frame's last packet, else 0 | case 2; same evidence as byte 36 |
| 38 | b38 | `00` | case 2, constant |
| 39–40 | (counter copy) | = bytes 15–16 | case 2, 1541/1541 |
| 41–42 | b41_42 | `00 00` | case 2, constant |
| 43–46 | t | u32 LE: Unix time in ms, mod 2³², at the frame. A frame's 2nd packet carries t + 1 | case 2. Slope 1000.0/s; worst residual 107 ms (wire-20261031-151408) and 9 ms (wire-20261101-010432) against write time. First packet t = 2454734287 = epoch ms 48.7 s after the capture started (15:14:08 CET). "+1" holds in all 9 split frames |
| 47–54 | b47_54 | `ff ff ff ff 20 00 00 00` | case 2, constant; meaning unknown |
| 55–56 | (h264_len) | u16 LE = len − 69 = H.264 byte count | case 2, 1541/1541 |
| 57–58 | b57_58 | `00 00` | case 2, constant |
| 59 | first_part | 1 on the frame's first packet, 0 on a continuation | case 2; same evidence as byte 36 |
| 60–66 | b60_66 | `00` × 7 | case 2, constant |
| 67 … len−3 | h264 | H.264 Annex-B bytes of the frame (or this part of it) | case 2 |
| len−2 … len−1 | (crc16) | DUML crc16 (init 0x3692) over bytes 8 … len−3, LE | case 2, 1541/1541 |

Generation within these rules:
- copy the constant rows;
- recompute the lengths and CRCs;
- number packets from 0 in each session;
- take `t` from the sender's wall clock in ms;
- split frames whose packet would exceed 65,473 B.

Fields in parentheses are derived, so they aren't stored in `VideoPacket`.

- **Mux header:** bytes 0–7 = `55 CC 4A 57`, u16 LE = len − 8, `00 00`.
- **Inner header:**
  - byte 8 = 0x55, byte 9 = 0x18, u16 LE at bytes 11–12 = len − 8;
  - byte 31 = DUML crc8 (init 0x77) over bytes 8–30;
  - the last 2 bytes = DUML crc16 (init 0x3692) over bytes 8 to len − 3, little endian.
- **Payload:** u16 LE at bytes 55–56 = len − 69 = the H.264 byte count. The H.264 Annex-B data runs from byte 67 to len − 3 and starts with `00 00 00 01`.
- **Packet counter:** u16 LE at bytes 15–16, copied at 39–40. It goes up by 1 per *packet*, not per frame, and starts at 0 at the first IDR of a session.
- **Access units:**
  - IDR access units carry NAL types [7, 8, 5], i.e. SPS, PPS, IDR slice (9 packets);
  - every other access unit is [1] (1,531 packets);
  - there are no AUDs and no SEI.
- **SPS:** `67 42 00 28 da 01 e0 08 9f 95`: Baseline (66), level 4.0, 1920×1080.
- **Split frames:** frames over 65,473 B are split into consecutive packets, each with its own header. Byte 59 = 1 on a frame's first packet, 0 on its continuation. The largest packet is 65,473 B.
- **Rate:** about 13.5 frames/s on average, about 0.30 MB/s, an IDR every 12–17 s.

### 9.5a App encoder settings (from the stream itself)

`src/common/h264.py` `parse_sps` on the SPS of wire-20261031-151408.bin packet 0 (`67 42 00 28 da 01 e0 08 9f 95`). The PPS is `68 ce 0d 88`.

| field | value |
|---|---|
| profile_idc | 66 (Baseline) |
| constraint_set flags | 0x00 |
| level_idc | 40 (level 4.0) |
| width × height | 1920 × 1080 (coded 1920 × 1088, cropped) |
| frame_mbs_only_flag | 1 (progressive) |
| pic_order_cnt_type | 2 |
| num_ref_frames | 1 |
| log2_max_frame_num | 4 |
| VUI present | no (so no timing info in the stream) |
| NAL layout | IDR AU = SPS, PPS, IDR slice; other AUs = one P slice; 4-byte start codes; no AUD/SEI |
| frame rate / GOP | about 13.5 fps on average; an IDR every 12–17 s (from write times, not the stream) |

### 9.6 Bridge note: ESP32-S3 USB transfer limit

- The ESP32-S3 USB-OTG core counts at most 127 packets per transfer. GHWCFG3 has PktSizeWidth code 3 and XferSizeWidth code 5 (16 bits), per the SDK's `soc/esp32s3/include/soc/usb_reg.h`.
- TinyUSB in arduino-esp32 2.0.14 (`dcd_esp32sx.c`, `dcd_edpt_xfer`) does not split larger transfers (checked in the disassembly).
- A bridge on this chip must queue IN transfers of at most 8,128 B (127 × 64). Larger transfers are cut short, reported as done, and the host sees a STALL/EPIPE (desk test 2026-10-31).
