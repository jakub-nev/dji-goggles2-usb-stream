//! Skip, don't queue: which encoded frames go to the goggles, and when to ask the encoder for an IDR.
//! A port of src/tests/test_flow.py.
use goggles::flow::FlowControl;
use std::time::{Duration, Instant};

fn at(t0: Instant, s: f64) -> Instant {
    t0 + Duration::from_secs_f64(s)
}

fn flow() -> (FlowControl, Instant) {
    (FlowControl::new(Duration::from_secs(1)), Instant::now())
}

#[test]
fn not_ready_sends_nothing() {
    let (mut f, t0) = flow();
    f.reset(t0);
    assert_eq!(f.decide(false, true, true, at(t0, 0.1)), (false, false));
}

#[test]
fn first_frame_after_reset_must_be_idr() {
    let (mut f, t0) = flow();
    assert!(f.reset(t0));
    assert_eq!(f.decide(true, false, true, at(t0, 0.1)), (false, false));
    assert_eq!(f.decide(true, true, true, at(t0, 0.2)), (true, false));
}

#[test]
fn skip_until_idr_and_rate_limit_requests() {
    let (mut f, t0) = flow();
    f.reset(t0);
    f.decide(true, true, true, t0);
    assert_eq!(f.decide(true, false, false, at(t0, 1.0)), (false, true));
    assert_eq!(f.decide(true, false, true, at(t0, 1.1)), (false, false));
    assert_eq!(f.decide(true, false, true, at(t0, 2.1)), (false, true));
    assert_eq!(f.decide(true, true, true, at(t0, 2.2)), (true, false));
    assert_eq!(f.decide(true, false, true, at(t0, 2.3)), (true, false));
}

#[test]
fn ready_rise_resets_and_requests_idr() {
    let (mut f, t0) = flow();
    f.reset(t0);
    f.decide(true, true, true, t0);
    assert!(f.reset(at(t0, 5.0)));
    assert!(!f.reset(at(t0, 5.5)));
    assert_eq!(f.decide(true, false, true, at(t0, 5.6)), (false, false));
}

#[test]
fn oversize_idr_is_not_sent_and_requests_are_rate_limited() {
    let (mut f, t0) = flow();
    f.reset(t0);
    assert_eq!(f.decide(true, true, false, at(t0, 0.1)), (false, false));
    assert_eq!(f.decide(true, false, true, at(t0, 0.5)), (false, false));
    assert_eq!(f.decide(true, true, false, at(t0, 1.2)), (false, true));
    assert_eq!(f.decide(true, true, true, at(t0, 1.3)), (true, false));
}
