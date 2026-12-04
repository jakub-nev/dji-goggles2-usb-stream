# Goggles 2 Stream: AMD and Intel graphics cards (design)

Date: 2026-12-04. Status: approved by the owner on 2026-12-04. Amends the app design (`2026-12-03-goggles2-stream-app-design.md`), whose goals listed "NVIDIA GPUs (NVENC)" and put other vendors later.

## Intent

Today the app streams only on NVIDIA cards. The only NVIDIA-specific step is the H.264 encoder (NVENC); capture, scaling and USB work on any card. Pilots with an AMD or Intel graphics card, including laptops, should be able to use the app as well. The owner wants this before the Linux part.

## Goals

- **Other vendors:** AMD and Intel cards stream through Windows' own hardware encoder interface, Media Foundation (MF). Each vendor's driver supplies its hardware H.264 encoder through it.
- **NVIDIA unchanged:** NVIDIA cards keep NVENC, which is proven with the goggles. If NVENC can't open (for example, an old driver), the app tries NVIDIA's MF encoder before giving up.
- **Dual-chip laptops** (an integrated chip plus a dedicated one) use the dedicated, high-performance chip. Today the app takes Windows' default adapter, which on such laptops is often the integrated chip, so NVENC fails there even when an NVIDIA chip is present.
- **Diagnosable:** the window and the log say which encoder is in use. When an encoder's stream breaks the goggles' rules, the app says so in plain words instead of showing a black picture in the goggles.

## Non-goals

