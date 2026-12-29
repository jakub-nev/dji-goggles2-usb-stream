# Linux, part 2: the real build (frame path, app, USB setup, AppImage), implementation plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Goggles 2 Stream runs on Linux as it does on Windows. It's one AppImage: the pilot picks the simulator once in GNOME's dialog, and frames go portal → PipeWire DMA-BUF with explicit sync → EGL → NVENC → goggles.

**Architecture:** `stream.rs` becomes the shared frame loop over a `FramePath` trait. On Windows, `WinPath` wraps today's capture → converter → encoder. On Linux, `LinuxPath` is the spike's path made solid:
- the GL work moves to `gl.rs`;
- NVENC's GL input goes into `nvenc/mod.rs`;
- PipeWire moves to `pw_capture.rs`, and the portal to `portal.rs`.

`settings.rs`, `view.rs`, `engine.rs` and `gui.rs` become shared, with small `cfg` parts. On Linux, `udev.rs` stands in for `driver.rs`. Work continues on branch `linux-app`. The spike's code is on branch `linux-spike` (`git show linux-spike:crates/goggles-stream/src/spike_linux.rs`): port from it, don't merge it.

**Tech Stack:** Rust 2024, eframe 0.38 (`glow`, plus `wayland` and `x11` on Linux), `ashpd` 0.14 (`async-io`, `screencast`), `pipewire` 0.10 (`v1_0_0`), `khronos-egl` 6 (`dynamic`), `glow` (the version eframe already pulls in, per `Cargo.lock`), `drm` 0.15, `pollster` 0.4, `libc` 0.2, `appimagetool`.

**Spec:** `docs/superpowers/specs/2026-12-05-linux-app-design.md`, especially "Spike results and decisions (2026-12-06)". The whole-app spec is `docs/superpowers/specs/2026-12-03-goggles2-stream-app-design.md`. The evidence is in `work/NOTES.md`, "2026-12-06 Linux spike".

## Global Constraints

- **Stream rules (as on Windows):**
  - H.264 Baseline at 1920×1080, one reference frame, one slice, no B-frames.
  - SPS/PPS before every IDR. CBR with a one-frame VBV.
  - No access unit over `goggles::duml::MAX_FRAME` (56,000 bytes) is ever sent.
