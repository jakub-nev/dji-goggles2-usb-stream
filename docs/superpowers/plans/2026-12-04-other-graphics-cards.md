# AMD and Intel Graphics Cards Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Stream on any graphics card with a hardware H.264 encoder: NVENC on NVIDIA as today, Media Foundation (MF) for everything else, on the high-performance adapter.

**Architecture:** `d3d::create_device` moves to the high-performance adapter. A new `mf.rs` wraps the adapter's hardware MF H.264 encoder (async MFT, D3D11 input, ICodecAPI settings), checks its output against the goggles' stream rules (a pure function in `crates/goggles/src/h264.rs`), and repairs missing SPS/PPS. A small `encoder.rs` enum picks NVENC or MF and gives the sender today's `encode(nv12, force_idr)` interface plus a name for the window and the log.

**Tech Stack:** Rust; the `windows` 0.101 crate (Media Foundation, DXGI); existing NVENC bindings; nextest through `./test.sh`.

**Spec:** `docs/superpowers/specs/2026-12-04-other-graphics-cards-design.md` (amends `docs/superpowers/specs/2026-12-03-goggles2-stream-app-design.md`).

## Global Constraints

- **Stream rules** (every encoder): H.264 Baseline (`profile_idc` 66), 1920×1080, one reference frame, one slice per frame, no B-frames, CAVLC, SPS+PPS before every IDR, IDRs only when asked, CBR with a one-frame buffer, every AU ≤ `goggles::duml::MAX_FRAME` (56,000 bytes).
- **NVIDIA:** the NVENC path stays unchanged at runtime. The MF stream-rules check runs on the MF path only.
- **Frames:** they never leave the GPU. MF input is the converter's NV12 texture via `MFCreateDXGISurfaceBuffer`.
- **Platform and licence:** Windows 10 2004 or newer. GPL-3.0-or-later. No new crates, only more `windows` features (expected: `Win32_Media_MediaFoundation`, `Win32_System_Com`, `Win32_System_Variant`).
- **Tests:** never write to the goggles; engine tests keep `start_with(no_goggles())`. Run tests with `./test.sh`, never bare `cargo test`.
- **Editing:** files are LF. Python edits use `newline='\n'`. Avoid shell-escaping backslashes; prefer the file tools.
- **Copy:** the window line reads `Encoder: <name>`. The NVENC name is `NVIDIA NVENC`; MF names are the encoder's friendly name (`MFT_FRIENDLY_NAME_Attribute`).
- **Commits:** end with `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`. Use they/them for the owner.

## Review Focus

1. **An MF encoder that holds a frame back:** an empty AU reaches the sender. Nothing is sent, nothing is counted as dropped or oversize, and the loop goes on (stream.rs guard, Task 4).
2. **An encoder that ignores a forced IDR:** logged once per run, and the stream continues. Loss recovery then waits for the next scheduled IDR, so it shouldn't loop or spam (mf.rs, Task 3).
3. **ICodecAPI settings the encoder rejects** (`IsSupported` fails, or `SetValue` errors): each is logged once and skipped, never fatal. Only the output check decides (Task 3).
4. **No high-performance adapter** (`IDXGIFactory6` missing, or only the Microsoft Basic Render Driver): fall back to the default adapter. With no encoder at all, the error names the adapter (Tasks 2 and 4).
5. **Engine restarts every second while MF fails** (for example, a stream-rules failure): `MFStartup` repeated across runs and threads must be harmless, and the COM objects of each failed run released (Tasks 3 and 4; the leak test covers the success path).

---

### Task 1: Stream-rules check and SPS/PPS repair (`crates/goggles/src/h264.rs`)

**Files:**
- Modify: `crates/goggles/src/h264.rs` (new functions and tests in its test module)

**Interfaces:**
- Consumes: existing `split_nals`, `nal_type`, `parse_sps`, `Sps`.
- Produces:
  - `pub fn goggles_rules(au: &[u8]) -> Result<(), String>`: checks exactly one slice NAL (type 1 or 5); if the AU has an SPS, also `profile_idc == 66`, `num_ref_frames <= 1`, 1920×1080. Each error names the rule in plain words, e.g. `"the encoder makes 3 reference frames; the goggles need 1"`, `"the encoder makes 2 slices per frame; the goggles need 1"`, `"the encoder uses H.264 profile 100; the goggles need Baseline (66)"`, `"the encoder makes 1280×720; the goggles need 1920×1080"`.
  - `pub struct ParamSets { sps: Vec<u8>, pps: Vec<u8> }` (`Default`), with `pub fn fill(&mut self, au: &[u8]) -> Vec<u8>`: it remembers the SPS and PPS of any AU that carries them. It returns the AU in Annex-B form, with the remembered SPS+PPS in front if the AU is an IDR without them (unchanged otherwise, and unchanged if nothing is remembered yet). It also has `pub fn remember_header(&mut self, header: &[u8])` for `MF_MT_MPEG_SEQUENCE_HEADER` (Annex-B SPS+PPS).

