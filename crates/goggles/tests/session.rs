//! The goggles session against a stand-in for the goggles. A port of src/tests/test_usb_link.py.
use goggles::duml::*;
use goggles::session::{Goggles, Opener, Session, UsbError};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// Answers the handshake like the goggles did in the app session; records the video packets.
struct FakeGoggles {
    virtual_flight: bool,
    replies: Mutex<VecDeque<Vec<u8>>>,
    arrived: Condvar,
    video: Mutex<Vec<Vec<u8>>>,
    unplugged: AtomicBool,
    stalled: AtomicBool, // not reading: every write times out
    mute: AtomicBool,    // reading but not answering (Virtual Flight closed, goggles asleep)
    refuse_sim: bool,    // answers simulator mode with status 01
}

impl FakeGoggles {
    fn new(virtual_flight: bool) -> Arc<Self> {
        Arc::new(FakeGoggles {
            virtual_flight,
            replies: Mutex::default(),
            arrived: Condvar::new(),
            video: Mutex::default(),
            unplugged: AtomicBool::new(false),
            stalled: AtomicBool::new(false),
            mute: AtomicBool::new(false),
            refuse_sim: false,
        })
    }
}

impl Goggles for FakeGoggles {
    fn read(&self, timeout: Duration) -> Result<Vec<u8>, UsbError> {
        if self.unplugged.load(Ordering::SeqCst) {
            return Err(UsbError::Gone("No such device".into()));
        }
        let q = self.replies.lock().unwrap();
        let (mut q, _) = self.arrived.wait_timeout_while(q, timeout, |q| q.is_empty()).unwrap();
        Ok(q.pop_front().unwrap_or_default())
    }

    fn write(&self, data: &[u8]) -> Result<(), UsbError> {
        if self.stalled.load(Ordering::SeqCst) {
            return Err(UsbError::Timeout);
        }
        for p in split_v1(&mut data.to_vec()) {
            let (src, dst, seq, cmd) = (p[4], p[5], u16::from_le_bytes([p[6], p[7]]), (p[9], p[10]));
            let answer: Option<&[u8]> = match cmd {
                VIDEO => {
                    self.video.lock().unwrap().push(p);
                    continue;
                }
                HEARTBEAT => Some(&[0, 0, 0, 0x20, 0, 0, 0]),
                IDENTITY => Some(b"\0E3T ZV900 AC Feb 26 2025\0"),
                SIM_MODE if self.virtual_flight => Some(if self.refuse_sim { &[1] } else { &[0] }),
                _ => None,
            };
            if let Some(a) = answer.filter(|_| !self.mute.load(Ordering::SeqCst)) {
                self.replies.lock().unwrap().push_back(v1(dst, src, seq, cmd, a, 0, true));
                self.arrived.notify_one();
            }
        }
        Ok(())
    }
}

fn opener(fake: Arc<FakeGoggles>) -> Opener {
    Box::new(move || Ok(Some(fake.clone() as Arc<dyn Goggles>)))
}

fn run_until(s: &mut Session, cond: impl Fn(&Session) -> bool, secs: f64) -> bool {
    let end = Instant::now() + Duration::from_secs_f64(secs);
    while Instant::now() < end && !cond(s) {
        s.poll(Instant::now());
        std::thread::sleep(Duration::from_millis(10));
    }
    cond(s)
}

#[test]
fn handshake_then_video() {
    let fake = FakeGoggles::new(true);
    let mut s = Session::new(opener(fake.clone()));
    assert!(run_until(&mut s, |s| s.ready(), 3.0));
    assert_eq!(s.identity(), Some("E3T ZV900 AC Feb 26 2025"));

    let au: Vec<u8> = (0..12).flat_map(|_| 0..=255u8).collect(); // 3,072 bytes: 4 pieces
    s.send_au(&au, 1_793_000_000_000).unwrap();
    let pkts = fake.video.lock().unwrap().clone();
    assert_eq!(pkts.len(), 4);
    for (k, p) in pkts.iter().enumerate() {
        assert_eq!((p[4], p[5], p[8], p[9], p[10]), (PC, GOGGLES_VIDEO, 0, VIDEO.0, VIDEO.1));
        let head = &p[11..11 + VIDEO_HEADER];
        assert_eq!((head[1], head[2], head[24]), (1, (k == 3) as u8, (k == 0) as u8));
    }
    let payload: Vec<u8> = pkts.iter().flat_map(|p| p[11 + VIDEO_HEADER..p.len() - 2].to_vec()).collect();
    assert_eq!(payload, au);
    let numbers: Vec<u32> = pkts.iter().map(|p| u32::from_le_bytes(p[15..19].try_into().unwrap())).collect();
    assert_eq!(numbers, (numbers[0]..numbers[0] + 4).collect::<Vec<_>>());
    s.close();
}

#[test]
fn not_ready_outside_virtual_flight() {
    let mut s = Session::new(opener(FakeGoggles::new(false)));
    assert!(!run_until(&mut s, |s| s.ready(), 1.5));
    assert!(s.connected());
    assert!(run_until(&mut s, |s| s.message().contains("open More > DJI Virtual Flight"), 4.0));
    s.close();
}

