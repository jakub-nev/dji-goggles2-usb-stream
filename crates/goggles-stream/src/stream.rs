//! The sender loop: capture -> GPU convert -> NVENC -> goggles at a fixed fps tick, nothing queued.
//!
//! One thread. Each tick takes the newest captured frame (or repeats the last one, so the goggles get
//! a steady stream on a still screen), encodes it, and sends it at once if the flow control allows.
//! PC delay: from Windows handing us the frame to the end of its USB write (tick wait, conversion,
//! encoding, USB). "vs monitor": from the frame's own timestamp, roughly when the monitor shows it, to
//! the same point; negative when the goggles get the frame before the monitor shows it.
use crate::capture::{Capture, Source, find_window, monitor, qpc_100ns};
use crate::convert::Converter;
use crate::nvenc::{Encoder, EncoderSettings};
use crate::{d3d, usb};
use goggles::duml::MAX_FRAME;
use goggles::flow::FlowControl;
use goggles::h264::{app_layout, is_idr_au};
use goggles::session::Session;
use std::io::Write;
use std::sync::mpsc::{SyncSender, sync_channel};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub struct Options {
    pub window: Option<String>,
    pub monitor: usize,
    pub fps: u32,
    pub kbps: u32,
    pub seconds: Option<f64>,
    pub trace: Option<String>,
}

/// Nearest-rank percentile; sorts `v`. 0 for no values.
fn percentile(v: &mut [f64], p: f64) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(f64::total_cmp);
    v[((p / 100.0 * v.len() as f64).ceil() as usize).clamp(1, v.len()) - 1]
}

/// One second of frames.
#[derive(Default)]
struct Stats {
    sent: u32,
    new: u32,
    repeat: u32,
    dropped: u32,  // encoded but not sent while the session was up
    oversize: u32, // of those, over MAX_FRAME
    bytes: usize,
    max: usize,
    delays: Vec<f64>,
    vs_monitor: Vec<f64>,
    idr_requests: u32,
}

impl Stats {
    fn line(&mut self, secs: f64, failed: u64) -> String {
        let avg = if self.sent > 0 { self.bytes as f64 / self.sent as f64 } else { 0.0 };
        format!(
            "{:5.1} fps sent | new {} repeat {} dropped {} oversize {} | avg {:.1} KB max {:.1} KB | PC delay p50 {:.1} p99 {:.1} max {:.1} ms | vs monitor p50 {:.1} ms | IDR requests {} failed {}",
            self.sent as f64 / secs,
            self.new,
            self.repeat,
            self.dropped,
            self.oversize,
            avg / 1024.0,
            self.max as f64 / 1024.0,
            percentile(&mut self.delays, 50.0),
            percentile(&mut self.delays, 99.0),
            percentile(&mut self.delays, 100.0),
            percentile(&mut self.vs_monitor, 50.0),
            self.idr_requests,
            failed,
        )
    }
}

/// Per-tick lines to a file, written on another thread; lines are dropped rather than ever blocking the loop.
fn trace_writer(path: &str) -> Result<SyncSender<String>, String> {
    let file = std::fs::File::create(path).map_err(|e| format!("can't write {path}: {e}"))?;
    let (tx, rx) = sync_channel::<String>(1024);
    std::thread::spawn(move || {
        let mut out = std::io::LineWriter::new(file);
        for line in rx {
            if out.write_all(line.as_bytes()).is_err() {
                return;
            }
        }
    });
    Ok(tx)
}

