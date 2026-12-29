//! The GPU half of the Linux frame path: a captured frame (DMA-BUF or shared memory) scaled into the
//! 1920x1080 texture NVENC reads. Headless EGL on the NVIDIA GPU; one context, current on its thread.
use crate::fit::{OUT_H, OUT_W, fill_rect, fit_rect};
use glow::HasContext;
use khronos_egl as egl;
use std::ffi::c_void;
use std::os::fd::RawFd;
use std::ptr::{null, null_mut};

pub const XRGB8888: u32 = u32::from_le_bytes(*b"XR24");
pub const ARGB8888: u32 = u32::from_le_bytes(*b"AR24");
/// "No modifier given": the buffer's layout is the driver's own business.
pub const DRM_FORMAT_MOD_INVALID: u64 = 0x00ff_ffff_ffff_ffff;

// EGL extension values khronos-egl doesn't name
const PLATFORM_DEVICE: u32 = 0x313F;
const LINUX_DMA_BUF: u32 = 0x3270;
const LINUX_DRM_FOURCC: usize = 0x3271;
const PLANE0_FD: usize = 0x3272;
const PLANE0_OFFSET: usize = 0x3273;
const PLANE0_PITCH: usize = 0x3274;
const PLANE0_MODIFIER_LO: usize = 0x3443;
const PLANE0_MODIFIER_HI: usize = 0x3444;

type QueryDevices = unsafe extern "system" fn(i32, *mut *mut c_void, *mut i32) -> u32;
type QueryModifiers = unsafe extern "system" fn(*mut c_void, i32, i32, *mut u64, *mut u32, *mut i32) -> u32;
type ImageTargetTexture = unsafe extern "system" fn(u32, *mut c_void);

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FrameFormat {
    pub w: u32,
    pub h: u32,
    pub fourcc: u32,
    pub modifier: u64,
}

pub struct Gl {
    egl: egl::DynamicInstance<egl::EGL1_5>,
    dpy: egl::Display,
    ctx: egl::Context,
    gl: glow::Context,
    image_target: ImageTargetTexture,
    query_modifiers: QueryModifiers,
    src: glow::Texture,
    src_fbo: glow::Framebuffer,
    dst: glow::Texture,
    dst_fbo: glow::Framebuffer,
}

fn failed(what: &str) -> impl Fn(egl::Error) -> String + '_ {
    move |e| format!("{what}: {e}")
}

