//! NVENC fed D3D11 NV12 textures, with the goggles' stream settings (spec "Stream"):
//! H.264 Baseline, 1920x1080, one reference frame, one slice, no B-frames, SPS/PPS before every IDR,
//! CBR with a one-frame VBV, IDRs only when asked (the sender schedules them). Synchronous: one frame in, one AU out.
mod guids;
#[allow(non_camel_case_types, non_snake_case, non_upper_case_globals, dead_code, unused_imports, clippy::all)]
mod sys;

use crate::convert::{OUT_H, OUT_W};
use guids::*;
use std::ffi::c_void;
use std::ptr::null_mut;
use sys::*;
use windows::Win32::Graphics::Direct3D11::{ID3D11Device, ID3D11Texture2D};
use windows::core::Interface;

#[derive(Clone, Copy)]
pub struct EncoderSettings {
    pub fps: u32,
    pub kbps: u32,
}

pub struct Encoder {
    api: NV_ENCODE_API_FUNCTION_LIST,
    enc: *mut c_void,
    bitstream: NV_ENC_OUTPUT_PTR,
    /// The registered input texture: the converter's output, which never changes.
    registered: Option<(ID3D11Texture2D, NV_ENC_REGISTERED_PTR)>,
    frame: u64,
    _device: ID3D11Device, // NVENC holds a raw pointer to it
    _lib: libloading::Library,
}

/// An NVENC call's status as a Result, with the encoder's own error text when there is one.
macro_rules! call {
    ($self_api:expr, $enc:expr, $f:ident ( $($arg:expr),* )) => {{
        let status = unsafe { ($self_api.$f.expect(stringify!($f)))($($arg),*) };
        if status == NV_ENC_SUCCESS {
            Ok(())
        } else {
            // only with a session: FFmpeg never asks for the error string of a null encoder
            let detail = unsafe { $self_api.nvEncGetLastErrorString.filter(|_| !$enc.is_null()).map(|f| f($enc)) }
                .filter(|p| !p.is_null())
                .map(|p| unsafe { std::ffi::CStr::from_ptr(p) }.to_string_lossy().into_owned())
                .unwrap_or_default();
            Err(format!("NVENC {} failed: status {status} {detail}", stringify!($f)))
        }
    }};
}

