//! Windows' hardware H.264 encoder (Media Foundation): what AMD and Intel cards encode with, and NVIDIA's
//! fallback when NVENC can't open. Hardware encoders are asynchronous (they report through events); to
//! the sender it's still one frame in, one access unit out. Each vendor honours the settings differently,
//! so the output is checked against the goggles' stream rules instead of trusting them.
use crate::convert::{OUT_H, OUT_W};
use crate::d3d::{AdapterInfo, adapter_info};
use crate::nvenc::EncoderSettings;
use goggles::h264::{ParamSets, goggles_rules, is_idr_au};
use std::mem::ManuallyDrop;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::Once;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{E_NOTIMPL, LUID, VARIANT_BOOL};
use windows::Win32::Graphics::Direct3D11::{ID3D11Device, ID3D11Texture2D};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree};
use windows::Win32::System::Variant::{VARENUM, VARIANT, VARIANT_0_0_0, VT_BOOL, VT_UI4};
use windows::core::{GUID, Interface, PWSTR, Ref, implement};

/// The first frame's bitrate. With no history the rate control made the first keyframe about twice the
/// goggles' limit (97 KB on detailed content at 25 Mbit/s); later ones fit (45 KB, as NVENC's).
const FIRST_FRAME_BITS: u32 = 3_000_000;
/// How long one frame may take; hardware encoders need a few milliseconds.
const FRAME_TIMEOUT: Duration = Duration::from_millis(100);
const NEED_INPUT: u32 = METransformNeedInput.0 as u32;
const HAVE_OUTPUT: u32 = METransformHaveOutput.0 as u32;

type Event = windows::core::Result<IMFMediaEvent>;

/// A Media Foundation object used from another thread: they live in the free-threaded (MTA) apartment
/// and are safe to call from any thread, which the generated COM types don't claim.
struct Mta<T>(T);
unsafe impl<T> Send for Mta<T> {}
unsafe impl<T> Sync for Mta<T> {}

/// Passes the encoder's next event to the sender's thread (Media Foundation calls it on its own thread).
#[implement(IMFAsyncCallback)]
struct EventCallback {
    events: Mta<IMFMediaEventGenerator>,
    tx: Sender<Mta<Event>>,
}

impl IMFAsyncCallback_Impl for EventCallback_Impl {
    fn GetParameters(&self, _flags: *mut u32, _queue: *mut u32) -> windows::core::Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn Invoke(&self, result: Ref<IMFAsyncResult>) -> windows::core::Result<()> {
        let event = unsafe { self.events.0.EndGetEvent(result.ok()?) };
        let _ = self.tx.send(Mta(event));
        Ok(())
    }
}

/// Shuts the encoder's hardware session down however MfEncoder ends, setup failures included (Microsoft
/// asks this of asynchronous encoders made through IMFActivate); retries every second must not pile up.
struct Activated(IMFActivate);

impl Drop for Activated {
    fn drop(&mut self) {
        unsafe {
            let _ = self.0.ShutdownObject();
        }
    }
}

/// Whether a requested keyframe came. The GOP is endless, so an encoder that ignores the requests could
/// never recover from a lost frame: after 5 frames it is overdue, the run ends with that error, and the
/// engine starts a new encoder, whose first frame is a keyframe.
#[derive(Default)]
struct KeyframeWatch(Option<u32>);

impl KeyframeWatch {
    fn asked(&mut self) {
        self.0.get_or_insert(0);
    }

    fn frame(&mut self, idr: bool) -> Result<(), ()> {
        if idr {
            self.0 = None;
        } else if let Some(n) = &mut self.0 {
            *n += 1;
            if *n >= 5 {
                return Err(());
            }
        }
        Ok(())
    }
}