- [ ] **Step 1: Write the failing tests.** A test helper builds SPS NALs bit by bit (a tiny Exp-Golomb writer in the test module) from `(profile_idc, num_ref_frames, width_mbs, height_mbs, crop_bottom)`. The helper's output for `(66, 1, 120, 68, 4)` must parse with `parse_sps` as Baseline, 1 ref, 1920×1080. Tests:
  - `rules_accept_the_dji_app_stream`: an AU of DJI's SPS `67 42 00 28 da 01 e0 08 9f 95`, a PPS `68 ce 38 80`, and one IDR slice `65 88 84 00`, each behind `00 00 00 01`. Result: `Ok(())`.
  - `rules_reject_three_reference_frames`: Err containing `"3 reference frames"`.
  - `rules_reject_high_profile`: profile 100 → Err containing `"profile 100"`.
  - `rules_reject_two_slices`: SPS, PPS and two type-5 NALs → Err containing `"2 slices"`.
  - `rules_reject_720p`: 80×45 MBs with crop 0 → Err containing `"1280×720"`.
  - `rules_check_slices_on_p_frames`: a single type-1 NAL → Ok; two type-1 NALs → Err.
  - `param_sets_are_put_before_a_bare_idr`: fill an IDR AU with SPS+PPS, then a bare IDR. The second output starts with the same SPS and PPS NALs, followed by the IDR slice. A P frame passes through unchanged.
  - `param_sets_come_from_the_sequence_header`: `remember_header(sps+pps)`, then a bare IDR gets them.
- [ ] **Step 2: Run them.** `./test.sh -p goggles -E 'test(rules_) | test(param_sets_)'`. Expected: compile errors (`goggles_rules`, `ParamSets` not found).
- [ ] **Step 3: Implement** `goggles_rules` and `ParamSets` in `h264.rs`.
- [ ] **Step 4: Run them.** Same command. Expected: all PASS. Then `./test.sh`: all PASS.
- [ ] **Step 5: Commit.** `git commit -m "h264: the goggles' stream rules as a check, and SPS/PPS repair"`

### Task 2: High-performance adapter (`crates/goggles-stream/src/d3d.rs`)

**Files:**
- Modify: `crates/goggles-stream/src/d3d.rs`

**Interfaces:**
- Produces:
  - `create_device()` keeps its signature but uses `IDXGIFactory6::EnumAdapterByGpuPreference(0, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE)` (driver type `D3D_DRIVER_TYPE_UNKNOWN` with an adapter). On any failure it falls back to today's `None` + `D3D_DRIVER_TYPE_HARDWARE`.
  - `pub struct AdapterInfo { pub vendor: u32, pub luid: windows::Win32::Foundation::LUID, pub name: String }`
  - `pub fn adapter_info(device: &ID3D11Device) -> Result<AdapterInfo, String>`: via `IDXGIDevice::GetAdapter`, then `GetDesc`.

- [ ] **Step 1: Write the failing test.** `device_is_on_the_high_performance_adapter`: the LUID from `adapter_info(&create_device()?)` equals the LUID of `EnumAdapterByGpuPreference(0, HIGH_PERFORMANCE)`'s `GetDesc1`, and `name` is non-empty.
- [ ] **Step 2: Run it.** `./test.sh -p goggles-stream -E 'test(device_is_on)'`. Expected: compile error (`adapter_info` not found).
- [ ] **Step 3: Implement** both in `d3d.rs`.
- [ ] **Step 4: Run it.** Same command, PASS. Then `./test.sh`: all PASS (capture, convert, NVENC and engine tests still pass on the new device).
- [ ] **Step 5: Commit.** `git commit -m "d3d: use the high-performance graphics chip (dual-chip laptops)"`

### Task 3: The Media Foundation encoder (`crates/goggles-stream/src/mf.rs`)

**Files:**
- Create: `crates/goggles-stream/src/mf.rs`
- Modify: `crates/goggles-stream/src/main.rs` (`mod mf;`), `crates/goggles-stream/Cargo.toml` (`windows` features), `crates/goggles-stream/src/d3d.rs` (test helper)