#[test]
fn unplug_then_reconnect() {
    let (first, second) = (FakeGoggles::new(true), FakeGoggles::new(true));
    let f = first.clone();
    let mut s = Session::new(Box::new(move || {
        let g = if f.unplugged.load(Ordering::SeqCst) { second.clone() } else { f.clone() };
        Ok(Some(g as Arc<dyn Goggles>))
    }));
    assert!(run_until(&mut s, |s| s.ready(), 3.0));
    first.unplugged.store(true, Ordering::SeqCst);
    assert!(run_until(&mut s, |s| !s.connected(), 3.0));
    assert!(run_until(&mut s, |s| s.ready(), 3.0));
    s.close();
}

#[test]
fn open_error_then_retry() {
    // Review Focus 5: another program holds the interface, then lets go.
    let fake = FakeGoggles::new(true);
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let c = calls.clone();
    let mut s = Session::new(Box::new(move || {
        if c.fetch_add(1, Ordering::SeqCst) < 2 {
            return Err("in use".into());
        }
        Ok(Some(fake.clone() as Arc<dyn Goggles>))
    }));
    assert!(run_until(&mut s, |s| s.message().starts_with("can't open: in use"), 1.0));
    assert!(run_until(&mut s, |s| s.ready(), 4.0));
    assert_eq!(calls.load(Ordering::SeqCst), 3, "retries once a second, not on every poll");
    s.close();
}

#[test]
fn frame_cap_is_56000_inclusive() {
    let mut s = Session::new(opener(FakeGoggles::new(true)));
    assert!(run_until(&mut s, |s| s.ready(), 3.0));
    assert_eq!(MAX_FRAME, 56_000);
    assert!(s.send_au(&vec![0; 56_000], 0).is_ok());
    assert!(s.send_au(&vec![0; 56_001], 0).is_err());
    s.close();
}

#[test]
fn messages_follow_the_handshake() {
    let mut s = Session::new(opener(FakeGoggles::new(true)));
    let mut seen: Vec<String> = Vec::new();
    let end = Instant::now() + Duration::from_secs(3);
    while Instant::now() < end && !s.ready() {
        s.poll(Instant::now());
        seen.extend(s.take_messages());
        std::thread::sleep(Duration::from_millis(10));
    }
    // identity and session-up can arrive in one poll: no line may be lost
    assert_eq!(seen, ["connected on USB", "identity E3T ZV900 AC Feb 26 2025", "Virtual Flight session up"]);
    assert_eq!(s.message(), "Virtual Flight session up");
    s.close();
}

#[test]
fn write_timeout_counts_failed_and_requests_keyframe() {
    let fake = FakeGoggles::new(true);
    let mut s = Session::new(opener(fake.clone()));
    assert!(run_until(&mut s, |s| s.ready(), 3.0));
    assert!(!s.take_need_keyframe());
    fake.stalled.store(true, Ordering::SeqCst);
    s.send_au(&[0; 100], 0).unwrap();
    assert_eq!(s.failed(), 1);
    assert!(s.take_need_keyframe());
    assert!(!s.take_need_keyframe(), "taken once");
    s.close();
}

#[test]
fn heartbeat_lost_drops_ready() {
    let fake = FakeGoggles::new(true);
    let mut s = Session::new(opener(fake.clone()));
    assert!(run_until(&mut s, |s| s.ready(), 3.0));
    fake.mute.store(true, Ordering::SeqCst);
    assert!(run_until(&mut s, |s| !s.ready(), 3.5));
    assert_eq!(s.message(), "heartbeat lost");
    fake.mute.store(false, Ordering::SeqCst);
    assert!(run_until(&mut s, |s| s.ready(), 3.0), "comes back without a replug");
    s.close();
}

#[test]
fn poll_never_waits_for_a_slow_open() {
    // USB enumeration takes ~140 ms on Windows; it must not stall the frame loop.
    let fake = FakeGoggles::new(true);
    let mut s = Session::new(Box::new(move || {
        std::thread::sleep(Duration::from_millis(300));
        Ok(Some(fake.clone() as Arc<dyn Goggles>))
    }));
    let mut slowest = Duration::ZERO;
    let end = Instant::now() + Duration::from_secs(3);
    while Instant::now() < end && !s.ready() {
        let t = Instant::now();
        s.poll(t);
        slowest = slowest.max(t.elapsed());
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(s.ready());
    assert!(slowest < Duration::from_millis(50), "poll took {slowest:?}");
    s.close();
}

#[test]
fn dropping_a_session_lets_go_of_the_goggles() {
    // part 2 stops and starts streams: a dropped session must release the device and its reader thread
    let fake = FakeGoggles::new(true);
    let mut s = Session::new(opener(fake.clone()));
    assert!(run_until(&mut s, |s| s.ready(), 3.0));
    drop(s);
    let end = Instant::now() + Duration::from_secs(2);
    while Arc::strong_count(&fake) > 1 && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(Arc::strong_count(&fake), 1, "something still holds the goggles");
}

#[test]
fn a_refused_simulator_mode_is_reported() {
    // seen 2026-12-04: after two quick reconnects the goggles answered but never let the session up
    let mut fake = FakeGoggles::new(true);
    Arc::get_mut(&mut fake).unwrap().refuse_sim = true;
    let mut s = Session::new(opener(fake));
    assert!(run_until(&mut s, |s| s.message().starts_with("simulator mode refused, status 01"), 3.0), "{}", s.message());
    assert!(!s.ready());
    s.close();
}