pub struct MfEncoder {
    mft: IMFTransform,
    codec: ICodecAPI,
    events: IMFMediaEventGenerator,
    callback: IMFAsyncCallback,
    rx: Receiver<Mta<Event>>,
    /// An event request is out (its event may already be in `rx`).
    waiting: bool,
    /// Frames the encoder has asked for and not yet got.
    need_input: u32,
    /// Output samples come from the encoder; otherwise from us, this big.
    provides_samples: bool,
    sample_size: u32,
    params: ParamSets,
    checked_p: bool,
    keyframes: KeyframeWatch,
    frame: i64,
    frame_100ns: i64,
    /// The bitrate to go back to once the first frame is out (see FIRST_FRAME_BITS).
    full_bits: Option<u32>,
    name: String,
    _manager: IMFDXGIDeviceManager,
    _activate: Activated, // last: dropped after everything else
}

impl MfEncoder {
    pub fn new(device: &ID3D11Device, s: &EncoderSettings) -> Result<MfEncoder, String> {
        static STARTUP: Once = Once::new();
        // mfplat.dll is delay-loaded (build.rs): Windows N lacks it without the Media Feature Pack, and the
        // first Media Foundation call would then crash the app instead of failing
        if unsafe { windows::Win32::System::LibraryLoader::LoadLibraryW(windows::core::w!("mfplat.dll")) }.is_err() {
            return Err("Windows' media features are missing (on Windows N editions: install the Media Feature Pack)".into());
        }
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED); // already on for the engine's thread; tests too
        }
        STARTUP.call_once(|| unsafe {
            let _ = MFStartup(MF_VERSION, MFSTARTUP_FULL); // once per process, never shut down
        });
        let activate = Activated(find(&adapter_info(device)?)?);
        let name = friendly_name(&activate.0).unwrap_or_else(|| "Windows H.264 encoder".into());
        let fail = |what: &str| {
            let name = name.clone();
            let what = what.to_string();
            move |e: windows::core::Error| format!("{name}: {what}: {e}")
        };
        let mft: IMFTransform = unsafe { activate.0.ActivateObject() }.map_err(fail("can't start"))?;
        let attrs = unsafe { mft.GetAttributes() }.map_err(fail("no attributes"))?;
        if unsafe { attrs.GetUINT32(&MF_TRANSFORM_ASYNC) }.unwrap_or(0) == 0 {
            return Err(format!("{name} isn't asynchronous, as hardware encoders are"));
        }
        let manager = unsafe {
            attrs.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1).map_err(fail("can't unlock"))?;
            let _ = attrs.SetUINT32(&MF_LOW_LATENCY, 1);
            let (mut token, mut manager) = (0, None);
            MFCreateDXGIDeviceManager(&mut token, &mut manager).map_err(fail("no device manager"))?;
            let manager = manager.unwrap();
            manager.ResetDevice(device, token).map_err(fail("can't share the device"))?;
            mft.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, manager.as_raw() as usize).map_err(fail("won't take GPU frames"))?;
            manager
        };
        let codec: ICodecAPI = mft.cast().map_err(fail("has no settings (ICodecAPI)"))?;
        settings(&codec, &name, s);
        let bits = s.kbps * 1000;
        let lowered = bits > FIRST_FRAME_BITS
            && unsafe { codec.SetValue(&CODECAPI_AVEncCommonMeanBitRate, &ui4(FIRST_FRAME_BITS)) }.is_ok();
        set_types(&mft, s).map_err(fail("can't be set to 1920×1080 H.264 Baseline"))?;

        let info = unsafe { mft.GetOutputStreamInfo(0) }.map_err(fail("no output stream"))?;
        let provides_samples =
            info.dwFlags & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0) as u32 != 0;
        let mut params = ParamSets::default();
        if let Some(header) = sequence_header(&mft) {
            params.remember_header(&header);
        }
        let events: IMFMediaEventGenerator = mft.cast().map_err(fail("has no events"))?;
        let (tx, rx) = channel();
        let callback: IMFAsyncCallback = EventCallback { events: Mta(events.clone()), tx }.into();
        unsafe {
            mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0).map_err(fail("won't start streaming"))?;
            mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0).map_err(fail("won't start streaming"))?;
        }
        Ok(MfEncoder {
            mft,
            codec,
            events,
            callback,
            rx,
            waiting: false,
            need_input: 0,
            provides_samples,
            sample_size: info.cbSize.max(OUT_W * OUT_H * 3 / 2),
            params,
            checked_p: false,
            keyframes: KeyframeWatch::default(),
            frame: 0,
            frame_100ns: 10_000_000 / s.fps as i64,
            full_bits: lowered.then_some(bits),
            name,
            _manager: manager,
            _activate: activate,
        })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// One frame of the 1920x1080 NV12 texture as an Annex-B access unit: one frame in, one out, as the
    /// sender's timing needs. (Holding frames back isn't supported: a lost frame there went unnoticed.)
    pub fn encode(&mut self, nv12: &ID3D11Texture2D, force_idr: bool) -> Result<Vec<u8>, String> {
        let deadline = Instant::now() + FRAME_TIMEOUT;
        if force_idr {
            unsafe {
                let _ = self.codec.SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &ui4(1));
            }
            self.keyframes.asked();
        }
        while self.need_input == 0 {
            match self.next_event(deadline)? {
                Some(NEED_INPUT) => self.need_input += 1,
                Some(HAVE_OUTPUT) => return Err(format!("{}: gave out a frame before taking one", self.name)),
                Some(_) => {}
                None => return Err(format!("{}: the encoder didn't ask for a frame within 100 ms", self.name)),
            }
        }
        self.feed(nv12)?;
        self.need_input -= 1;
        loop {
            match self.next_event(deadline)? {
                Some(HAVE_OUTPUT) => {
                    let raw = self.take_output()?;
                    if !raw.is_empty() {
                        return self.finish(raw);
                    } // no output after all (it wants more input): wait for the next one
                }
                Some(NEED_INPUT) => self.need_input += 1,
                Some(_) => {}
                None => return Err(format!("{}: the encoder gave no frame within 100 ms", self.name)),
            }
        }
    }

    /// The encoder's next event type, or None when `until` passes first.
    fn next_event(&mut self, until: Instant) -> Result<Option<u32>, String> {
        if !self.waiting {
            unsafe { self.events.BeginGetEvent(&self.callback, None) }.map_err(|e| format!("{}: no events: {e}", self.name))?;
            self.waiting = true;
        }
        let event = match self.rx.recv_timeout(until.saturating_duration_since(Instant::now())) {
            Ok(Mta(event)) => event,
            Err(RecvTimeoutError::Timeout) => return Ok(None),
            Err(RecvTimeoutError::Disconnected) => return Err(format!("{}: its events stopped", self.name)),
        };
        self.waiting = false;
        let err = |e: windows::core::Error| format!("{}: {e}", self.name);
        let event = event.map_err(err)?;
        unsafe { event.GetStatus() }.map_err(err)?.ok().map_err(err)?; // an error event carries a failing status
        unsafe { event.GetType() }.map(Some).map_err(err)
    }

    fn feed(&mut self, nv12: &ID3D11Texture2D) -> Result<(), String> {
        let time = self.frame * self.frame_100ns;
        self.frame += 1;
        let sample = || -> windows::core::Result<IMFSample> {
            unsafe {
                let buffer = MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, nv12, 0, false)?;
                if let Ok(b2) = buffer.cast::<IMF2DBuffer>() {
                    buffer.SetCurrentLength(b2.GetContiguousLength()?)?; // some encoders read the length
                }
                let sample = MFCreateSample()?;
                sample.AddBuffer(&buffer)?;
                sample.SetSampleTime(time)?;
                sample.SetSampleDuration(self.frame_100ns)?;
                Ok(sample)
            }
        };
        sample()
            .and_then(|sample| unsafe { self.mft.ProcessInput(0, &sample, 0) })
            .map_err(|e| format!("{}: a frame was refused: {e}", self.name))
    }

    fn take_output(&mut self) -> Result<Vec<u8>, String> {
        let err = |e: windows::core::Error| format!("{}: no frame out: {e}", self.name);
        for _ in 0..2 {
            let ours = if self.provides_samples { None } else { Some(new_sample(self.sample_size).map_err(err)?) };
            let mut out = [MFT_OUTPUT_DATA_BUFFER { dwStreamID: 0, pSample: ManuallyDrop::new(ours), dwStatus: 0, pEvents: ManuallyDrop::new(None) }];
            let mut status = 0;
            let result = unsafe { self.mft.ProcessOutput(0, &mut out, &mut status) };
            let sample = unsafe { ManuallyDrop::take(&mut out[0].pSample) };
            unsafe { ManuallyDrop::drop(&mut out[0].pEvents) };
            match result {
                Ok(()) => return sample_bytes(&sample.ok_or_else(|| format!("{}: an empty output", self.name))?).map_err(err),
                // the encoder settled its output type: take it as offered, then ask again
                Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => unsafe {
                    let t = self.mft.GetOutputAvailableType(0, 0).map_err(err)?;
                    self.mft.SetOutputType(0, &t, 0).map_err(err)?;
                    if let Some(header) = sequence_header(&self.mft) {
                        self.params.remember_header(&header);
                    }
                },
                Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(Vec::new()),
                Err(e) => return Err(err(e)),
            }
        }
        Err(format!("{}: its output type keeps changing", self.name))
    }

    /// SPS/PPS repair, the stream-rules check (every IDR and the first P frame), and the keyframe watch.
    fn finish(&mut self, raw: Vec<u8>) -> Result<Vec<u8>, String> {
        if let Some(bits) = self.full_bits.take() {
            unsafe {
                let _ = self.codec.SetValue(&CODECAPI_AVEncCommonMeanBitRate, &ui4(bits));
            }
        }
        let au = self.params.fill(&raw);
        let idr = is_idr_au(&au);
        if idr || !self.checked_p {
            goggles_rules(&au).map_err(|e| e.replacen("the encoder", &self.name, 1))?;
            self.checked_p |= !idr;
        }
        self.keyframes.frame(idr).map_err(|()| format!("{} ignores keyframe requests, which the goggles need: restarting it", self.name))?;
        Ok(au)
    }
}

