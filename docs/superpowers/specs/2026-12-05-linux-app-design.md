# Goggles 2 Stream: Linux (design)

Date: 2026-12-05. Status: approved by the owner on 2026-12-05 (short design in the conversation, "ok"). This is part 3, "Linux", of the app design (`2026-12-03-goggles2-stream-app-design.md`). That design's goals, anti-goals and stream rules all apply here. This document adds only what is specific to Linux.

## Intent

Bring the Windows app (0.3.0: window, auto start/stop, Fit/Fill, Advanced) to Linux. A Linux pilot installs one file, plugs the goggles in, picks the simulator once, and flies. Nothing like this exists on Linux, and the Python reference (`src/pc_sender`) needs a terminal. It also freezes on fullscreen monitor casts and reads DMA-BUF frames back black on NVIDIA.

## Goals

- **The same app, same behaviour:** the same window, wording, settings, Advanced options (fps, quality, Fit/Fill), automatic start/stop/reconnect and log as on Windows. One Rust program for both systems.
- **Frames stay on the GPU:** capture through the ScreenCast portal and PipeWire with DMA-BUF and **explicit sync** (`SPA_META_SyncTimeline`). GNOME supports this since mutter !3876, and OBS consumes it the same way. That fixes the black DMA-BUF frames and the monitor-cast freezes during direct scanout.
- **NVIDIA (NVENC) first,** as on Windows: the owner's PC is an RTX 3080 with driver 580.
- **One-click USB access:** a **Set up** button that asks for the password once (polkit), the Linux counterpart of the Windows driver setup.
- **A single download:** an AppImage on GitHub Releases.

## Non-goals (this part)

- AMD and Intel on Linux (VA-API). It comes later, as Media Foundation did on Windows.
- X11 sessions and desktops without the ScreenCast portal. KDE Plasma should work through its own portal, but it is **untested**, like AMD/Intel on Windows.
- Flatpak, .deb and distro packages.
- An in-app window list: on Wayland only the portal can offer windows (below).

## Anti-goals (a failure even if it works)

