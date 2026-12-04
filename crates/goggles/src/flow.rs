//! Skip, don't queue: decides which encoded frames go to the goggles. A port of src/pc_sender/flow.py.
//!
//! The delay can never build up: a frame the link can't take right away is skipped, and since later
//! P frames reference it, everything up to the next IDR is skipped too. IDRs are requested at most
//! once per interval, so a slow link can't cause an IDR storm.
use std::time::{Duration, Instant};

pub struct FlowControl {
    interval: Duration,
    waiting: bool, // for an IDR
    last_request: Option<Instant>,
}

impl FlowControl {
    pub fn new(idr_interval: Duration) -> Self {
        FlowControl { interval: idr_interval, waiting: true, last_request: None }
    }

    fn may_request(&mut self, now: Instant) -> bool {
        if self.last_request.is_some_and(|t| now.saturating_duration_since(t) < self.interval) {
            return false;
        }
        self.last_request = Some(now);
        true
    }

    /// New session or a keyframe request: wait for an IDR. True = ask the encoder for one now.
    pub fn reset(&mut self, now: Instant) -> bool {
        self.waiting = true;
        self.may_request(now)
    }

    /// (send this frame, ask the encoder for an IDR).
    pub fn decide(&mut self, ready: bool, is_idr: bool, can_send: bool, now: Instant) -> (bool, bool) {
        if !ready {
            return (false, false);
        }
        if self.waiting && !is_idr {
            return (false, self.may_request(now));
        }
        if !can_send {
            self.waiting = true;
            return (false, self.may_request(now));
        }
        if is_idr {
            self.waiting = false;
        }
        (true, false)
    }
}
