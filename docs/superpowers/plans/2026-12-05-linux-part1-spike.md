# Linux, part 1: build setup and the DMA-BUF spike, implementation plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Build the Rust workspace on Linux. Then prove, in a throwaway command-line mode, the design's risky path: portal → PipeWire DMA-BUF with explicit sync → EGL → NVENC → goggles. Bring the results to the owner.

**Architecture:** Task 1 is real work on branch `linux-app`. Task 2 is a spike on its own branch, `linux-spike`, which is never merged. Its lessons go into `work/NOTES.md` on `linux-app` (Task 3). The real Linux path is planned in part 2, after the owner has seen the spike's results, because the spike decides between GL and CUDA input, and between CPU and GPU sync waits, and shows how token restore behaves.

**Tech Stack:** Rust 2024 (rustup, stable), `ashpd` 0.14 (ScreenCast portal), `pipewire` 0.10, `khronos-egl` 6 (dynamic loading), `glow` (already in the tree via eframe), `drm` 0.15 (syncobj ioctls), NVENC through `libnvidia-encode.so.1` (`libloading`, as on Windows).

**Spec:** `docs/superpowers/specs/2026-12-05-linux-app-design.md` (Linux) and `docs/superpowers/specs/2026-12-03-goggles2-stream-app-design.md` (the whole app).

## Global Constraints

- Stream rules as on Windows: H.264 Baseline, 1920×1080, one reference frame, one slice, no B-frames, SPS/PPS before every IDR, CBR with a one-frame VBV, no access unit over `goggles::duml::MAX_FRAME` (56,000 bytes) is ever sent.
- One goggles session per process. A second session started right after one ends is refused (status d6) until a replug. Never run two goggles runs back to back without telling the owner to replug.
- Nothing queues behind the sender: newest frame only.
- Disk writes stay off the frame path and are off by default (the SSD is 86% full).
- The Windows build must keep compiling. Don't touch Windows-only modules in Task 1 except where named.
- GPL-3.0-or-later. No NVIDIA library is copied into the repo or a package.

## Review Focus

These are things the spike must *observe and report*, not handle:

1. **GNOME offers no SyncTimeline meta** (or only shared memory): report what was negotiated. Don't fake success.
2. **The modifier GNOME offers isn't importable as `GL_TEXTURE_2D`** (only external-only): report the modifier and the `external_only` flag from `eglQueryDmaBufModifiersEXT`.
3. **The pilot cancels the portal dialog:** the mode exits with "nothing picked", not a panic.
4. **The window is resized or minimized mid-run:** report whether PipeWire renegotiated and what the spike did. Survival isn't required, but no hang.
5. **The goggles are unplugged mid-run:** the existing `Session` handles it. The spike keeps capturing and doesn't crash.

---

### Task 1: The workspace builds and tests on Linux

**Files:**
- Modify: `crates/goggles-stream/src/nvenc/sys.rs:533` (`GUID.Data1`)
- Modify: `crates/goggles-stream/src/nvenc/guids.rs` (layout assertion)
- Modify only if the build says so: anything in `crates/goggles-stream/src/main.rs` or `usb.rs` that fails to compile on Linux

**Interfaces:**
- Produces: a Linux build of `goggles-stream` whose `--handshake` works. `nvenc::sys::GUID` is 16 bytes on both systems.

- [ ] **Step 1: Toolchain.** Install rustup in the user's home (`curl https://sh.rustup.rs -sSf | sh -s -- -y --profile minimal`). Ask the owner to run `! sudo apt install libpipewire-0.3-dev libclang-dev pkg-config libegl-dev`. Check: `cargo --version` and `pkg-config --modversion libpipewire-0.3` print versions.
- [ ] **Step 2: The current tree on Linux.** Run `cargo test -p goggles && cargo build -p goggles-stream`. Expected: the protocol tests pass and the binary builds. Fix only compile errors from `cfg` gaps, keeping Windows behaviour unchanged.
- [ ] **Step 3: `GUID.Data1`.** In `sys.rs`, change `pub Data1: ::std::os::raw::c_ulong` to `pub Data1: u32`; add a comment that bindgen ran for Windows, where `c_ulong` is 32 bits. In `guids.rs`, add `const _: () = assert!(size_of::<GUID>() == 16);`. (Compiled on Windows now, and on Linux once part 2 builds `nvenc` there.)
- [ ] **Step 4: Handshake with the goggles.** Ask the owner to plug the goggles in with Virtual Flight open, then run `cargo run -p goggles-stream -- --handshake --seconds 10`. Expected lines: `goggles: connected on USB`, `goggles: identity E3T ZV900 …`, `goggles: Virtual Flight session up`.
- [ ] **Step 5: Commit** on `linux-app`: `git commit -m "Linux: workspace builds; NVENC GUID is 16 bytes on Linux too"`.

### Task 2: Spike: a DMA-BUF picture in the goggles (throwaway, branch `linux-spike`)

