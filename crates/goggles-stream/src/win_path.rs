//! The Windows frame path: Windows Graphics Capture -> D3D11 convert to NV12 -> NVENC or Media Foundation.
use crate::capture::{Capture, Source};
use crate::convert::Converter;
use crate::d3d;
use crate::encoder::{Encoder, Pick};
use crate::nvenc::EncoderSettings;
use crate::stream::{FramePath, FrameTimes};
use std::time::Duration;
use windows::Win32::Graphics::Direct3D11::ID3D11Texture2D;

pub struct WinPath {
    capture: Capture,
    converter: Converter,
    encoder: Encoder,
    /// The last converted frame, encoded again for a repeat.
    nv12: Option<ID3D11Texture2D>,
}

impl WinPath {
    pub fn new(source: Source, fill: bool, s: EncoderSettings, pick: Pick) -> Result<WinPath, String> {
        d3d::init_process();
        let device = d3d::create_device().map_err(|e| format!("no Direct3D 11 GPU: {e}"))?;
        let capture = Capture::start(&device, source)?;
        let mut converter = Converter::new(&device)?;
        converter.fill = fill;
        let encoder = Encoder::open(&device, s, pick)?;
        Ok(WinPath { capture, converter, encoder, nv12: None })
    }
}

impl FramePath for WinPath {
    fn latest(&mut self) -> Result<Option<FrameTimes>, String> {
        let Some(f) = self.capture.latest()? else { return Ok(None) };
        let times = FrameTimes { arrived_100ns: f.arrived_100ns, shown_100ns: Some(f.time_100ns) };
        self.nv12 = Some(self.converter.convert(f.texture, f.width, f.height)?.clone());
        Ok(Some(times))
    }

    fn wait_frame(&mut self, timeout: Duration) {
        self.capture.wait_frame(timeout);
    }

    fn encode(&mut self, force_idr: bool) -> Result<Vec<u8>, String> {
        let frame = self.nv12.as_ref().ok_or("no frame to encode yet")?;
        self.encoder.encode(frame, force_idr)
    }

    fn encoder_name(&self) -> String {
        self.encoder.name()
    }
}
