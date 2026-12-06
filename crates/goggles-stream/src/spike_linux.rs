//! SPIKE, throwaway (branch linux-spike, never merged): ScreenCast portal -> PipeWire DMA-BUF with explicit
//! sync -> EGL import -> GL blit to 1920x1080 -> NVENC (OpenGL input) -> the goggles. It answers Task 2 of
//! docs/superpowers/plans/2026-12-05-linux-part1-spike.md; part 2 builds the real path from what it shows.
//!
//! goggles-stream --spike [--monitor] [--seconds S] [--save FILE.h264] [--token FILE] [--fps N] [--kbps N]
//!                        [--no-goggles] [--shm]
#[allow(non_camel_case_types, non_snake_case, non_upper_case_globals, dead_code, unused_imports, clippy::all)]
#[path = "nvenc/sys.rs"]
mod sys;
#[allow(dead_code)]
#[path = "nvenc/guids.rs"]
mod guids;

use crate::usb;
use ashpd::desktop::PersistMode;
use ashpd::desktop::screencast::{CursorMode, Screencast, SelectSourcesOptions, SourceType};
use glow::HasContext;
use goggles::duml::MAX_FRAME;
use goggles::flow::FlowControl;
use goggles::h264::{app_layout, is_idr_au};
use goggles::session::Session;
use guids::*;
use khronos_egl as egl;
use pipewire as pw;
use pw::spa;
use spa::pod::{ChoiceValue, Object, Pod, Property, PropertyFlags, Value};
use spa::sys as spa_sys;
use spa::utils::{Choice, ChoiceEnum, ChoiceFlags, Fraction, Id, Rectangle, SpaTypes};
use std::cell::RefCell;
use std::ffi::c_void;
use std::io::Write;
use std::os::fd::{AsFd, BorrowedFd, RawFd};
use std::ptr::{null, null_mut};
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use sys::*;

const OUT_W: u32 = 1920;
const OUT_H: u32 = 1080;
const DRM_FORMAT_MOD_INVALID: u64 = 0x00ff_ffff_ffff_ffff;
const XRGB8888: u32 = u32::from_le_bytes(*b"XR24");
const ARGB8888: u32 = u32::from_le_bytes(*b"AR24");

/// Copied from convert.rs (Windows-only there): aspect-fit (sw x sh) into (dw x dh) as (x, y, w, h).
fn fit_rect(sw: u32, sh: u32, dw: u32, dh: u32) -> (u32, u32, u32, u32) {
    let (sw, sh, dw, dh) = (sw as u64, sh as u64, dw as u64, dh as u64);
    let (w, h) = if sw * dh >= dw * sh { (dw, sh * dw / sw) } else { (sw * dh / sh, dh) };
    let (w, h) = (w & !1, h & !1);
    ((((dw - w) / 2) & !1) as u32, (((dh - h) / 2) & !1) as u32, w as u32, h as u32)
}

/// Copied from stream.rs: IDRs at session up, 0.5 s and 1.5 s later, then every 15 s.
fn idr_due(since_ready: Duration, since_last_idr: Duration) -> bool {
    let last_idr_at = since_ready.saturating_sub(since_last_idr);
    let missed_repeat = [0.5, 1.5].iter().any(|&t| {
        let t = Duration::from_secs_f64(t);
        since_ready >= t && last_idr_at < t
    });
    missed_repeat || since_last_idr >= Duration::from_secs(15)
}

fn percentile(v: &mut [f64], p: f64) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(f64::total_cmp);
    v[((p / 100.0 * v.len() as f64).ceil() as usize).clamp(1, v.len()) - 1]
}

// ---------------------------------------------------------------- EGL + GL

type QueryDevices = unsafe extern "system" fn(i32, *mut *mut c_void, *mut i32) -> u32;
type QueryModifiers = unsafe extern "system" fn(*mut c_void, i32, i32, *mut u64, *mut u32, *mut i32) -> u32;
type ImageTargetTexture = unsafe extern "system" fn(u32, *mut c_void);

struct Gpu {
    egl: egl::DynamicInstance<egl::EGL1_5>,
    dpy: egl::Display,
    gl: glow::Context,
    image_target: ImageTargetTexture,
    query_mods: QueryModifiers,
    src: glow::Texture,
    src_fbo: glow::Framebuffer,
    dst: glow::Texture,
    dst_fbo: glow::Framebuffer,
}

fn egl_err(what: &str) -> impl Fn(egl::Error) -> String + '_ {
    move |e| format!("{what}: {e}")
}

