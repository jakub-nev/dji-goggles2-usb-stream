# ESP32 AOA test (throwaway)

Seeed XIAO ESP32S3 pretends to be an Android phone for DJI Goggles 2. It answers the
goggles' Android Open Accessory handshake, then replays the DJI app's own `write()` calls from a
raw capture (`work/scripts/capture_wire.py`), byte for byte and with their original timing, and logs
everything the goggles send. Where the app reacted to the goggles (its `00/ff` + `00/4f` after the
first ACK from `1c`, its `0b/1a` after the goggles' `0b/51`), the replay waits for the same message,
repeating the app's earlier pings meanwhile. After ~17 s of video it loops from the first keyframe.

## Wiring the USB-TTL adapter (for the log)

| Adapter | XIAO |
|---|---|
| GND | GND |
| RX | D6 (GPIO43, TX) |

Leave the adapter's VCC and TX unconnected. The XIAO is powered by the goggles.

## Flashing

1. Make the clip from the newest `work/captures/wire-*.bin` (already done once):
   `python3 work/scripts/make_clip.py`
2. Put the XIAO in bootloader mode: hold BOOT, plug it into the PC, release BOOT.
3. From this folder (pass the XIAO's port so esptool doesn't try the USB-TTL adapter):
   ```
   pio run -t uploadclip --upload-port /dev/ttyACM1
   pio run -t upload --upload-port /dev/ttyACM1
   ```
After that, the XIAO's USB port belongs to the test firmware. To flash again, repeat step 2.
The upload can end with `OSError: [Errno 71] Protocol error` in `HardReset`: that is the firmware
taking over the USB port during the final reset, after the write finished. It is harmless.

## Running the test

1. Switch the goggles to Virtual Flight mode.
2. Plug the adapter into the PC and start the log:
   `pio device monitor -p /dev/ttyACM0 -b 921600 -f log2file`
   (the log file lands in this folder; CH343/CH9102 adapters are `/dev/ttyACM*`, CH340/CP2102/FT232 are `/dev/ttyUSB*`)
3. Plug the XIAO into the goggles with a USB-C cable. Watch the goggles and the log.

What the log lines mean:

- `[usb] configured by the goggles`: the goggles enumerated the XIAO.
- `[ctl] ...` and `[aoa] manufacturer = "..."`: the goggles started the accessory handshake.
- `[aoa] no accessory request ...`: no handshake within 8 s, retrying directly as an accessory.
- `[play] starting clip`: the goggles opened the accessory; the app's pings are going out.
- `[play] waiting for ACK 1c 00/00 ...` / `REQ 1c 0b/51 ...`: holding at a gate, pings repeating.
- `[play] goggles sent ...: sending the app's reply`: a gate opened, as in the real session.
- `[play] first keyframe going out`: video has started.
- `[play] goggles haven't read clip record N`: the goggles opened it but aren't reading.
- `[rx] ...`: a message from the goggles (first three of each kind, then counts in `[stat]`).
- `[stat] ... kB/s`: the app's video averaged about 300 kB/s.

If nothing appears in the log at all, the goggles may not be powering the XIAO. Put a powered USB hub
between the goggles and the XIAO.