pub fn run(o: Options) -> Result<(), String> {
    d3d::init_process();
    let device = d3d::create_device().map_err(|e| format!("no Direct3D 11 GPU: {e}"))?;
    let (source, what) = match &o.window {
        Some(title) => (Source::Window(find_window(title).ok_or(format!("no visible window titled like {title:?}"))?), format!("window {title:?}")),
        None => (Source::Monitor(monitor(o.monitor).ok_or(format!("no monitor {}", o.monitor))?), format!("monitor {}", o.monitor)),
    };
    let mut capture = Capture::start(&device, source)?;
    let mut converter = Converter::new(&device)?;
    let mut encoder = Encoder::new(&device, EncoderSettings { fps: o.fps, kbps: o.kbps })?;
    let mut session = Session::new(Box::new(usb::open_goggles));
    let mut flow = FlowControl::new(Duration::from_secs(1));
    let trace = o.trace.as_deref().map(trace_writer).transpose()?;
    println!("sending {what} at {} fps, {} kbit/s to the goggles over USB (Ctrl+C stops)", o.fps, o.kbps);

    let period = Duration::from_secs_f64(1.0 / o.fps as f64);
    let start = Instant::now();
    let (mut next, mut last_stat) = (start, start);
    let mut nv12 = None; // the last converted frame, repeated when nothing new arrives
    let (mut arrived_at, mut shown_at) = (0, 0);
    let (mut force_idr, mut was_ready) = (true, false);
    let mut stats = Stats::default();
    while o.seconds.is_none_or(|s| start.elapsed().as_secs_f64() < s) {
        // fixed tick; when more than a period late, start over from now rather than burst
        next += period;
        let now = Instant::now();
        if next > now {
            std::thread::sleep(next - now);
        } else if now - next > period {
            next = now;
        }
        let now = Instant::now();

        session.poll(now);
        for m in session.take_messages() {
            println!("goggles: {m}");
        }
        let ready = session.ready();
        let keyframe = session.take_need_keyframe() || (ready && !was_ready);
        was_ready = ready;
        if keyframe && flow.reset(now) {
            force_idr = true;
            stats.idr_requests += 1;
        }

        let new = match capture.latest()? {
            Some(f) => {
                nv12 = Some(converter.convert(f.texture, f.width, f.height)?.clone());
                (arrived_at, shown_at) = (f.arrived_100ns, f.time_100ns);
                true
            }
            None => false,
        };
        let Some(frame) = &nv12 else { continue };
        let au = app_layout(&encoder.encode(frame, force_idr)?);
        force_idr = false;
        let (idr, fits) = (is_idr_au(&au), au.len() <= MAX_FRAME);
        let (send, want_idr) = flow.decide(ready, idr, ready && fits, now);
        if want_idr {
            force_idr = true;
            stats.idr_requests += 1;
        }
        let (mut delay, mut vs_monitor) = (None, None);
        if send {
            let t_ms = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as i64;
            session.send_au(&au, t_ms)?;
            if new {
                let done = qpc_100ns();
                delay = Some((done - arrived_at) as f64 / 10_000.0);
                vs_monitor = Some((done - shown_at) as f64 / 10_000.0);
            }
            stats.sent += 1;
            stats.bytes += au.len();
            stats.max = stats.max.max(au.len());
        } else if ready {
            stats.dropped += 1;
            stats.oversize += u32::from(!fits);
        }
        if new {
            stats.new += 1;
        } else {
            stats.repeat += 1;
        }
        stats.delays.extend(delay);
        stats.vs_monitor.extend(vs_monitor);
        if let Some(t) = &trace {
            let ms = |v: Option<f64>| v.map_or("-".into(), |d| format!("{d:.2}"));
            let (d, m) = (ms(delay), ms(vs_monitor));
            let line = format!(
                "{:.3} frame {} idr={} new={} sent={} fits={} delay_ms={d} vs_monitor_ms={m}\n",
                start.elapsed().as_secs_f64() * 1000.0,
                au.len(),
                idr as u8,
                new as u8,
                send as u8,
                fits as u8
            );
            let _ = t.try_send(line);
        }
        if now - last_stat >= Duration::from_secs(1) {
            println!("{}", stats.line((now - last_stat).as_secs_f64(), session.failed()));
            stats = Stats::default();
            last_stat = now;
        }
    }
    session.close();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percentiles() {
        let mut d: Vec<f64> = (1..=100).map(f64::from).collect();
        d.reverse(); // percentile() sorts
        assert_eq!(percentile(&mut d, 50.0), 50.0);
        assert_eq!(percentile(&mut d, 99.0), 99.0);
        assert_eq!(percentile(&mut d, 100.0), 100.0);
        assert_eq!(percentile(&mut [], 50.0), 0.0);
    }
}