- **One goggles session per process**, kept across runs. A second session right after one ends is refused (status d6) until a replug. Tests never open the real goggles; they use `Box::new(|| Ok(None))`.
- **Newest frame only:** nothing queues behind the sender. Disk writes stay off the frame path.
- **The portal opens only at app start, on Start, and on Change. Never by itself** (spec anti-goal). Anything that would call it in a loop is a bug.
- **Repeat after `max(45 ms, 2 periods)`** on both systems (the owner's decision, 2026-12-06).
- **Windows keeps building and behaving as before,** except the repeat. Run `cargo check -p goggles-stream --tests --target x86_64-pc-windows-msvc` after every task. The owner runs the Windows tests on the Windows boot before merging (Task 8).
- **Licence:** GPL-3.0-or-later. No NVIDIA library in the repo or the AppImage: load `libnvidia-encode.so.1` at runtime.
- **NVIDIA only on Linux.** Without NVENC, give a plain-words error, never a crash.
- **Settings and log** go in `$XDG_CONFIG_HOME/goggles2stream/` (default `~/.config/goggles2stream/`). **The USB rule** is `/etc/udev/rules.d/70-goggles2-stream.rules` with `SUBSYSTEM=="usb", ATTR{idVendor}=="2ca3", ATTR{idProduct}=="0020", TAG+="uaccess"`.

## Review Focus

1. **The picked source goes away mid-stream** (window closed, or sharing stopped from GNOME's top bar). The stream ends, the window says "The window was closed: click Start when it's back, or Change", nothing hangs, and no dialog appears. Test: `a_closed_source_does_not_reopen_the_portal` (Task 7).
2. **Buffers with no picture, or a 0×0 crop.** They are never imported; the last valid crop stays. Tests: `empty_and_corrupted_buffers_are_skipped`, `crop_follows_the_window_and_ignores_empty_ones` (Task 6).
3. **The window moves to another monitor, or is resized.** The buffer size and the crop change, and the picture follows without a restart. Test: `crop_follows_the_window_and_ignores_empty_ones` (Task 6); owner run (Task 6).
4. **A settings change while streaming** (fps, quality, Fit/Fill). It keeps the portal session (no dialog) and the goggles session. Test: `settings_changes_keep_the_portal_session` (Task 7).
5. **No NVIDIA driver** (`libnvidia-encode.so.1` missing). The error names the NVIDIA driver, with no panic. Test: `a_missing_nvidia_library_gives_plain_words` (Task 5).

---

### Task 1: The shared frame loop

**Files:**
- Create: `crates/goggles-stream/src/fit.rs`. Move `OUT_W`, `OUT_H`, `fit_rect` and `fill_rect` out of `convert.rs`, with their tests. `convert.rs` and `nvenc/mod.rs` import them from `crate::fit`.
- Create: `crates/goggles-stream/src/clock.rs`
- Create: `crates/goggles-stream/src/win_path.rs` (`#[cfg(windows)]`)
- Modify: `crates/goggles-stream/src/stream.rs`, `src/main.rs` (`mod stream; mod fit; mod clock;` for every OS)

**Interfaces:**
- Produces:
  - `fit::{OUT_W, OUT_H, fit_rect, fill_rect}`, unchanged.
  - `clock::now_100ns() -> i64`, monotonic. On Windows it is `capture::qpc_100ns`; on Linux, an `Instant` measured from a process-wide `OnceLock` base.
  - In `stream.rs`:

```rust
pub struct FrameTimes { pub arrived_100ns: i64, pub shown_100ns: Option<i64> }
pub trait FramePath {
    /// Takes the newest new frame and scales it into the encoder's input. None: nothing new.
    fn latest(&mut self) -> Result<Option<FrameTimes>, String>;
    /// Waits up to `timeout` for a new frame.
    fn wait_frame(&mut self, timeout: Duration);
    /// Encodes the input `latest` last filled (again, for a repeat).
    fn encode(&mut self, force_idr: bool) -> Result<Vec<u8>, String>;
    fn encoder_name(&self) -> String;
    /// Some(why) once the source is gone for good (Linux: window closed, sharing stopped).
    fn gone(&self) -> Option<String> { None }
}
pub fn repeat_after(period: Duration) -> Duration; // max(45 ms, 2 * period)
pub fn run_path(path: &mut dyn FramePath, what: String, o: &Options, ctrl: &Control, session: &mut Session) -> Result<(), String>;
```

  - `Status` gains `pub closed: bool`. `run_path` sets it, and returns `Ok(())`, when `path.gone()` is Some.
  - `Options` keeps its fields, but `window`, `monitor` and `encoder` become `#[cfg(windows)]`.
  - `win_path::WinPath::new(source: Source, fill: bool, s: EncoderSettings, pick: Pick) -> Result<WinPath, String>`, which implements `FramePath`. Windows' `stream::run_source` builds a `WinPath` and calls `run_path`; its signature stays the same.

- [ ] **Step 1: Failing test** in `stream.rs`:

```rust
#[test]
fn repeats_wait_past_a_late_frame() {
    // GNOME delivers 10/20 ms apart; a repeat at 20 ms pushed new frames back (NOTES 2026-12-06)
    let ms = Duration::from_millis;
    assert_eq!(repeat_after(ms(10)), ms(45));
    assert_eq!(repeat_after(Duration::from_secs_f64(1.0 / 30.0)), Duration::from_secs_f64(2.0 / 30.0));
}
```

- [ ] **Step 2: Run it.** Run `cargo test -p goggles-stream repeats_wait`. Expected: FAIL. `stream` doesn't compile on Linux yet, or `repeat_after` is missing.
- [ ] **Step 3: Implement.**
  - Cut the loop as in Interfaces. `run_path` is today's loop with these swaps:
    - `capture.latest()` + `converter.convert` → `path.latest()`;
    - `capture.wait_frame` → `path.wait_frame`;
    - `nv12: Option<_>` → `have_frame: bool`;
    - `encoder.encode(frame, idr)` → `path.encode(idr)`;
    - `2 * period` → `repeat_after(period)`;
    - `qpc_100ns` → `clock::now_100ns`.
  - `Stats::line` prints the ` | vs monitor p50 …` part only when it has values. Windows always has them, so its line is unchanged.
  - Check `path.gone()` once per loop turn.
  - Windows-only imports and functions in `stream.rs` (`run`, `run_source`) get `#[cfg(windows)]`.
- [ ] **Step 4: Verify.** Run `cargo test -p goggles-stream` (Linux): the stream tests (`slots_stay_on_the_frame_grid`, `idrs_…`, `keyframes_…`, `no_picture_…`, `percentiles`, `repeats_…`) and the `fit` tests pass. Then run `cargo check -p goggles-stream --tests --target x86_64-pc-windows-msvc`: clean.
- [ ] **Step 5: Commit** `Shared frame loop: FramePath, fit and clock for both systems; repeat after max(45 ms, 2 periods)`.

### Task 2: USB access on Linux

**Files:**
- Create: `crates/goggles-stream/src/udev.rs`. In `main.rs`, `#[cfg(target_os = "linux")] #[path = "udev.rs"] mod driver;`, so `crate::driver::{DriverState, detect, setup_elevated}` resolves on both systems.

**Interfaces:**
- Produces:
  - `pub enum DriverState { NotPlugged, NoAccess, Ready }` (Debug, Clone, PartialEq);
  - `pub const RULE: &str`, `pub const RULE_PATH: &str`;
  - `pub fn classify(plugged: bool, can_open: bool) -> DriverState`;
  - `pub fn detect() -> DriverState`. It looks up `2ca3:0020` with `nusb::list_devices`, then opens `/dev/bus/usb/{busnum:03}/{address:03}` for read and write, and closes it again. It claims nothing.
  - `pub fn setup_script() -> String`;
  - `pub fn setup_elevated() -> Result<(), String>`, which runs `pkexec sh -c <setup_script()>`;
  - `fn elevation_error(code: i32) -> String`.

- [ ] **Step 1: Failing tests** in `udev.rs`:

```rust
#[test]
fn the_rule_gives_the_logged_in_user_the_goggles_only() {
    assert_eq!(RULE, "SUBSYSTEM==\"usb\", ATTR{idVendor}==\"2ca3\", ATTR{idProduct}==\"0020\", TAG+=\"uaccess\"\n");
    assert_eq!(RULE_PATH, "/etc/udev/rules.d/70-goggles2-stream.rules"); // before 73-seat-late, which applies uaccess
    let s = setup_script();
    assert!(s.contains(RULE_PATH) && s.contains("udevadm control --reload") && s.contains("udevadm trigger"), "{s}");
    assert!(!s.contains("0666"), "uaccess, not everyone");
}
#[test]
fn access_is_classified() {
    assert_eq!(classify(false, false), DriverState::NotPlugged);
    assert_eq!(classify(true, false), DriverState::NoAccess);
    assert_eq!(classify(true, true), DriverState::Ready);
}
#[test]
fn a_cancelled_password_prompt_is_said_plainly() {
    assert!(elevation_error(126).contains("cancelled"));
}
```

- [ ] **Step 2: Run.** `cargo test -p goggles-stream udev`. Expected: FAIL (the module is missing).
- [ ] **Step 3: Implement.**
  - The script writes `RULE` with `printf '%s'`, quoted safely. It then runs `udevadm control --reload`, then `udevadm trigger --subsystem-match=usb --attr-match=idVendor=2ca3`, then `udevadm settle`.
  - `elevation_error(code: i32) -> String`:
    - 126: "Set up was cancelled";
    - 127: "Set up failed: the password wasn't accepted, or pkexec is missing";
    - other codes: "Set up failed (code N)".
- [ ] **Step 4: Verify.** The tests pass. Run `cargo run -p goggles-stream -- --handshake --seconds 1` with no goggles plugged: no change in behaviour.
- [ ] **Step 5: Commit** `Linux: USB access check and the pkexec udev setup`.

### Task 3: Choice, settings and the window's lines on both systems

**Files:**
- Create: `crates/goggles-stream/src/choice.rs`. `Choice` moves here from `sources.rs`, which re-exports it.
- Modify: `settings.rs` and `view.rs` (shared now), `sources.rs` (`resolve` returns None for `Picked`), `main.rs` (mods).

**Interfaces:**
- Consumes: `DriverState` from Task 2 on Linux; `Status.closed` from Task 1.
- Produces:
  - `Choice::Picked { window: bool, token: String }`, the portal's pick, restored by token.
  - `settings::path()`: Linux uses `config_dir(xdg: Option<PathBuf>, home: Option<PathBuf>) -> PathBuf` plus `settings.txt`.
  - Settings keys `source=portal`, `portal=window|monitor` and `token=…` (added to `KNOWN`).
  - `view::name`: `Picked { window: true }` is "a window"; `false` is "Whole screen".

- [ ] **Step 1: Failing tests:**

```rust
// settings.rs
#[test]
fn a_portal_pick_round_trips_and_needs_its_token() {
    let p = temp("portal");
    let s = Settings { choice: Some(Choice::Picked { window: true, token: "abc-123".into() }), ..Settings::default() };
    s.save(&p).unwrap();
    assert_eq!(Settings::load(&p), s);
    std::fs::write(&p, "source=portal\nportal=window\n").unwrap();
    assert_eq!(Settings::load(&p).choice, None, "without a token there is nothing to restore");
}
#[cfg(target_os = "linux")]
#[test]
fn linux_settings_live_in_xdg_config_home() {
    assert_eq!(config_dir(Some("/x/cfg".into()), Some("/home/p".into())), PathBuf::from("/x/cfg/goggles2stream"));
    assert_eq!(config_dir(None, Some("/home/p".into())), PathBuf::from("/home/p/.config/goggles2stream"));
}
// view.rs
#[cfg(target_os = "linux")]
#[test]
fn lines_when_usb_access_is_needed() {
    let l = lines(&Status::default(), &DriverState::NoAccess, None, true);
    assert_eq!(l[0], line(Dot::Red, "USB access needed for the goggles", Some(Button::SetUpDriver)));
}
#[test]
fn lines_when_the_window_closed() {
    let w = Choice::Picked { window: true, token: "t".into() };
    let l = lines(&Status { closed: true, ..Status::default() }, &READY, Some(&w), true);
    assert_eq!(l[1], line(Dot::None, "The window was closed: click Start when it's back, or Change", Some(Button::ChangeSource)));
    assert_eq!(l[2], line(Dot::Grey, "Stopped", None));
    assert_eq!(l[3], line(Dot::None, "", Some(Button::Start)));
    let m = Choice::Picked { window: false, token: "t".into() };
    let l = lines(&Status { closed: true, ..Status::default() }, &READY, Some(&m), true);
    assert_eq!(l[1].text, "Screen sharing ended: click Start, or Change");
}
#[test]
fn a_portal_pick_is_shown_while_it_connects() {
    // Linux can't tell "not running" before the portal answers: no "isn't running" line
    let w = Choice::Picked { window: true, token: "t".into() };
    assert_eq!(lines(&Status::default(), &READY, Some(&w), true)[1].text, "Showing: a window");
}
```

  `READY` is a test constant: `DriverState::WinUsb` on Windows, `DriverState::Ready` on Linux.
- [ ] **Step 2: Run.** `cargo test -p goggles-stream`. Expected: FAIL to compile (`Picked`, `config_dir`, the Linux `view` are missing).
- [ ] **Step 3: Implement.**
  - The view arms for Windows-only `DriverState` variants get `#[cfg(windows)]`. Linux has `NoAccess`.
  - Line 2 and the button follow the tests: when `running && status.closed`, show Start.
  - The existing Windows view and settings tests stay as they are, and run on both systems where their variants exist.
- [ ] **Step 4: Verify.** `cargo test -p goggles-stream` passes on Linux. The Windows check is clean.
- [ ] **Step 5: Commit** `Settings and window lines on Linux: portal pick with token, USB access, window closed`.

### Task 4: GL on Linux: headless context, import, upload, blit with crop and Fit/Fill

**Files:**
- Create: `crates/goggles-stream/src/gl.rs` (`#[cfg(target_os = "linux")]`). Port `Gpu` from the spike.
- Modify: `Cargo.toml` (Linux deps `khronos-egl` with `dynamic`, and `glow`)

**Interfaces:**
- Consumes: `fit::{OUT_W, OUT_H, fit_rect, fill_rect}`.
- Produces:

```rust
#[derive(Clone, Copy, Debug, PartialEq)] pub struct Rect { pub x: u32, pub y: u32, pub w: u32, pub h: u32 }
#[derive(Clone, Copy, Debug, PartialEq)] pub struct FrameFormat { pub w: u32, pub h: u32, pub fourcc: u32, pub modifier: u64 }
pub const XRGB8888: u32; pub const ARGB8888: u32; pub const DRM_FORMAT_MOD_INVALID: u64;
pub struct Gl { .. } // EGL device "NVIDIA" (eglQueryDevicesEXT), surfaceless context, current on this thread
impl Gl {
    pub fn new() -> Result<Gl, String>;
    pub fn modifiers(&self, fourcc: u32) -> Vec<u64>; // importable as GL_TEXTURE_2D (not external-only), plus DRM_FORMAT_MOD_INVALID
    pub fn import(&mut self, f: &FrameFormat, fd: RawFd, offset: u32, stride: u32) -> Result<(), String>;
    pub fn upload(&mut self, f: &FrameFormat, bytes: &[u8], stride: u32); // shared-memory frames
    pub fn blit(&mut self, crop: Rect, fill: bool); // crop of the source -> 1920x1080 RGBA, black outside; glFinish
    pub fn output_texture(&self) -> u32;            // the texture NVENC registers
    pub fn read_output(&self, x: u32, y: u32) -> [u8; 4]; // one pixel, for tests and the log
}
```

- [ ] **Step 1: Failing tests** in `gl.rs`. These need the NVIDIA EGL driver, as the Windows tests need a GPU. Each test uploads a BGRA picture through `upload`, then calls `blit`:

```rust
#[test] fn fit_letterboxes_a_square_window() // 900x900 red: (100,540) black, (960,540) red
#[test] fn fill_cuts_the_edges()             // 900x900, left half red, right half blue: (5,540) red, (1915,540) blue, no black at (960,5)
#[test] fn crop_shows_only_the_window()      // 3440x1440 blue with a 410x666 green block at (0,0); crop Rect{0,0,410,666}:
                                             // (960,540) green; (20,540) black (Fit bars); no blue pixel at 9 sample points
#[test] fn importable_modifiers_include_nvidias() // modifiers(XRGB8888) contains 0x300000000e08014 and DRM_FORMAT_MOD_INVALID
```

- [ ] **Step 2: Run.** `cargo test -p goggles-stream gl::`. Expected: FAIL (the module is missing).
- [ ] **Step 3: Implement.**
  - Port the spike's `Gpu`. `blit` takes the crop rectangle as its source, and `fill_rect`/`fit_rect` of the crop's size decide the rectangles.
  - The source rectangle is offset by `crop.x`/`crop.y`, with the same Y orientation as the spike (the spike's picture was the right way up).
  - Each `import` destroys the previous `EGLImage`.
- [ ] **Step 4: Verify.** `cargo test -p goggles-stream gl::` passes. The Windows check is clean.
- [ ] **Step 5: Commit** `Linux: GL path (EGL device context, DMA-BUF import, upload, blit with crop and Fit/Fill)`.

### Task 5: NVENC on the GL texture

**Files:**
- Modify: `crates/goggles-stream/src/nvenc/mod.rs`, and `main.rs` (`mod nvenc` for every OS).

**Interfaces:**
- Consumes: `gl::Gl::output_texture()` (the context is current on this thread); `fit::{OUT_W, OUT_H}`.
- Produces:
  - `fn open_library(name: &str) -> Result<libloading::Library, String>`. It loads `nvEncodeAPI64.dll` on Windows and `libnvidia-encode.so.1` on Linux, and the error says an NVIDIA GPU and driver are needed.
  - On Linux: `Encoder::new_gl(s: EncoderSettings) -> Result<Encoder, String>` (`NV_ENC_DEVICE_TYPE_OPENGL`, null device) and `Encoder::encode_gl(&mut self, texture: u32, force_idr: bool) -> Result<Vec<u8>, String>`. The texture is registered as `NV_ENC_INPUT_RESOURCE_TYPE_OPENGL_TEX`, with `{texture, GL_TEXTURE_2D}` kept alive while registered, as the spike's `Nvenc` does. The format is `NV_ENC_BUFFER_FORMAT_ABGR`, pitch `OUT_W * 4`.
  - The encoder configuration (preset P1, ultra-low latency, Baseline, CBR, one-frame VBV, infinite GOP, one reference frame, SPS/PPS repeated, one slice, CAVLC) becomes one private function, shared with Windows' `new`. Windows' `new` and `encode` don't change.

- [ ] **Step 1: Failing tests.** In `#[cfg(all(test, target_os = "linux"))] mod gl_tests`, Linux versions of the Windows tests. The inputs are `Gl::upload` of CPU-drawn BGRA blocks (`fn blocks_bgra(w, h, seed, block) -> Vec<u8>` in the test module):
  - `first_frame_is_idr_with_app_settings`: NAL types `[7, 8, 5]`; SPS `(66, 1, 1920, 1080)`;
  - `p_frames_then_forced_idr`;
  - `static_p_frames_are_small` (under 2,000 bytes);
  - `nvenc_frames_follow_the_goggles_rules`: 121 frames, `goggles::h264::goggles_rules` Ok, each AU ≤ `MAX_FRAME`;
  - `nvenc_keyframes_fit_on_detailed_content`: 16-pixel blocks, an IDR every 10 frames, all ≤ `MAX_FRAME`;
  - `a_missing_nvidia_library_gives_plain_words`: `open_library("libnvidia-encode-missing.so.1")` errors with "NVIDIA".
- [ ] **Step 2: Run.** `cargo test -p goggles-stream nvenc`. Expected: FAIL (`new_gl` and `open_library` are missing).
- [ ] **Step 3: Implement** as in Interfaces. The `_device: ID3D11Device` field and the D3D registration are `#[cfg(windows)]`.
- [ ] **Step 4: Verify.** The Linux tests pass. The Windows check is clean.
- [ ] **Step 5: Commit** `NVENC on Linux: GL texture input, same stream settings`.

### Task 6: Capture and the command line

**Files:**
- Create:
  - `crates/goggles-stream/src/portal.rs`;
  - `src/pw_capture.rs`, porting the spike's `Drm`, `acquire`/`release`, `sync_meta`, `video_crop`, `enum_format`, `buffer_params` and the stream listeners from `run`;
  - `src/linux_path.rs`. All three are `#[cfg(target_os = "linux")]`.
- Modify: `stream.rs` (Linux `run`), `main.rs` (Linux `--pick`, and `options()` shared), `Cargo.toml` (Linux deps `ashpd`, `pipewire`, `drm`, `pollster`).

**Interfaces:**
- Consumes: Tasks 1, 4 and 5.
- Produces:

```rust
// portal.rs
pub struct Picked { pub window: bool, pub token: Option<String>, pub node: u32, /* proxy + session: closing them ends the share */ }
pub fn open(token: Option<&str>) -> Result<Picked, String>; // WINDOW|MONITOR, cursor embedded, persist ExplicitlyRevoked;
                                                            // a cancel is Err("nothing picked")
impl Picked {
    pub fn remote(&self) -> Result<OwnedFd, String>; // a new PipeWire fd each call (OpenPipeWireRemote)
    pub fn label(&self) -> &'static str;             // "a window" | "Whole screen"
    #[cfg(test)] pub fn fake(window: bool, token: &str) -> Picked;
}
// pw_capture.rs
pub fn usable(chunk_size: u32, chunk_flags: i32) -> bool; // false: size 0, or SPA_CHUNK_FLAG_CORRUPTED
pub fn crop_rect(w: u32, h: u32, crop: Option<(i32, i32, u32, u32)>, last: Option<Rect>) -> Rect;
pub struct Capture { .. } // a PipeWire stream on this thread; keeps only the newest usable buffer
impl Capture {
    pub fn start(fd: OwnedFd, node: u32, modifiers: &[u64]) -> Result<Capture, String>;
    pub fn pump(&mut self, timeout: Duration);                // iterate the PipeWire loop once
    pub fn with_newest(&mut self, f: impl FnOnce(&Frame) -> Result<(), String>) -> Result<Option<i64>, String>;
        // waits on the acquire point, calls f, signals release, gives the buffer back; Some(arrived_100ns) if there was one
    pub fn gone(&self) -> Option<String>;
}
pub enum FrameData<'a> { DmaBuf { fd: RawFd, offset: u32, stride: u32 }, Shm { bytes: &'a [u8], stride: u32 } }
pub struct Frame<'a> { pub format: FrameFormat, pub crop: Rect, pub data: FrameData<'a> }
// linux_path.rs
pub struct LinuxPath { .. } // Gl + Capture + nvenc::Encoder + fill
impl LinuxPath { pub fn new(picked: &Picked, s: EncoderSettings, fill: bool) -> Result<LinuxPath, String>; }
impl FramePath for LinuxPath { .. }
```

- [ ] **Step 1: Failing tests** in `pw_capture.rs`:

```rust
#[test]
fn empty_and_corrupted_buffers_are_skipped() {
    // GNOME sends buffers with no new picture; importing one shows an older frame (NOTES 2026-12-06)
    assert!(usable(8_294_400, 0));
    assert!(!usable(0, 0));
    assert!(!usable(8_294_400, spa_sys::SPA_CHUNK_FLAG_CORRUPTED as i32));
}
#[test]
fn crop_follows_the_window_and_ignores_empty_ones() {
    let r = |x, y, w, h| Rect { x, y, w, h };
    assert_eq!(crop_rect(3440, 1440, None, None), r(0, 0, 3440, 1440), "monitor casts: the whole buffer");
    let calc = crop_rect(3440, 1440, Some((0, 0, 410, 666)), None);
    assert_eq!(calc, r(0, 0, 410, 666));
    assert_eq!(crop_rect(3440, 1440, Some((0, 0, 0, 0)), Some(calc)), calc, "0x0: keep the last one");
    assert_eq!(crop_rect(1920, 1080, Some((100, 50, 4000, 4000)), None), r(100, 50, 1820, 1030), "clamped inside the buffer");
    assert_eq!(crop_rect(1920, 1080, Some((0, 0, 0, 0)), Some(r(0, 0, 3000, 1400))), r(0, 0, 1920, 1080), "a last crop from a bigger monitor is clamped too");
}
```

- [ ] **Step 2: Run.** `cargo test -p goggles-stream pw_capture`. Expected: FAIL (the module is missing).
- [ ] **Step 3: Implement.**
  - **PipeWire setup, ported from the spike:**
    - Offer the formats in order: DMA-BUF first (`Gl::modifiers`), then shared memory.
    - Answer each Format with `buffer_params` plus a `SPA_META_VideoCrop` Meta, the last request being `size_of::<spa_meta_region>()`.
  - **The `process` callback:**
    - It keeps one buffer: the newest usable one. Older and unusable buffers are released at once, after waiting on their acquire point (as the spike's `process` does).
    - It stamps `clock::now_100ns()` on arrival.
    - A Format change (resize, or a move to another monitor) updates the format. Nothing restarts.
  - **The stream's state:** `Unconnected` or `Error` after `Streaming` sets `gone` ("The window was closed" for a window, "Screen sharing ended" for a monitor).
  - **`LinuxPath::latest`:** pump with a 0 timeout, call `with_newest` (import or upload, then `blit(crop, fill)`), and return `FrameTimes { arrived_100ns, shown_100ns: None }`.
  - **`LinuxPath::wait_frame`:** pump until there is a buffer or the timeout passes.
  - **`LinuxPath::encode`:** `encode_gl(gl.output_texture(), idr)`. The encoder name is "NVIDIA NVENC".
  - **The Linux `stream::run(o, ctrl)`:** `portal::open(None)`, then `LinuxPath::new`, then `Session::new(Box::new(usb::open_goggles))`, then `run_path(…, picked.label().into(), …)`.
  - **`main.rs`:**
    - On Linux, `goggles-stream --pick [--fps N] [--kbps N] [--seconds S] [--trace FILE] [--picture fit|fill]`.
    - `options()` is shared. Its `KNOWN` list leaves out `--window`, `--monitor` and `--encoder` on Linux.
    - The `not(windows)` fail message lists `--pick` and `--handshake`.
- [ ] **Step 4: Verify (automated).** `cargo test -p goggles-stream` passes. The Windows check is clean.
- [ ] **Step 5: Verify with the owner.** Replug before each run, and record the stats lines in the ledger.
  1. **Same window as the spike** (browser, 60 fps video): `cargo run --release -p goggles-stream -- --pick --seconds 60 --trace <scratch>/trace.txt`.

     Expected:
     - ~50–60 new fps;
     - PC delay p50 ≤ 6 ms;
     - repeat 0 while the video plays;
     - the owner sees no stutter.
  2. **A small window** (Calculator), Fit, then the same run with `--picture fill`: centred with bars, then cut. Also check moving it to the other monitor mid-run: the picture follows.
  3. **Whole screen with a fullscreen video, 60 s:** up to 100 new fps, no freeze.
  4. **Close the window's program mid-run:** the run ends with "The window was closed", with no hang and no dialog.
- [ ] **Step 6: Commit** `Linux frame path: portal, PipeWire DMA-BUF with explicit sync and crop, shared-memory fallback; --pick`.

### Task 7: Engine and app on Linux

**Files:**
- Modify:
  - `engine.rs` (shared; Windows run logic unchanged; a Linux run step);
  - `gui.rs` (shared; Linux one-copy lock, local time, Change, app id);
  - `stream.rs` (`Status.picked`);
  - `main.rs` (mods; on Linux with no arguments, `gui::run()`);
  - `Cargo.toml` (`eframe` for Linux, with `wayland` and `x11`; `libc`).

**Interfaces:**
- Consumes: Tasks 1–6.
- Produces:
  - `Status.picked: Option<Choice>`, the engine's current pick with its newest token. The app saves it whenever it differs from the settings.
  - On Linux:

```rust
pub struct LinuxSource {
    /// Runs on a helper thread: the engine keeps polling the goggles while GNOME's dialog is open.
    pub pick: Arc<dyn Fn(Option<String>) -> Result<Picked, String> + Send + Sync>,
    pub make_path: Box<dyn FnMut(&Picked, EncoderSettings, bool) -> Result<Box<dyn FramePath>, String> + Send>,
}
Engine::start(choice, fps, kbps, fill)            // real portal and LinuxPath
Engine::start_with(open: Opener, src: LinuxSource, choice, fps, kbps, fill)
Engine::pick(&self)                               // Change: the dialog (no token); the result arrives in Status.picked
```

- **Linux engine rules:**
  1. The portal is called only when asked: at start with a `Picked` choice, on `update()` when nothing is live, and on `pick()`. It is never called after a failure, a cancel, or a closed source.
  2. An `update()` while a pick is live keeps the `Picked` (portal session) and builds a new path with `make_path`.
  3. `update(None)` (Stop) drops the path and the `Picked`, which ends GNOME's sharing.
  4. While waiting for the dialog, keep polling the goggles session every 20 ms.
- **`gui.rs` on Linux:**
  - One copy: `std::fs::File::try_lock` on `$XDG_RUNTIME_DIR/goggles2stream.lock` (or the temp dir). A second copy opens a small window, "Goggles 2 Stream is already open.", with a Close button.
  - Change calls `engine.pick()`, with the note "Pick a window or screen in GNOME's dialog".
  - Set up shows the note "Setting up USB access: enter your password".
  - `ViewportBuilder::with_app_id("goggles2stream")`.

- [ ] **Step 1: Failing tests** (Linux, in `engine.rs`):
  - They use a fake `pick` that counts its calls, and a `FakePath` whose `latest` is None, whose `wait_frame` sleeps for the timeout, and whose `gone` is configurable.
  - `the_portal_opens_once_at_start_not_again_by_itself`: `pick` returns `Err("nothing picked")`. After 2.5 s, calls == 1 and `status.error` contains "nothing picked".
  - `a_closed_source_does_not_reopen_the_portal`: the path is gone at once. Then `status.closed` is set, and after 2.5 s calls == 1. After `update(same choice)`, calls == 2.
  - `settings_changes_keep_the_portal_session`: `update(same choice, 60, 20_000, true)` gives `make_path` calls == 2 and `pick` calls == 1.
  - `a_new_pick_reports_its_token`: `pick` returns `Picked::fake(true, "t2")`, then `status.picked == Some(Choice::Picked { window: true, token: "t2".into() })`.
  - `the_goggles_are_polled_while_the_dialog_is_open`: `pick` sleeps 1 s, and the goggles opener is called within 300 ms.
  - In `gui.rs`, `only_one_copy_holds_the_guard` runs on Linux too, through the Linux guard.
- [ ] **Step 2: Run.** `cargo test -p goggles-stream engine`. Expected: FAIL (`LinuxSource` is missing).
- [ ] **Step 3: Implement** as in Interfaces.
  - The Windows engine tests (`Choice::Monitor`) get `#[cfg(windows)]`.
  - The gui tests use the `READY` constant from Task 3.
- [ ] **Step 4: Verify.** `cargo test -p goggles-stream` passes. The Windows check is clean.
- [ ] **Step 5: Verify with the owner.** Start with goggles plugged and Virtual Flight open, then `cargo run --release -p goggles-stream`.
  1. First start: "Pick what to show". Click Change and pick the simulator (or browser) window: it streams.
  2. Quit and start again: it streams with **no dialog**.
  3. In Advanced, change fps, then Fit/Fill: no dialog, and the picture is back within a second.
  4. Close the window's program: the window says "The window was closed…". Wait 1 minute: **no dialog appears**. Reopen the program and click Start: it streams with no dialog.
  5. Start a second copy: the "already open" window appears.
  6. The owner moves `/etc/udev/rules.d/99-dji-goggles.rules` aside (`! sudo mv … ~/`) and replugs. "USB access needed" shows. Click Set up and enter the password: the goggles connect without a replug. If they don't, record it and say "replug" in the note.
- [ ] **Step 6: Commit** `Linux app: engine with portal pick and token, window, one copy, USB setup`.

### Task 8: AppImage, README, the Windows check, and the soak

**Files:**
- Create:
  - `packaging/linux/goggles2stream.desktop` (`Exec=goggles-stream`, `Icon=goggles2stream`, `StartupWMClass=goggles2stream`, `Categories=Game;Utility;`);
  - `packaging/linux/build-appimage.sh`;
  - `.github/workflows/linux-appimage.yml`.
- Modify:
  - `crates/goggles-stream/assets/make_icon.py`, which also writes `goggles2stream.png` at 256 px (committed);
  - `README.md`: a "Linux: Goggles 2 Stream" section before the Python one, which becomes "Linux (Python reference, for developers)";
  - `work/NOTES.md`, with an entry for the runs.

- [ ] **Step 1: The script.**
  - `build-appimage.sh` runs `cargo build --release -p goggles-stream`.
  - It makes `AppDir/usr/bin/goggles-stream`, the `.desktop` file and the icon at the AppDir root, and `AppRun` as a symlink to `usr/bin/goggles-stream`.
  - It then runs `appimagetool AppDir Goggles2Stream-<version>-x86_64.AppImage`. The version comes from `Cargo.toml`.
  - It bundles no libraries. PipeWire, EGL, GL, Wayland/X11 and NVIDIA come from the system.
  - Run it locally. `ldd` of the binary lists only system libraries.
- [ ] **Step 2: The workflow.**
  - It runs on `ubuntu-22.04` (the spec's glibc floor), on manual dispatch and on tags `v*`.
  - It installs `libpipewire-0.3-dev`, `libclang-dev`, `libegl-dev` and `pkg-config`, and uploads the AppImage as an artifact.
  - 22.04's PipeWire 0.3.48 headers lack what `v1_0_0` needs. If the build fails on them, add `ppa:pipewire-debian/pipewire-upstream` for the headers.
  - If that fails too, ledger a ruling. Build on `ubuntu-24.04`, and the README states the distro floor (glibc 2.39).
  - **Pushing the workflow and running it is a push to GitHub: ask the owner first.**
- [ ] **Step 3: README.** Plain words, like the Windows section:
  1. Download the AppImage and make it executable.
  2. Plug in the goggles and open More > DJI Virtual Flight.
  3. Start the app, then click **Set up** if asked.
  4. Click **Change** and pick the simulator in GNOME's dialog.

  Then requirements and limits:
  - GNOME on Wayland and an NVIDIA GPU; KDE is untested.
  - Windows are capped at 60 fps; whole screen gives up to 100.
  - Picking again happens only on Change.
- [ ] **Step 4: Soak with the owner.** Replug, then 10 minutes in a window (the simulator or a browser video), then 10 minutes on the whole screen with a fullscreen app, using the AppImage. Record per minute: PC delay p50/p99, repeats and drops (from `log.txt`). Compare with the spike's numbers and the Python reference in NOTES.
- [ ] **Step 5: The Windows check.** Ask the owner to boot Windows and run `cargo test -p goggles -p goggles-stream`. Then a 60 s window run in the goggles, `goggles-stream --window <browser>`, to check the 45 ms repeat: no stutter, and PC delay as in NOTES (8–11 ms). Record the results.
- [ ] **Step 6: Commit** `Linux AppImage, README and NOTES`. Push `linux-app` once the owner agrees.
