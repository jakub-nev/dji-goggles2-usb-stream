//! What the app window says, as plain data: tested without a window.
use crate::driver::DriverState;
use crate::choice::Choice;
use crate::stream::Status;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Dot {
    Green,
    Yellow,
    Grey,
    Red,
    None,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Button {
    ChangeSource,
    SetUpDriver,
    Stop,
    Start,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub dot: Dot,
    pub text: String,
    pub button: Option<Button>,
}

fn line(dot: Dot, text: impl Into<String>, button: Option<Button>) -> Line {
    Line { dot, text: text.into(), button }
}

/// How a saved choice is named while it isn't on screen.
pub fn name(choice: &Choice) -> String {
    match choice {
        Choice::Monitor(n) => format!("Whole screen {}", n + 1),
        Choice::Window { exe, title } if title.is_empty() => exe.trim_end_matches(".exe").to_string(),
        Choice::Window { title, .. } => title.clone(),
        Choice::Picked { window: true, .. } => "a window".into(), // the portal gives no title
        Choice::Picked { window: false, .. } => "Whole screen".into(),
    }
}

/// The window's four lines: goggles, what is shown, streaming, and Stop/Start.
pub fn lines(status: &Status, driver: &DriverState, choice: Option<&Choice>, running: bool) -> Vec<Line> {
    let goggles = match driver {
        #[cfg(target_os = "linux")]
        DriverState::NoAccess => line(Dot::Red, "USB access needed for the goggles", Some(Button::SetUpDriver)),
        #[cfg(windows)]
        DriverState::NoDriver | DriverState::WinUsbNoGuid => line(Dot::Red, "USB driver needed for the goggles", Some(Button::SetUpDriver)),
        #[cfg(windows)]
        DriverState::Other(s) => line(Dot::Red, format!("The goggles' USB interface uses another driver ({s})"), None),
        _ if status.ready => line(Dot::Green, "Goggles 2 connected · Virtual Flight", None),
        _ if status.goggles.contains("open More > DJI Virtual Flight") => {
            line(Dot::Yellow, "Goggles 2 connected · open More > DJI Virtual Flight", None)
        }
        _ if status.goggles.starts_with("can't open") => line(Dot::Red, format!("Goggles 2: {}", status.goggles), None),
        // seen once (status d6) after a reconnect; only a replug cleared it
        _ if status.goggles.starts_with("simulator mode refused") => {
            line(Dot::Red, "Goggles 2 refused the stream: unplug them and plug them back in", None)
        }
        _ if status.goggles.starts_with("connected")
            || status.goggles.starts_with("identity")
            || status.goggles == "heartbeat lost" =>
        {
            line(Dot::Yellow, "Goggles 2 connected · waiting for Virtual Flight", None)
        }
        _ => line(Dot::Grey, "Plug in the goggles (USB-A to USB-C cable)", None),
    };
    // a run that ended with its source waits for Start: only the pilot may bring the picker back (Linux)
    let running = running && !status.closed;
    let shown = match (&status.source, choice) {
        (_, Some(Choice::Picked { window, .. })) if status.closed && status.error.is_none() => {
            let text = if *window { "The window was closed: click Start when it's back, or Change" } else { "Screen sharing ended: click Start, or Change" };
            line(Dot::None, text, Some(Button::ChangeSource))
        }
        (Some(label), _) => line(Dot::None, format!("Showing: {label}"), Some(Button::ChangeSource)),
        (None, Some(c)) if running && !matches!(c, Choice::Picked { .. }) => line(Dot::None, format!("{} isn't running: start it, or Change", name(c)), Some(Button::ChangeSource)),
        (None, Some(c)) => line(Dot::None, format!("Showing: {}", name(c)), Some(Button::ChangeSource)),
        (None, None) => line(Dot::None, "Pick what to show", Some(Button::ChangeSource)),
    };
    let streaming = if let (true, Some(e)) = (status.closed, &status.error) {
        line(Dot::Red, e.clone(), None) // the pick failed: why, also before anything was ever picked
    } else if choice.is_none() {
        line(Dot::Grey, "Pick what to show first", None)
    } else if !running {
        line(Dot::Grey, "Stopped", None)
    } else if let Some(e) = &status.error {
        line(Dot::Red, e.clone(), None)
    } else if status.streaming {
        line(Dot::Green, format!("Streaming · {:.0} fps · PC delay {:.0} ms", status.fps, status.delay_p50_ms), None)
    } else if !status.ready {
        line(Dot::Grey, "Waiting for the goggles", None)
    } else {
        line(Dot::Grey, "Waiting for the picture", None)
    };
    let control = line(Dot::None, "", choice.map(|_| if running { Button::Stop } else { Button::Start }));
    vec![goggles, shown, streaming, control]
}

/// "The goggles can be opened", for tests on either system.
#[cfg(all(test, windows))]
pub const READY: DriverState = DriverState::WinUsb;
#[cfg(all(test, target_os = "linux"))]
pub const READY: DriverState = DriverState::Ready;

#[cfg(test)]
mod tests {
    use super::*;

    fn line(dot: Dot, text: &str, button: Option<Button>) -> Line {
        Line { dot, text: text.into(), button }
    }

    #[test]
    fn lines_when_waiting() {
        let l = lines(&Status::default(), &DriverState::NotPlugged, None, true);
        assert_eq!(l[0], line(Dot::Grey, "Plug in the goggles (USB-A to USB-C cable)", None));
        assert_eq!(l[1], line(Dot::None, "Pick what to show", Some(Button::ChangeSource)));
        // the app before anything is picked: nothing to start yet
        let idle = lines(&Status::default(), &DriverState::NotPlugged, None, false);
        assert_eq!(idle[2], line(Dot::Grey, "Pick what to show first", None));
        assert_eq!(idle[3].button, None);
    }

    #[test]
    fn lines_when_not_in_virtual_flight() {
        let s = Status { goggles: "goggles answer but are not in Virtual Flight: open More > DJI Virtual Flight".into(), ..Status::default() };
        let l = lines(&s, &READY, None, true);
        assert_eq!(l[0], line(Dot::Yellow, "Goggles 2 connected · open More > DJI Virtual Flight", None));
    }

    #[test]
    fn lines_when_streaming() {
        let s = Status {
            goggles: "Virtual Flight session up".into(),
            ready: true,
            source: Some("Liftoff — Liftoff.exe".into()),
            streaming: true,
            fps: 99.6,
            delay_p50_ms: 6.2,
            error: None,
            encoder: "NVIDIA NVENC".into(),
            ..Status::default()
        };
        let sim = Choice::Window { exe: "Liftoff.exe".into(), title: "Liftoff".into() };
        assert_eq!(
            lines(&s, &READY, Some(&sim), true),
            vec![
                line(Dot::Green, "Goggles 2 connected · Virtual Flight", None),
                line(Dot::None, "Showing: Liftoff — Liftoff.exe", Some(Button::ChangeSource)),
                line(Dot::Green, "Streaming · 100 fps · PC delay 6 ms", None),
                line(Dot::None, "", Some(Button::Stop)),
            ]
        );
    }

    #[cfg(windows)]
    #[test]
    fn lines_when_driver_missing() {
        let s = Status { ready: true, ..Status::default() };
        for d in [DriverState::NoDriver, DriverState::WinUsbNoGuid] {
            assert_eq!(lines(&s, &d, None, true)[0], line(Dot::Red, "USB driver needed for the goggles", Some(Button::SetUpDriver)));
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn lines_when_usb_access_is_needed() {
        let l = lines(&Status::default(), &DriverState::NoAccess, None, true);
        assert_eq!(l[0], line(Dot::Red, "USB access needed for the goggles", Some(Button::SetUpDriver)));
    }

    #[test]
    fn lines_when_the_window_closed() {
        let w = Choice::Picked { window: true, token: "t".into() };
        let l = lines(&Status { closed: true, ..Status::default() }, &READY, Some(&w), true);
        assert_eq!(l[1], line(Dot::None, "The window was closed: click Start when it's back, or Change", Some(Button::ChangeSource)));
        assert_eq!(l[2], line(Dot::Grey, "Stopped", None));
        assert_eq!(l[3], line(Dot::None, "", Some(Button::Start)));
        let m = Choice::Picked { window: false, token: "t".into() };
        let l = lines(&Status { closed: true, ..Status::default() }, &READY, Some(&m), true);
        assert_eq!(l[1].text, "Screen sharing ended: click Start, or Change");
    }

    #[test]
    fn a_failed_pick_says_why_and_offers_start() {
        // cancelled, or no screen sharing on this desktop: nothing is live, and only a click asks again
        let s = Status { closed: true, error: Some("nothing picked".into()), ..Status::default() };
        let w = Choice::Picked { window: true, token: "t".into() };
        let l = lines(&s, &READY, Some(&w), true);
        assert_eq!(l[1].text, "Showing: a window");
        assert_eq!(l[2], line(Dot::Red, "nothing picked", None));
        assert_eq!(l[3].button, Some(Button::Start));
        // the very first pick failed: there is nothing to start, but the reason still shows
        let l = lines(&s, &READY, None, true);
        assert_eq!((l[2].text.as_str(), l[3].button), ("nothing picked", None));
    }

    #[test]
    fn a_portal_pick_is_shown_while_it_connects() {
        // Linux can't tell "not running" before the portal answers: no "isn't running" line
        let w = Choice::Picked { window: true, token: "t".into() };
        assert_eq!(lines(&Status::default(), &READY, Some(&w), true)[1].text, "Showing: a window");
    }

    #[test]
    fn lines_when_the_goggles_refuse() {
        // the only refusal seen (status d6) cleared only with a replug: say so, don't say "waiting"
        let s = Status { goggles: "simulator mode refused, status d6".into(), ..Status::default() };
        let l = lines(&s, &READY, None, true);
        assert_eq!(l[0], line(Dot::Red, "Goggles 2 refused the stream: unplug them and plug them back in", None));
    }

    #[cfg(windows)]
    #[test]
    fn lines_with_djis_driver() {
        // DJI Assistant's driver is used as it is: the goggles line follows the session
        let s = Status { goggles: "Virtual Flight session up".into(), ready: true, ..Status::default() };
        let l = lines(&s, &DriverState::Dji("libusb0_device".into()), None, true);
        assert_eq!(l[0], line(Dot::Green, "Goggles 2 connected · Virtual Flight", None));
    }

    #[test]
    fn lines_when_the_simulator_isnt_running() {
        let sim = Choice::Window { exe: "Liftoff.exe".into(), title: "Liftoff".into() };
        let l = lines(&Status::default(), &READY, Some(&sim), true);
        assert_eq!(l[1], line(Dot::None, "Liftoff isn't running: start it, or Change", Some(Button::ChangeSource)));
        let stopped = lines(&Status::default(), &READY, Some(&sim), false);
        assert_eq!(stopped[3], line(Dot::None, "", Some(Button::Start)));
    }
}