**Interfaces:**
- Consumes:
  - `d3d::adapter_info` and `AdapterInfo` (Task 2);
  - `goggles::h264::{goggles_rules, ParamSets, is_idr_au}` (Task 1);
  - `nvenc::EncoderSettings { fps, kbps }` (reused as is);
  - `convert::{OUT_W, OUT_H}`.
- Produces:
  - `pub struct MfEncoder`;
  - `pub fn new(device: &ID3D11Device, s: &EncoderSettings) -> Result<MfEncoder, String>`;
  - `pub fn encode(&mut self, nv12: &ID3D11Texture2D, force_idr: bool) -> Result<Vec<u8>, String>`: an Annex-B AU, or empty when the encoder held the frame back;
  - `pub fn name(&self) -> &str`.
- How `new` works:
  - **Startup:** `MFStartup(MF_VERSION, MFSTARTUP_FULL)`, once per process (`std::sync::Once`; never shut down).
  - **Enumeration:** `MFTEnum2(MFT_CATEGORY_VIDEO_ENCODER, MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER, NV12 in, H264 out)`, with an `IMFAttributes` whose `MFT_ENUM_ADAPTER_LUID` blob is the device's LUID. It takes the first result; none is the error `"no hardware H.264 encoder on <adapter name>"`.
  - **Activation:** `ActivateObject`, then the friendly name; set `MF_TRANSFORM_ASYNC_UNLOCK` = 1 when `MF_TRANSFORM_ASYNC` is set. Hand over the device with `MFCreateDXGIDeviceManager` + `ResetDevice` + `ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER)`.
  - **Media types:** the output type first (H264, `OUT_W`×`OUT_H`, `MF_MT_FRAME_RATE` fps/1, `MF_MT_AVG_BITRATE`, progressive, `MF_MT_MPEG2_PROFILE` = `eAVEncH264VProfile_Base`), then the NV12 input type.
  - **ICodecAPI:** `CODECAPI_AVLowLatencyMode` true; `CODECAPI_AVEncCommonRateControlMode` CBR; `CODECAPI_AVEncCommonMeanBitRate`; `CODECAPI_AVEncCommonBufferSize` = bits/fps; `CODECAPI_AVEncMPVDefaultBPictureCount` 0; `CODECAPI_AVEncVideoMaxNumRefFrame` 1; `CODECAPI_AVEncH264CABACEnable` false; `CODECAPI_AVEncSliceControlMode` + `CODECAPI_AVEncSliceControlSize` for one slice; `CODECAPI_AVEncMPVGOPSize` as large as accepted. Each one goes through `IsSupported` and `SetValue`; a failure is logged once with `out!` and skipped.
  - **Start:** remember `MF_MT_MPEG_SEQUENCE_HEADER` into `ParamSets` if present; send `MFT_MESSAGE_NOTIFY_BEGIN_STREAMING` and `MFT_MESSAGE_NOTIFY_START_OF_STREAM`.
- How `encode` works:
  - **Input:** `CODECAPI_AVEncVideoForceKeyFrame` = 1 when `force_idr`. Build a sample from `MFCreateDXGISurfaceBuffer(ID3D11Texture2D, nv12, 0, false)` with time and duration in 100 ns units at fps.
  - **Async encoders:** wait on the event queue for `METransformNeedInput`, `ProcessInput`, then wait up to 100 ms for `METransformHaveOutput` and `ProcessOutput`. If `METransformNeedInput` arrives first, return an empty AU. A timeout returns `Err("the encoder gave no frame within 100 ms")`.
  - **Sync encoders:** `ProcessInput`, then `ProcessOutput`; `MF_E_TRANSFORM_NEED_MORE_INPUT` means an empty AU.
  - **Output handling:** run the output through `ParamSets::fill` and then `goggles_rules`, on every IDR and on the first P frame. A rules error goes back unchanged. If a forced IDR doesn't arrive within 5 encodes, log `"<name> ignored a keyframe request"` once per encoder.
  - **Drop:** sends `MFT_MESSAGE_NOTIFY_END_OF_STREAM` and releases everything.
- Test helper (test only, in `d3d.rs`): `pub fn blocks_bgra(device: &ID3D11Device, seed: u32) -> ID3D11Texture2D`, a 1920×1080 BGRA texture of random 64×64 solid-colour blocks (a simple LCG from `seed`, uploaded with `D3D11_SUBRESOURCE_DATA`). Each test turns it into NV12 with `convert::Converter`.