impl Gpu {
    fn new() -> Result<Gpu, String> {
        let egl = unsafe { egl::DynamicInstance::<egl::EGL1_5>::load_required() }.map_err(|e| format!("libEGL: {e}"))?;
        let get = |name: &str| egl.get_proc_address(name).ok_or(format!("EGL has no {name}"));
        let query_devices: QueryDevices = unsafe { std::mem::transmute(get("eglQueryDevicesEXT")?) };
        let query_mods: QueryModifiers = unsafe { std::mem::transmute(get("eglQueryDmaBufModifiersEXT")?) };
        let image_target: ImageTargetTexture = unsafe { std::mem::transmute(get("glEGLImageTargetTexture2DOES")?) };
        let mut devs = [null_mut(); 16];
        let mut n = 0;
        unsafe { query_devices(16, devs.as_mut_ptr(), &mut n) };
        let mut found = None;
        for &dev in &devs[..n.max(0) as usize] {
            // EGL_PLATFORM_DEVICE_EXT: headless, no window system needed
            let Ok(dpy) = (unsafe { egl.get_platform_display(0x313F, dev, &[egl::ATTRIB_NONE]) }) else { continue };
            if egl.initialize(dpy).is_err() {
                continue;
            }
            let vendor = egl.query_string(Some(dpy), egl::VENDOR).map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            out!("spike: EGL device: {vendor}");
            if vendor.contains("NVIDIA") {
                found = Some(dpy);
                break;
            }
        }
        let dpy = found.ok_or("no NVIDIA EGL device")?;
        let exts = egl.query_string(Some(dpy), egl::EXTENSIONS).map_err(egl_err("extensions"))?.to_string_lossy().into_owned();
        for e in ["EGL_EXT_image_dma_buf_import_modifiers", "EGL_KHR_surfaceless_context"] {
            if !exts.contains(e) {
                return Err(format!("EGL lacks {e}"));
            }
        }
        egl.bind_api(egl::OPENGL_API).map_err(egl_err("bind_api"))?;
        let cfg = egl
            .choose_first_config(dpy, &[egl::SURFACE_TYPE, egl::PBUFFER_BIT, egl::RENDERABLE_TYPE, egl::OPENGL_BIT, egl::NONE])
            .map_err(egl_err("config"))?
            .ok_or("no EGL config")?;
        let ctx = egl.create_context(dpy, cfg, None, &[egl::NONE]).map_err(egl_err("context"))?;
        egl.make_current(dpy, None, None, Some(ctx)).map_err(egl_err("make_current"))?;
        let gl = unsafe { glow::Context::from_loader_function(|s| egl.get_proc_address(s).map_or(null(), |f| f as *const c_void)) };
        unsafe {
            let tex = |gl: &glow::Context| -> Result<glow::Texture, String> {
                let t = gl.create_texture()?;
                gl.bind_texture(glow::TEXTURE_2D, Some(t));
                gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, glow::LINEAR as i32);
                gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAG_FILTER, glow::LINEAR as i32);
                gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE as i32);
                gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE as i32);
                Ok(t)
            };
            let src = tex(&gl)?;
            let dst = tex(&gl)?;
            gl.tex_storage_2d(glow::TEXTURE_2D, 1, glow::RGBA8, OUT_W as i32, OUT_H as i32);
            let dst_fbo = gl.create_framebuffer()?;
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(dst_fbo));
            gl.framebuffer_texture_2d(glow::FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, Some(dst), 0);
            let src_fbo = gl.create_framebuffer()?;
            out!("spike: GL {}", gl.get_parameter_string(glow::RENDERER));
            Ok(Gpu { egl, dpy, gl, image_target, query_mods, src, src_fbo, dst, dst_fbo })
        }
    }

    /// (modifier, external_only) pairs EGL can import for `fourcc`.
    fn modifiers(&self, fourcc: u32) -> Vec<(u64, bool)> {
        let mut n = 0;
        unsafe { (self.query_mods)(self.dpy.as_ptr(), fourcc as i32, 0, null_mut(), null_mut(), &mut n) };
        let (mut mods, mut ext) = (vec![0u64; n as usize], vec![0u32; n as usize]);
        unsafe { (self.query_mods)(self.dpy.as_ptr(), fourcc as i32, n, mods.as_mut_ptr(), ext.as_mut_ptr(), &mut n) };
        mods.into_iter().zip(ext.into_iter().map(|e| e != 0)).take(n as usize).collect()
    }

    /// The DMA-BUF as the source texture. The EGLImage can go once the texture holds the buffer.
    fn import(&self, f: &Fmt, fd: RawFd, offset: u32, stride: u32) -> Result<(), String> {
        let mut a: Vec<egl::Attrib> = vec![
            egl::WIDTH as usize, f.w as usize, egl::HEIGHT as usize, f.h as usize,
            0x3271, f.fourcc as usize, // EGL_LINUX_DRM_FOURCC_EXT
            0x3272, fd as usize,       // EGL_DMA_BUF_PLANE0_FD_EXT
            0x3273, offset as usize,   // _OFFSET_EXT
            0x3274, stride as usize,   // _PITCH_EXT
        ];
        if f.modifier != DRM_FORMAT_MOD_INVALID {
            a.extend([0x3443, (f.modifier & 0xffff_ffff) as usize, 0x3444, (f.modifier >> 32) as usize]);
        }
        a.push(egl::ATTRIB_NONE);
        let no_ctx = unsafe { egl::Context::from_ptr(egl::NO_CONTEXT) };
        let image = self
            .egl
            .create_image(self.dpy, no_ctx, 0x3270, unsafe { egl::ClientBuffer::from_ptr(null_mut()) }, &a)
            .map_err(egl_err("eglCreateImage (DMA-BUF)"))?;
        unsafe {
            self.gl.bind_texture(glow::TEXTURE_2D, Some(self.src));
            (self.image_target)(glow::TEXTURE_2D, image.as_ptr());
        }
        let _ = self.egl.destroy_image(self.dpy, image);
        match unsafe { self.gl.get_error() } {
            0 => Ok(()),
            e => Err(format!("glEGLImageTargetTexture2DOES: GL error {e:#x}")),
        }
    }

    /// Shared-memory frame (BGRx/BGRA rows of `stride` bytes) as the source texture.
    fn upload(&self, f: &Fmt, bytes: &[u8], stride: u32) {
        unsafe {
            self.gl.bind_texture(glow::TEXTURE_2D, Some(self.src));
            self.gl.pixel_store_i32(glow::UNPACK_ROW_LENGTH, (stride / 4) as i32);
            self.gl.tex_image_2d(glow::TEXTURE_2D, 0, glow::RGBA8 as i32, f.w as i32, f.h as i32, 0, glow::BGRA,
                glow::UNSIGNED_BYTE, glow::PixelUnpackData::Slice(Some(bytes)));
            self.gl.pixel_store_i32(glow::UNPACK_ROW_LENGTH, 0);
        }
    }

    /// Source -> 1920x1080 with black bars, then wait for the GPU (the buffer goes back to the compositor next).
    fn blit(&self, w: u32, h: u32) {
        let (x, y, dw, dh) = fit_rect(w, h, OUT_W, OUT_H);
        unsafe {
            let gl = &self.gl;
            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(self.src_fbo));
            gl.framebuffer_texture_2d(glow::READ_FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, Some(self.src), 0);
            gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(self.dst_fbo));
            gl.clear_color(0.0, 0.0, 0.0, 1.0);
            gl.clear(glow::COLOR_BUFFER_BIT);
            // both textures keep memory row 0 = top, so the rectangle maps without a flip
            gl.blit_framebuffer(0, 0, w as i32, h as i32, x as i32, y as i32, (x + dw) as i32, (y + dh) as i32,
                glow::COLOR_BUFFER_BIT, glow::LINEAR);
            gl.finish();
        }
    }

    /// Mean of a 64x64 RGB patch at the centre of the output: 0 means black.
    fn patch_mean(&self) -> f64 {
        let mut px = vec![0u8; 64 * 64 * 4];
        unsafe {
            self.gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(self.dst_fbo));
            self.gl.read_pixels((OUT_W / 2 - 32) as i32, (OUT_H / 2 - 32) as i32, 64, 64, glow::RGBA, glow::UNSIGNED_BYTE,
                glow::PixelPackData::Slice(Some(&mut px)));
        }
        let sum: u64 = px.chunks(4).map(|p| p[0] as u64 + p[1] as u64 + p[2] as u64).sum();
        sum as f64 / (64.0 * 64.0 * 3.0)
    }
}

