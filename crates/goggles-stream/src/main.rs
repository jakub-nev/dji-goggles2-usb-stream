#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]
//! goggles-stream: a window or monitor in DJI Goggles 2 (Virtual Flight) over a USB-A to USB-C cable.
//!
//! Usage: goggles-stream                       the app window
//! Usage: goggles-stream [--window TITLE | --monitor N] [--fps 100] [--kbps 25000] [--seconds S] [--trace FILE] [--encoder auto|nvenc|mf] [--picture fit|fill]
//!        Linux: goggles-stream --pick [--fps 100] [--kbps 25000] [--seconds S] [--trace FILE] [--picture fit|fill]
//!        goggles-stream --handshake [--seconds S]   only the goggles session: prints its status lines
/// println! that never panics: a window program's output can be a pipe its caller already closed
/// (PowerShell doesn't wait for window programs), and printing must not take the stream down.
macro_rules! out {
    ($($t:tt)*) => {{
        use std::io::Write;
        let _ = writeln!(std::io::stdout(), $($t)*);
    }};
}

#[cfg(windows)]
mod capture;
#[cfg_attr(not(windows), allow(dead_code))] // the Linux app uses choice, settings and view from Task 7
mod choice;
mod clock;
#[cfg(windows)]
mod convert;
#[cfg(windows)]
mod d3d;
#[cfg(windows)]
mod driver;
#[cfg(target_os = "linux")]
#[path = "udev.rs"]
#[allow(dead_code)] // the app uses it from Task 7
mod driver;
#[cfg(windows)]
mod encoder;
#[cfg(windows)]
mod engine;
mod fit;
#[cfg(target_os = "linux")]
mod gl;
#[cfg(windows)]
mod gui;
#[cfg(windows)]
mod libusb0;
#[cfg(windows)]
mod mf;
#[cfg(target_os = "linux")]
mod linux_path;
mod nvenc;
#[cfg(target_os = "linux")]
mod portal;
#[cfg(target_os = "linux")]
mod pw_capture;
#[cfg_attr(not(windows), allow(dead_code))]
mod settings;
#[cfg(windows)]
mod sources;
mod stream;
mod usb;
#[cfg_attr(not(windows), allow(dead_code))]
mod view;
#[cfg(windows)]
mod win_path;

use goggles::session::Session;
use std::time::{Duration, Instant};

fn flag<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).map(String::as_str)
}

fn number<T: std::str::FromStr>(args: &[String], name: &str) -> Option<T> {
    flag(args, name).map(|v| v.parse().unwrap_or_else(|_| fail(&format!("{name} takes a number, not {v:?}"))))
}

fn fail(msg: &str) -> ! {
    {
        use std::io::Write;
        let _ = writeln!(std::io::stderr(), "goggles-stream: {msg}");
    }
    std::process::exit(1);
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    #[cfg(windows)]
    {
        if args.is_empty() {
            if let Err(e) = gui::run() {
                fail(&e);
            }
            return;
        }
        // a window-subsystem program has no console: borrow the terminal's for the command-line modes, but
        // only when output isn't already going somewhere (a pipe or file): attaching then broke the pipe
        use windows::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_OUTPUT_HANDLE};
        unsafe {
            if GetStdHandle(STD_OUTPUT_HANDLE).is_ok_and(|h| h.is_invalid() || h.0.is_null()) {
                let _ = AttachConsole(ATTACH_PARENT_PROCESS);
            }
        }
    }
    let seconds = number::<f64>(&args, "--seconds");
    if args.iter().any(|a| a == "--handshake") {
        return handshake(seconds.unwrap_or(10.0));
    }
    #[cfg(windows)]
    if args.first().is_some_and(|a| a == "--driver-state") {
        return out!("{:?}", driver::detect());
    }
    // the elevated half of the app's "Set up" button: report a failure in the given file
    #[cfg(windows)]
    if args.first().is_some_and(|a| a == "--setup-driver") {
        if let Err(e) = driver::setup() {
            if let Some(report) = args.get(1) {
                let _ = std::fs::write(report, &e);
            }
            fail(&e);
        }
        return;
    }
    // Linux: the desktop's own dialog picks what to show, and nothing else may open it by accident
    #[cfg(target_os = "linux")]
    let args = match args.iter().position(|a| a == "--pick") {
        Some(i) => [&args[..i], &args[i + 1..]].concat(),
        None => fail("use --pick to choose what to show, or --handshake to test the goggles"),
    };
    if let Err(e) = options(&args).and_then(|o| stream::run(o, &stream::Control::default())) {
        fail(&e);
    }
}