impl Gl {
    /// A context on the NVIDIA GPU, current on this thread.
    pub fn new() -> Result<Gl, String> {
        let egl = unsafe { egl::DynamicInstance::<egl::EGL1_5>::load_required() }.map_err(|e| format!("can't load libEGL: {e}"))?;
        let get = |name: &str| egl.get_proc_address(name).ok_or(format!("EGL has no {name}: is the NVIDIA driver installed?"));
        // the signatures are the extensions' own
        let query_devices: QueryDevices = unsafe { std::mem::transmute(get("eglQueryDevicesEXT")?) };
        let query_modifiers: QueryModifiers = unsafe { std::mem::transmute(get("eglQueryDmaBufModifiersEXT")?) };
        let image_target: ImageTargetTexture = unsafe { std::mem::transmute(get("glEGLImageTargetTexture2DOES")?) };

        let mut devices = [null_mut(); 16];
        let mut n = 0;
        unsafe { query_devices(16, devices.as_mut_ptr(), &mut n) };
        let dpy = devices[..n.clamp(0, 16) as usize]
            .iter()
            .filter_map(|&d| unsafe { egl.get_platform_display(PLATFORM_DEVICE, d, &[egl::ATTRIB_NONE]) }.ok())
            .find(|&dpy| {
                egl.initialize(dpy).is_ok() && egl.query_string(Some(dpy), egl::VENDOR).is_ok_and(|v| v.to_string_lossy().contains("NVIDIA"))
            })
            .ok_or("no NVIDIA GPU found: on Linux this app needs one, with NVIDIA's own driver")?;
        let extensions = egl.query_string(Some(dpy), egl::EXTENSIONS).map_err(failed("EGL extensions"))?.to_string_lossy().into_owned();
        for e in ["EGL_EXT_image_dma_buf_import_modifiers", "EGL_KHR_surfaceless_context"] {
            if !extensions.contains(e) {
                return Err(format!("the NVIDIA driver is too old: EGL lacks {e}"));
            }
        }
        egl.bind_api(egl::OPENGL_API).map_err(failed("eglBindAPI"))?;
        let config = egl
            .choose_first_config(dpy, &[egl::SURFACE_TYPE, egl::PBUFFER_BIT, egl::RENDERABLE_TYPE, egl::OPENGL_BIT, egl::NONE])
            .map_err(failed("eglChooseConfig"))?
            .ok_or("EGL offers no OpenGL config")?;
        let ctx = egl.create_context(dpy, config, None, &[egl::NONE]).map_err(failed("eglCreateContext"))?;
        egl.make_current(dpy, None, None, Some(ctx)).map_err(failed("eglMakeCurrent"))?;
        let gl = unsafe { glow::Context::from_loader_function(|s| egl.get_proc_address(s).map_or(null(), |f| f as *const c_void)) };
        unsafe {
            let texture = || -> Result<glow::Texture, String> {
                let t = gl.create_texture()?;
                gl.bind_texture(glow::TEXTURE_2D, Some(t));
                for (key, value) in [
                    (glow::TEXTURE_MIN_FILTER, glow::LINEAR),
                    (glow::TEXTURE_MAG_FILTER, glow::LINEAR),
                    (glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE),
                    (glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE),
                ] {
                    gl.tex_parameter_i32(glow::TEXTURE_2D, key, value as i32);
                }
                Ok(t)
            };
            let src = texture()?;
            let dst = texture()?;
            gl.tex_storage_2d(glow::TEXTURE_2D, 1, glow::RGBA8, OUT_W as i32, OUT_H as i32);
            let (src_fbo, dst_fbo) = (gl.create_framebuffer()?, gl.create_framebuffer()?);
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(dst_fbo));
            gl.framebuffer_texture_2d(glow::FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, Some(dst), 0);
            Ok(Gl { egl, dpy, ctx, gl, image_target, query_modifiers, src, src_fbo, dst, dst_fbo })
        }
    }

    /// The buffer layouts this GPU can read as a plain texture, to offer to the compositor.
    pub fn modifiers(&self, fourcc: u32) -> Vec<u64> {
        let query = |max: i32, mods: *mut u64, external: *mut u32| {
            let mut n = 0;
            unsafe { (self.query_modifiers)(self.dpy.as_ptr(), fourcc as i32, max, mods, external, &mut n) };
            n.max(0)
        };
        let n = query(0, null_mut(), null_mut());
        let (mut mods, mut external) = (vec![0u64; n as usize], vec![0u32; n as usize]);
        let n = query(n, mods.as_mut_ptr(), external.as_mut_ptr());
        let plain = mods.into_iter().zip(external).take(n as usize).filter(|&(_, external)| external == 0).map(|(m, _)| m);
        plain.chain([DRM_FORMAT_MOD_INVALID]).collect()
    }

    /// The DMA-BUF as the source texture. The texture keeps the buffer, so the EGLImage goes at once.
    pub fn import(&mut self, f: &FrameFormat, fd: RawFd, offset: u32, stride: u32) -> Result<(), String> {
        let mut attribs: Vec<egl::Attrib> = vec![
            egl::WIDTH as usize,
            f.w as usize,
            egl::HEIGHT as usize,
            f.h as usize,
            LINUX_DRM_FOURCC,
            f.fourcc as usize,
            PLANE0_FD,
            fd as usize,
            PLANE0_OFFSET,
            offset as usize,
            PLANE0_PITCH,
            stride as usize,
        ];
        if f.modifier != DRM_FORMAT_MOD_INVALID {
            attribs.extend([PLANE0_MODIFIER_LO, (f.modifier & 0xffff_ffff) as usize, PLANE0_MODIFIER_HI, (f.modifier >> 32) as usize]);
        }
        attribs.push(egl::ATTRIB_NONE);
        let (no_context, no_buffer) = unsafe { (egl::Context::from_ptr(egl::NO_CONTEXT), egl::ClientBuffer::from_ptr(null_mut())) };
        let image = self
            .egl
            .create_image(self.dpy, no_context, LINUX_DMA_BUF, no_buffer, &attribs)
            .map_err(failed("can't read the captured frame (eglCreateImage)"))?;
        unsafe {
            self.gl.bind_texture(glow::TEXTURE_2D, Some(self.src));
            (self.image_target)(glow::TEXTURE_2D, image.as_ptr());
        }
        let _ = self.egl.destroy_image(self.dpy, image);
        match unsafe { self.gl.get_error() } {
            glow::NO_ERROR => Ok(()),
            e => Err(format!("can't read the captured frame (GL error {e:#x})")),
        }
    }

    /// A shared-memory frame (BGRx/BGRA rows of `stride` bytes) as the source texture.
    pub fn upload(&mut self, f: &FrameFormat, bytes: &[u8], stride: u32) -> Result<(), String> {
        // GL reads whole rows: never past the end of what we were given
        if stride < f.w * 4 || (bytes.len() as u64) < stride as u64 * f.h as u64 {
            return Err(format!("a captured frame is too short: {} bytes, {stride} a row, for {}x{}", bytes.len(), f.w, f.h));
        }
        let gl = &self.gl;
        unsafe {
            gl.bind_texture(glow::TEXTURE_2D, Some(self.src));
            gl.pixel_store_i32(glow::UNPACK_ROW_LENGTH, (stride / 4) as i32);
            let (w, h, data) = (f.w as i32, f.h as i32, glow::PixelUnpackData::Slice(Some(bytes)));
            gl.tex_image_2d(glow::TEXTURE_2D, 0, glow::RGBA8 as i32, w, h, 0, glow::BGRA, glow::UNSIGNED_BYTE, data);
            gl.pixel_store_i32(glow::UNPACK_ROW_LENGTH, 0);
        }
        Ok(())
    }

    /// `crop` of the source into the 1920x1080 output, whole with black bars (Fit) or filling it with the
    /// edges cut (Fill). Waits for the GPU: the source buffer goes back to the compositor next.
    pub fn blit(&mut self, crop: Rect, fill: bool) {
        let ((sx, sy, sw, sh), (dx, dy, dw, dh)) = if fill {
            (fill_rect(crop.w, crop.h, OUT_W, OUT_H), (0, 0, OUT_W, OUT_H))
        } else {
            ((0, 0, crop.w, crop.h), fit_rect(crop.w, crop.h, OUT_W, OUT_H))
        };
        let (sx, sy) = (sx + crop.x, sy + crop.y);
        let gl = &self.gl;
        unsafe {
            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(self.src_fbo));
            gl.framebuffer_texture_2d(glow::READ_FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, Some(self.src), 0);
            gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(self.dst_fbo));
            gl.clear_color(0.0, 0.0, 0.0, 1.0);
            gl.clear(glow::COLOR_BUFFER_BIT);
            // row 0 is the top one in both textures: no flip
            let [x0, y0, x1, y1] = [sx, sy, sx + sw, sy + sh].map(|v| v as i32);
            let [u0, v0, u1, v1] = [dx, dy, dx + dw, dy + dh].map(|v| v as i32);
            gl.blit_framebuffer(x0, y0, x1, y1, u0, v0, u1, v1, glow::COLOR_BUFFER_BIT, glow::LINEAR);
            gl.finish();
        }
    }

    /// The 1920x1080 RGBA texture `blit` fills, for NVENC to read.
    pub fn output_texture(&self) -> u32 {
        self.dst.0.get()
    }

    /// One RGBA pixel of the output, counted from the top left.
    #[cfg(test)]
    pub fn read_output(&self, x: u32, y: u32) -> [u8; 4] {
        let mut px = [0; 4];
        unsafe {
            self.gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(self.dst_fbo));
            let data = glow::PixelPackData::Slice(Some(&mut px));
            self.gl.read_pixels(x as i32, y as i32, 1, 1, glow::RGBA, glow::UNSIGNED_BYTE, data);
        }
        px
    }
}