- [ ] **Step 1: Write the failing tests** in `mf.rs`. Each test opens `MfEncoder::new(&d3d::create_device()?, &EncoderSettings { fps: 100, kbps: 25_000 })`; on this PC that is NVIDIA's MFT.
  - `mf_first_frame_is_an_idr_with_parameter_sets`: the first non-empty AU (within 3 encodes of the same frame, the first forced) has `is_idr_au`, contains SPS (7) and PPS (8), and `parse_sps` gives profile 66, 1 ref, 1920×1080.
  - `mf_frames_follow_the_goggles_rules`: 120 frames of `blocks_bgra(seed = i)`: every non-empty AU passes `goggles_rules`, and none is larger than `MAX_FRAME`.
  - `mf_keyframes_only_when_asked`: after the first, 120 unforced frames contain no IDR; then one forced frame gives an IDR within 5 encodes.
  - `mf_reopens_without_leaking`: 20 cycles of new + 3 encodes + drop all succeed (GeForce caps open encoder sessions).
  - `mf_has_a_name`: `name()` is non-empty and not a GUID.
  - In `nvenc/mod.rs`: `nvenc_frames_follow_the_goggles_rules`, the same 120 block frames through NVENC, every AU passing `goggles_rules` and ≤ `MAX_FRAME`. This is the baseline the spec asks for, and it guards NVIDIA's path.
- [ ] **Step 2: Run them.** `./test.sh -p goggles-stream -E 'test(mf_) | test(nvenc_frames)'`. Expected: compile errors (`MfEncoder` not found).
- [ ] **Step 3: Implement** `mf.rs`, the helper and the features.
- [ ] **Step 4: Run them.** Same command, all PASS. Read the `out!` lines for rejected settings and note them for the ledger. Then `./test.sh`: all PASS.
- [ ] **Step 5: Commit.** `git commit -m "mf: Windows' hardware H.264 encoder with the goggles' stream rules"`

### Task 4: Picking the encoder, and the sender (`encoder.rs`, `stream.rs`, `main.rs`)

**Files:**
- Create: `crates/goggles-stream/src/encoder.rs`
- Modify: `crates/goggles-stream/src/stream.rs` (Options, Status, open, empty AU), `crates/goggles-stream/src/main.rs` (`--encoder`, `mod encoder;`), `crates/goggles-stream/src/engine.rs` (Options literal)

**Interfaces:**
- Consumes: `nvenc::Encoder`, `mf::MfEncoder` (Task 3), `d3d::adapter_info` (Task 2).
- Produces:
  - `#[derive(Clone, Copy, Debug, PartialEq, Default)] pub enum Pick { #[default] Auto, Nvenc, Mf }` and `pub fn parse_pick(s: &str) -> Option<Pick>` (`auto|nvenc|mf`).
  - `#[derive(Clone, Copy, Debug, PartialEq)] pub enum Kind { Nvenc, Mf }`.
  - `pub fn order(pick: Pick, vendor: u32) -> Vec<Kind>`: Auto + 0x10DE → `[Nvenc, Mf]`; Auto + other → `[Mf]`; Nvenc → `[Nvenc]`; Mf → `[Mf]`.
  - `pub enum Encoder { Nvenc(nvenc::Encoder), Mf(mf::MfEncoder) }` with:
    - `pub fn open(device: &ID3D11Device, s: EncoderSettings, pick: Pick) -> Result<Encoder, String>`: tries `order(...)` in turn. If all fail, the error is `"No hardware H.264 encoder found on <adapter name>"`, plus `" (NVENC: <reason>)"` when NVENC was tried;
    - `encode(..)`, with the same signature as both;
    - `pub fn name(&self) -> String`: `"NVIDIA NVENC"` or the MF name.
  - `nvenc::EncoderSettings` gains `#[derive(Clone, Copy)]` (open may hand it to NVENC, then to MF).
  - `Options` gains `pub encoder: Pick`. `Status` gains `pub encoder: String`, set when the run starts.
  - In `run_source`: `Encoder::open(&device, settings, o.encoder)`, and `out!("encoder: {}", name)`. After `app_layout`, an empty AU is skipped before `flow.decide` (nothing sent, nothing counted).
  - The CLI: `--encoder <auto|nvenc|mf>` joins `KNOWN`; an unknown value is an error naming the choices. The GUI's engine passes `Pick::Auto`.