// ---------------------------------------------------------------- NVENC on the GL texture

struct Nvenc {
    api: NV_ENCODE_API_FUNCTION_LIST,
    enc: *mut c_void,
    bitstream: NV_ENC_OUTPUT_PTR,
    reg: NV_ENC_REGISTERED_PTR,
    frame: u64,
    _lib: libloading::Library,
}

macro_rules! call {
    ($api:expr, $enc:expr, $f:ident ( $($arg:expr),* )) => {{
        let status = unsafe { ($api.$f.expect(stringify!($f)))($($arg),*) };
        if status == NV_ENC_SUCCESS {
            Ok(())
        } else {
            let detail = unsafe { $api.nvEncGetLastErrorString.filter(|_| !$enc.is_null()).map(|f| f($enc)) }
                .filter(|p| !p.is_null())
                .map(|p| unsafe { std::ffi::CStr::from_ptr(p) }.to_string_lossy().into_owned())
                .unwrap_or_default();
            Err(format!("NVENC {} failed: status {status} {detail}", stringify!($f)))
        }
    }};
}

impl Nvenc {
    /// The GL context must be current on this thread for the encoder's whole life (NVENC's OpenGL device).
    fn new(texture: u32, fps: u32, kbps: u32) -> Result<Nvenc, String> {
        let lib = unsafe { libloading::Library::new("libnvidia-encode.so.1") }.map_err(|e| format!("libnvidia-encode.so.1: {e}"))?;
        let mut api: NV_ENCODE_API_FUNCTION_LIST = unsafe { std::mem::zeroed() };
        api.version = NV_ENCODE_API_FUNCTION_LIST_VER;
        unsafe {
            let create: libloading::Symbol<unsafe extern "C" fn(*mut NV_ENCODE_API_FUNCTION_LIST) -> NVENCSTATUS> =
                lib.get(b"NvEncodeAPICreateInstance").map_err(|e| e.to_string())?;
            if create(&mut api) != NV_ENC_SUCCESS {
                return Err("NvEncodeAPICreateInstance failed".into());
            }
        }
        let mut open: NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS = unsafe { std::mem::zeroed() };
        open.version = NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS_VER;
        open.deviceType = NV_ENC_DEVICE_TYPE_OPENGL;
        open.device = null_mut(); // OpenGL: the current context
        open.apiVersion = NVENCAPI_VERSION;
        let mut enc = null_mut();
        call!(api, null_mut::<c_void>(), nvEncOpenEncodeSessionEx(&mut open, &mut enc))?;
        let mut me = Nvenc { api, enc, bitstream: null_mut(), reg: null_mut(), frame: 0, _lib: lib };

        // the Windows encoder's settings (nvenc/mod.rs), unchanged
        let mut preset: NV_ENC_PRESET_CONFIG = unsafe { std::mem::zeroed() };
        preset.version = NV_ENC_PRESET_CONFIG_VER;
        preset.presetCfg.version = NV_ENC_CONFIG_VER;
        call!(me.api, enc, nvEncGetEncodePresetConfigEx(
            enc, NV_ENC_CODEC_H264_GUID, NV_ENC_PRESET_P1_GUID, NV_ENC_TUNING_INFO_ULTRA_LOW_LATENCY, &mut preset))?;
        let mut cfg = preset.presetCfg;
        let gop = u32::MAX;
        let bits = kbps * 1000;
        cfg.profileGUID = NV_ENC_H264_PROFILE_BASELINE_GUID;
        cfg.gopLength = gop;
        cfg.frameIntervalP = 1;
        cfg.rcParams.rateControlMode = NV_ENC_PARAMS_RC_CBR;
        cfg.rcParams.averageBitRate = bits;
        cfg.rcParams.maxBitRate = bits;
        cfg.rcParams.vbvBufferSize = bits / fps;
        cfg.rcParams.vbvInitialDelay = bits / fps;
        cfg.rcParams.set_zeroReorderDelay(1);
        cfg.rcParams.set_enableLookahead(0);
        let h264 = unsafe { &mut cfg.encodeCodecConfig.h264Config };
        h264.idrPeriod = gop;
        h264.maxNumRefFrames = 1;
        h264.set_repeatSPSPPS(1);
        h264.set_outputAUD(0);
        h264.sliceMode = 3;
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
        (init.frameRateNum, init.frameRateDen) = (fps, 1);
        init.enablePTD = 1;
        init.encodeConfig = &mut cfg;
        call!(me.api, enc, nvEncInitializeEncoder(enc, &mut init))?;

        let mut bs: NV_ENC_CREATE_BITSTREAM_BUFFER = unsafe { std::mem::zeroed() };
        bs.version = NV_ENC_CREATE_BITSTREAM_BUFFER_VER;
        call!(me.api, enc, nvEncCreateBitstreamBuffer(enc, &mut bs))?;
        me.bitstream = bs.bitstreamBuffer;

        let mut tex = NV_ENC_INPUT_RESOURCE_OPENGL_TEX { texture, target: glow::TEXTURE_2D };
        let mut reg: NV_ENC_REGISTER_RESOURCE = unsafe { std::mem::zeroed() };
        reg.version = NV_ENC_REGISTER_RESOURCE_VER;
        reg.resourceType = NV_ENC_INPUT_RESOURCE_TYPE_OPENGL_TEX;
        (reg.width, reg.height) = (OUT_W, OUT_H);
        reg.pitch = OUT_W * 4;
        reg.resourceToRegister = &mut tex as *mut _ as *mut c_void;
        reg.bufferFormat = NV_ENC_BUFFER_FORMAT_ABGR; // GL RGBA8: bytes R,G,B,A
        reg.bufferUsage = NV_ENC_INPUT_IMAGE;
        call!(me.api, enc, nvEncRegisterResource(enc, &mut reg))?;
        me.reg = reg.registeredResource;
        Ok(me)
    }

