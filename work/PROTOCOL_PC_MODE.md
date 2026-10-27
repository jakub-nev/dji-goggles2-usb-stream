# DJI Goggles 2 USB Video Streaming Protocol — Best Spec

Append-only log. Date every entry. Back every claim with evidence.

---

## 2026-10-27 Phase 0 Update — PC Device Mode Discovered

### KEY FINDING: Goggles have TWO distinct USB modes

| | Phone mode (Virtual Flight app) | PC mode (DJI Assistant) |
|---|---|---|
| **Goggles role** | USB HOST (AOA) | USB DEVICE |
| **VID/PID** | Various PIDs (1004, 1020, 001F, 1006) | PID **0x0020** ("e3t") |
| **Transport** | Android Open Accessory | Direct USB vendor interfaces |
| **Interfaces** | Single AOA bulk pipe (vid 0x18D1, pid 0x2D00) | 8 interfaces: RNDIS + MassStorage + **6 vendor bulk IFs** |

This means we can potentially talk directly to the goggles via libusb from Linux without emulating AOA!

---

## 1. Hardware/USB Layer (PC Mode)

### 1.1 Device: VID `0x2CA3`, PID `0x0020` ("e3t")
- High Speed USB (480 Mbps)
- 8 interfaces, all at 512-byte max packet
- Minus 2mA power draw

### 1.2 Interface Map

| IF | Class | Driver | Endpoint(s) | Role |
|---|---|---|---|---|
| 0 | 0xE0 (Wireless) | rndis_host | EP2 IN (interrupt, 8B) | RNDIS control |
| 1 | 0x0A (CDC Data) | rndis_host | EP1 OUT/IN bulk, 512B | RNDIS data (192.168.60.1) |
| 2 | 0x08 (Mass Storage) | usb-storage | EP2 OUT/EP3 IN bulk, 512B | Flash drive? |
| **3** | **0xFF (Vendor)** | **[none]** | **EP3 OUT / EP4 IN bulk** | **← probed** |
| **4** | **0xFF (Vendor)** | **[none]** | **EP4 OUT / EP5 IN bulk** | **← ONLY responsive IF** |
| 5 | 0xFF (Vendor) | [none] | EP5 OUT / EP6 IN bulk | silent on probe |
| 6 | 0xFF (Vendor) | [none] | EP6 OUT / EP7 IN bulk | silent on probe |
| 7 | 0xFF (Vendor) | [none] | EP7 OUT / EP8 IN bulk | silent on probe |

**Critical**: Only IF4 responds to bulk writes. All other vendor IFs time out on write. This suggests either:
- IF4 is the command/control channel, others are activated by IF4 commands
- Others require specific data format we haven't discovered yet
- IF5+ might be video/data channels (high bandwidth)

### 1.3 RNDIS Network
- IP: 192.168.60.1/24 (responds to ping)
- No TCP/UDP services detected on any port scanned
- May require specific protocol initialization

---

## 2. IF4 Vendor Protocol (Discovered 2026-10-27)

### 2.1 Response Format Overview

The device ALWAYS responds with one of two fixed formats:

**SHORT ACK (14 bytes):**
```
[0] 0x55                          ← sync byte
[1] 0x0E = 14                     ← total response length
[2-3] 0x04 0x66                   ← fixed device ID prefix (word: 0x6604)
[4-5] 0x0E 0x2A                   ← fixed suffix word (0x2A0E or 0x2A0D?)
[6] sequence_number               ← increments per request (wraps)
[7] byte7_classification          ← input classification code (see §2.3)
[8-9] 0x00 0x09                   ← fixed fields
[10-11] 0x43 0x03                 ← fixed footer before CRC
[12-13] CRC16                     ← checksum (algorithm unknown, see §2.4)
```

