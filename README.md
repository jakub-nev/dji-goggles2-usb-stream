# Goggles 2 Stream: PC FPV simulators in DJI Goggles 2 over USB

Play Liftoff, Velocidrone, Uncrashed or any other FPV simulator in stock DJI Goggles 2. Goggles 2 Stream sends your simulator's window, or your whole Windows or Linux desktop, straight into the goggles. It uses a plain USB-A to USB-C cable and the goggles' DJI Virtual Flight mode: no phone, no capture box, no bridge board, and nothing installed on the goggles.

## Windows: Goggles 2 Stream

1. Download `Goggles2Stream-setup.exe` from [Releases](https://github.com/jakub-nev/dji-goggles2-usb-stream/releases/latest) and run it (no admin rights needed). The installer isn't code-signed yet, so Windows may show **Windows protected your PC**: click **More info**, then **Run anyway**. Then start **Goggles 2 Stream** from the Start menu.
2. Turn the goggles on and connect them with a USB-A (PC) to USB-C (goggles) **data** cable. On the goggles, open **More > DJI Virtual Flight**.
3. If the app says **USB driver needed**, click **Set up** and answer **Yes** in the Windows prompt. This happens once, on PCs without DJI Assistant.
4. Click **Change** and pick your simulator's window or a whole screen. The app remembers it and starts streaming by itself when the goggles and the window are there.

Closing the window stops streaming; minimize it to keep streaming while you fly. **Advanced** sets the frame rate (100 by default, the goggles' panel rate) and quality (25 Mbit/s; it stops at the highest value whose frames still fit the goggles, about 35 Mbit/s at 100 fps). It also sets the picture: **Fit** shows the whole source with black bars when its shape isn't 16:9 (an ultrawide monitor, a 4:3 window); **Fill** covers the goggles' screen and cuts off the edges, where some simulators put their readouts.

Requirements:

- Windows 10 2004 or newer, 64-bit.
- A graphics card with a hardware H.264 encoder:
  - NVIDIA GTX 900 series or newer, with driver 531.61 or newer (tested);
  - AMD or Intel, through Windows' own hardware encoder (should work, but untested: please report how it goes in an issue and attach `%APPDATA%\Goggles2Stream\log.txt`).
  - On laptops with two graphics chips, the app uses the more powerful one. **Advanced** shows which encoder it uses.
- DJI Goggles 2. Other goggles (Integra, Goggles 3) are untested.

The same program has command-line modes for developers, listed at the top of `crates/goggles-stream/src/main.rs`. Run them from cmd or Git Bash: PowerShell doesn't wait for window programs, so their output is lost there. `--encoder auto|nvenc|mf` forces an encoder (`mf` is Windows' own hardware encoder, the AMD and Intel path).

Building: `cargo build --release -p goggles-stream`, then `ISCC /DAppVersion=0.4.0 installer\goggles2stream.iss` (Inno Setup 6) for the installer.

## Linux: Goggles 2 Stream

1. Download `Goggles2Stream-<version>-x86_64.AppImage` from [Releases](https://github.com/jakub-nev/dji-goggles2-usb-stream/releases/latest) and make it executable: right-click it, **Properties**, **Executable as Program** (or `chmod +x`). Then double-click it. There is nothing to install.
2. Turn the goggles on and connect them with a USB-A (PC) to USB-C (goggles) **data** cable. On the goggles, open **More > DJI Virtual Flight**.
3. If the app says **USB access needed**, click **Set up** and enter your password. This happens once: it adds a udev rule that lets the logged-in user open the goggles.
4. Click **Change** and pick your simulator's window or a whole screen in GNOME's dialog. The app remembers it: the next time it starts streaming by itself, without the dialog, if the window is open.

The app asks GNOME what to show only when it starts and when you click **Change** or **Start**, never by itself. If you close the simulator, open it again and click **Start**. **Advanced** has the same settings as on Windows.

Requirements:

- GNOME on Wayland (tested on Ubuntu 26.04). KDE is untested.
- A distribution with glibc 2.39 or newer, such as Ubuntu 24.04, Debian 13 or Fedora 40, and PipeWire.
- An NVIDIA graphics card with NVIDIA's own driver (tested on an RTX 3080 with driver 580). AMD and Intel aren't supported on Linux yet.
- DJI Goggles 2.

GNOME shares a single window at up to 60 frames per second. For more, up to 100, pick the whole screen the simulator runs on.

If something doesn't work, open an issue and attach `~/.config/goggles2stream/log.txt`.

Building: install `libpipewire-0.3-dev`, `libclang-dev` and `pkg-config`, then run `cargo build --release -p goggles-stream`. `packaging/linux/build-appimage.sh` makes the AppImage; it needs [appimagetool](https://github.com/AppImage/appimagetool). `goggles-stream --pick` streams without the app window.

## Linux (Python reference, for developers)

The first version of the sender. It has more delay than the app, and stays here as a readable reference for the protocol.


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

### Requirements (Python reference)

- Linux with GNOME on Wayland. Capture goes through the ScreenCast portal and PipeWire.
- An NVIDIA GPU with GStreamer's `nvh264enc`.
- Python 3 with PyGObject (GStreamer bindings) and `pyusb` (libusb-1.0).
- Access to the goggles' USB device, for example the udev rule `SUBSYSTEM=="usb", ATTR{idVendor}=="2ca3", MODE="0666"`.

## FAQ

**Can I use DJI Goggles 2 with an FPV simulator on my PC?**
Yes, that is what this is for. Any simulator or game window works, because the app sends a window or a whole screen. Your radio connects to the PC as with any simulator (USB joystick mode); the goggles only show the picture.

**Do DJI Goggles 2 have an HDMI or AV input?**
No. This uses the goggles' USB-C port in **DJI Virtual Flight** mode, which normally shows DJI's phone simulator. The app speaks that protocol from the PC instead.

**Do I need a phone, the DJI Fly app or a capture box?**
No. Only the goggles, a USB-A to USB-C data cable and the PC.

**What is the delay?**
The app adds about 10 ms on the PC on Windows and about 5 ms on Linux; its window shows the current value as "PC delay". The goggles' own display delay comes on top and hasn't been measured.

**Does it work with DJI Goggles 3, Goggles Integra or other goggles?**
Only DJI Goggles 2 is tested. Others are untested: please report how it goes in an issue.

**Can it harm the goggles?**
Nothing is installed or changed on the goggles. At worst, a bad stream leaves their screen black until you turn them off and on.

**Mac?**
Not supported.

## How it works

- `crates/goggles/` is the protocol in Rust: DUML, the video packets, the goggles session and flow control. `crates/goggles-stream/` is the app. On Windows: Windows Graphics Capture, GPU scaling and NVENC, WinUSB. On Linux: the ScreenCast portal, PipeWire DMA-BUFs with explicit sync, OpenGL scaling and NVENC.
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
