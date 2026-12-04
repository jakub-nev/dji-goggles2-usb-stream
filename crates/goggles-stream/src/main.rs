//! goggles-stream: a Windows window or monitor in DJI Goggles 2 (Virtual Flight) over a USB-A to USB-C cable.
//!
//! Usage: goggles-stream [--window TITLE | --monitor N] [--fps 100] [--kbps 25000] [--seconds S] [--trace FILE]
//!        goggles-stream --handshake [--seconds S]   only the goggles session: prints its status lines
#[cfg(windows)]
mod capture;
#[cfg(windows)]
mod convert;
#[cfg(windows)]
mod d3d;
#[cfg(windows)]
mod nvenc;
#[cfg(windows)]
mod stream;
mod usb;

use goggles::session::Session;
use std::time::{Duration, Instant};

fn flag<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).map(String::as_str)
}

fn number<T: std::str::FromStr>(args: &[String], name: &str) -> Option<T> {
    flag(args, name).map(|v| v.parse().unwrap_or_else(|_| fail(&format!("{name} takes a number, not {v:?}"))))
}

fn fail(msg: &str) -> ! {
    eprintln!("goggles-stream: {msg}");
    std::process::exit(1);
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let seconds = number::<f64>(&args, "--seconds");
    if args.iter().any(|a| a == "--handshake") {
        return handshake(seconds.unwrap_or(10.0));
    }
    #[cfg(windows)]
    {
        let o = stream::Options {
            window: flag(&args, "--window").map(String::from),
            monitor: number(&args, "--monitor").unwrap_or(0),
            fps: number(&args, "--fps").unwrap_or(100),
            kbps: number(&args, "--kbps").unwrap_or(25_000),
            seconds,
            trace: flag(&args, "--trace").map(String::from),
        };
        if let Err(e) = stream::run(o) {
            fail(&e);
        }
    }
    #[cfg(not(windows))]
    fail("streaming is Windows only until part 3; --handshake works here");
}

fn handshake(seconds: f64) {
    let mut session = Session::new(Box::new(usb::open_goggles));
    let end = Instant::now() + Duration::from_secs_f64(seconds);
    while Instant::now() < end {
        session.poll(Instant::now());
        for m in session.take_messages() {
            println!("goggles: {m}");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    session.close();
}