impl Drop for Gl {
    fn drop(&mut self) {
        // the textures go with the context; a newer context on this thread stays current
        if self.egl.get_current_context() == Some(self.ctx) {
            let _ = self.egl.make_current(self.dpy, None, None, None);
        }
        let _ = self.egl.destroy_context(self.dpy, self.ctx);
    }
}

// These need an NVIDIA GPU with its driver, as the Windows tests need a GPU.
#[cfg(test)]
mod tests {
    use super::*;

    const RED: [u8; 3] = [255, 0, 0];
    const GREEN: [u8; 3] = [0, 255, 0];
    const BLUE: [u8; 3] = [0, 0, 255];
    const BLACK: [u8; 3] = [0, 0, 0];

    /// `color(x, y)` drawn as a w x h BGRx picture, uploaded, and blitted.
    fn shown(w: u32, h: u32, crop: Rect, fill: bool, color: impl Fn(u32, u32) -> [u8; 3]) -> Gl {
        let mut bytes = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                let [r, g, b] = color(x, y);
                bytes.extend([b, g, r, 255]);
            }
        }
        let mut gl = Gl::new().unwrap();
        gl.upload(&FrameFormat { w, h, fourcc: XRGB8888, modifier: DRM_FORMAT_MOD_INVALID }, &bytes, w * 4).unwrap();
        gl.blit(crop, fill);
        gl
    }

    fn at(gl: &Gl, x: u32, y: u32) -> [u8; 3] {
        let [r, g, b, _] = gl.read_output(x, y);
        [r, g, b]
    }

    #[test]
    fn fit_letterboxes_a_square_window() {
        let gl = shown(900, 900, Rect { x: 0, y: 0, w: 900, h: 900 }, false, |_, _| RED);
        assert_eq!((at(&gl, 100, 540), at(&gl, 960, 540)), (BLACK, RED));
    }

    #[test]
    fn fill_cuts_the_edges() {
        let gl = shown(900, 900, Rect { x: 0, y: 0, w: 900, h: 900 }, true, |x, _| if x < 450 { RED } else { BLUE });
        assert_eq!((at(&gl, 5, 540), at(&gl, 1915, 540)), (RED, BLUE));
        assert_ne!(at(&gl, 960, 5), BLACK);
    }

    #[test]
    fn crop_shows_only_the_window() {
        // a Calculator cast: a small window in a buffer the size of its monitor (NOTES 2026-12-06)
        let gl = shown(3440, 1440, Rect { x: 0, y: 0, w: 410, h: 666 }, false, |x, y| if x < 410 && y < 666 { GREEN } else { BLUE });
        assert_eq!((at(&gl, 960, 540), at(&gl, 20, 540)), (GREEN, BLACK));
        for (x, y) in [(20, 20), (960, 20), (1900, 20), (20, 540), (960, 540), (1900, 540), (20, 1060), (960, 1060), (1900, 1060)] {
            assert_ne!(at(&gl, x, y), BLUE, "at {x},{y}");
        }
    }

    #[test]
    fn a_crop_inside_the_buffer_is_the_right_way_up() {
        // red top half, green bottom half, at an offset
        let crop = Rect { x: 600, y: 300, w: 1280, h: 720 };
        let color = |x: u32, y: u32| match (x.wrapping_sub(600) < 1280, y.wrapping_sub(300)) {
            (true, 0..360) => RED,
            (true, 360..720) => GREEN,
            _ => BLUE,
        };
        for fill in [false, true] {
            let gl = shown(2560, 1440, crop, fill, color);
            assert_eq!((at(&gl, 960, 100), at(&gl, 960, 980)), (RED, GREEN), "fill {fill}");
            assert_eq!((at(&gl, 10, 100), at(&gl, 1910, 980)), (RED, GREEN), "fill {fill}");
        }
    }

    #[test]
    fn a_short_shared_memory_frame_is_an_error() {
        let f = FrameFormat { w: 64, h: 36, fourcc: XRGB8888, modifier: DRM_FORMAT_MOD_INVALID };
        let mut gl = Gl::new().unwrap();
        assert!(gl.upload(&f, &[0; 64 * 35 * 4], 64 * 4).is_err(), "GL would read past its end");
        assert!(gl.upload(&f, &[0; 64 * 36 * 4], 60 * 4).is_err(), "rows shorter than the picture");
        assert!(gl.upload(&f, &[0; 64 * 36 * 4], 64 * 4).is_ok());
    }

    #[test]
    fn importable_modifiers_include_nvidias() {
        let m = Gl::new().unwrap().modifiers(XRGB8888);
        assert!(m.contains(&0x0300_0000_00e0_8014) && m.contains(&DRM_FORMAT_MOD_INVALID), "{m:x?}");
    }

    #[test]
    fn a_dropped_context_leaves_a_newer_one_current() {
        let old = Gl::new().unwrap();
        let mut new = Gl::new().unwrap();
        drop(old);
        let px = [0u8, 0, 255, 255].repeat(64 * 36);
        new.upload(&FrameFormat { w: 64, h: 36, fourcc: XRGB8888, modifier: DRM_FORMAT_MOD_INVALID }, &px, 64 * 4).unwrap();
        new.blit(Rect { x: 0, y: 0, w: 64, h: 36 }, false);
        assert_eq!(at(&new, 960, 540), RED);
    }
}