**LONG ECHO (77 bytes):**
```
[0] 0x55                          ← sync byte
[1] 0x4D = 77                     ← total response length
[2-3] 0x04 0xA8                   ← device ID prefix word (different from SHORT!)
[4-5] 0xBC 0x2A                   ← fixed suffix word
[6] flag                          ← input type code (see §2.3)
[7] byte7_classification          ← always 0x01, 0x02, or 0x00
[8-9] variable                    ← depends on flag
[10-11] 0x40 0x00                 ← often present in LONG (flag=0x00/0x02)
[12] 0x81                        ← often
[13] 0x5A                        ← constant
[14-17] 0x56 0x39 0x30 0x30      ← "V900" or version bytes (always!)
[18-43] 40 bytes of zeros         ← data echo area (padded)
[44-47] 0x05 0x1C 0x00 0x00      ← CRC/status (repeated at 52-55)
[48-51] same as 44-47            ← appears to be duplicate checksum
[52-55] 0x05 0x1C 0x00 0x00      ← second copy
[56-75] padded zeros             ← more padding/status
[76-77] CRC16                     ← trailing checksum
```

### 2.2 Response Types Summary

| Field | SHORT ACK | LONG ECHO (type 0x01) | LONG ECHO (type 0x02) |
|---|---|---|---|
| byte[1] | 0x0E | 0x4D | 0x4D |
| bytes[2-3] | 0x04 0x66 | 0x04 0xA8 | varies (A8 BC) |
| bytes[4-5] | 0x0E 0x2A | 0xBC 0x2A | varies |
| byte[6] | seq# | flag | flag |
| byte[7] | classification | 0x01 | 0x02 |

### 2.3 Input Classification (byte7 and flag)

When sending a **single byte** as input, the device classifies it by `input_byte mod 5`:

```
x mod 5 = 0  → always LONG response, flag varies
x mod 5 = 1  → almost always SHORT, byte7=0x02 (exceptions at x≡4 mod 16 → LONG)
x mod 5 = 2  → always SHORT, byte7=0x02
x mod 5 = 3  → always SHORT, byte7=0x02
x mod 5 = 4  → mixed based on length: ×1→LONG(0x01), ×4→LONG(0x01), ×2→SHORT(0x02), ×8→SHORT(0x02)
```

When sending **uint16 LE values**, only specific byte patterns produce responses. Most values (95%+) time out silently:

**Pattern of responding values (low byte, mod 20):**
- 0 → always SHORT (byte7=0x06)
- 8 → always LONG (byte7=0x05)  
- 12 → always SHORT (byte7=0x06)
- Alternate cycle: 8-4-4 gap pattern, with even→SHORT, odd→LONG

**Classification by high byte:**
- High byte = 0x00: same mod-20 cycle repeats
- High byte changes byte7 progression but not the alternating LONG/SHORT pattern

### 2.4 CRC Algorithm (unknown)

The SHORT response ends with a 2-byte CRC at bytes 12-13. Attempts to match common algorithms:
- Standard CRC-16-CCITT: `0xFFFF` doesn't match observed `0xB926`, `0xC42A`
- Various XOR-based CRCs tested: no match

**Need:** Capture known input/output pairs and reverse-engineer CRC algorithm.

### 2.5 Silent Inputs (Timeouts)

Most multi-byte inputs produce **no response at all** — the write succeeds but no read ever comes. This includes:
- All uint16 LE values 0x0000-0xFFFF (with rare exceptions like 0x0800, 0x1400)
- Many uint32 LE values

This means **specific byte sequences are interpreted as commands** that may or may not produce output. The device appears to be command-driven, not a dumb pipe.

### 2.6 Unsolicited Responses

The device sends unsolicited SHORT ACK packets even without input:
- ~Every 50-100ms
- Same format as normal ACKs
- Sequence counter keeps incrementing
- This might be a keepalive/heartbeat from the goggles

---

## 3. Next Steps (Priority Order)

1. **CRC reverse engineering** — collect many SHORT response pairs and try common CRC-16 variants
2. **IF4 command discovery** — try sending valid input sequences with different lengths to find patterns in flag classification
3. **IF5+ probing** — once IF4 gives a "command accepted" response, maybe it activates other vendor interfaces
4. **RNDIS deeper probe** — try HTTP, mDNS, DHCP, and other standard network protocols
5. **Compare with AOA mode** — if we can capture Virtual Flight app traffic (Frida on rooted phone), compare the protocol to see if they share a common base

---

*Spec generated from static analysis + IF4 bulk probe only. Protocol is largely unconfirmed.*
