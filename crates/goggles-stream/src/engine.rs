//! The sender as something the app starts and stops: the part-1 loop on its own thread. It waits for
//! its source and the goggles instead of giving up: the source is looked up again every second, and a
//! failed start is reported and retried.
use crate::sources::{self, Choice};
use crate::stream::{self, Control, Options, Status};
use crate::usb;
use goggles::session::{Opener, Session};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// What the engine streams; changed with update() without reconnecting to the goggles.
#[derive(Clone)]
struct Params {
    choice: Option<Choice>,
    fps: u32,
    kbps: u32,
    fill: bool,
}

pub struct Engine {
    ctrl: Control,
    params: Arc<Mutex<Params>>,
    thread: Option<JoinHandle<()>>,
}

impl Engine {
    pub fn start(choice: Option<Choice>, fps: u32, kbps: u32, fill: bool) -> Engine {
        Engine::start_with(Box::new(usb::open_goggles), choice, fps, kbps, fill)
    }

    pub(crate) fn start_with(open: Opener, choice: Option<Choice>, fps: u32, kbps: u32, fill: bool) -> Engine {
        let ctrl = Control::default();
        let params = Arc::new(Mutex::new(Params { choice, fps, kbps, fill }));
        let (c, p) = (ctrl.clone(), params.clone());
        let thread = std::thread::spawn(move || {
            crate::d3d::init_process();
            // one session for the engine's life: the goggles refused a second one after a settings change
            // (simulator mode, status d6) until replugged; it also keeps their status live while the source is away
            let mut session = Session::new(open);
            while !c.stop.load(Ordering::SeqCst) {
                c.restart.store(false, Ordering::SeqCst);
                let Params { choice, fps, kbps, fill } = p.lock().unwrap().clone();
                let o = Options { window: None, monitor: 0, fps, kbps, seconds: None, trace: None, encoder: Default::default(), fill };
                // without a choice the engine only watches the goggles, for the app's top line
                let found = choice.as_ref().and_then(|ch| sources::resolve(ch, &sources::list()).map(|e| (e.source, e.label.clone())));
                match found {
                    Some((source, label)) => {
                        if let Err(e) = stream::run_source(source, label, &o, &c, &mut session) {
                            c.status.lock().unwrap().error = Some(e);
                        }
                    }
                    None => {
                        let mut st = c.status.lock().unwrap();
                        (st.source, st.streaming, st.fps, st.error) = (None, false, 0.0, None);
                    }
                }
                // look again in a second (at once after new settings); keep the goggles' heartbeat going meanwhile
                let until = Instant::now() + Duration::from_secs(1);
                while Instant::now() < until && !c.stop.load(Ordering::SeqCst) && !c.restart.load(Ordering::SeqCst) {
                    session.poll(Instant::now());
                    session.take_messages();
                    let mut st = c.status.lock().unwrap();
                    (st.goggles, st.ready) = (session.message().to_string(), session.ready());
                    drop(st);
                    std::thread::sleep(Duration::from_millis(20));
                }
            }
        });
        Engine { ctrl, params, thread: Some(thread) }
    }

    /// New choice or settings, keeping the goggles' session: the current run ends and the next one starts at once.
    pub fn update(&self, choice: Option<Choice>, fps: u32, kbps: u32, fill: bool) {
        *self.params.lock().unwrap() = Params { choice, fps, kbps, fill };
        self.ctrl.restart.store(true, Ordering::SeqCst);
    }

    pub fn status(&self) -> Status {
        self.ctrl.status.lock().unwrap().clone()
    }

    pub fn stop(mut self) {
        self.halt();
    }

    fn halt(&mut self) {
        self.ctrl.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.halt();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Tests never open the real goggles: quick sessions in a row are what made them refuse one (status d6).
    fn no_goggles() -> goggles::session::Opener {
        Box::new(|| Ok(None))
    }

    fn started(e: &Engine) -> bool {
        let s = e.status();
        s.source.is_some() || s.error.is_some()
    }

    #[test]
    fn engine_restarts_without_leaking() {
        // GeForce NVENC refuses past a set number of open sessions (12 here, driver 610.88): a leak fails
        for cycle in 0..20 {
            let e = Engine::start_with(no_goggles(), Some(Choice::Monitor(0)), 100, 25_000, false);
            let end = Instant::now() + Duration::from_secs(3);
            while !started(&e) && Instant::now() < end {
                std::thread::sleep(Duration::from_millis(20));
            }
            let s = e.status();
            assert!(s.source.is_some(), "cycle {cycle}: {:?}", s.error);
            e.stop();
        }
    }

    #[test]
    fn goggles_are_watched_before_anything_is_chosen() {
        // the app's top line comes from the engine's session: it must run without a choice too
        let e = Engine::start_with(no_goggles(), None, 100, 25_000, false);
        let end = Instant::now() + Duration::from_secs(3);
        while e.status().goggles.is_empty() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!e.status().goggles.is_empty(), "no goggles status without a choice");
        e.stop();
    }

    #[test]
    fn settings_changes_keep_the_goggles_session() {
        // a new session after a settings change was refused by the goggles (simulator mode, status d6)
        // until a replug: changes must reuse the one session
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};
        let opens = Arc::new(AtomicUsize::new(0));
        let n = opens.clone();
        let e = Engine::start_with(Box::new(move || {
            n.fetch_add(1, Ordering::SeqCst);
            Ok(None)
        }), None, 100, 25_000, false);
        let end = Instant::now() + Duration::from_secs(2);
        while opens.load(Ordering::SeqCst) == 0 && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(opens.load(Ordering::SeqCst), 1);
        e.update(Some(Choice::Monitor(0)), 60, 20_000, true);
        e.update(None, 100, 25_000, false);
        e.update(Some(Choice::Monitor(0)), 100, 25_000, false);
        std::thread::sleep(Duration::from_millis(300)); // a new session would open at once; retries wait 1 s
        assert_eq!(opens.load(Ordering::SeqCst), 1, "the session was recreated");
        e.stop();
    }

    #[test]
    fn stop_is_prompt() {
        let e = Engine::start_with(no_goggles(), Some(Choice::Monitor(0)), 100, 25_000, false);
        let end = Instant::now() + Duration::from_secs(3);
        while !started(&e) && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(20));
        }
        let t = Instant::now();
        e.stop();
        assert!(t.elapsed() < Duration::from_millis(500), "stop took {:?}", t.elapsed());
    }
}
