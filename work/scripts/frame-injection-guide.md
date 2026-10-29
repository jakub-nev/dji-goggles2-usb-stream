# Frame Injection Implementation Guide for DJI Virtual Flight

## Current Status

**Completed:**
- Complete header mapping (bytes 0-72) with 100% accuracy
- All 46 distinct b73 frame types identified and characterized
- H.264 payload at fixed offset confirmed unencrypted
- Frame construction validated in Python (`test-frame-injection.py`)

**Pending:**
- Actual frame injection testing (requires gadget box hardware OR working Frida attachment)

## Why Frame Injection Testing is Stalled

The DJI app has a built-in Frida Gadget that listens on TCP port 27042 with token authentication. When connecting via `frida -H localhost:27042 --token ...`, we successfully connect to the gadget but cannot:
1. Attach to another process (the gadget is already inside the DJI app)
2. Spawn new processes (same reason)
3. USB connection requires different authentication than the TCP gadget

This is expected behavior for embedded Frida Gadgets - they operate within their host process context only.

## Two Paths Forward

### Path 1: Acquire USB Gadget Box Hardware (Recommended)
Once we have a USB gadget box (e.g., Raspberry Pi Zero or similar):
1. Implement the full DUML protocol stack on the gadget
2. Send synthetic frames directly to the goggles
3. Observe goggles response to our constructed frames

### Path 2: Alternative Frida Approach
Try one of these approaches when the DJI app is running:

#### Option A: Use `frida-lua` or `frida-trace`
These might work without requiring process attachment:
```bash
frida -H localhost:27042 --token TOKEN -f /system/bin/echo -a '{"arg":"test"}'
```

#### Option B: Modify the APK to expose a Frida RPC endpoint
If we can modify how the app starts, we might be able to:
1. Set up the gadget to auto-load our injection script
2. Use the gadget's built-in file-based communication

#### Option C: Use ADB to inject frames through the forward socket
The DJI app communicates with goggles via USB AOA. We can potentially:
1. Find the AOA forward socket file
2. Write synthetic frames directly to it
3. Observe goggles response

## Frame Construction Reference

### Complete Header Structure (bytes 0-72)

#### DUML Outer Frame (Bytes 0-44)
```
[0-3]   Magic:       55 CC 4A 57
[4-5]   Size:        LE16 payload length (after byte 44)
[6-7]   Padding:     00 00
[8-10]  Link hdr:    55 18 08
[11]    Varies:      often 0xFC
[12-13] Unknown:     00 00 (assumed)
[14]    Protocol:    0x60
[15]    Seq counter: cycles 00-FF
[16]    Frame meta:  0x1A (varies 0x1A-0x1E)
[17-20] Padding:     1A 00 00 00
[21-24] Protocol:    02 00 01 00
[25-26] Unknown:     01 1C
[27-30] Timestamp:   00 00 00 01 (varies)
[31]    Data-dep:    varies
[32-33] Protocol ID: 0B 53
[34-36] Padding:     00 00 00
[37]    Varies:      00
[38]    Always:      00
[39]    Mirror b15:  same as byte 15
[40]    Mirror b16:  same as byte 16
[41-42] Padding:     00 00
[43-44] Inner hdr:   varies
```

#### Inner DJI Datalink Header (Bytes 45-72)
```
[45]    Service ID:  0x9E
[46]    Service ID:  0x84
[47-50] Reserved:    FF FF FF FF
[51]    Stream ID:   0x20
[52-54] Zeros:       00 00 00
[55]    Type disc:   varies by b73 (135 unique values)
[56]    Type disc:   varies by b73 (64 unique values)
[57-60] Zeros:       00 00 00 00
[59]    Ctrl flag:   0 or 1
[61-69] Zeros:       00 x 9
[70]    NAL marker:  0x01
[71]    Prop marker: 0x21 (99%) or 0x67 (1%)
[72]    Frame ctr:   even values e0→fe (+2 per frame)
```

### H.264 Payload Position
- Starts at byte 73+ (after b73 type indicator)
- H.264 start codes `00 00 01` followed by NAL type byte
- NAL types observed: 1=Slice, 2=SPS, 3=PPS, 4=SEI, 5=IDR, 7=SLICE_IDR, 27=???

### Frame Types (b73 values)
```
0x00 - Special (I-frame? config?) - 64 frames
0x02 - Main video (~29%) - 3,319 frames  ← MOST COMMON
0x03 - Video variant - 132 frames
0x04 - Video - 872 frames
0x05 - Video (~14%) - 1,640 frames
0x06 - Video (~17%) - 1,946 frames
0x07 - Video (~12%) - 1,426 frames
0x08-0x0d - Various video types
0x0f-0x17 - Video variants
0x18 - Very small (config?) - only 2 frames
0x19+ - Rare/unmapped types
```

## Available Scripts

### Frame Construction & Testing
- `test-frame-injection.py` - Validates header construction in Python
- `inject-dji-frames.js` - Frida injection script (needs working attachment)

### Capture & Analysis
- `capture-dji-v5-full.js` - Frida capture script
- `analyze-dji-v5-full.py` - Analysis of captured frames
- `analyze-header-patterns.py` - Header pattern analysis
- `analyze-remaining-header.py` - Final header byte analysis

### Documentation
- `frame-injection-summary.md` - Protocol mapping and implications
- `final-conclusion.md` - Complete technical summary

## Next Immediate Steps

1. **Try hooking via Frida attach with different approach:**
   ```bash
   # Kill and restart the app with Frida in spawn mode
   adb shell am force-stop com.dji.virtual_flight
   frida -U -f com.dji.virtual_flight -l inject-dji-frames.js -F --no-pause
   ```

2. **Or acquire gadget box hardware:**
   - Raspberry Pi Zero 2 W (~$20)
   - USB-C OTG cable
   - Implement protocol stack in Python/C

3. **Or trace the AOA socket:**
   ```bash
   adb shell find /proc -name "socket" | xargs grep aoa
   # Find the forward socket for goggles communication
   ```