impl Encoder {
    pub fn new(device: &ID3D11Device, s: EncoderSettings) -> Result<Encoder, String> {
        let lib = unsafe { libloading::Library::new("nvEncodeAPI64.dll") }
            .map_err(|e| format!("no NVIDIA encoder (nvEncodeAPI64.dll): an NVIDIA GPU and driver are needed ({e})"))?;
        unsafe {
            let max_version: libloading::Symbol<unsafe extern "C" fn(*mut u32) -> NVENCSTATUS> =
                lib.get(b"NvEncodeAPIGetMaxSupportedVersion").map_err(|e| e.to_string())?;
            let mut v = 0;
            max_version(&mut v);
            if (v >> 4, v & 0xF) < (NVENCAPI_MAJOR_VERSION, NVENCAPI_MINOR_VERSION) {
                return Err("NVIDIA driver too old: update to 531.61 or newer".into());
            }
        }
        let mut api: NV_ENCODE_API_FUNCTION_LIST = unsafe { std::mem::zeroed() };
        api.version = NV_ENCODE_API_FUNCTION_LIST_VER;
        unsafe {
            let create: libloading::Symbol<unsafe extern "C" fn(*mut NV_ENCODE_API_FUNCTION_LIST) -> NVENCSTATUS> =
                lib.get(b"NvEncodeAPICreateInstance").map_err(|e| e.to_string())?;
            if create(&mut api) != NV_ENC_SUCCESS {
                return Err("NVENC: NvEncodeAPICreateInstance failed".into());
            }
        }

        let mut open: NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS = unsafe { std::mem::zeroed() };
        open.version = NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS_VER;
        open.deviceType = NV_ENC_DEVICE_TYPE_DIRECTX;
        open.device = device.as_raw();
        open.apiVersion = NVENCAPI_VERSION;
        let mut enc = null_mut();
        call!(api, null_mut::<c_void>(), nvEncOpenEncodeSessionEx(&mut open, &mut enc))?;
        // from here on, Drop cleans up
        let mut me = Encoder { api, enc, bitstream: null_mut(), registered: None, frame: 0, _device: device.clone(), _lib: lib };

        let mut preset: NV_ENC_PRESET_CONFIG = unsafe { std::mem::zeroed() };
        preset.version = NV_ENC_PRESET_CONFIG_VER;
        preset.presetCfg.version = NV_ENC_CONFIG_VER;
        call!(me.api, enc, nvEncGetEncodePresetConfigEx(
            enc, NV_ENC_CODEC_H264_GUID, NV_ENC_PRESET_P1_GUID, NV_ENC_TUNING_INFO_ULTRA_LOW_LATENCY, &mut preset))?;
        let mut cfg = preset.presetCfg;
        // IDRs only when asked: the sender schedules them by clock time (stream::idr_due)
        let gop = u32::MAX; // NVENC_INFINITE_GOPLENGTH
        let bits = s.kbps * 1000;
        cfg.profileGUID = NV_ENC_H264_PROFILE_BASELINE_GUID;
        cfg.gopLength = gop;
        cfg.frameIntervalP = 1; // no B-frames
        cfg.rcParams.rateControlMode = NV_ENC_PARAMS_RC_CBR;
        cfg.rcParams.averageBitRate = bits;
        cfg.rcParams.maxBitRate = bits;
        cfg.rcParams.vbvBufferSize = bits / s.fps; // one frame
        cfg.rcParams.vbvInitialDelay = bits / s.fps;
        cfg.rcParams.set_zeroReorderDelay(1);
        cfg.rcParams.set_enableLookahead(0);
        let h264 = unsafe { &mut cfg.encodeCodecConfig.h264Config };
        h264.idrPeriod = gop;
        h264.maxNumRefFrames = 1; // as the app's stream; the goggles' decoder is set up for it
        h264.set_repeatSPSPPS(1);
        h264.set_outputAUD(0);
        h264.sliceMode = 3; // sliceModeData slices per picture
        h264.sliceModeData = 1;
        h264.level = NV_ENC_LEVEL_AUTOSELECT as u32;
        h264.entropyCodingMode = NV_ENC_H264_ENTROPY_CODING_MODE_CAVLC;

        let mut init: NV_ENC_INITIALIZE_PARAMS = unsafe { std::mem::zeroed() };
        init.version = NV_ENC_INITIALIZE_PARAMS_VER;
        init.encodeGUID = NV_ENC_CODEC_H264_GUID;
        init.presetGUID = NV_ENC_PRESET_P1_GUID;
        init.tuningInfo = NV_ENC_TUNING_INFO_ULTRA_LOW_LATENCY;
        (init.encodeWidth, init.encodeHeight) = (OUT_W, OUT_H);
        (init.darWidth, init.darHeight) = (OUT_W, OUT_H);
        (init.maxEncodeWidth, init.maxEncodeHeight) = (OUT_W, OUT_H);
        (init.frameRateNum, init.frameRateDen) = (s.fps, 1);
        init.enableEncodeAsync = 0;
        init.enablePTD = 1;
        init.encodeConfig = &mut cfg;
        call!(me.api, enc, nvEncInitializeEncoder(enc, &mut init))?;

        let mut bs: NV_ENC_CREATE_BITSTREAM_BUFFER = unsafe { std::mem::zeroed() };
        bs.version = NV_ENC_CREATE_BITSTREAM_BUFFER_VER;
        call!(me.api, enc, nvEncCreateBitstreamBuffer(enc, &mut bs))?;
        me.bitstream = bs.bitstreamBuffer;
        Ok(me)
    }