- [ ] **Step 1: Write the failing tests.**
  - In `encoder.rs`, `order_prefers_nvenc_on_nvidia_only`: the four cases above, plus `parse_pick` on the three names and on `"foo"` (→ None).
  - In `encoder.rs`, `open_auto_on_this_pc_is_nvenc`: `open(.., Pick::Auto)` has name `"NVIDIA NVENC"`.
  - In `encoder.rs`, `open_mf_on_this_pc_is_nvidias_mft`: `open(.., Pick::Mf)` has a name that is not `"NVIDIA NVENC"`.
  - In `main.rs`'s option tests: `--encoder mf` gives `Pick::Mf`; the default is `Pick::Auto`; `--encoder foo` is an Err containing `"auto, nvenc or mf"`.
- [ ] **Step 2: Run them.** `./test.sh -p goggles-stream -E 'test(order_) | test(open_) | test(options)'`. Expected: compile errors.
- [ ] **Step 3: Implement** `encoder.rs`, the stream.rs, main.rs and engine.rs changes.
- [ ] **Step 4: Run them.** Same command, PASS. Then `./test.sh`: all PASS.
- [ ] **Step 5: Desk check without goggles.** Run `target/debug/goggles-stream.exe --monitor 0 --seconds 3 --encoder mf` from Git Bash. Expected: an `encoder: NVIDIA H.264 Encoder MFT` line (or similar), and no error.
- [ ] **Step 6: Commit.** `git commit -m "Encoder choice: NVENC on NVIDIA, Media Foundation otherwise; --encoder"`

### Task 5: Window and log

**Files:**
- Modify: `crates/goggles-stream/src/gui.rs` (log line, Advanced section, window height)

**Interfaces:**
- Consumes: `Status::encoder` (Task 4).
- Produces:
  - `log_line` appends ` | <encoder>` after the source when `encoder` is non-empty;
  - the Advanced section shows a label `Encoder: <name>` (when non-empty) under the sliders;
  - the Advanced height grows from 70 to the measured need (about 90).

- [ ] **Step 1: Update the failing test.** `log_line_has_what_support_needs` sets `encoder: "NVIDIA NVENC".into()` and expects `"10:14:05 WinUsb | Virtual Flight session up | Liftoff — Liftoff.exe | NVIDIA NVENC | 100 fps | PC delay 6.2 ms"`.
- [ ] **Step 2: Run it.** `./test.sh -p goggles-stream -E 'test(log_line)'`. Expected: FAIL (no encoder in the line).
- [ ] **Step 3: Implement** the log line, the label and the height.
- [ ] **Step 4: Run it.** Same command, PASS. Then `./test.sh`: all PASS.
- [ ] **Step 5: Look at it.** Build release, start the app, open Advanced, and capture with `scratchpad/shot.ps1`. Expected: the `Encoder: NVIDIA NVENC` line is fully visible and nothing is clipped.
- [ ] **Step 6: Commit.** `git commit -m "App: show the encoder in Advanced and in the log"`

### Task 6: Docs, version, goggles test

**Files:**
- Modify: `README.md` (requirements), `work/NOTES.md` (dated entry), `crates/goggles-stream/Cargo.toml` (version 0.3.0), `installer/goggles2stream.iss` header comment (`/DAppVersion=0.3.0`)

- [ ] **Step 1: README requirements.** Replace the NVIDIA bullet with: "A graphics card with a hardware H.264 encoder: NVIDIA GTX 900 series or newer with driver 531.61 or newer (tested); AMD or Intel (should work, untested: please report how it goes and attach `%APPDATA%\Goggles2Stream\log.txt`)." Also document `--encoder` in the CLI note.
- [ ] **Step 2: Goggles test with the owner** (the owner plugs in the goggles and opens Virtual Flight):
  1. `--monitor 0 --seconds 60 --encoder mf --trace <scratchpad file>`, then the same with `--encoder nvenc`. Compare the owner's view (picture, smoothness), the fps, the delay p50 and the oversize and dropped counts.
  2. Replug during an MF run: the picture comes back.
  3. Start the app from the Start menu (NVENC): a normal picture.
  - Expected: MF shows a picture and recovers. Its numbers are recorded in NOTES whatever they are; if they're worse than NVENC's, NOTES says so.
- [ ] **Step 3: NOTES entry** (dated 2026-12-04): what was built, the MF settings NVIDIA's MFT rejected (from Task 3), and the goggles results.
- [ ] **Step 4: Version and installer.** Version 0.3.0; `./test.sh` all PASS; release build; `ISCC /DAppVersion=0.3.0`; reinstall silently; the app starts.
- [ ] **Step 5: Commit.** `git commit -m "0.3.0: AMD and Intel graphics cards (untested), docs and notes"`

After the final review: ask the owner about push and merge, then about publishing release 0.3.0 (release notes say AMD and Intel are untested and ask for reports with the log).
