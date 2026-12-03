# PC → DJI Goggles 2 over USB

Stream your Linux desktop, or one app window such as an FPV simulator, straight into stock DJI Goggles 2. It uses a plain USB-A to USB-C cable and the goggles' DJI Virtual Flight mode, with no phone and no bridge board.

Started on 27 October 2026 as an independent reverse-engineering project.

## Use

1. Turn the goggles on and connect them with a USB-A (PC) to USB-C (goggles) **data** cable. On the goggles, open **More > DJI Virtual Flight**.
2. Run:

   ```
   cd src && python3 -m pc_sender --bridge usb --source window
   ```

   GNOME asks once which window to share. Pick your simulator, for example.

A 1920×1080 window works best: it is the goggles' own resolution and runs smoothly at 100 fps, the rate of the goggles' panel. Restart the sender after you change the window size or the screen resolution.

Other options:

- `--source screen` sends the whole monitor. Fullscreen apps can freeze this stream on GNOME, because of direct scanout.
- `--fps 60` is for screens bigger than 1080p.
- `--source test` sends a test pattern.

## Requirements

- Linux with GNOME on Wayland. Capture goes through the ScreenCast portal and PipeWire.
- An NVIDIA GPU with GStreamer's `nvh264enc`.
- Python 3 with PyGObject (GStreamer bindings) and `pyusb` (libusb-1.0).
- Access to the goggles' USB device, for example the udev rule `SUBSYSTEM=="usb", ATTR{idVendor}=="2ca3", MODE="0666"`.

## How it works

- `src/pc_sender/` captures the screen or a window, encodes it to H.264 (Baseline, NVENC), and sends it to the goggles.
- `src/pc_sender/usb_link.py` speaks to interface 4 of the goggles (`2ca3:0020`): the DUML handshake, heartbeats, and the video packets.
- `work/PROTOCOL.md` holds the protocol notes. `work/NOTES.md` is the full research log, with every experiment and its evidence.
- `esp32-aoa-test/`, `esp32-dji-gadget/` and `src/bridge_xiao/` are the earlier route: an ESP32-S3 that acts as the phone (Android Open Accessory).

## Credits

This project also worked on the 978-byte v1 video pieces for this port and on the frame-size limit. The [goggles-bridge](https://github.com/Ammaar-Alam/goggles-bridge) documentation describes the same and was used as a reference.

Not affiliated with DJI. The repository contains no DJI app, firmware or binaries.

## License

Copyright (C) 2026 jakub-nev

This program is free software: you can redistribute it and/or modify it under the terms of the GNU General Public License as published by the Free Software Foundation, either version 3 of the License, or (at your option) any later version. It is distributed WITHOUT ANY WARRANTY: a bad stream can leave the goggles black until a power cycle. See [LICENSE](LICENSE).