- Smoothness or PC delay worse than the Python reference on the same PC (the app design's success criterion, which is measured here on Linux).
- A terminal step for a normal user, including the USB permission.
- **The portal's dialog popping up on its own,** again and again, while the pilot is flying or away.
- Breaking or slowing the Windows build.

## Constraints

- **The owner's PC:** Ubuntu 26.04, GNOME 50.1 on Wayland (mutter 50.1), PipeWire 1.6.2, NVIDIA RTX 3080 with driver 580.178.04 (`libnvidia-encode.so.1`, `libcuda.so.1`, `libEGL_nvidia`), a 3440×1440 monitor. The system SSD is 86% full, so keep build output modest and disk writes off the frame path (app design).
- **Building:** Rust via rustup in the user's home. `libpipewire-0.3-dev`, `libclang-dev` and `pkg-config` come from one `sudo apt install`, which the owner runs.
- **Goggles on Linux:** interface 4 has no kernel driver (seen 2026-12-03). The existing `usb.rs` (nusb, usbfs) and `--handshake` already work here. Without a udev rule, only root can open the device.
- **Licence:** GPL-3.0-or-later. Every new crate must be GPL-compatible. The AppImage must not bundle NVIDIA libraries: the driver's own libraries are loaded at runtime, as `nvEncodeAPI64.dll` is on Windows.

## Approaches considered

- **A. Native Rust: portal + PipeWire + DMA-BUF with explicit sync, imported into the GPU, then NVENC (chosen by the owner in the app design, confirmed 2026-12-05).** Zero-copy, and it fixes both known Linux capture problems. It is the most work, and its risky part (DMA-BUF import plus explicit sync on NVIDIA) gets proven first in a spike.
- **B. gstreamer-rs around the Python pipeline** (`pipewiresrc → videoscale → videoconvert → nvh264enc`). Fastest to build, but it inherits exactly the problems we are trying to leave: no explicit sync, black DMA-BUF frames on NVIDIA, and monitor casts that freeze on fullscreen apps. Dropped.
- **C. Shared-memory frames only** (as the Python reference does). It works today for window casts. But monitor casts freeze during direct scanout, and each frame is copied by the CPU. Kept as the **fallback** inside A, for when the compositor doesn't offer DMA-BUF.

## Design

### Shape

Same crate (`goggles-stream`), with per-OS modules behind `cfg`. These are shared with no OS code, moving out of their Windows-only `cfg` where needed: the protocol crate, `usb.rs`, `engine.rs`, the frame loop logic in `stream.rs` (pacing, IDR schedule, flow control, stats, hints), `settings.rs`, `view.rs` and `gui.rs`. The loop talks to a per-OS "frame path" that provides `latest()`, `wait_frame()` and `encode(force_idr)`. On Windows that is today's capture → converter → encoder; on Linux it is the path below. **Builder's call:** where exactly to cut stream.rs, keeping Windows behaviour unchanged except the repeat timing below (its tests must still pass on Windows).

### Capture (Linux)

- **Portal:** `org.freedesktop.portal.ScreenCast` through `ashpd`: a window or monitor source, the cursor embedded, `persist_mode = 2` (until revoked). The `restore_token` it returns is saved in the settings; a new one is saved after each start, because tokens are single-use.
- **PipeWire** (`pipewire` crate) on the portal's remote fd. It offers BGRx/BGRA DMA-BUF with the modifiers the GPU can import (queried through `eglQueryDmaBufModifiersEXT`), plus `SPA_META_SyncTimeline`. It also offers shared memory (`MemFd`/`MemPtr`) as the fallback (approach C).
- **Explicit sync:** for each buffer, wait for its acquire point and import the frame. After our GPU work on it has finished, signal its release point. **Builder's call:** a CPU wait and a CPU signal through the DRM syncobj ioctls (`drm` crate, on the render node), because they are the simplest; a GPU-side wait (EGL native fence) only if measurements show the CPU wait costs delay.
- **Newest frame only:** like Windows, keep only the latest buffer and give older ones back at once, so nothing queues behind the sender.
- **Size changes:** a window cast renegotiates its size when the window is resized. The path follows the new size and does not restart.

### GPU path (Linux)

- A headless EGL context (`EGL_KHR_surfaceless_context`) on the stream thread. The DMA-BUF is imported with `EGL_EXT_image_dma_buf_import(_modifiers)` into a GL texture.
- Scale, letterbox (Fit) or crop (Fill) into a 1920×1080 RGBA texture: a framebuffer blit, using the existing `fit_rect`/`fill_rect`, which move out of the Windows-only `convert.rs`.
- **Encoder:** NVENC with `NV_ENC_DEVICE_TYPE_OPENGL` on that texture, which is Linux-only in NVENC. NVENC does the RGB→YUV conversion itself. Same settings as Windows (`nvenc::EncoderSettings` and the stream rules). If NVENC refuses GL input, use CUDA: `cuGraphicsGLRegisterImage`, then a CUDA array, then NVENC with the CUDA device type. The spike decides which one.
- **NVENC bindings:** `nvenc/sys.rs` was generated for Windows. Its only Windows-sized field is `GUID.Data1` (`c_ulong`, 64-bit on Linux): change it to `u32`. Load `libnvidia-encode.so.1` instead of `nvEncodeAPI64.dll`.
- **Shared-memory fallback:** upload the frame (`glTexSubImage2D`), then the same blit and encode.

### Picking what to show (Linux)

- **Change** opens GNOME's own dialog (the portal). The app cannot list windows on Wayland.
- At app start, with a saved token, the portal restores the pick without a dialog when it can.
- When the source goes away (the window closed), the stream ends and the line says so, for example "The window was closed: click Start when it's back, or Change". **The app never opens the portal by itself except once at app start.** Whether a token restores a *restarted* simulator's window is unknown; the spike checks it. If it does, the app may retry quietly. If a failed restore shows the dialog, it must not retry.
- The label comes from the portal's source type ("a window" or "Whole screen"). The portal gives no window title. **Builder's call:** use a better label (for example from the PipeWire node) if one exists.

### USB access (Linux)

- The app detects permission denied when it opens `2ca3:0020` (nusb's error). The top line then reads "USB access needed for the goggles" with **Set up**, the existing `Button::SetUpDriver`.
- **Set up** runs `pkexec`, which writes `/etc/udev/rules.d/70-goggles2-stream.rules`: `SUBSYSTEM=="usb", ATTR{idVendor}=="2ca3", ATTR{idProduct}=="0020", TAG+="uaccess"`. Then it runs `udevadm control --reload` and `udevadm trigger`. `uaccess` gives the logged-in user access, not everyone (unlike `MODE="0666"`).

### App, settings, log

- `eframe` on Linux, with its `wayland` and `x11` features. Same window as on Windows.
- Settings and the log live in `$XDG_CONFIG_HOME/goggles2stream/` (default `~/.config/goggles2stream/`). New keys for the token: unknown keys are already kept on Windows.
- One copy at a time: an `flock` on a file in `$XDG_RUNTIME_DIR`. A second copy exits with a message, because Wayland doesn't let one program raise another's window.
- Developer command-line modes as on Windows. `--window`/`--monitor` become `--pick` (portal dialog), plus `--seconds`, `--trace`, `--fps`, `--kbps` and `--picture`.

### Packaging

An AppImage on Releases, built on an older Ubuntu (22.04) so its glibc runs on most distros. It contains the binary, a `.desktop` file and the icon. PipeWire, EGL and the NVIDIA libraries come from the user's system. **Builder's call:** the tool (`appimagetool` or `cargo-appimage`) and a GitHub Actions job for it.

## Order of work

1. **Spike (throwaway, proves the risky part):** portal pick → PipeWire DMA-BUF with SyncTimeline → EGL import → blit → NVENC → the goggles via the existing session, as a command-line mode. Then check, with the goggles:
   - a picture that is not black;
   - a monitor cast with a fullscreen app (direct scanout) that doesn't freeze;
   - 100 fps from a 1080p source;
   - token restore after an app restart, and after a simulator restart.
   Bring the results back to the owner before the real build.
2. **The real path:** the shared frame loop, the Linux frame path with the shared-memory fallback, and the command-line mode, with tests.
3. **The app:** window, picker, USB setup, settings, log, one copy.
4. **AppImage** and the README's Linux section, replacing the Python one as the recommended way.

## Spike results and decisions (2026-12-06)

The spike (`work/NOTES.md` "2026-12-06 Linux spike", branch `linux-spike`) settled the builder's open calls and found three things the design didn't know:

- **Decided by the spike:** NVENC takes the GL texture directly (`NV_ENC_DEVICE_TYPE_OPENGL`, no CUDA). The CPU syncobj wait costs nothing measurable (wait + import + blit ~1 ms): no GPU-side wait. PC delay p50 4.8 ms, against ~32 ms for the Python reference on the same window.
- **Window casts come in a monitor-sized buffer.** `SPA_META_VideoCrop` gives the window's area inside it. The path requests that meta and scales only the crop (Fit or Fill applies to the crop). A buffer whose crop is 0×0 keeps the last valid crop; a buffer with no picture (chunk size 0, or flagged corrupted) is handed back unused, as OBS does.
- **GNOME caps window casts at 60 fps;** monitor casts reach 100.
- **Restore tokens behave as hoped, with one limit:** the same window, or its program reopened, restores without a dialog; with the program not running, GNOME shows the dialog. So the app opens the portal only at app start, on Start and on Change, never by itself; a settings change keeps the open portal session.
- **Repeat timing (owner's decision, 2026-12-06: both systems).** The loop repeated the last frame after two periods (20 ms at 100 fps). That collided with GNOME's 10/20 ms delivery and held one new frame in five back by 10 ms: visible stutter. The repeat now comes after 45 ms, or two periods if longer, on Linux and Windows. The owner re-checks Windows on its boot before release.

## Testing

- Unit tests as on Windows, with no goggles: settings path and token keys, view lines for the Linux states (USB access needed, window closed), the udev rule text, `fit_rect`/`fill_rect`, the `GUID` layout (size 16).
- On the owner's PC with the goggles: a 10-minute soak in a window and in a monitor cast with a fullscreen app. Measure PC delay p50/p99, repeats and drops, and compare with the Python reference (`--timing-log`) on the same window, as the app design asks.
- Windows: the existing test suite must still pass on the Windows boot before merging.

## Left to the builder

Crate versions, the module cut in `stream.rs`, the CPU or GPU sync wait, the GL or CUDA input to NVENC (the spike decides), the window label, and the AppImage tooling.