impl Drop for MfEncoder {
    fn drop(&mut self) {
        unsafe {
            let _ = self.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
            let _ = self.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0);
            let _ = self.mft.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, 0);
            // ends a pending event request (the callback then lets go of the encoder) and the GPU session
            if let Ok(s) = self.mft.cast::<IMFShutdown>() {
                let _ = s.Shutdown();
            }
        }
    }
}

/// The adapter's first hardware H.264 encoder that takes NV12.
fn find(adapter: &AdapterInfo) -> Result<IMFActivate, String> {
    let none = || format!("no hardware H.264 encoder on {}", adapter.name);
    unsafe {
        let mut attrs = None;
        MFCreateAttributes(&mut attrs, 1).map_err(|e| e.to_string())?;
        let attrs = attrs.unwrap();
        let luid = std::slice::from_raw_parts((&adapter.luid as *const LUID).cast::<u8>(), size_of::<LUID>());
        attrs.SetBlob(&MFT_ENUM_ADAPTER_LUID, luid).map_err(|e| e.to_string())?;
        let input = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: MFVideoFormat_NV12 };
        let output = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: MFVideoFormat_H264 };
        let (mut list, mut n) = (std::ptr::null_mut(), 0u32);
        let flags = MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER;
        MFTEnum2(MFT_CATEGORY_VIDEO_ENCODER, flags, Some(&input), Some(&output), &attrs, &mut list, &mut n)
            .map_err(|e| format!("{}: {e}", none()))?;
        if list.is_null() {
            return Err(none());
        }
        let all: Vec<Option<IMFActivate>> = (0..n as usize).map(|i| std::ptr::read(list.add(i))).collect();
        CoTaskMemFree(Some(list.cast_const().cast()));
        all.into_iter().flatten().next().ok_or_else(none)
    }
}