    /// One frame of the 1920x1080 NV12 texture as an Annex-B access unit.
    pub fn encode(&mut self, nv12: &ID3D11Texture2D, force_idr: bool) -> Result<Vec<u8>, String> {
        let (api, enc) = (self.api, self.enc);
        if self.registered.as_ref().is_none_or(|(t, _)| t != nv12) {
            self.unregister();
            let mut reg: NV_ENC_REGISTER_RESOURCE = unsafe { std::mem::zeroed() };
            reg.version = NV_ENC_REGISTER_RESOURCE_VER;
            reg.resourceType = NV_ENC_INPUT_RESOURCE_TYPE_DIRECTX;
            (reg.width, reg.height) = (OUT_W, OUT_H);
            reg.resourceToRegister = nv12.as_raw();
            reg.bufferFormat = NV_ENC_BUFFER_FORMAT_NV12;
            reg.bufferUsage = NV_ENC_INPUT_IMAGE;
            call!(api, enc, nvEncRegisterResource(enc, &mut reg))?;
            self.registered = Some((nv12.clone(), reg.registeredResource));
        }
        let mut map: NV_ENC_MAP_INPUT_RESOURCE = unsafe { std::mem::zeroed() };
        map.version = NV_ENC_MAP_INPUT_RESOURCE_VER;
        map.registeredResource = self.registered.as_ref().unwrap().1;
        call!(api, enc, nvEncMapInputResource(enc, &mut map))?;

        let mut pic: NV_ENC_PIC_PARAMS = unsafe { std::mem::zeroed() };
        pic.version = NV_ENC_PIC_PARAMS_VER;
        (pic.inputWidth, pic.inputHeight) = (OUT_W, OUT_H);
        pic.inputBuffer = map.mappedResource;
        pic.bufferFmt = map.mappedBufferFmt;
        pic.outputBitstream = self.bitstream;
        pic.pictureStruct = NV_ENC_PIC_STRUCT_FRAME;
        pic.inputTimeStamp = self.frame;
        if force_idr {
            pic.encodePicFlags = (NV_ENC_PIC_FLAG_FORCEIDR | NV_ENC_PIC_FLAG_OUTPUT_SPSPPS) as u32;
        }
        self.frame += 1;
        let encoded = call!(api, enc, nvEncEncodePicture(enc, &mut pic)).and_then(|()| {
            let mut lock: NV_ENC_LOCK_BITSTREAM = unsafe { std::mem::zeroed() };
            lock.version = NV_ENC_LOCK_BITSTREAM_VER;
            lock.outputBitstream = self.bitstream;
            call!(api, enc, nvEncLockBitstream(enc, &mut lock))?;
            let au = unsafe {
                std::slice::from_raw_parts(lock.bitstreamBufferPtr as *const u8, lock.bitstreamSizeInBytes as usize).to_vec()
            };
            call!(api, enc, nvEncUnlockBitstream(enc, self.bitstream))?;
            Ok(au)
        });
        call!(api, enc, nvEncUnmapInputResource(enc, map.mappedResource))?;
        encoded
    }

