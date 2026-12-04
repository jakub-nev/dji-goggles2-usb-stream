//! The goggles session: handshake, heartbeat, video send, reconnect. A port of UsbLink in src/pc_sender/usb_link.py.
//!
//! Handshake (the app's own messages, from 0x2A): heartbeat 00/00 -> 1C every 0.5 s, identity 00/ff -> 3C,
//! simulator mode 0b/1a -> 1C. The session is up when 0b/1a is answered with status 00.
use crate::duml::*;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

const HEARTBEAT_S: Duration = Duration::from_millis(500);
const LOST_S: Duration = Duration::from_secs(2);
const RETRY_S: Duration = Duration::from_secs(1);
const VF_HINT_S: Duration = Duration::from_secs(3);
const READ_TIMEOUT: Duration = Duration::from_millis(100); // bounds how long close() waits for the reader
const HEARTBEAT_PAYLOAD: [u8; 6] = [0x00, 0x00, 0x20, 0x00, 0x00, 0x00];
const SIM_MODE_PAYLOAD: [u8; 4] = [0x01, 0x01, 0x00, 0x00];

#[derive(Debug)]
pub enum UsbError {
    Timeout,
    Gone(String),
}

/// The goggles' video interface. `read` returns an empty Vec on timeout.
pub trait Goggles: Send + Sync {
    fn read(&self, timeout: Duration) -> Result<Vec<u8>, UsbError>;
    fn write(&self, data: &[u8]) -> Result<(), UsbError>;
}

type Opened = Result<Option<Arc<dyn Goggles>>, String>;

/// Opens the goggles; Ok(None) while none are plugged in. Runs on its own thread: USB enumeration
/// can take ~140 ms on Windows, and poll() must never wait for it.
pub type Opener = Box<dyn FnMut() -> Opened + Send>;

/// One USB connection: the device and its reader thread.
struct Link {
    dev: Arc<dyn Goggles>,
    rx: Receiver<Result<Vec<u8>, String>>, // Err: the device is gone
    stop: Arc<AtomicBool>,
    reader: Option<JoinHandle<()>>,
    buf: Vec<u8>,
    last_beat: Option<Instant>,
    last_reply: Option<Instant>,
    sim_sent: Option<Instant>,
    up_since: Instant,
}

pub struct Session {
    open: Option<Opener>,                       // None while an attempt runs on its thread
    opening: Option<Receiver<(Opener, Opened)>>, // that attempt's result, with the opener back
    link: Option<Link>,
    ready: bool,
    identity: Option<String>,
    seq: u16,
    piece_no: u32,
    message: String,
    said: Vec<String>, // new status lines, not yet taken
    failed: u64,
    need_keyframe: bool,
    next_try: Option<Instant>,
}

impl Session {
    pub fn new(open: Opener) -> Self {
        Session {
            open: Some(open),
            opening: None,
            link: None,
            ready: false,
            identity: None,
            seq: 0,
            piece_no: 0,
            message: String::new(),
            said: Vec::new(),
            failed: 0,
            need_keyframe: false,
            next_try: None,
        }
    }

    pub fn poll(&mut self, now: Instant) {
        if self.link.is_none() {
            if let Some(rx) = &self.opening {
                match rx.try_recv() {
                    Ok((open, opened)) => {
                        (self.open, self.opening) = (Some(open), None);
                        self.connect(opened);
                    }
                    Err(TryRecvError::Disconnected) => {
                        self.opening = None; // the opener panicked; nothing left to retry with
                        self.say("can't open: the USB scan crashed; restart the app");
                    }
                    Err(TryRecvError::Empty) => {}
                }
            } else if self.next_try.is_none_or(|t| now >= t)
                && let Some(mut open) = self.open.take()
            {
                self.next_try = Some(now + RETRY_S);
                let (tx, rx) = channel();
                std::thread::spawn(move || {
                    let opened = open();
                    let _ = tx.send((open, opened));
                });
                self.opening = Some(rx);
            }
            return;
        }
        let mut packets = Vec::new();
        let mut gone = None;
        if let Some(l) = &mut self.link {
            while let Ok(item) = l.rx.try_recv() {
                match item {
                    Ok(data) => l.buf.extend(data),
                    Err(e) => gone = Some(e),
                }
            }
            packets = split_v1(&mut l.buf);
        }
        if let Some(e) = gone {
            self.say(format!("disconnected ({e})"));
            self.close();
            return;
        }
        for p in packets {
            self.on_packet(&p, now);
        }
        self.keep_alive(now);
    }

    fn connect(&mut self, opened: Opened) {
        let dev = match opened {
            Ok(Some(dev)) => dev,
            Ok(None) => return self.say("waiting for the goggles on USB (USB-A to USB-C cable)"),
            Err(e) => return self.say(format!("can't open: {e}")),
        };
        let (tx, rx) = channel();
        let stop = Arc::new(AtomicBool::new(false));
        let (d, s) = (dev.clone(), stop.clone());
        let reader = std::thread::spawn(move || {
            while !s.load(Ordering::SeqCst) {
                let item = match d.read(READ_TIMEOUT) {
                    Ok(data) if data.is_empty() => continue,
                    Ok(data) => Ok(data),
                    Err(UsbError::Timeout) => continue,
                    Err(UsbError::Gone(e)) => Err(e),
                };
                let gone = item.is_err();
                if tx.send(item).is_err() || gone {
                    return;
                }
            }
        });
        self.link = Some(Link {
            dev,
            rx,
            stop,
            reader: Some(reader),
            buf: Vec::new(),
            last_beat: None,
            last_reply: None,
            sim_sent: None,
            up_since: Instant::now(),
        });
        self.say("connected on USB");
    }

