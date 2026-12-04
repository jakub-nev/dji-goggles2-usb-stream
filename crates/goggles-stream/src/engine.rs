//! The sender as something the app starts and stops: the part-1 loop on its own thread. It waits for
//! its source and the goggles instead of giving up: a failed start is reported and retried every second.
use crate::stream::{self, Control, Options, Status};
use std::sync::atomic::Ordering;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// What to show. ponytail: stand-in until sources::Choice (part 2, Task 2).
#[derive(Clone, Debug)]
pub enum Choice {
    Monitor(usize),
    Window(String),
}

pub struct Engine {
    ctrl: Control,
    thread: Option<JoinHandle<()>>,
}

impl Engine {
    pub fn start(choice: Choice, fps: u32, kbps: u32) -> Engine {
        let ctrl = Control::default();
        let c = ctrl.clone();
        let thread = std::thread::spawn(move || {
            while !c.stop.load(Ordering::SeqCst) {
                let (window, monitor) = match &choice {
                    Choice::Monitor(n) => (None, *n),
                    Choice::Window(t) => (Some(t.clone()), 0),
                };
                let o = Options { window, monitor, fps, kbps, seconds: None, trace: None };
                if let Err(e) = stream::run(o, &c) {
                    let mut st = c.status.lock().unwrap();
                    *st = Status { error: Some(e), ..Status::default() };
                }
                // retry in a second, but notice a stop at once
                let until = Instant::now() + Duration::from_secs(1);
                while Instant::now() < until && !c.stop.load(Ordering::SeqCst) {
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
            let e = Engine::start(Choice::Monitor(0), 100, 25_000);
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
    fn stop_is_prompt() {
        let e = Engine::start(Choice::Monitor(0), 100, 25_000);
        let end = Instant::now() + Duration::from_secs(3);
        while !started(&e) && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(20));
        }
        let t = Instant::now();
        e.stop();
        assert!(t.elapsed() < Duration::from_millis(500), "stop took {:?}", t.elapsed());
    }
}