/// The streaming options; a typo or an impossible value is an error, never a silent default
/// (a mistyped --window would otherwise stream the whole desktop).
fn options(args: &[String]) -> Result<stream::Options, String> {
    #[cfg(windows)]
    const KNOWN: &[&str] = &["--window", "--monitor", "--fps", "--kbps", "--seconds", "--trace", "--encoder", "--picture"];
    #[cfg(target_os = "linux")]
    const KNOWN: &[&str] = &["--fps", "--kbps", "--seconds", "--trace", "--picture"];
    for pair in args.chunks(2) {
        if !KNOWN.contains(&pair[0].as_str()) {
            return Err(format!("unknown option {:?} (options: {})", pair[0], KNOWN.join(" ")));
        }
        if pair.len() < 2 {
            return Err(format!("{} needs a value", pair[0]));
        }
    }
    fn value<T: std::str::FromStr>(args: &[String], name: &str, ok: impl Fn(&T) -> bool, range: &str) -> Result<Option<T>, String> {
        match flag(args, name) {
            None => Ok(None),
            Some(v) => match v.parse() {
                Ok(n) if ok(&n) => Ok(Some(n)),
                _ => Err(format!("{name} takes {range}, not {v:?}")),
            },
        }
    }
    let fps = value(args, "--fps", |n: &u32| (1..=240).contains(n), "1 to 240")?.unwrap_or(100);
    let max = goggles::duml::max_kbps(fps);
    let kbps = value(args, "--kbps", |n: &u32| (500..=100_000).contains(n), "500 to 100000")?.unwrap_or(25_000.min(max));
    if kbps > max {
        return Err(format!("--kbps {kbps} makes frames too big for the goggles at {fps} fps (the picture would freeze): at most {max}"));
    }
    Ok(stream::Options {
        #[cfg(windows)]
        window: flag(args, "--window").map(String::from),
        #[cfg(windows)]
        monitor: value(args, "--monitor", |_: &usize| true, "a monitor number")?.unwrap_or(0),
        fps,
        kbps,
        seconds: value(args, "--seconds", |n: &f64| *n > 0.0, "a positive number")?,
        trace: flag(args, "--trace").map(String::from),
        #[cfg(windows)]
        encoder: match flag(args, "--encoder") {
            None => Default::default(),
            Some(v) => encoder::parse_pick(v).ok_or_else(|| format!("--encoder takes auto, nvenc or mf, not {v:?}"))?,
        },
        fill: match flag(args, "--picture") {
            None | Some("fit") => false,
            Some("fill") => true,
            Some(v) => return Err(format!("--picture takes fit or fill, not {v:?}")),
        },
    })
}

fn handshake(seconds: f64) {
    let mut session = Session::new(Box::new(usb::open_goggles));
    let end = Instant::now() + Duration::from_secs_f64(seconds);
    while Instant::now() < end {
        session.poll(Instant::now());
        for m in session.take_messages() {
            out!("goggles: {m}");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    session.close();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_options_reject_typos_and_windows_ones() {
        let o = options(&args(&["--fps", "60"])).unwrap();
        assert_eq!((o.fps, o.kbps), (60, 21_504));
        assert!(options(&args(&["--window", "Brave"])).unwrap_err().contains("--window"), "the desktop's dialog picks");
        assert!(options(&args(&["--fps", "100", "--kbps", "50000"])).unwrap_err().contains("35840"));
        assert!(options(&args(&["--fps"])).is_err(), "a flag without its value");
    }

    #[cfg(windows)]
    #[test]
    fn options_reject_typos_and_impossible_values() {
        let o = options(&args(&["--window", "Brave", "--fps", "60"])).unwrap();
        // 60 fps: the default 25 Mbit/s would be ~52 KB frames, so it drops to the ceiling
        assert_eq!((o.window.as_deref(), o.fps, o.kbps), (Some("Brave"), 60, 21_504));
        // a typo must not quietly stream the whole desktop instead of one window
        assert!(options(&args(&["--windw", "Brave"])).unwrap_err().contains("--windw"));
        assert!(options(&args(&["--fps", "0"])).is_err());
        assert!(options(&args(&["--kbps", "5000000"])).is_err());
        // over the goggles' frame-size limit for that frame rate: the stream would freeze
        assert!(options(&args(&["--fps", "100", "--kbps", "50000"])).unwrap_err().contains("35840"));
        assert!(options(&args(&["--window"])).is_err(), "a flag without its value");
    }

    #[test]
    fn options_pick_fit_or_fill() {
        assert!(!options(&args(&[])).unwrap().fill, "Fit by default");
        assert!(options(&args(&["--picture", "fill"])).unwrap().fill);
        assert!(!options(&args(&["--picture", "fit"])).unwrap().fill);
        assert!(options(&args(&["--picture", "stretch"])).unwrap_err().contains("fit or fill"));
    }

    #[cfg(windows)]
    #[test]
    fn options_pick_the_encoder() {
        use crate::encoder::Pick;
        assert_eq!(options(&args(&[])).unwrap().encoder, Pick::Auto);
        assert_eq!(options(&args(&["--encoder", "mf"])).unwrap().encoder, Pick::Mf);
        assert!(options(&args(&["--encoder", "foo"])).unwrap_err().contains("auto, nvenc or mf"));
    }
}
