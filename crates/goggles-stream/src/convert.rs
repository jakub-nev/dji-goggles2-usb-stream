//! GPU scale, letterbox and BGRA -> NV12 to 1920x1080, with the D3D11 video processor.
//! One Blt per frame; the picture never leaves the GPU.
use std::mem::ManuallyDrop;
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::Interface;

pub const OUT_W: u32 = 1920;
pub const OUT_H: u32 = 1080;

/// Aspect-fit (sw x sh) into (dw x dh): (x, y, w, h), all even for NV12's half-size chroma.
pub fn fit_rect(sw: u32, sh: u32, dw: u32, dh: u32) -> (u32, u32, u32, u32) {
    let (sw, sh, dw, dh) = (sw as u64, sh as u64, dw as u64, dh as u64);
    let (w, h) = if sw * dh >= dw * sh { (dw, sh * dw / sw) } else { (sw * dh / sh, dh) };
    let (w, h) = (w & !1, h & !1);
    ((((dw - w) / 2) & !1) as u32, (((dh - h) / 2) & !1) as u32, w as u32, h as u32)
}

/// The centred part of (sw x sh) with the shape of (dw x dh): (x, y, w, h), even as in fit_rect. Fill
/// scales it to the whole output; the rest of the source is cut off.
pub fn fill_rect(sw: u32, sh: u32, dw: u32, dh: u32) -> (u32, u32, u32, u32) {
    let (sw, sh, dw, dh) = (sw as u64, sh as u64, dw as u64, dh as u64);
    let (w, h) = if sw * dh >= dw * sh { (sh * dw / dh, sh) } else { (sw, sw * dh / dw) };
    let (w, h) = (w & !1, h & !1);
    ((((sw - w) / 2) & !1) as u32, (((sh - h) / 2) & !1) as u32, w as u32, h as u32)
}

/// The processor for one source texture size, with its output view.
struct Processor {
    size: (u32, u32),
    enumerator: ID3D11VideoProcessorEnumerator,
    vp: ID3D11VideoProcessor,
    out_view: ID3D11VideoProcessorOutputView,
    /// The last source texture's input view: the capture keeps one texture until a resize.
    input: Option<(ID3D11Texture2D, ID3D11VideoProcessorInputView)>,
}

pub struct Converter {
    video: ID3D11VideoDevice,
    ctx: ID3D11VideoContext1,
    immediate: ID3D11DeviceContext,
    out: ID3D11Texture2D,
    proc: Option<Processor>,
    /// Fill the whole output, cutting the source's edges, instead of fitting it with black bars.
    pub fill: bool,
}

impl Converter {
    pub fn new(device: &ID3D11Device) -> Result<Converter, String> {
        let make = || -> windows::core::Result<Converter> {
            let desc = D3D11_TEXTURE2D_DESC {
                Width: OUT_W,
                Height: OUT_H,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_NV12,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
                ..Default::default()
            };
            let mut out = None;
            unsafe { device.CreateTexture2D(&desc, None, Some(&mut out))? };
            let immediate = unsafe { device.GetImmediateContext()? };
            Ok(Converter {
                video: device.cast()?,
                ctx: immediate.cast()?,
                immediate,
                out: out.unwrap(),
                proc: None,
                fill: false,
            })
        };
        make().map_err(|e| format!("no GPU video processor: {e}"))
    }