Spike rules: no TDD, minimal tests, not bulletproof, never merged. The deliverable is the answers in Step 7, with evidence (log lines, frame counts, the owner's words).

**Files:**
- Create: `crates/goggles-stream/src/spike_linux.rs` (`#[cfg(target_os = "linux")]`)
- Modify: `crates/goggles-stream/src/main.rs` (a `--spike` mode on Linux), `crates/goggles-stream/Cargo.toml` (Linux-only deps: `ashpd`, `pipewire`, `khronos-egl` with `dynamic`, `drm`, `glow`)
- Reuse as is: `nvenc/sys.rs` and `guids.rs` via `#[path]`; `goggles::session::Session`, `usb::open_goggles`, `goggles::h264::app_layout`

**Interfaces:**
- Consumes: Task 1's 16-byte `GUID`. `Session::new(Box::new(usb::open_goggles))`, `session.poll(now)`, `session.ready()`, `session.take_need_keyframe()`, `session.send_au(&au, t_ms)` as `stream.rs` uses them.
- Produces: `goggles-stream --spike [--monitor] [--seconds S] [--save FILE.h264]`, plus findings.

- [ ] **Step 1: Portal and PipeWire negotiation.** Open the ScreenCast portal (window by default, monitor with `--monitor`, cursor embedded, `persist_mode` 2). Connect PipeWire to the portal's fd. Offer BGRx/BGRA as DMA-BUF with the modifiers `eglQueryDmaBufModifiersEXT` lists for that format, plus shared memory. Request `SPA_META_SyncTimeline`. Print one line: memory type, size, format, modifier, and whether the SyncTimeline meta arrived. Check: run it on a window and on the monitor, and record both lines.
- [ ] **Step 2: Import and look.** For each new buffer:
  1. wait for the acquire point (CPU, `drm` syncobj timeline wait on `/dev/dri/renderD128`);
  2. import it with `EGL_EXT_image_dma_buf_import_modifiers` as `GL_TEXTURE_2D`;
  3. blit it into a 1920×1080 RGBA texture with `fit_rect` (copy the function from `convert.rs`);
  4. `glFinish`, then signal the release point.
  Every 100 frames, print the mean of a `glReadPixels` 64×64 patch. Check: the mean is non-zero and changes when the window's content changes (not black).
- [ ] **Step 3: NVENC on the GL texture.** Open NVENC with `NV_ENC_DEVICE_TYPE_OPENGL` and the same settings as `nvenc::Encoder::new` (copy its config code; 100 fps, 25,000 kbit/s). Register the output texture as `NV_ENC_INPUT_RESOURCE_TYPE_OPENGL_TEX` with `NV_ENC_BUFFER_FORMAT_ABGR`. If it's refused, record the status, then use CUDA instead (`cuGraphicsGLRegisterImage`, then a CUDA array, then NVENC with the CUDA device type) and record which worked. With `--save`, write the AUs. Check: `ffprobe -show_streams FILE.h264` shows h264, profile Constrained Baseline, 1920×1080. `ffplay` shows the window.
- [ ] **Step 4: Into the goggles.** Use the loop shape of `stream.rs::run_source`: a newest-frame pickup capped at one per 10 ms, a repeat after 20 ms, IDRs at session up, at 0.5 s and 1.5 s, then every 15 s, and nothing sent over `MAX_FRAME`. Print `stream.rs`'s one-second stats line. Ask the owner to check: a picture in the goggles; a 1920×1080 window reaches ~100 fps sent; PC delay p50/p99 from the stats.
- [ ] **Step 5: The freeze case.** Run `--monitor` with a fullscreen app (a YouTube video in fullscreen, pointer hidden), which is the case that froze the Python reference. Check the stats line: new frames keep coming while the pointer is still. The owner confirms no freeze.
- [ ] **Step 6: Token restore.** Save the restore token to a file and pass it back on the next run (`--token FILE`). Record what happens in each case:
  1. the same window, after the spike restarts;
  2. the window's program closed and reopened in between;
  3. the program not running at all (does GNOME show the dialog, fail, or pick something else?).
- [ ] **Step 7: Answers.** Write down, with evidence:
  1. DMA-BUF or shared memory, modifier, SyncTimeline yes/no, for a window and for a monitor;
  2. not black: yes/no;
  3. GL or CUDA input to NVENC;
  4. fps and PC delay p50/p99 against the Python reference's on the same window (`python3 -m pc_sender --bridge usb --source window --timing-log …`; replug between runs);
  5. fullscreen monitor cast: freezes or not;
  6. the three restore cases.
- [ ] **Step 8: Commit the spike** on `linux-spike` and push the branch. It's kept for reference, never merged.

### Task 3: Checkpoint with the owner

**Files:**
- Modify: `work/NOTES.md` (new entry "2026-12-0x Linux spike", on `linux-app`)

- [ ] **Step 1:** Add the NOTES entry with Task 2's answers and the log file names.
- [ ] **Step 2:** Report to the owner in plain words: what works, what doesn't, and any design change the results force. The most likely one: if a failed restore pops the dialog, the app won't reconnect to a restarted simulator by itself.
- [ ] **Step 3:** Commit `NOTES: Linux spike results` and push `linux-app`. Then write part 2's plan (shared frame loop, Linux frame path with shared-memory fallback, app, USB setup, AppImage) from the spec and these results.
