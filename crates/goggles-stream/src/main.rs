//! goggles-stream: a Windows window or monitor in DJI Goggles 2 (Virtual Flight) over a USB-A to USB-C cable.
//!
//! Usage: goggles-stream --handshake [--seconds N]   only the goggles session: prints its status lines
#[cfg(windows)]
mod capture;
#[cfg(windows)]
mod convert;
#[cfg(windows)]
mod d3d;
#[cfg(windows)]
mod nvenc;
mod usb;

use goggles::session::Session;
use std::time::{Duration, Instant};

fn flag<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).map(String::as_str)
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let seconds = flag(&args, "--seconds").map(|s| s.parse::<f64>().expect("--seconds takes a number"));
    if args.iter().any(|a| a == "--handshake") {
        handshake(seconds.unwrap_or(10.0));
    } else {
        eprintln!("usage: goggles-stream --handshake [--seconds N]");
        std::process::exit(2);
    }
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