    fn encode(&mut self, force_idr: bool) -> Result<Vec<u8>, String> {
        let (api, enc) = (self.api, self.enc);
        let mut map: NV_ENC_MAP_INPUT_RESOURCE = unsafe { std::mem::zeroed() };
        map.version = NV_ENC_MAP_INPUT_RESOURCE_VER;
        map.registeredResource = self.reg;
        call!(api, enc, nvEncMapInputResource(enc, &mut map))?;
        let mut pic: NV_ENC_PIC_PARAMS = unsafe { std::mem::zeroed() };
        pic.version = NV_ENC_PIC_PARAMS_VER;
        (pic.inputWidth, pic.inputHeight) = (OUT_W, OUT_H);
        pic.inputPitch = OUT_W * 4;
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
}

impl Drop for Nvenc {
    fn drop(&mut self) {
        if !self.reg.is_null() {
            let _ = call!(self.api, self.enc, nvEncUnregisterResource(self.enc, self.reg));
        }
        if !self.bitstream.is_null() {
            let _ = call!(self.api, self.enc, nvEncDestroyBitstreamBuffer(self.enc, self.bitstream));
        }
        let _ = call!(self.api, self.enc, nvEncDestroyEncoder(self.enc));
    }
}

// ---------------------------------------------------------------- explicit sync (DRM syncobj, CPU side)

struct Drm(std::fs::File);

impl AsFd for Drm {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}
impl drm::Device for Drm {}
impl drm::control::Device for Drm {}

fn monotonic_ns() -> i64 {
    let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
    ts.tv_sec * 1_000_000_000 + ts.tv_nsec
}

impl Drm {
    fn open() -> Result<Drm, String> {
        std::fs::OpenOptions::new().read(true).write(true).open("/dev/dri/renderD128").map(Drm).map_err(|e| format!("renderD128: {e}"))
    }

    fn wait(&self, fd: RawFd, point: u64) -> Result<(), String> {
        use drm::control::Device;
        let h = self.fd_to_syncobj(unsafe { BorrowedFd::borrow_raw(fd) }, false).map_err(|e| format!("syncobj import: {e}"))?;
        // the timeout is absolute, on CLOCK_MONOTONIC
        let r = self.syncobj_timeline_wait(&[h], &[point], monotonic_ns() + 100_000_000, true, true, false);
        let _ = self.destroy_syncobj(h);
        r.map(|_| ()).map_err(|e| format!("acquire wait: {e}"))
    }