    fn unregister(&mut self) {
        if let Some((_, r)) = self.registered.take() {
            let _ = call!(self.api, self.enc, nvEncUnregisterResource(self.enc, r));
        }
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        self.unregister();
        if !self.bitstream.is_null() {
            let _ = call!(self.api, self.enc, nvEncDestroyBitstreamBuffer(self.enc, self.bitstream));
        }
        let _ = call!(self.api, self.enc, nvEncDestroyEncoder(self.enc));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::convert::Converter;
    use crate::d3d::{self, cleared_bgra};
    use goggles::h264::{app_layout, nal_type, parse_sps, split_nals};
    use windows::Win32::Graphics::Direct3D11::ID3D11Texture2D;

    fn types(au: &[u8]) -> Vec<u8> {
        split_nals(au).iter().map(|n| nal_type(n)).collect()
    }

    /// An encoder at the goggles' settings and a mid-grey 1080p NV12 frame.
    fn setup() -> (Encoder, ID3D11Texture2D) {
        d3d::init_process();
        let device = d3d::create_device().unwrap();
        let src = cleared_bgra(&device, 1920, 1080, [0.5, 0.5, 0.5, 1.0]);
        let nv12 = Converter::new(&device).unwrap().convert(&src, 1920, 1080).unwrap().clone();
        (Encoder::new(&device, EncoderSettings { fps: 100, kbps: 25_000 }).unwrap(), nv12)
    }

    #[test]
    fn a_device_nvenc_cannot_open_gives_an_error_not_a_crash() {
        use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_WARP;
        use windows::Win32::Graphics::Direct3D11::*;
        let mut warp = None; // Microsoft's software rasterizer: not an NVIDIA device
        unsafe {
            D3D11CreateDevice(None, D3D_DRIVER_TYPE_WARP, Default::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT, None,
                D3D11_SDK_VERSION, Some(&mut warp), None, None).unwrap();
        }
        let err = Encoder::new(&warp.unwrap(), EncoderSettings { fps: 100, kbps: 25_000 }).err().expect("must fail");
        assert!(err.contains("nvEncOpenEncodeSessionEx"), "{err}");
    }

    #[test]
    fn nvenc_frames_follow_the_goggles_rules() {
        // the baseline for the Media Foundation path (mf.rs): the same content, the same rules
        let device = d3d::create_device().unwrap();
        let mut conv = Converter::new(&device).unwrap();
        let mut enc = Encoder::new(&device, EncoderSettings { fps: 100, kbps: 25_000 }).unwrap();
        for seed in 0..=120 {
            let nv12 = conv.convert(&d3d::blocks_bgra(&device, seed), 1920, 1080).unwrap().clone();
            let au = app_layout(&enc.encode(&nv12, seed == 0).unwrap());
            assert_eq!(goggles::h264::goggles_rules(&au), Ok(()), "frame {seed}");
            assert!(au.len() <= goggles::duml::MAX_FRAME, "frame {seed}: {} bytes", au.len());
        }
    }

    #[test]
    fn nvenc_keyframes_fit_on_detailed_content() {
        // the baseline for mf_keyframes_fit_on_detailed_content: NVENC's one-frame buffer holds keyframes down
        let device = d3d::create_device().unwrap();
        let mut conv = Converter::new(&device).unwrap();
        let mut enc = Encoder::new(&device, EncoderSettings { fps: 100, kbps: 25_000 }).unwrap();
        for seed in 0..40 {
            let nv12 = conv.convert(&d3d::blocks_bgra_sized(&device, seed, 16), 1920, 1080).unwrap().clone();
            let au = app_layout(&enc.encode(&nv12, seed % 10 == 0).unwrap());
            assert!(au.len() <= goggles::duml::MAX_FRAME, "frame {seed}: {} bytes", au.len());
        }
    }

    #[test]
    fn first_frame_is_idr_with_app_settings() {
        let (mut enc, nv12) = setup();
        let au = app_layout(&enc.encode(&nv12, true).unwrap());
        assert_eq!(types(&au), [7, 8, 5]);
        let sps = parse_sps(split_nals(&au)[0]).unwrap();
        assert_eq!((sps.profile_idc, sps.num_ref_frames, sps.width, sps.height), (66, 1, 1920, 1080));
    }

    #[test]
    fn p_frames_then_forced_idr() {
        let (mut enc, nv12) = setup();
        enc.encode(&nv12, true).unwrap();
        for _ in 2..=4 {
            assert_eq!(types(&app_layout(&enc.encode(&nv12, false).unwrap())), [1]);
        }
        assert_eq!(types(&app_layout(&enc.encode(&nv12, true).unwrap())), [7, 8, 5]);
    }

    #[test]
    fn static_p_frames_are_small() {
        // repeats of a still picture must cost next to nothing
        let (mut enc, nv12) = setup();
        enc.encode(&nv12, true).unwrap();
        for _ in 2..=4 {
            let n = enc.encode(&nv12, false).unwrap().len();
            assert!(n < 2_000, "{n}-byte P frame");
        }
    }
}
