//! The sender as something the app starts and stops: the part-1 loop on its own thread. It waits for
//! its source and the goggles instead of giving up: the source is looked up again every second, and a
//! failed start is reported and retried.
use crate::sources::{self, Choice};
use crate::stream::{self, Control, Options, Status};
use crate::usb;
use goggles::session::Session;
use std::sync::atomic::Ordering;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

pub struct Engine {
    ctrl: Control,
    thread: Option<JoinHandle<()>>,
}

impl Engine {
    pub fn start(choice: Option<Choice>, fps: u32, kbps: u32) -> Engine {
        let ctrl = Control::default();
        let c = ctrl.clone();
        let thread = std::thread::spawn(move || {
            crate::d3d::init_process();
            // one session for the engine's life: the goggles' status stays live while the source is away
            let mut session = Session::new(Box::new(usb::open_goggles));
            let o = Options { window: None, monitor: 0, fps, kbps, seconds: None, trace: None };
            while !c.stop.load(Ordering::SeqCst) {
                // without a choice the engine only watches the goggles, for the app's top line
                let found = choice.as_ref().and_then(|c| sources::resolve(c, &sources::list()).map(|e| (e.source, e.label.clone())));
                match found {
                    Some((source, label)) => {
                        if let Err(e) = stream::run_source(source, label, &o, &c, &mut session) {
                            c.status.lock().unwrap().error = Some(e);
                        }
                    }
                    None => {
                        let mut st = c.status.lock().unwrap();
                        (st.source, st.streaming, st.fps) = (None, false, 0.0);
                    }
                }
                // look again in a second; keep the goggles' heartbeat and status going meanwhile
                let until = Instant::now() + Duration::from_secs(1);
                while Instant::now() < until && !c.stop.load(Ordering::SeqCst) {
                    session.poll(Instant::now());
                    session.take_messages();
                    let mut st = c.status.lock().unwrap();
                    (st.goggles, st.ready) = (session.message().to_string(), session.ready());
                    drop(st);
                    std::thread::sleep(Duration::from_millis(20));
                }
            }
        });
        Engine { ctrl, thread: Some(thread) }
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

    fn started(e: &Engine) -> bool {
        let s = e.status();
        s.source.is_some() || s.error.is_some()
    }

    #[test]
    fn engine_restarts_without_leaking() {
        // GeForce NVENC refuses past a set number of open sessions (12 here, driver 610.88): a leak fails
        for cycle in 0..20 {
            let e = Engine::start(Some(Choice::Monitor(0)), 100, 25_000);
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
        let e = Engine::start(None, 100, 25_000);
        let end = Instant::now() + Duration::from_secs(3);
        while e.status().goggles.is_empty() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!e.status().goggles.is_empty(), "no goggles status without a choice");
        e.stop();
    }

    #[test]
    fn stop_is_prompt() {
        let e = Engine::start(Some(Choice::Monitor(0)), 100, 25_000);
        let end = Instant::now() + Duration::from_secs(3);
        while !started(&e) && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(20));
        }
        let t = Instant::now();
        e.stop();
        assert!(t.elapsed() < Duration::from_millis(500), "stop took {:?}", t.elapsed());
    }
}