    fn signal(&self, fd: RawFd, point: u64) -> Result<(), String> {
        use drm::control::Device;
        let h = self.fd_to_syncobj(unsafe { BorrowedFd::borrow_raw(fd) }, false).map_err(|e| format!("syncobj import: {e}"))?;
        let r = self.syncobj_timeline_signal(&[h], &[point]);
        let _ = self.destroy_syncobj(h);
        r.map_err(|e| format!("release signal: {e}"))
    }
}

// ---------------------------------------------------------------- PipeWire buffers

#[derive(Clone, Copy, Debug)]
struct Fmt {
    w: u32,
    h: u32,
    fourcc: u32,
    modifier: u64,
    dmabuf: bool,
}

unsafe fn spa_buf<'a>(b: *mut pw::sys::pw_buffer) -> &'a spa_sys::spa_buffer {
    unsafe { &*(*b).buffer }
}

unsafe fn datas<'a>(sb: &spa_sys::spa_buffer) -> &'a [spa_sys::spa_data] {
    unsafe { std::slice::from_raw_parts(sb.datas, sb.n_datas as usize) }
}

unsafe fn sync_meta(sb: &spa_sys::spa_buffer) -> Option<*mut spa_sys::spa_meta_sync_timeline> {
    let metas = unsafe { std::slice::from_raw_parts(sb.metas, sb.n_metas as usize) };
    metas
        .iter()
        .find(|m| m.type_ == spa_sys::SPA_META_SyncTimeline && m.size as usize >= size_of::<spa_sys::spa_meta_sync_timeline>())
        .map(|m| m.data as *mut spa_sys::spa_meta_sync_timeline)
}

unsafe fn video_crop(sb: &spa_sys::spa_buffer) -> Option<(i32, i32, u32, u32)> {
    let metas = unsafe { std::slice::from_raw_parts(sb.metas, sb.n_metas as usize) };
    let m = metas.iter().find(|m| m.type_ == spa_sys::SPA_META_VideoCrop && m.size as usize >= size_of::<spa_sys::spa_meta_region>())?;
    let r = unsafe { &(*(m.data as *const spa_sys::spa_meta_region)).region };
    Some((r.position.x, r.position.y, r.size.width, r.size.height))
}

/// Waits until the compositor finished drawing into `b` (explicit sync), if the buffer carries sync.
fn acquire(drm: &Drm, b: *mut pw::sys::pw_buffer) -> Result<(), String> {
    unsafe {
        let sb = spa_buf(b);
        if let Some(m) = sync_meta(sb) {
            let d = datas(sb);
            if d.len() >= 3 && (*m).acquire_point != 0 {
                return drm.wait(d[d.len() - 2].fd as RawFd, (*m).acquire_point);
            }
        }
    }
    Ok(())
}

/// We are done reading `b`: signal its release point, then give it back.
fn release(stream: &pw::stream::Stream, drm: &Drm, b: *mut pw::sys::pw_buffer) {
    unsafe {
        let sb = spa_buf(b);
        if let Some(m) = sync_meta(sb) {
            let d = datas(sb);
            if d.len() >= 3 && (*m).release_point != 0 {
                (*m).flags &= !spa_sys::SPA_META_SYNC_TIMELINE_UNSCHEDULED_RELEASE; // we signal it ourselves
                if let Err(e) = drm.signal(d[d.len() - 1].fd as RawFd, (*m).release_point) {
                    out!("spike: {e}");
                }
            }
        }
        stream.queue_raw_buffer(b);
    }
}

struct Shared {
    fmt: Option<Fmt>,
    newest: Option<(*mut pw::sys::pw_buffer, Instant)>,
    first_reported: bool,
    skipped: u32,
    gone: Option<String>,
    /// Arrival times of every PipeWire buffer, for --trace.
    arrivals: Vec<Instant>,
    /// Last VideoCrop region seen (x, y, w, h), printed when it changes.
    crop: Option<(i32, i32, u32, u32)>,
}

fn pod_bytes(v: Value) -> Vec<u8> {
    spa::pod::serialize::PodSerializer::serialize(std::io::Cursor::new(Vec::new()), &v).unwrap().0.into_inner()
}

fn prop(key: u32, value: Value) -> Property {
    Property { key, flags: PropertyFlags::empty(), value }
}

/// One EnumFormat: BGRx/BGRA, any size; DMA-BUF with `modifiers` (mandatory, producer fixates) or shared memory.
fn enum_format(modifiers: Option<&[u64]>) -> Vec<u8> {
    use spa::param::format::{FormatProperties as F, MediaSubtype, MediaType};
    use spa::param::video::VideoFormat;
    let mut props = vec![
        prop(F::MediaType.as_raw(), Value::Id(Id(MediaType::Video.as_raw()))),
        prop(F::MediaSubtype.as_raw(), Value::Id(Id(MediaSubtype::Raw.as_raw()))),
        prop(F::VideoFormat.as_raw(), Value::Choice(ChoiceValue::Id(Choice(ChoiceFlags::empty(), ChoiceEnum::Enum {
            default: Id(VideoFormat::BGRx.as_raw()),
            alternatives: vec![Id(VideoFormat::BGRx.as_raw()), Id(VideoFormat::BGRA.as_raw())],
        })))),
        prop(F::VideoSize.as_raw(), Value::Choice(ChoiceValue::Rectangle(Choice(ChoiceFlags::empty(), ChoiceEnum::Range {
            default: Rectangle { width: 1920, height: 1080 },
            min: Rectangle { width: 1, height: 1 },
            max: Rectangle { width: 8192, height: 8192 },
        })))),
        prop(F::VideoFramerate.as_raw(), Value::Choice(ChoiceValue::Fraction(Choice(ChoiceFlags::empty(), ChoiceEnum::Range {
            default: Fraction { num: 0, denom: 1 },
            min: Fraction { num: 0, denom: 1 },
            max: Fraction { num: 1000, denom: 1 },
        })))),
    ];
    if let Some(m) = modifiers {
        props.push(Property {
            key: F::VideoModifier.as_raw(),
            flags: PropertyFlags::MANDATORY | PropertyFlags::DONT_FIXATE,
            value: Value::Choice(ChoiceValue::Long(Choice(ChoiceFlags::empty(), ChoiceEnum::Enum {
                default: m[0] as i64,
                alternatives: m.iter().map(|&x| x as i64).collect(),
            }))),
        });
    }
    pod_bytes(Value::Object(Object { type_: SpaTypes::ObjectParamFormat.as_raw(), id: spa::param::ParamType::EnumFormat.as_raw(), properties: props }))
}

/// Buffers + Meta answer to a Format: DMA-BUF with SyncTimeline first, plain DMA-BUF second; or shared memory.
fn buffer_params(dmabuf: bool) -> Vec<Vec<u8>> {
    let buffers = |blocks: i32, types: i32, sync: bool| {
        let mut p = vec![
            prop(spa_sys::SPA_PARAM_BUFFERS_buffers, Value::Choice(ChoiceValue::Int(Choice(ChoiceFlags::empty(), ChoiceEnum::Range {
                default: 4, min: 2, max: 16,
            })))),
            prop(spa_sys::SPA_PARAM_BUFFERS_blocks, Value::Int(blocks)),
            prop(spa_sys::SPA_PARAM_BUFFERS_dataType, Value::Choice(ChoiceValue::Int(Choice(ChoiceFlags::empty(), ChoiceEnum::Flags {
                default: types, flags: vec![types],
            })))),
        ];
        if sync {
            p.push(Property {
                key: spa_sys::SPA_PARAM_BUFFERS_metaType,
                flags: PropertyFlags::MANDATORY,
                value: Value::Int(1 << spa_sys::SPA_META_SyncTimeline),
            });
        }
        pod_bytes(Value::Object(Object { type_: SpaTypes::ObjectParamBuffers.as_raw(), id: spa::param::ParamType::Buffers.as_raw(), properties: p }))
    };
    let dma = 1 << spa_sys::SPA_DATA_DmaBuf;
    // the window's area inside the buffer: GNOME sends window casts in a monitor-sized buffer
    let crop = pod_bytes(Value::Object(Object {
        type_: SpaTypes::ObjectParamMeta.as_raw(),
        id: spa::param::ParamType::Meta.as_raw(),
        properties: vec![
            prop(spa_sys::SPA_PARAM_META_type, Value::Id(Id(spa_sys::SPA_META_VideoCrop))),
            prop(spa_sys::SPA_PARAM_META_size, Value::Int(size_of::<spa_sys::spa_meta_region>() as i32)),
        ],
    }));
    if !dmabuf {
        return vec![buffers(1, (1 << spa_sys::SPA_DATA_MemFd) | (1 << spa_sys::SPA_DATA_MemPtr), false), crop];
    }
    let meta = pod_bytes(Value::Object(Object {
        type_: SpaTypes::ObjectParamMeta.as_raw(),
        id: spa::param::ParamType::Meta.as_raw(),
        properties: vec![
            prop(spa_sys::SPA_PARAM_META_type, Value::Id(Id(spa_sys::SPA_META_SyncTimeline))),
            prop(spa_sys::SPA_PARAM_META_size, Value::Int(size_of::<spa_sys::spa_meta_sync_timeline>() as i32)),
        ],
    }));
    vec![buffers(3, dma, true), buffers(1, dma, false), meta, crop]
}

// ---------------------------------------------------------------- the run

struct Opts {
    monitor: bool,
    seconds: Option<f64>,
    save: Option<String>,
    token: Option<String>,
    fps: u32,
    kbps: u32,
    no_goggles: bool,
    shm: bool,
    trace: Option<String>,
    repeat_ms: f64,
}

fn opts(args: &[String]) -> Opts {
    let val = |n: &str| args.iter().position(|a| a == n).and_then(|i| args.get(i + 1)).cloned();
    let has = |n: &str| args.iter().any(|a| a == n);
    Opts {
        monitor: has("--monitor"),
        seconds: val("--seconds").and_then(|v| v.parse().ok()),
        save: val("--save"),
        token: val("--token"),
        fps: val("--fps").and_then(|v| v.parse().ok()).unwrap_or(100),
        kbps: val("--kbps").and_then(|v| v.parse().ok()).unwrap_or(25_000),
        no_goggles: has("--no-goggles"),
        shm: has("--shm"),
        trace: val("--trace"),
        repeat_ms: val("--repeat-ms").and_then(|v| v.parse().ok()).unwrap_or(20.0),
    }
}

/// The portal: one window (or monitor), cursor embedded, kept until revoked. Returns the PipeWire fd, node,
/// and keeps the session alive in the returned tuple.
fn portal(o: &Opts) -> Result<(std::os::fd::OwnedFd, u32, Screencast, ashpd::desktop::Session<Screencast>), String> {
    let token = o.token.as_ref().and_then(|p| std::fs::read_to_string(p).ok()).map(|s| s.trim().to_string());
    out!("spike: portal, restore token {}", if token.is_some() { "given" } else { "none" });
    pollster::block_on(async {
        let e = |what: &'static str| move |err: ashpd::Error| format!("portal {what}: {err}");
        let proxy = Screencast::new().await.map_err(e("connect"))?;
        out!("spike: portal version {}, cursor modes {:?}, sources {:?}", proxy.version(),
            proxy.available_cursor_modes().await, proxy.available_source_types().await);
        let session = proxy.create_session(Default::default()).await.map_err(e("create_session"))?;
        out!("spike: portal session created; asking for a source (a GNOME dialog should open now)");
        let picked = Instant::now();
        proxy
            .select_sources(
                &session,
                SelectSourcesOptions::default()
                    .set_cursor_mode(CursorMode::EMBEDDED)
                    .set_sources(if o.monitor { SourceType::MONITOR } else { SourceType::WINDOW })
                    .set_multiple(false)
                    .set_persist_mode(PersistMode::ExplicitlyRevoked)
                    .set_restore_token(token.as_deref()),
            )
            .await
            .map_err(e("select_sources"))?;
        out!("spike: select_sources answered after {:.1} s; starting", picked.elapsed().as_secs_f64());
        let streams = match proxy.start(&session, None, Default::default()).await.map_err(e("start"))?.response() {
            Ok(s) => s,
            Err(err) => return Err(format!("nothing picked ({err})")),
        };
        out!("spike: portal answered in {:.1} s (a dialog was shown if this is more than ~0.5 s)", picked.elapsed().as_secs_f64());
        if let (Some(path), Some(t)) = (&o.token, streams.restore_token()) {
            let _ = std::fs::write(path, t);
            out!("spike: new restore token saved");
        } else {
            out!("spike: no restore token in the answer");
        }
        let s = streams.streams().first().ok_or("the portal gave no stream")?;
        out!("spike: stream node {} type {:?} size {:?} id {:?} mapping {:?}", s.pipe_wire_node_id(), s.source_type(), s.size(), s.id(), s.mapping_id());
        let node = s.pipe_wire_node_id();
        let fd = proxy.open_pipe_wire_remote(&session, Default::default()).await.map_err(e("open_pipe_wire_remote"))?;
        Ok((fd, node, proxy, session))
    })
}

pub fn run(args: &[String]) -> Result<(), String> {
    let o = opts(args);
    let gpu = Gpu::new()?;
    let mods = gpu.modifiers(XRGB8888);
    out!("spike: EGL modifiers for XR24 (modifier, external_only): {:x?}", mods);
    let mut usable: Vec<u64> = mods.iter().filter(|m| !m.1).map(|m| m.0).collect();
    usable.push(DRM_FORMAT_MOD_INVALID); // implicit modifier, if the producer offers it
    let drm = Rc::new(Drm::open()?);
    let (fd, node, _proxy, _session) = portal(&o)?;

    pw::init();
    let mainloop = pw::main_loop::MainLoopRc::new(None).map_err(|e| e.to_string())?;
    let context = pw::context::ContextRc::new(&mainloop, None).map_err(|e| e.to_string())?;
    let core = context.connect_fd_rc(fd, None).map_err(|e| e.to_string())?;
    let stream = pw::stream::StreamBox::new(
        &core,
        "goggles-stream-spike",
        pw::properties::properties! {
            *pw::keys::MEDIA_TYPE => "Video",
            *pw::keys::MEDIA_CATEGORY => "Capture",
            *pw::keys::MEDIA_ROLE => "Screen",
        },
    )
    .map_err(|e| e.to_string())?;
    let shared = Rc::new(RefCell::new(Shared { fmt: None, newest: None, first_reported: false, skipped: 0, gone: None, arrivals: Vec::new(), crop: None }));

    let (s1, s2, s3, d2) = (shared.clone(), shared.clone(), shared.clone(), drm.clone());
    let _listener = stream
        .add_local_listener_with_user_data(())
        .state_changed(move |_, _, old, new| {
            out!("spike: stream {old:?} -> {new:?}");
            if let pw::stream::StreamState::Error(e) = &new {
                s3.borrow_mut().gone = Some(e.clone());
            }
            if matches!(new, pw::stream::StreamState::Unconnected) {
                s3.borrow_mut().gone = Some("unconnected".into());
            }
        })
        .param_changed(move |stream, _, id, param| {
            let Some(param) = param else { return };
            if id != spa::param::ParamType::Format.as_raw() {
                return;
            }
            let mut info = spa::param::video::VideoInfoRaw::default();
            if info.parse(param).is_err() {
                return;
            }
            let dmabuf = info.flags().contains(spa::param::video::VideoFlags::MODIFIER);
            let fourcc = if info.format() == spa::param::video::VideoFormat::BGRA { ARGB8888 } else { XRGB8888 };
            let fmt = Fmt { w: info.size().width, h: info.size().height, fourcc, modifier: info.modifier(), dmabuf };
            out!("spike: format {:?} {}x{} {} modifier {:#x} framerate {}/{} max {}/{}", info.format(), fmt.w, fmt.h,
                if dmabuf { "DMA-BUF" } else { "shared memory" }, fmt.modifier, info.framerate().num, info.framerate().denom,
                info.max_framerate().num, info.max_framerate().denom);
            s1.borrow_mut().fmt = Some(fmt);
            let bytes = buffer_params(dmabuf);
            let mut pods: Vec<&Pod> = bytes.iter().map(|b| Pod::from_bytes(b).unwrap()).collect();
            if let Err(e) = stream.update_params(&mut pods) {
                out!("spike: update_params: {e}");
            }
        })
        .process(move |stream, _| loop {
            let b = unsafe { stream.dequeue_raw_buffer() };
            if b.is_null() {
                break;
            }
            let mut s = s2.borrow_mut();
            if !s.first_reported {
                s.first_reported = true;
                let sb = unsafe { spa_buf(b) };
                let d = unsafe { datas(sb) };
                let types: Vec<u32> = d.iter().map(|x| x.type_).collect();
                let chunk = unsafe { &*d[0].chunk };
                out!("spike: first buffer: {} datas, types {types:?} (2=MemFd 3=DmaBuf 5=SyncObj), sync meta {}, stride {} offset {} size {}",
                    d.len(), unsafe { sync_meta(sb) }.is_some(), chunk.stride, chunk.offset, chunk.size);
            }
            let crop = unsafe { video_crop(spa_buf(b)) };
            if crop != s.crop {
                let c = unsafe { &*datas(spa_buf(b))[0].chunk };
                out!("spike: video crop {crop:?} chunk size {} flags {}", c.size, c.flags);
                s.crop = crop;
            }
            s.arrivals.push(Instant::now());
            // keep only the newest: an older one waiting is handed back at once
            if let Some((old, _)) = s.newest.replace((b, Instant::now())) {
                s.skipped += 1;
                let _ = acquire(&d2, old);
                release(stream, &d2, old);
            }
        })
        .register()
        .map_err(|e| e.to_string())?;

    let f1 = enum_format(Some(&usable));
    let f2 = enum_format(None);
    let mut params: Vec<&Pod> = if o.shm { vec![Pod::from_bytes(&f2).unwrap()] } else { vec![Pod::from_bytes(&f1).unwrap(), Pod::from_bytes(&f2).unwrap()] };
    stream
        .connect(spa::utils::Direction::Input, Some(node), pw::stream::StreamFlags::AUTOCONNECT | pw::stream::StreamFlags::MAP_BUFFERS, &mut params)
        .map_err(|e| e.to_string())?;

    let mut nvenc = Nvenc::new(gpu.dst.0.get(), o.fps, o.kbps)?;
    out!("spike: NVENC open on the GL texture (OpenGL device), {} fps {} kbit/s", o.fps, o.kbps);
    let mut save = o.save.as_ref().map(|p| std::fs::File::create(p).map(std::io::BufWriter::new)).transpose().map_err(|e| e.to_string())?;
    let mut session = Session::new(if o.no_goggles { Box::new(|| Ok(None)) } else { Box::new(usb::open_goggles) });
    let mut flow = FlowControl::new(Duration::from_secs(1));
    // shortcut: spike trace, written on the frame thread (fine for a spike, not for the app)
    let mut trace = o.trace.as_ref().map(|p| std::fs::File::create(p).map(std::io::BufWriter::new)).transpose().map_err(|e| e.to_string())?;

    let period = Duration::from_secs_f64(1.0 / o.fps as f64);
    let start = Instant::now();
    let (mut last_encode, mut last_stat) = (start, start);
    let (mut have_frame, mut force_idr, mut was_ready) = (false, true, false);
    let (mut ready_since, mut last_idr) = (start, start);
    let (mut sent, mut new_n, mut repeat_n, mut dropped, mut oversize, mut bytes, mut max) = (0u32, 0u32, 0u32, 0u32, 0u32, 0usize, 0usize);
    let (mut delays, mut imports, mut encodes, mut usbs) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let mut errors = 0u32;
    while o.seconds.is_none_or(|s| start.elapsed().as_secs_f64() < s) {
        mainloop.loop_().iterate(pw::loop_::Timeout::Finite(Duration::from_millis(1)));
        if let Some(why) = shared.borrow().gone.clone() {
            out!("spike: the source is gone ({why})");
            break;
        }
        let now = Instant::now();
        if let Some(t) = &mut trace {
            for a in std::mem::take(&mut shared.borrow_mut().arrivals) {
                let _ = writeln!(t, "A {:.3}", (a - start).as_secs_f64() * 1000.0);
            }
        }
        if now < last_encode + period {
            continue;
        }
        let taken = shared.borrow_mut().newest.take();
        let fmt = shared.borrow().fmt;
        let mut arrived = None;
        if let (Some((b, at)), Some(f)) = (taken, fmt) {
            let t0 = Instant::now();
            let r = (|| -> Result<(), String> {
                acquire(&drm, b)?;
                let sb = unsafe { spa_buf(b) };
                let d = unsafe { datas(sb) };
                let chunk = unsafe { &*d[0].chunk };
                if d[0].type_ == spa_sys::SPA_DATA_DmaBuf {
                    gpu.import(&f, d[0].fd as RawFd, chunk.offset, chunk.stride as u32)?;
                } else if !d[0].data.is_null() {
                    let len = (chunk.stride as usize) * f.h as usize;
                    let bytes = unsafe { std::slice::from_raw_parts((d[0].data as *const u8).add(chunk.offset as usize), len) };
                    gpu.upload(&f, bytes, chunk.stride as u32);
                } else {
                    return Err(format!("buffer type {} has no data", d[0].type_));
                }
                gpu.blit(f.w, f.h);
                Ok(())
            })();
            release(&stream, &drm, b);
            match r {
                Ok(()) => {
                    imports.push(t0.elapsed().as_secs_f64() * 1000.0);
                    have_frame = true;
                    arrived = Some(at);
                }
                Err(e) => {
                    errors += 1;
                    if errors <= 5 {
                        out!("spike: frame: {e}");
                    }
                }
            }
        } else if !(have_frame && now >= last_encode + Duration::from_secs_f64(o.repeat_ms / 1000.0)) {
            continue; // nothing new yet, and too early for a repeat
        }
        last_encode = if now.saturating_duration_since(last_encode + period) < period { last_encode + period } else { now };

        session.poll(now);
        for m in session.take_messages() {
            out!("goggles: {m}");
        }
        let ready = o.no_goggles || session.ready();
        if ready && !was_ready {
            ready_since = now;
            force_idr = true;
        }
        was_ready = ready;
        if ready && !force_idr && idr_due(now - ready_since, now - last_idr) {
            force_idr = true;
        }
        if session.take_need_keyframe() && flow.reset(now) {
            force_idr = true;
        }
        if !(ready && have_frame) {
            continue;
        }
        let t1 = Instant::now();
        let au = app_layout(&nvenc.encode(force_idr)?);
        encodes.push(t1.elapsed().as_secs_f64() * 1000.0);
        force_idr = false;
        if let Some(w) = &mut save {
            let _ = w.write_all(&au);
        }
        let (idr, fits) = (is_idr_au(&au), au.len() <= MAX_FRAME);
        let (send, want_idr) = flow.decide(ready, idr, ready && fits, now);
        force_idr |= want_idr;
        if send && !o.no_goggles {
            let t2 = Instant::now();
            session.send_au(&au, SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as i64)?;
            usbs.push(t2.elapsed().as_secs_f64() * 1000.0);
        }
        if let Some(t) = &mut trace {
            let _ = writeln!(t, "S {:.3} {} sent={} idr={} bytes={}", (Instant::now() - start).as_secs_f64() * 1000.0,
                if arrived.is_some() { "new" } else { "rep" }, (send && !o.no_goggles) as u8, idr as u8, au.len());
        }
        if send || o.no_goggles {
            if idr {
                last_idr = now;
            }
            sent += 1;
            bytes += au.len();
            max = max.max(au.len());
            if let Some(at) = arrived {
                delays.push(at.elapsed().as_secs_f64() * 1000.0);
            }
        } else {
            dropped += 1;
            oversize += u32::from(!fits);
        }
        if arrived.is_some() {
            new_n += 1;
        } else {
            repeat_n += 1;
        }
        if now - last_stat >= Duration::from_secs(1) {
            let secs = (now - last_stat).as_secs_f64();
            let mean = |v: &Vec<f64>| if v.is_empty() { 0.0 } else { v.iter().sum::<f64>() / v.len() as f64 };
            out!(
                "{:5.1} fps sent | new {new_n} repeat {repeat_n} skipped {} dropped {dropped} oversize {oversize} | avg {:.1} KB max {:.1} KB | PC delay p50 {:.1} p99 {:.1} ms | import+blit {:.2} encode {:.2} usb {:.2} ms | patch {:.0} | errors {errors}",
                sent as f64 / secs,
                std::mem::take(&mut shared.borrow_mut().skipped),
                if sent > 0 { bytes as f64 / sent as f64 / 1024.0 } else { 0.0 },
                max as f64 / 1024.0,
                percentile(&mut delays, 50.0),
                percentile(&mut delays, 99.0),
                mean(&imports),
                mean(&encodes),
                mean(&usbs),
                gpu.patch_mean(),
            );
            (sent, new_n, repeat_n, dropped, oversize, bytes, max) = (0, 0, 0, 0, 0, 0, 0);
            (delays, imports, encodes, usbs) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
            last_stat = now;
        }
    }
    if let Some((b, _)) = shared.borrow_mut().newest.take() {
        let _ = acquire(&drm, b);
        release(&stream, &drm, b);
    }
    session.close();
    let _ = stream.disconnect();
    Ok(())
}