fn friendly_name(activate: &IMFActivate) -> Option<String> {
    unsafe {
        let (mut p, mut len) = (PWSTR::null(), 0);
        activate.GetAllocatedString(&MFT_FRIENDLY_NAME_Attribute, &mut p, &mut len).ok()?;
        let name = p.to_string().ok();
        CoTaskMemFree(Some(p.0.cast_const().cast()));
        name
    }
}

/// The goggles' stream settings. One the encoder doesn't take is logged and skipped: the output check decides.
fn settings(codec: &ICodecAPI, name: &str, s: &EncoderSettings) {
    let set = |what: &str, key: &GUID, value: VARIANT| {
        let ok = unsafe { codec.IsSupported(key).is_ok() && codec.SetValue(key, &value).is_ok() };
        if !ok {
            out!("{name}: the encoder doesn't take {what}");
        }
        ok
    };
    let bits = s.kbps * 1000;
    set("low-latency mode", &CODECAPI_AVLowLatencyMode, boolean(true));
    set("CBR", &CODECAPI_AVEncCommonRateControlMode, ui4(eAVEncCommonRateControlMode_CBR.0 as u32));
    set("the bitrate", &CODECAPI_AVEncCommonMeanBitRate, ui4(bits));
    // in bytes: given in bits it was 8 frames, and frames came out up to 150 KB (the goggles take 56 KB)
    set("a one-frame buffer", &CODECAPI_AVEncCommonBufferSize, ui4(bits / s.fps / 8));
    set("a B-frame count of 0", &CODECAPI_AVEncMPVDefaultBPictureCount, ui4(0));
    set("one reference frame", &CODECAPI_AVEncVideoMaxNumRefFrame, ui4(1));
    set("CAVLC", &CODECAPI_AVEncH264CABACEnable, boolean(false));
    // one slice: slices by macroblock rows, as many rows as the picture has
    if set("slices by rows", &CODECAPI_AVEncSliceControlMode, ui4(2)) {
        set("one slice", &CODECAPI_AVEncSliceControlSize, ui4(OUT_H.div_ceil(16)));
    }
    // IDRs only when the sender asks: the longest GOP the encoder takes
    let gop = [u32::MAX, 0xFFFF, 3000].into_iter().find(|&g| unsafe { codec.SetValue(&CODECAPI_AVEncMPVGOPSize, &ui4(g)).is_ok() });
    if gop.is_none() {
        out!("{name}: the encoder doesn't take a long GOP");
    }
}