- **Encoding on the processor** (x264, OpenH264, or Microsoft's software H.264 MFT): dropped in the approach choice. It may come later as a last resort.
- **AMD's AMF and Intel's oneVPL SDKs directly:** these give full control, but nobody here can run them.
- **Choosing an encoder in the window:** the choice is automatic. Developers can force one from the command line (below).
- **Linux:** a separate part, later.

## Anti-goals (a failure even if it technically works)

- NVIDIA users get a worse picture, more delay, or a different encoder than today.
- Frames leave the graphics card: a CPU copy per frame at 1080p and 100 fps costs delay.
- On an unsupported card, the goggles stay black with no explanation.

## Constraints

- **Testing:** the owner's PC has one graphics card (RTX 3080, driver 610.88) and a Xeon E5-2673 v3 without integrated graphics. The MF path can therefore only be run on NVIDIA's MF encoder ("NVIDIA H.264 Encoder MFT", registered here as a hardware MFT). AMD and Intel stay **untested** until a user tries them. The same applies to the dual-chip laptop case.
- **Stream rules, the same for every encoder** (from the DJI app's stream and the part 1 findings; NVENC already meets them):
  - H.264 Baseline profile, 1920×1080 (coded 1088 with cropping), progressive;
  - one reference frame (more starved the goggles' decoder and stalled them after minutes);
  - one slice per frame, no B-frames, CAVLC;
  - SPS and PPS before every IDR;
  - IDRs only when the sender asks (the GOP is infinite; `stream::idr_due` and loss recovery schedule them);
  - CBR with about a one-frame buffer, and every access unit at most `MAX_FRAME` (56,000 bytes). Larger ones are dropped by the sender (`flow.decide`), costing a stutter and an IDR.
- **Windows:** 10 2004 or newer, so `MFTEnum2` with an adapter LUID is available. GPL-3.0-or-later; no new dependencies beyond more `windows` crate features.

## Approaches considered

- **A. Media Foundation as the general path, NVENC kept for NVIDIA (chosen by the owner).** One extra code path covers Intel, AMD and NVIDIA's MF encoder, and frames stay on the GPU (D3D11 textures go straight in). It can be built and tested here on NVIDIA's MF encoder. The trade-off is less control than NVENC: each vendor honours the settings differently, and the goggles are strict. The design answers that by checking the output against the stream rules instead of trusting the settings.
- **B. AMD's AMF and Intel's oneVPL directly.** The most control, but two separate pieces of work, neither of which can run here even once. Dropped.
- **C. Encoding on the processor.** Testable anywhere. But the goggles need one slice per frame, which keeps the encoder on one core, so it is likely capped near 60 fps at 1080p, with more delay and a softer picture. Dropped for now.

## Design

### Picking the graphics chip

The shared D3D11 device (`d3d::create_device`) is created on the high-performance adapter: `IDXGIFactory6::EnumAdapterByGpuPreference(0, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE)`. If that fails, it falls back to today's default adapter. Capture, conversion and encoding keep sharing that one device. On a dual-chip laptop, Windows Graphics Capture then copies frames across from the chip that drives the display. That copy is untested here (single GPU).

### Picking the encoder

The order is:

1. **NVENC**, if the adapter's vendor is NVIDIA (PCI vendor ID 0x10DE) and NVENC opens.
2. **Otherwise the adapter's first hardware MF H.264 encoder.** Found with `MFTEnum2`, category video encoder, `MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER`, input NV12, output H.264, attribute `MFT_ENUM_ADAPTER_LUID` set to the device's adapter.
3. **If neither works:** the status error reads "No hardware H.264 encoder found on <adapter name>". When NVENC failed for its own reason, that reason is included.

The sender sees a single `Encoder` with today's interface: `encode(nv12, force_idr) -> AU`, plus `name()`. The developer CLI gains `--encoder auto|nvenc|mf` (default auto), so the MF path can be forced on NVIDIA for testing. The app window always uses auto.

### The MF encoder

- **Feeding frames from the GPU:**
  - `MFStartup` once per process;
  - an `IMFDXGIDeviceManager` around the shared device, handed over with `MFT_MESSAGE_SET_D3D_MANAGER`;
  - input samples built with `MFCreateDXGISurfaceBuffer` on the converter's NV12 texture, with sample time and duration set.
- **Hardware MFTs are asynchronous:** unlock with `MF_TRANSFORM_ASYNC_UNLOCK` and drive them through their event queue (`METransformNeedInput` and `METransformHaveOutput`). To the sender, `encode` stays one frame in, one access unit out: feed, then wait up to 100 ms for that frame's output.
  - If an encoder holds a frame back (it asks for more input before giving output), `encode` returns an empty AU for that tick, and the sender sends nothing and counts nothing. The extra frame of delay shows in the window's delay figure.
  - A wait past 100 ms is an error, reported like other encoder errors.
- **Settings:**
  - output type first: H.264, 1920×1080, frame rate, bitrate, progressive, `MF_MT_MPEG2_PROFILE` Baseline; then the NV12 input type;
  - through `ICodecAPI`: low-latency mode on, CBR, mean bitrate, buffer size of one frame (bitrate / fps), B-frames 0, max reference frames 1, CABAC off, one slice, and a GOP as long as the encoder allows;
  - `CODECAPI_AVEncVideoForceKeyFrame` set before a frame when the sender asks for an IDR.
  - A setting the encoder doesn't support is logged and skipped. The output check below is what decides.
- **Output check:** a pure function in `crates/goggles/src/h264.rs` checks an access unit against the stream rules: Baseline profile (`profile_idc` 66, whatever the constraint flags), at most one reference frame, 1920×1080, and exactly one slice NAL (type 1 or 5). It runs on every IDR (the SPS is parsed there) and on the first P frame.
  - A failure stops the run with an error naming the rule, for example "this graphics card's encoder makes 3 reference frames; the goggles need 1". This is exactly what an AMD or Intel user's log or screenshot should tell us. The engine retries every second, as it does after any failed start, and the error stays on screen.
  - At runtime the check runs on the MF path only, so NVIDIA's proven path is untouched. A test checks that NVENC's output passes it too.
- **Making the stream fit:**
  - if an IDR comes without SPS and PPS, the last ones seen are put in front. They come from the first IDR or from the output type's `MF_MT_MPEG_SEQUENCE_HEADER`;
  - if a requested IDR doesn't arrive within 5 frames, it's logged once per run, since loss recovery depends on it.

### What the pilot sees

- **The window:** the Advanced section shows "Encoder: NVIDIA NVENC" or "Encoder: <the MF encoder's friendly name>". Status errors appear on the streaming line, as today.
- **The log:** every line gets the encoder's name, so a user's `log.txt` answers "which encoder?".
- **README and release notes:** "a graphics card with a hardware H.264 encoder: NVIDIA (tested), AMD and Intel (should work, untested; please report)", with the log path to attach.

### Verification

- **Automated, on this PC:**
  - the stream-rules check on known good and bad parameter sets, including DJI's SPS from the notes and one with 3 reference frames;
  - the MF encoder on NVIDIA's MFT: the first AU is an IDR with SPS and PPS; the SPS says Baseline, 1 reference frame and 1920×1080; one slice per frame; a forced IDR gives an IDR; 120 unforced frames contain no IDR; at 25 Mbit/s and 100 fps, on content that changes every frame, every AU is within `MAX_FRAME`, as with NVENC on the same content; 20 open/close cycles don't leak (GeForce caps open encoder sessions);
  - adapter choice: the device is on the high-performance adapter, and the encoder-order logic is a pure function with tests.
- **With the goggles, on this PC:** `--encoder mf` streams a window and a whole screen. Check that the picture appears, that a replug recovers, and compare delay and oversize counts with NVENC over the same 60 s. Then the app normally (NVENC) as a regression check.
- **AMD, Intel, dual-chip laptops:** untested. The next release (0.3.0) says so and asks for reports with the log.

## Left to the builder

- Module layout: `mf.rs` beside `nvenc/`, and the shape of the `Encoder` enum.
- How each `ICodecAPI` setting is applied and logged.
- Event-loop details of the async MFT.
- The exact wording of the window line, within the copy rules of the app design.
- The exact log format.
