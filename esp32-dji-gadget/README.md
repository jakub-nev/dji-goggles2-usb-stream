# ESP32-S3 DJI Gadget Box

ESP32-S3 firmware that emulates a DJI-branded USB AOA (Accessory/Open Accessory) device to interface with DJI Virtual Flight goggles. Relays video frames, control packets, and heart beat data between the goggles and a PC over WiFi.

## Architecture

```
┌───────────────┐   USB cable    ┌──────────────────┐   WiFi 5GHz    ┌──────────┐
│  DJI Goggles  │◄───────────────│  ESP32-S3 DevKit  │◄──────────────│   PC     │
│  (USB Host)   │                │  (USB Device)     │                │(Server) │
│               │◄── Video Ctrl──│                   ├──HB, Ctrl───► │          │
└───────────────┘    AOA bulk    │  • AOA accessory  │                └──────────┘
                                │  • Bulk IN/OUT EP │
                                │  • WiFi TCP       │
                                └──────────────────┘
```

**Data flow:**
- **Goggles → PC**: Video frames (raw H.264), telemetry data, control responses — forwarded via TCP to PC
- **PC → Goggles**: Injected video frames, heart beat packets, command responses — sent via USB bulk IN

## Hardware Requirements

- **ESP32-S3 DevKitC-1** or compatible board with:
  - ≥8MB PSRAM (required for 32KB video frame buffering)
  - Built-in WiFi (ESP32-S3-RW64, DevKitC-1, etc.)
  - USB-C port for programming and debug serial
- **USB cable**: Standard USB-A → USB-C/Micro-B to connect goggles to ESP32-S3
- **PC** on the same WiFi network as the ESP32

## Prerequisites

### PlatformIO (recommended)
```bash
pip install platformio
```

### Or Arduino CLI
Install the [esp32 arduino core](https://docs.espressif.com/projects/arduino-platformio/) with PSRAM support.

### ESP-IDF alternative
An ESP-IDF v5.x version exists in an earlier iteration but was replaced with the Arduino approach for better library compatibility and faster development. An ESP-IDF v5.x component version was built first but replaced with the Arduino approach for better AOA library compatibility (Adafruit_USBD_AOA).

## Building and Flashing

```bash
cd esp32-dji-gadget
pio run -t upload
```

### WiFi Credentials (compile-time)
Override default empty credentials:
```bash
pio run -e dji-gadget \
  -D WIFI_SSID='"YourWiFiSSID"' \
  -D WIFI_PASS='"yourpassword"' \
  -t upload
```

### WiFi Credentials (runtime — edit source)
Hardcode in `src/main.cpp`:
```cpp
#undef WIFI_SSID
#define WIFI_SSID "YourWiFiSSID"
#undef WIFI_PASS
#define WIFI_PASS "yourpassword"
```

## PC Server

On the PC, run a TCP listener on **port 5555**:
```bash
# Simple: netcat (Linux)
nc -l -p 5555 -k

# Or Python server
python3 -m http.server 5555  # basic HTTP
```

The PC IP must be configured in `src/main.cpp` at line `PC_SERVER_IP`. Default: `192.168.4.1`.

## Protocol Details

### Video Frames (from our Frida analysis)
- **Magic bytes**: `55 CC 4A 57` at offset 0
- **Frame size**: uint16 LE at offset 2
- **Timestamp**: uint32 LE at offset 4
- **H.264 NAL start code**: at offset 67 (`00 00 01`) — P-Slice confirmed
- **Inner timestamp**: outer_ts − 61 (constant offset, verified on all 11,547 frames)
- **Unencrypted raw H.264** — no decryption needed

### Control Packets (b73 type)
- b73 type field at offset +0x17
- SW_Checksum: simple 8-bit XOR of all bytes except checksum itself
- Full CRC-16 computed by caller function `SW_Alg_Send_Check`
- 4 known packet types, 46+ specific b73 variants

### Heart Beat
```json
{"runningState": 0}  // 0=FOREGROUND, 1=BACKGROUND, 10=UNKNOWN
```
Binary equivalent (LE int32): `00 00 00 00` = FOREGROUND

## Serial Monitor Output

```
========================================
  DJI Gadget Box — ESP32-S3 Firmware
========================================
[mem] PSRAM free: 7891234 bytes
[usb] Setting up USB AOA accessory...
[usb] USB AOA device enumerated — waiting for goggles
[wifi] Connecting to 'MyNetwork'...
[wifi] Connected! IP: 192.168.4.50
[tcp] Connecting to 192.168.4.1:5555...
[tcp] Connected! Remote: 192.168.4.1:5555
[aoa] Handshake complete — data mode active
[main] Starting main relay loop...
```

## Development Phases

### Phase 1 — USB enumeration (DONE in firmware)
- [x] AOA accessory descriptors (VID/PID, strings)
- [ ] Verify goggles recognize ESP32-S3 as valid accessory
- [ ] Confirm bulk endpoints active

### Phase 2 — Data relay (DONE in firmware)
- [x] Circular buffers for USB↔TCP
- [x] Bidirectional forwarding
- [ ] Test with real goggles hardware

### Phase 3 — Frame parsing (PC-side, pending hardware)
- [ ] Parse H.264 NAL units from forwarded video
- [ ] Verify frame structure matches our Frida analysis
- [ ] Inject captured frames back through the gadget

### Phase 4 — Full protocol stack
- [ ] CRC-16 checksum computation for injected packets
- [ ] All 46+ b73 packet type handlers
- [ ] Heart beat state management (FOREGROUND/BACKGROUND cycling)

## Project Structure

```
esp32-dji-gadget/
├── platformio.ini          # Build config, dependencies, board settings
├── src/
│   └── main.cpp            # Arduino sketch — full firmware implementation
└── README.md               # This file
```

## Known Limitations

1. **No real video decoding on ESP32-S3** — frames pass through transparently. The PC server handles all frame parsing and injection logic.
2. **Single TCP connection** — firmware maintains exactly one TCP link to the PC. Multiple PC clients not supported.
3. **Buffer size limits** — 32KB RX + 32KB TX in PSRAM. Video frames up to ~30KB handled; larger frames may fragment across multiple USB packets (this is normal).
4. **WiFi throughput dependency** — 5GHz WiFi strongly recommended. 2.4GHz may not sustain the ~4-6 MB/s video stream reliably.

## Related Documentation

- `/memory/gadget-box-pc-architecture.md` — Linux configfs alternative architecture
- `/memory/dji-protocol-reference.md` — Complete DJI Virtual Flight protocol analysis (11,547 frames)
- `/memory/heartbeat-protocol.md` — Heart beat JSON format and binary serialization
- `/memory/gadget-box-protocol.md` — Gadget box requirements from earlier research