fn set_types(mft: &IMFTransform, s: &EncoderSettings) -> windows::core::Result<()> {
    let pack = |hi: u32, lo: u32| (hi as u64) << 32 | lo as u64;
    let video = |subtype: &GUID| -> windows::core::Result<IMFMediaType> {
        unsafe {
            let t = MFCreateMediaType()?;
            t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            t.SetGUID(&MF_MT_SUBTYPE, subtype)?;
            t.SetUINT64(&MF_MT_FRAME_SIZE, pack(OUT_W, OUT_H))?;
            t.SetUINT64(&MF_MT_FRAME_RATE, pack(s.fps, 1))?;
            t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack(1, 1))?;
            t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            Ok(t)
        }
    };
    unsafe {
        let out = video(&MFVideoFormat_H264)?;
        out.SetUINT32(&MF_MT_AVG_BITRATE, s.kbps * 1000)?;
        out.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_Base.0 as u32)?;
        mft.SetOutputType(0, &out, 0)?; // encoders take the output type first
        mft.SetInputType(0, &video(&MFVideoFormat_NV12)?, 0)
    }
}

/// SPS and PPS from the output type, when the encoder puts them there.
fn sequence_header(mft: &IMFTransform) -> Option<Vec<u8>> {
    unsafe {
        let t = mft.GetOutputCurrentType(0).ok()?;
        let mut header = vec![0; t.GetBlobSize(&MF_MT_MPEG_SEQUENCE_HEADER).ok()? as usize];
        t.GetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &mut header, None).ok()?;
        Some(header)
    }
}

