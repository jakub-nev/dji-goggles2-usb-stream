//! The H.264 encoder on the shared device: NVENC on NVIDIA cards (proven with the goggles), Windows' own
//! hardware encoder (Media Foundation) on AMD and Intel, and on NVIDIA when NVENC can't open.
use crate::d3d::adapter_info;
use crate::mf::MfEncoder;
use crate::nvenc::{self, EncoderSettings};
use windows::Win32::Graphics::Direct3D11::{ID3D11Device, ID3D11Texture2D};

const NVIDIA: u32 = 0x10DE;

/// Which encoder to use: automatic in the app; the command line can force one (--encoder).
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub enum Pick {
    #[default]
    Auto,
    Nvenc,
    Mf,
}

pub fn parse_pick(s: &str) -> Option<Pick> {
    match s {
        "auto" => Some(Pick::Auto),
        "nvenc" => Some(Pick::Nvenc),
        "mf" => Some(Pick::Mf),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Nvenc,
    Mf,
}

/// The encoders to try, in order, on an adapter of PCI vendor `vendor`.
pub fn order(pick: Pick, vendor: u32) -> Vec<Kind> {
    match pick {
        Pick::Auto if vendor == NVIDIA => vec![Kind::Nvenc, Kind::Mf],
        Pick::Auto | Pick::Mf => vec![Kind::Mf],
        Pick::Nvenc => vec![Kind::Nvenc],
    }
}

pub enum Encoder {
    Nvenc(nvenc::Encoder),
    Mf(MfEncoder),
}

impl Encoder {
    pub fn open(device: &ID3D11Device, s: EncoderSettings, pick: Pick) -> Result<Encoder, String> {
        let adapter = adapter_info(device)?;
        let (mut nvenc_error, mut mf_error) = (None, None);
        for kind in order(pick, adapter.vendor) {
            match kind {
                Kind::Nvenc => match nvenc::Encoder::new(device, s) {
                    Ok(e) => return Ok(Encoder::Nvenc(e)),
                    Err(e) => nvenc_error = Some(e),
                },
                Kind::Mf => match MfEncoder::new(device, &s) {
                    Ok(e) => return Ok(Encoder::Mf(e)),
                    Err(e) => mf_error = Some(e),
                },
            }
        }
        // an encoder that is there but failed says why; none at all names the graphics card
        let mut msg = match mf_error {
            Some(e) if !e.starts_with("no hardware H.264 encoder") => e,
            _ => format!("No hardware H.264 encoder found on {}", adapter.name),
        };
        if let Some(e) = nvenc_error {
            msg += &format!(" (NVENC: {e})");
        }
        Err(msg)
    }

    /// One frame as an Annex-B access unit; empty when the encoder holds the frame back (Media Foundation).
    pub fn encode(&mut self, nv12: &ID3D11Texture2D, force_idr: bool) -> Result<Vec<u8>, String> {
        match self {
            Encoder::Nvenc(e) => e.encode(nv12, force_idr),
            Encoder::Mf(e) => e.encode(nv12, force_idr),
        }
    }

    pub fn name(&self) -> String {
        match self {
            Encoder::Nvenc(_) => "NVIDIA NVENC".into(),
            Encoder::Mf(e) => e.name().into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nvenc::EncoderSettings;

    #[test]
    fn order_prefers_nvenc_on_nvidia_only() {
        assert_eq!(order(Pick::Auto, 0x10DE), [Kind::Nvenc, Kind::Mf]);
        assert_eq!(order(Pick::Auto, 0x1002), [Kind::Mf]); // AMD
        assert_eq!(order(Pick::Auto, 0x8086), [Kind::Mf]); // Intel
        assert_eq!(order(Pick::Nvenc, 0x8086), [Kind::Nvenc]);
        assert_eq!(order(Pick::Mf, 0x10DE), [Kind::Mf]);
        assert_eq!(["auto", "nvenc", "mf", "foo"].map(parse_pick), [Some(Pick::Auto), Some(Pick::Nvenc), Some(Pick::Mf), None]);
    }

    fn open_here(pick: Pick) -> Encoder {
        let device = crate::d3d::create_device().unwrap();
        Encoder::open(&device, EncoderSettings { fps: 100, kbps: 25_000 }, pick).unwrap()
    }

    #[test]
    fn open_auto_on_this_pc_is_nvenc() {
        assert_eq!(open_here(Pick::Auto).name(), "NVIDIA NVENC");
    }

    #[test]
    fn open_mf_on_this_pc_is_nvidias_mft() {
        let name = open_here(Pick::Mf).name();
        assert!(!name.is_empty() && name != "NVIDIA NVENC", "{name}");
    }
}
