//! The sender loop: capture -> GPU convert -> NVENC -> goggles at a fixed fps tick, nothing queued.
//!
//! One thread. A frame is encoded as soon as Windows delivers it, at most one per frame period (a faster
//! monitor's extra frames are skipped); after two periods with nothing new the last frame is repeated,
//! so the goggles keep getting a stream on a still screen. Each frame is sent at once if flow control allows.
//! PC delay: from Windows handing us the frame to the end of its USB write (tick wait, conversion,
//! encoding, USB). "vs monitor": from the frame's own timestamp, roughly when the monitor shows it, to
//! the same point; negative when the goggles get the frame before the monitor shows it.
use crate::capture::{Capture, Source, find_window, monitor, qpc_100ns, window_title};
use crate::convert::Converter;
use crate::encoder::{Encoder, Pick};
use crate::nvenc::EncoderSettings;
use crate::{d3d, usb};
use goggles::duml::MAX_FRAME;
use goggles::flow::FlowControl;
use goggles::h264::{app_layout, is_idr_au};
use goggles::session::Session;
use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{SyncSender, sync_channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// What the app shows; updated by the loop.
#[derive(Clone, Debug, Default)]
pub struct Status {
    /// The session's latest status line.
    pub goggles: String,
    pub ready: bool,
    /// What is being captured, once it was found.
    pub source: Option<String>,
    pub streaming: bool,
    pub fps: f32,
    pub delay_p50_ms: f32,
    pub error: Option<String>,
    /// The encoder in use, once a run started (for the window's Advanced section and the log).
    pub encoder: String,
    /// Frames dropped in the last second as too big for the goggles.
    pub oversize: u32,
}

/// How the app stops the loop and reads its status.
#[derive(Clone, Default)]
pub struct Control {
    pub stop: Arc<AtomicBool>,
    /// Ends the current run only (new settings); the engine starts the next one with the same session.
    pub restart: Arc<AtomicBool>,
    pub status: Arc<Mutex<Status>>,
}

#[derive(Debug)]
pub struct Options {
    pub window: Option<String>,
    pub monitor: usize,
    pub fps: u32,
    pub kbps: u32,
    pub seconds: Option<f64>,
    pub trace: Option<String>,
    pub encoder: Pick,
    /// Fill the goggles' screen, cutting the source's edges, instead of black bars.
    pub fill: bool,
}

/// When the frame just picked up counts as encoded, for the one-frame-per-period cap.
/// On the period grid unless more than a period late: counting from the pick-up time instead let each
/// period gain the sleep's overshoot, and the loop never reached 100 fps (94.9 at most).
fn next_slot(prev: Instant, now: Instant, period: Duration) -> Instant {
    let slot = prev + period;
    if now.saturating_duration_since(slot) < period { slot } else { now }
}

/// What to say while a source has sent no picture yet. Monitors are labelled "Whole screen …" (app) or
/// "monitor …" (command line); anything else is a window, which sends nothing while minimized.
/// What to tell the pilot after `in_a_row` keyframes too big for the goggles: all dropped, so the picture
/// stays frozen. One or two happen; the next one usually fits.
fn keyframe_hint(in_a_row: u32, bytes: usize) -> Option<String> {
    (in_a_row >= 3).then(|| {
        format!(
            "keyframes come out at {} KB and the goggles take {} KB, so the picture can't update: lower the quality in Advanced",
            bytes / 1000,
            MAX_FRAME / 1000
        )
    })
}

fn no_picture_hint(what: &str) -> String {
    if what.starts_with("Whole screen") || what.starts_with("monitor ") {
        format!("no picture yet from {what}")
    } else {
        format!("no picture yet from {what}: is it minimized? Restore it, then it shows up by itself")
    }
}

/// Whether to force another IDR. The goggles ignore the first one, sent right as the session comes up
/// (seen 2026-12-04: the picture appeared only at the next IDR), so it is repeated 0.5 s and 1.5 s later;
/// after that one every 15 s of clock time. NVENC's own GOP counted frames: on a still screen, which
/// encodes ~50 frames a second, its "15 s" took 30.
fn idr_due(since_ready: Duration, since_last_idr: Duration) -> bool {
    let last_idr_at = since_ready.saturating_sub(since_last_idr); // when, after the session came up
    let missed_repeat = [0.5, 1.5].iter().any(|&t| {
        let t = Duration::from_secs_f64(t);
        since_ready >= t && last_idr_at < t
    });
    missed_repeat || since_last_idr >= Duration::from_secs(15)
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

/// The command line: finds the window or monitor in `o`, then streams until `o.seconds` pass or
/// `ctrl.stop` is set.
pub fn run(o: Options, ctrl: &Control) -> Result<(), String> {
    d3d::init_process();
    let (source, what) = match &o.window {
        Some(title) => {
            let hwnd = find_window(title).ok_or(format!("no visible window titled like {title:?}"))?;
            (Source::Window(hwnd), format!("window {:?}", window_title(hwnd)))
        }
        None => (Source::Monitor(monitor(o.monitor).ok_or(format!("no monitor {}", o.monitor))?), format!("monitor {}", o.monitor)),
    };
    let mut session = Session::new(Box::new(usb::open_goggles));
    run_source(source, what, &o, ctrl, &mut session)
}

/// Streams `source` to the goggles of `session` (kept by the caller across sources) until `o.seconds`
/// pass or `ctrl.stop` is set.
pub fn run_source(source: Source, what: String, o: &Options, ctrl: &Control, session: &mut Session) -> Result<(), String> {
    d3d::init_process();
    let device = d3d::create_device().map_err(|e| format!("no Direct3D 11 GPU: {e}"))?;
    let mut capture = Capture::start(&device, source)?;
    let mut converter = Converter::new(&device)?;
    converter.fill = o.fill;
    let mut encoder = Encoder::open(&device, EncoderSettings { fps: o.fps, kbps: o.kbps }, o.encoder)?;
    let encoder_name = encoder.name();
    out!("encoder: {encoder_name}");
    let mut flow = FlowControl::new(Duration::from_secs(1));
    let trace = o.trace.as_deref().map(trace_writer).transpose()?;
    out!("sending {what} at {} fps, {} kbit/s to the goggles over USB (Ctrl+C stops)", o.fps, o.kbps);
    *ctrl.status.lock().unwrap() = Status { source: Some(what.clone()), encoder: encoder_name, ..Status::default() };

    let period = Duration::from_secs_f64(1.0 / o.fps as f64);
    let start = Instant::now();
    let repeat_after = 2 * period;
    let (mut last_encode, mut last_stat) = (start, start);
    let mut nv12 = None; // the last converted frame, repeated when nothing new arrives
    let (mut arrived_at, mut shown_at) = (0, 0);
    let (mut force_idr, mut was_ready) = (true, false);
    let (mut ready_since, mut last_idr) = (Instant::now(), Instant::now());
    let mut stats = Stats::default();
    let mut warned_no_picture = false;
    let mut big_keyframes = 0; // in a row
    while o.seconds.is_none_or(|s| start.elapsed().as_secs_f64() < s)
        && !ctrl.stop.load(Ordering::SeqCst)
        && !ctrl.restart.load(Ordering::SeqCst)
    {
        // at most one frame per period
        if let Some(wait) = (last_encode + period).checked_duration_since(Instant::now()) {
            std::thread::sleep(wait);
        }
        // then the newest frame as soon as there is one, or the last one again at repeat_at
        let repeat_at = last_encode + repeat_after;
        let mut new = false;
        let mut picked_at = 0;
        loop {
            if let Some(f) = capture.latest()? {
                picked_at = qpc_100ns();
                nv12 = Some(converter.convert(f.texture, f.width, f.height)?.clone());
                (arrived_at, shown_at) = (f.arrived_100ns, f.time_100ns);
                new = true;
                if warned_no_picture {
                    ctrl.status.lock().unwrap().error = None; // the hint is answered: a picture came
                }
                break;
            }
            match repeat_at.checked_duration_since(Instant::now()) {
                Some(left) => {
                    capture.wait_frame(left);
                }
                None => break,
            }
        }
        let now = Instant::now();
        last_encode = next_slot(last_encode, now, period);

        session.poll(now);
        for m in session.take_messages() {
            out!("goggles: {m}");
        }
        let ready = session.ready();
        {
            let mut st = ctrl.status.lock().unwrap();
            if st.goggles != session.message() {
                st.goggles = session.message().to_string();
            }
            st.ready = ready;
        }
        let keyframe = session.take_need_keyframe() || (ready && !was_ready);
        if ready && !was_ready {
            ready_since = now;
        }
        was_ready = ready;
        if ready && !force_idr && idr_due(now - ready_since, now - last_idr) {
            force_idr = true;
        }
        if keyframe && flow.reset(now) {
            force_idr = true;
            stats.idr_requests += 1;
        }

        if nv12.is_none() && !warned_no_picture && start.elapsed() > Duration::from_secs(2) {
            let msg = no_picture_hint(&what);
            out!("{msg}");
            ctrl.status.lock().unwrap().error = Some(msg);
            warned_no_picture = true;
        }
        // nothing is encoded while the goggles aren't ready: no GPU work for nobody; ready starts with an IDR
        if let (true, Some(frame)) = (ready, &nv12) {
            let encode_start = qpc_100ns();
            let au = app_layout(&encoder.encode(frame, force_idr)?);
            let encoded_at = qpc_100ns();
            force_idr = false;
            let (idr, fits) = (is_idr_au(&au), au.len() <= MAX_FRAME);
            if idr {
                big_keyframes = if fits { 0 } else { big_keyframes + 1 };
                if let Some(hint) = keyframe_hint(big_keyframes, au.len()) {
                    ctrl.status.lock().unwrap().error = Some(hint);
                }
            }
            let (send, want_idr) = flow.decide(ready, idr, ready && fits, now);
            if want_idr {
                force_idr = true;
                stats.idr_requests += 1;
            }
            let (mut delay, mut vs_monitor, mut stages) = (None, None, None);
            if send {
                if idr {
                    last_idr = now;
                }
                let t_ms = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as i64;
                session.send_au(&au, t_ms)?;
                let done = qpc_100ns();
                stages = Some((picked_at - arrived_at, encode_start - picked_at, encoded_at - encode_start, done - encoded_at));
                if new {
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
                let st = stages.map_or("-".into(), |(a, b, c, e)| {
                    format!("{:.2}/{:.2}/{:.2}/{:.2}", a as f64 / 1e4, b as f64 / 1e4, c as f64 / 1e4, e as f64 / 1e4)
                });
                let line = format!(
                    "{:.3} frame {} idr={} new={} sent={} fits={} delay_ms={d} vs_monitor_ms={m} wait/convert/encode/usb_ms={st}\n",
                    start.elapsed().as_secs_f64() * 1000.0,
                    au.len(),
                    idr as u8,
                    new as u8,
                    send as u8,
                    fits as u8
                );
                let _ = t.try_send(line);
            }
        }
        if now - last_stat >= Duration::from_secs(1) {
            let secs = (now - last_stat).as_secs_f64();
            {
                let mut st = ctrl.status.lock().unwrap();
                st.fps = (stats.sent as f64 / secs) as f32;
                st.delay_p50_ms = percentile(&mut stats.delays, 50.0) as f32;
                st.streaming = stats.sent > 0;
                st.oversize = stats.oversize;
                if stats.sent > 0 {
                    st.error = None;
                }
            }
            out!("{}", stats.line(secs, session.failed()));
            stats = Stats::default();
            last_stat = now;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slots_stay_on_the_frame_grid() {
        let (t0, p) = (Instant::now(), Duration::from_millis(10));
        // picked up 0.6 ms late: the next slot still counts from t0 + p, so lateness doesn't add up
        assert_eq!(next_slot(t0, t0 + Duration::from_micros(10_600), p), t0 + p);
        // more than a period late (a repeat, a stall): start over from now rather than burst
        assert_eq!(next_slot(t0, t0 + Duration::from_millis(25), p), t0 + Duration::from_millis(25));
    }

    #[test]
    fn idrs_repeat_after_session_up_then_every_15_s() {
        let s = Duration::from_secs_f64;
        // (since the session came up, since the last IDR) -> another IDR due?
        assert!(!idr_due(s(0.2), s(0.2)), "the first IDR went out at once");
        assert!(idr_due(s(0.6), s(0.6)), "repeat at 0.5 s: the goggles can miss the first");
        assert!(!idr_due(s(0.7), s(0.1)));
        assert!(idr_due(s(1.6), s(1.0)), "and at 1.5 s");
        assert!(!idr_due(s(10.0), s(8.4)));
        assert!(idr_due(s(20.0), s(15.0)), "then every 15 s of clock time, however few frames a still screen makes");
    }

    #[test]
    fn keyframes_too_big_get_a_hint() {
        // every one dropped leaves the goggles on the last picture: the window must say why
        assert_eq!(keyframe_hint(2, 70_000), None, "one or two can happen; the next one usually fits");
        let h = keyframe_hint(3, 70_000).unwrap();
        assert!(h.contains("70 KB") && h.contains("56 KB") && h.contains("quality"), "{h}");
    }

    #[test]
    fn no_picture_hint_fits_the_source() {
        assert!(no_picture_hint("window \"Liftoff\"").contains("is it minimized?"));
        let screen = no_picture_hint("Whole screen 1 (1920×1080)");
        assert!(!screen.contains("minimized"), "{screen}");
    }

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
