//! The Linux frame path: PipeWire capture -> GL scale to 1920x1080 -> NVENC, all on the GPU.
use crate::gl::{Gl, XRGB8888};
use crate::nvenc::{Encoder, EncoderSettings};
use crate::portal::{Ended, Picked};
use crate::pw_capture::{Capture, FrameData};
use crate::stream::{FramePath, FrameTimes};
use std::time::Duration;

/// Frames in a row that can't be read before the run ends with the reason: one can go wrong while a
/// window is being resized.
const BAD_FRAMES: u32 = 30;

pub struct LinuxPath {
    // the encoder reads the GL context's texture: it goes first, the context last
    encoder: Encoder,
    capture: Capture,
    gl: Gl,
    ended: Ended,
    window: bool,
    fill: bool,
    bad: u32,
}

impl LinuxPath {
    pub fn new(picked: &Picked, s: EncoderSettings, fill: bool) -> Result<LinuxPath, String> {
        let gl = Gl::new()?;
        let encoder = Encoder::new_gl(s)?;
        let capture = Capture::start(picked.remote()?, picked.node, &gl.modifiers(XRGB8888))?;
        Ok(LinuxPath { encoder, capture, gl, ended: picked.ended.clone(), window: picked.window, fill, bad: 0 })
    }
}

impl FramePath for LinuxPath {
    fn latest(&mut self) -> Result<Option<FrameTimes>, String> {
        let (gl, fill) = (&mut self.gl, self.fill);
        let arrived = self.capture.with_newest(|f| {
            match f.data {
                FrameData::DmaBuf { fd, offset, stride } => gl.import(&f.format, fd, offset, stride)?,
                FrameData::Shm { bytes, stride } => gl.upload(&f.format, bytes, stride)?,
            }
            gl.blit(f.crop, fill);
            Ok(())
        });
        match arrived {
            Ok(None) => Ok(None),
            Ok(Some(arrived_100ns)) => {
                self.bad = 0;
                Ok(Some(FrameTimes { arrived_100ns, shown_100ns: None }))
            }
            Err(e) => {
                self.bad += 1;
                if self.bad == 1 {
                    out!("skipped a frame: {e}");
                }
                if self.bad < BAD_FRAMES { Ok(None) } else { Err(e) }
            }
        }
    }

    fn wait_frame(&mut self, timeout: Duration) {
        self.capture.wait(timeout);
    }

    fn idle(&mut self, time: Duration) {
        self.capture.idle(time);
    }

    fn encode(&mut self, force_idr: bool) -> Result<Vec<u8>, String> {
        self.encoder.encode_gl(self.gl.output_texture(), force_idr)
    }

    fn encoder_name(&self) -> String {
        "NVIDIA NVENC".into()
    }

    fn gone(&self) -> Option<String> {
        let why = self.capture.gone().or_else(|| self.ended.check().then(|| "the desktop ended it".into()));
        why.map(|why| format!("{} ({why})", if self.window { "The window was closed" } else { "Screen sharing ended" }))
    }
}

/// By hand, on a real desktop without goggles: GNOME's dialog, or no dialog with a token from an earlier run.
///   GOGGLES_TOKEN=/tmp/token SECONDS=10 cargo test --release -p goggles-stream live_ -- --ignored --nocapture
/// SHM=1 asks for shared memory only.
#[cfg(test)]
mod live {
    use super::*;
    use crate::clock::now_100ns;
    use std::time::Instant;

    #[test]
    #[ignore = "needs a desktop session and someone to pick a window"]
    fn live_capture_reaches_the_encoder() {
        let var = |name| std::env::var(name).ok();
        let token_file = var("GOGGLES_TOKEN");
        let token = token_file.as_ref().and_then(|f| std::fs::read_to_string(f).ok());
        let asked = Instant::now();
        let picked = crate::portal::open(token.as_deref()).unwrap();
        out!("picked {} in {:.1} s, token {}", picked.label(), asked.elapsed().as_secs_f64(), picked.token.is_some());
        if let (Some(f), Some(t)) = (token_file, &picked.token) {
            std::fs::write(f, t).unwrap();
        }
        let mut path = LinuxPath::new(&picked, EncoderSettings { fps: 100, kbps: 25_000 }, false).unwrap();
        if var("SHM").is_some() {
            path.capture = Capture::start(picked.remote().unwrap(), picked.node, &[]).unwrap();
        }
        let end = Instant::now() + Duration::from_secs(var("SECONDS").map_or(10, |s| s.parse().unwrap()));
        let (mut frames, mut delays, mut lit) = (0, Vec::new(), 0);
        while Instant::now() < end && path.gone().is_none() {
            let Some(f) = path.latest().unwrap() else {
                path.wait_frame(Duration::from_millis(45));
                continue;
            };
            let au = goggles::h264::app_layout(&path.encode(frames == 0).unwrap());
            delays.push((now_100ns() - f.arrived_100ns) as f64 / 1e4);
            assert_eq!(goggles::h264::goggles_rules(&au), Ok(()), "frame {frames}");
            frames += 1;
            let mut points = (1..20).flat_map(|x| [270, 540, 810].map(|y| (x * 96, y)));
            lit += u32::from(points.any(|(x, y)| path.gl.read_output(x, y)[..3] != [0, 0, 0]));
            path.idle(Duration::from_millis(5));
        }
        delays.sort_by(f64::total_cmp);
        out!("{frames} frames, {lit} not black, arrival to encoded p50 {:?} ms, gone {:?}", delays.get(delays.len() / 2), path.gone());
        assert!(frames > 0 && lit == frames, "a black picture");
    }
}