    fn on_packet(&mut self, p: &[u8], now: Instant) {
        if p[8] & 0x80 == 0 {
            return; // the goggles' own requests; the app never answers them either
        }
        let (cmd, payload) = ((p[9], p[10]), &p[11..p.len() - 2]);
        if cmd == HEARTBEAT && p[4] == GOGGLES {
            if let Some(l) = &mut self.link {
                l.last_reply = Some(now);
            }
        } else if cmd == IDENTITY && payload.first() == Some(&0) && self.identity.is_none() {
            let id = String::from_utf8_lossy(&payload[1..]).trim_end_matches('\0').to_string();
            self.say(format!("identity {id}"));
            self.identity = Some(id);
        } else if cmd == SIM_MODE && p[4] == GOGGLES && payload.first() == Some(&0) {
            self.ready = true;
            self.say("Virtual Flight session up");
        } else if cmd == SIM_MODE && p[4] == GOGGLES {
            let status: String = payload.iter().map(|b| format!("{b:02x}")).collect();
            self.say(format!("simulator mode refused, status {status}"));
        }
    }

    fn send(&mut self, receiver: u8, cmd: Cmd, payload: &[u8]) {
        let packet = v1(PC, receiver, self.seq, cmd, payload, 2, false);
        self.seq = self.seq.wrapping_add(1);
        self.write(&packet);
    }

    fn write(&mut self, data: &[u8]) {
        let Some(l) = &self.link else { return };
        if let Err(UsbError::Timeout) = l.dev.write(data) {
            self.failed += 1; // the goggles aren't reading; the frames since are lost
            self.need_keyframe = true;
        }
        // UsbError::Gone: the reader thread reports the unplug
    }

    fn keep_alive(&mut self, now: Instant) {
        let Some(l) = &mut self.link else { return };
        if l.last_beat.is_none_or(|t| now.saturating_duration_since(t) >= HEARTBEAT_S) {
            l.last_beat = Some(now);
            self.send(GOGGLES, HEARTBEAT, &HEARTBEAT_PAYLOAD);
        }
        let Some(l) = &mut self.link else { return };
        let alive = l.last_reply.is_some_and(|t| now.saturating_duration_since(t) < LOST_S);
        if !alive {
            if self.ready {
                self.ready = false;
                self.say("heartbeat lost");
            }
            return;
        }
        if !self.ready && l.sim_sent.is_none_or(|t| now.saturating_duration_since(t) >= RETRY_S) {
            l.sim_sent = Some(now);
            if self.identity.is_none() {
                self.send(GOGGLES_VIDEO, IDENTITY, &[0]);
            }
            self.send(GOGGLES, SIM_MODE, &SIM_MODE_PAYLOAD);
            let Some(l) = &self.link else { return };
            if now.saturating_duration_since(l.up_since) >= VF_HINT_S {
                self.say("goggles answer but are not in Virtual Flight: open More > DJI Virtual Flight");
            }
        }
    }

    pub fn ready(&self) -> bool {
        self.ready
    }

    pub fn connected(&self) -> bool {
        self.link.is_some()
    }

    /// The latest status line, for the pilot.
    pub fn message(&self) -> &str {
        &self.message
    }

    /// Every status line since the last call, oldest first: several can change within one poll.
    pub fn take_messages(&mut self) -> Vec<String> {
        std::mem::take(&mut self.said)
    }

    fn say(&mut self, msg: impl Into<String>) {
        let msg = msg.into();
        if msg != self.message {
            self.said.push(msg.clone());
            self.message = msg;
        }
    }

    pub fn identity(&self) -> Option<&str> {
        self.identity.as_deref()
    }

    /// One encoded frame, as video packets. The caller keeps frames at or under MAX_FRAME.
    pub fn send_au(&mut self, au: &[u8], t_ms: i64) -> Result<(), String> {
        if au.len() > MAX_FRAME {
            return Err(format!("{}-byte frame: the goggles stall on frames this big", au.len()));
        }
        let data = video_packets(au, t_ms, &mut self.seq, &mut self.piece_no);
        self.write(&data);
        Ok(())
    }

    /// True once after a write timed out: the next frame sent must be an IDR.
    pub fn take_need_keyframe(&mut self) -> bool {
        std::mem::take(&mut self.need_keyframe)
    }

    /// USB writes that timed out.
    pub fn failed(&self) -> u64 {
        self.failed
    }

    /// Stops the reader thread and lets go of the goggles; also done on drop.
    pub fn close(&mut self) {
        if let Some(mut l) = self.link.take() {
            l.stop.store(true, Ordering::SeqCst);
            if let Some(r) = l.reader.take() {
                let _ = r.join();
            }
        }
        self.ready = false;
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.close();
    }
}