fn new_sample(size: u32) -> windows::core::Result<IMFSample> {
    unsafe {
        let sample = MFCreateSample()?;
        sample.AddBuffer(&MFCreateMemoryBuffer(size)?)?;
        Ok(sample)
    }
}

fn sample_bytes(sample: &IMFSample) -> windows::core::Result<Vec<u8>> {
    unsafe {
        let buffer = sample.ConvertToContiguousBuffer()?;
        let (mut p, mut len) = (std::ptr::null_mut(), 0);
        buffer.Lock(&mut p, None, Some(&mut len))?;
        let bytes = std::slice::from_raw_parts(p, len as usize).to_vec();
        buffer.Unlock()?;
        Ok(bytes)
    }
}

fn variant(vt: VARENUM, fill: impl FnOnce(&mut VARIANT_0_0_0)) -> VARIANT {
    let mut v: VARIANT = unsafe { std::mem::zeroed() };
    unsafe {
        let inner = &mut *v.Anonymous.Anonymous;
        inner.vt = vt;
        fill(&mut inner.Anonymous);
    }
    v
}

fn ui4(n: u32) -> VARIANT {
    variant(VT_UI4, |u| u.ulVal = n)
}

fn boolean(b: bool) -> VARIANT {
    variant(VT_BOOL, |u| u.boolVal = VARIANT_BOOL(if b { -1 } else { 0 }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::convert::Converter;
    use crate::nvenc::EncoderSettings;
    use goggles::duml::MAX_FRAME;
    use goggles::h264::{goggles_rules, is_idr_au, nal_type, parse_sps, split_nals};
    use windows::Win32::Graphics::Direct3D11::{ID3D11Device, ID3D11Texture2D};

    fn setup() -> (ID3D11Device, Converter, MfEncoder) {
        let device = crate::d3d::create_device().unwrap();
        let conv = Converter::new(&device).unwrap();
        let enc = MfEncoder::new(&device, &EncoderSettings { fps: 100, kbps: 25_000 }).unwrap();
        (device, conv, enc)
    }

    fn frame(device: &ID3D11Device, conv: &mut Converter, seed: u32) -> ID3D11Texture2D {
        conv.convert(&crate::d3d::blocks_bgra(device, seed), 1920, 1080).unwrap().clone()
    }

    /// The first access unit out of a new encoder: one frame in, one out.
    fn first_au(enc: &mut MfEncoder, nv12: &ID3D11Texture2D) -> Vec<u8> {
        let au = enc.encode(nv12, true).unwrap();
        assert!(!au.is_empty(), "no access unit for the first frame");
        au
    }

    #[test]
    fn mf_first_frame_is_an_idr_with_parameter_sets() {
        let (device, mut conv, mut enc) = setup();
        let au = first_au(&mut enc, &frame(&device, &mut conv, 0));
        assert!(is_idr_au(&au));
        let nals = split_nals(&au);
        assert!(nals.iter().any(|n| nal_type(n) == 8), "no PPS");
        let sps = parse_sps(nals.iter().find(|n| nal_type(n) == 7).expect("no SPS")).unwrap();
        assert_eq!((sps.profile_idc, sps.num_ref_frames, sps.width, sps.height), (66, 1, 1920, 1080));
    }

    #[test]
    fn mf_frames_follow_the_goggles_rules() {
        let (device, mut conv, mut enc) = setup();
        first_au(&mut enc, &frame(&device, &mut conv, 0));
        for seed in 1..=120 {
            let au = enc.encode(&frame(&device, &mut conv, seed), false).unwrap();
            assert_eq!(goggles_rules(&au), Ok(()), "frame {seed}");
            assert!(au.len() <= MAX_FRAME, "frame {seed}: {} bytes", au.len());
        }
    }

    #[test]
    fn mf_keyframes_only_when_asked() {
        let (device, mut conv, mut enc) = setup();
        first_au(&mut enc, &frame(&device, &mut conv, 0));
        for seed in 1..=120 {
            assert!(!is_idr_au(&enc.encode(&frame(&device, &mut conv, seed), false).unwrap()), "an IDR nobody asked for at {seed}");
        }
        let idr = (0..5).any(|i| is_idr_au(&enc.encode(&frame(&device, &mut conv, 200 + i), i == 0).unwrap()));
        assert!(idr, "a requested IDR didn't come within 5 frames");
    }

    #[test]
    fn mf_reopens_without_leaking() {
        // GeForce caps the encoder sessions open at once: a leak fails within the cycles
        let device = crate::d3d::create_device().unwrap();
        let mut conv = Converter::new(&device).unwrap();
        let nv12 = frame(&device, &mut conv, 0);
        for cycle in 0..20 {
            let mut enc = MfEncoder::new(&device, &EncoderSettings { fps: 100, kbps: 25_000 }).unwrap_or_else(|e| panic!("cycle {cycle}: {e}"));
            for i in 0..3 {
                enc.encode(&nv12, i == 0).unwrap();
            }
        }
    }

    #[test]
    fn mf_keyframes_fit_on_detailed_content() {
        // NVIDIA's MFT ignores the one-frame buffer for keyframes: on a video they came out 60-150 KB, over
        // the goggles' limit, and every one was dropped (the picture froze). 16-pixel detail reproduces it.
        let device = crate::d3d::create_device().unwrap();
        let mut conv = Converter::new(&device).unwrap();
        let mut enc = MfEncoder::new(&device, &EncoderSettings { fps: 100, kbps: 25_000 }).unwrap();
        let mut keyframes = Vec::new();
        for seed in 0..40 {
            let nv12 = conv.convert(&crate::d3d::blocks_bgra_sized(&device, seed, 16), 1920, 1080).unwrap().clone();
            let au = enc.encode(&nv12, seed % 10 == 0).unwrap();
            if is_idr_au(&au) {
                keyframes.push(au.len());
            } else {
                assert!(au.len() <= MAX_FRAME, "P frame {seed}: {} bytes", au.len());
            }
        }
        assert_eq!(keyframes.len(), 4, "{keyframes:?}");
        assert!(keyframes.iter().all(|&n| n <= MAX_FRAME), "keyframes {keyframes:?} over {MAX_FRAME}");
    }

    #[test]
    fn a_keyframe_request_must_be_answered_within_5_frames() {
        // the GOP is endless: an encoder that ignores requests can never recover from a lost frame
        let mut w = KeyframeWatch::default();
        assert!((0..10).all(|_| w.frame(false).is_ok()), "nothing asked: nothing overdue");
        w.asked();
        assert!((0..4).all(|_| w.frame(false).is_ok()));
        assert!(w.frame(false).is_err(), "5 frames without the keyframe");
        let mut w = KeyframeWatch::default();
        w.asked();
        w.frame(false).unwrap();
        w.frame(true).unwrap();
        assert!((0..10).all(|_| w.frame(false).is_ok()), "answered: the watch is off");
    }

    #[test]
    fn mf_has_a_name() {
        let (_, _, enc) = setup();
        assert!(!enc.name().is_empty() && !enc.name().starts_with('{'), "{:?}", enc.name());
    }
}