    fn processor(&self, size: (u32, u32)) -> windows::core::Result<Processor> {
        let rate = DXGI_RATIONAL { Numerator: 100, Denominator: 1 };
        let content = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            InputFrameRate: rate,
            InputWidth: size.0,
            InputHeight: size.1,
            OutputFrameRate: rate,
            OutputWidth: OUT_W,
            OutputHeight: OUT_H,
            Usage: D3D11_VIDEO_USAGE_OPTIMAL_SPEED,
        };
        unsafe {
            let enumerator = self.video.CreateVideoProcessorEnumerator(&content)?;
            let vp = self.video.CreateVideoProcessor(&enumerator, 0)?;
            let view_desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
                ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 { Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 } },
            };
            let mut out_view = None;
            self.video.CreateVideoProcessorOutputView(&self.out, &enumerator, &view_desc, Some(&mut out_view))?;
            self.ctx.VideoProcessorSetStreamFrameFormat(&vp, 0, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE);
            self.ctx.VideoProcessorSetStreamAutoProcessingMode(&vp, 0, false);
            self.ctx.VideoProcessorSetStreamColorSpace1(&vp, 0, DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709);
            self.ctx.VideoProcessorSetOutputColorSpace1(&vp, DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709);
            let black = D3D11_VIDEO_COLOR { Anonymous: D3D11_VIDEO_COLOR_0 { YCbCr: D3D11_VIDEO_COLOR_YCbCrA { Y: 16.0 / 255.0, Cb: 0.5, Cr: 0.5, A: 1.0 } } };
            self.ctx.VideoProcessorSetOutputBackgroundColor(&vp, true, &black);
            Ok(Processor { size, enumerator, vp, out_view: out_view.unwrap(), input: None })
        }
    }

    /// The (0, 0, w, h) part of `src`, letterboxed into the 1920x1080 NV12 output texture.
    pub fn convert(&mut self, src: &ID3D11Texture2D, w: u32, h: u32) -> Result<&ID3D11Texture2D, String> {
        self.blt(src, w, h).map_err(|e| format!("GPU conversion failed: {e}"))?;
        Ok(&self.out)
    }

    fn blt(&mut self, src: &ID3D11Texture2D, w: u32, h: u32) -> windows::core::Result<()> {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { src.GetDesc(&mut desc) };
        let size = (desc.Width, desc.Height);
        if self.proc.as_ref().is_none_or(|p| p.size != size) {
            self.proc = Some(self.processor(size)?);
        }
        let fill = self.fill;
        let p = self.proc.as_mut().unwrap();
        if p.input.as_ref().is_none_or(|(t, _)| t != src) {
            let view_desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
                FourCC: 0,
                ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 { Texture2D: D3D11_TEX2D_VPIV { MipSlice: 0, ArraySlice: 0 } },
            };
            let mut view = None;
            unsafe { self.video.CreateVideoProcessorInputView(src, &p.enumerator, &view_desc, Some(&mut view))? };
            p.input = Some((src.clone(), view.unwrap()));
        }
        let rect = |(x, y, w, h): (u32, u32, u32, u32)| RECT { left: x as i32, top: y as i32, right: (x + w) as i32, bottom: (y + h) as i32 };
        let (source, dest) = if fill {
            (rect(fill_rect(w, h, OUT_W, OUT_H)), rect((0, 0, OUT_W, OUT_H)))
        } else {
            (rect((0, 0, w, h)), rect(fit_rect(w, h, OUT_W, OUT_H)))
        };
        let view = p.input.as_ref().unwrap().1.clone();
        let stream = D3D11_VIDEO_PROCESSOR_STREAM {
            Enable: true.into(),
            pInputSurface: ManuallyDrop::new(Some(view)),
            ..Default::default()
        };
        let result = unsafe {
            self.ctx.VideoProcessorSetStreamSourceRect(&p.vp, 0, true, Some(&source));
            self.ctx.VideoProcessorSetStreamDestRect(&p.vp, 0, true, Some(&dest));
            self.ctx.VideoProcessorBlt(&p.vp, &p.out_view, 0, std::slice::from_ref(&stream))
        };
        drop(ManuallyDrop::into_inner(stream.pInputSurface)); // the view clone's reference
        // submit the copy and conversion now: left queued, NVENC waited ~6 ms for the driver to flush them
        unsafe { self.immediate.Flush() };
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::d3d::{self, cleared_bgra};

    #[test]
    fn fit_rect_cases() {
        assert_eq!(fit_rect(1920, 1080, 1920, 1080), (0, 0, 1920, 1080));
        assert_eq!(fit_rect(2560, 1440, 1920, 1080), (0, 0, 1920, 1080));
        assert_eq!(fit_rect(3440, 1440, 1920, 1080), (0, 138, 1920, 802)); // h 803.7 -> 802, y 139 -> 138
        assert_eq!(fit_rect(1280, 1024, 1920, 1080), (284, 0, 1350, 1080)); // x 285 -> 284
        assert_eq!(fit_rect(1080, 1920, 1920, 1080), (656, 0, 606, 1080)); // w 607.5 -> 606, x 657 -> 656
    }

    #[test]
    fn fill_rect_cases() {
        // the centred part of the source with the goggles' 16:9 shape
        assert_eq!(fill_rect(1920, 1080, 1920, 1080), (0, 0, 1920, 1080));
        assert_eq!(fill_rect(2560, 1440, 1920, 1080), (0, 0, 2560, 1440));
        assert_eq!(fill_rect(3440, 1440, 1920, 1080), (440, 0, 2560, 1440)); // ultrawide: the sides go
        assert_eq!(fill_rect(1280, 1024, 1920, 1080), (0, 152, 1280, 720)); // 5:4: top and bottom go
        assert_eq!(fill_rect(1080, 1920, 1920, 1080), (0, 656, 1080, 606)); // h 607.5 -> 606, y 657 -> 656
    }

    /// Y at (x, y) of a 1920x1080 NV12 texture, read back through a staging copy.
    fn luma_at(device: &ID3D11Device, nv12: &ID3D11Texture2D, x: usize, y: usize) -> u8 {
        unsafe {
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            nv12.GetDesc(&mut desc);
            desc.Usage = D3D11_USAGE_STAGING;
            desc.BindFlags = 0;
            desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
            let mut staging = None;
            device.CreateTexture2D(&desc, None, Some(&mut staging)).unwrap();
            let staging = staging.unwrap();
            let ctx = device.GetImmediateContext().unwrap();
            ctx.CopyResource(&staging, nv12);
            let mut map = D3D11_MAPPED_SUBRESOURCE::default();
            ctx.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut map)).unwrap();
            let v = *(map.pData as *const u8).add(y * map.RowPitch as usize + x);
            ctx.Unmap(&staging, 0);
            v
        }
    }

    #[test]
    fn red_ultrawide_is_letterboxed() {
        d3d::init_process();
        let device = d3d::create_device().unwrap();
        let mut conv = Converter::new(&device).unwrap();
        let red = cleared_bgra(&device, 3440, 1440, [1.0, 0.0, 0.0, 1.0]);
        let nv12 = conv.convert(&red, 3440, 1440).unwrap().clone();
        let y = |x, y| luma_at(&device, &nv12, x, y);
        assert!(y(960, 540).abs_diff(63) <= 3, "red in BT.709 limited range: Y {}", y(960, 540));
        assert!(y(960, 60).abs_diff(16) <= 1, "top bar black: Y {}", y(960, 60));
        assert!(y(960, 1060).abs_diff(16) <= 1, "bottom bar black: Y {}", y(960, 1060));
    }

    #[test]
    fn red_ultrawide_fills_the_screen() {
        d3d::init_process();
        let device = d3d::create_device().unwrap();
        let mut conv = Converter::new(&device).unwrap();
        conv.fill = true;
        let red = cleared_bgra(&device, 3440, 1440, [1.0, 0.0, 0.0, 1.0]);
        let nv12 = conv.convert(&red, 3440, 1440).unwrap().clone();
        let y = |x, y| luma_at(&device, &nv12, x, y);
        for (x, yy) in [(960, 540), (960, 4), (960, 1076), (4, 540), (1916, 540)] {
            assert!(y(x, yy).abs_diff(63) <= 3, "red at ({x}, {yy}), no bars: Y {}", y(x, yy));
        }
    }

    #[test]
    fn size_change_rebuilds_processor() {
        d3d::init_process();
        let device = d3d::create_device().unwrap();
        let mut conv = Converter::new(&device).unwrap();
        conv.convert(&cleared_bgra(&device, 3440, 1440, [1.0, 0.0, 0.0, 1.0]), 3440, 1440).unwrap();
        let green = cleared_bgra(&device, 1280, 1024, [0.0, 1.0, 0.0, 1.0]);
        let nv12 = conv.convert(&green, 1280, 1024).unwrap().clone();
        let y = |x, y| luma_at(&device, &nv12, x, y);
        assert!(y(960, 540).abs_diff(173) <= 3, "green in BT.709 limited range: Y {}", y(960, 540));
        assert!(y(100, 540).abs_diff(16) <= 1, "left bar black: Y {}", y(100, 540));
    }
}
