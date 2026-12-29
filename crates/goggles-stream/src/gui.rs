//! The app window (eframe/egui). What it says comes from view::lines; this file only draws it and turns
//! clicks into engine, settings and driver calls. Closing the window quits (the owner's choice: hiding to a
//! tray kept the goggles streaming and busy, which surprised the owner); minimize it to keep streaming.
use crate::driver::{self, DriverState};
use crate::engine::Engine;
use crate::stream::Status;
use std::io::Write;
use crate::settings::{self, Settings};
#[cfg(windows)]
use crate::sources::{self, Entry};
use crate::view::{self, Button, Dot};
use eframe::egui;
use std::sync::mpsc;
use std::time::{Duration, Instant};

pub const APP_NAME: &str = "Goggles 2 Stream";

/// One copy of the app per user session: a second one couldn't reach the goggles ("can't open … another
/// copy"), so it brings the first one's window forward and quits (on Linux, where no program may raise
/// another's window, it says so instead).
#[cfg(windows)]
struct InstanceGuard(windows::Win32::Foundation::HANDLE);

/// The lock goes with the file, also when the program crashes.
#[cfg(target_os = "linux")]
struct InstanceGuard(#[allow(dead_code)] std::fs::File);

#[cfg(target_os = "linux")]
impl InstanceGuard {
    fn acquire(name: &str) -> Option<InstanceGuard> {
        // this user's own directory, emptied at logout
        let dir = std::env::var_os("XDG_RUNTIME_DIR").map_or_else(std::env::temp_dir, Into::into);
        let file = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(dir.join(format!("{name}.lock"))).ok()?;
        file.try_lock().ok()?;
        Some(InstanceGuard(file))
    }
}

#[cfg(windows)]
impl InstanceGuard {
    fn acquire(name: &str) -> Option<InstanceGuard> {
        use windows::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError};
        let name = windows::core::HSTRING::from(format!(r"Local\{name}")); // this user's session only
        let h = unsafe { windows::Win32::System::Threading::CreateMutexW(None, false, &name) }.ok()?;
        if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            unsafe {
                let _ = CloseHandle(h);
            }
            return None;
        }
        Some(InstanceGuard(h))
    }
}

#[cfg(windows)]
impl Drop for InstanceGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = windows::Win32::Foundation::CloseHandle(self.0);
        }
    }
}

/// Says that the app is already open.
#[cfg(target_os = "linux")]
fn show_running_copy() {
    let options = eframe::NativeOptions { viewport: window(300.0, 90.0), ..Default::default() };
    let _ = eframe::run_ui_native(APP_NAME, options, |ui, _| {
        egui::CentralPanel::default().show(ui, |ui| {
            ui.label("Goggles 2 Stream is already open.");
            if ui.button("Close").clicked() {
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
            }
        });
    });
}

/// Brings the running copy's window to the front (restored if minimized).
#[cfg(windows)]
fn show_running_copy() {
    use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, IsIconic, SW_RESTORE, SW_SHOW, SetForegroundWindow, ShowWindow};
    if let Ok(hwnd) = unsafe { FindWindowW(None, &windows::core::HSTRING::from(APP_NAME)) } {
        unsafe {
            let _ = ShowWindow(hwnd, if IsIconic(hwnd).as_bool() { SW_RESTORE } else { SW_SHOW });
            let _ = SetForegroundWindow(hwnd);
        }
    }
}

/// One line a second of log.txt, next to the settings: what support needs (the spec: PC delay shown and
/// logged). Written by the window's thread, never the frame loop.
fn log_line(time: &str, s: &Status, driver: &DriverState) -> String {
    let source = s.source.as_deref().unwrap_or("-");
    let encoder = if s.encoder.is_empty() { String::new() } else { format!(" | {}", s.encoder) };
    let mut line = format!("{time} {driver:?} | {} | {source}{encoder} | {:.0} fps | PC delay {:.1} ms", s.goggles, s.fps, s.delay_p50_ms);
    if s.oversize > 0 {
        line += &format!(" | {} frames too big", s.oversize);
    }
    if let Some(e) = &s.error {
        line += &format!(" | error: {e}");
    }
    line
}

#[cfg(target_os = "linux")]
fn local_time() -> String {
    let mut t: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::localtime_r(&libc::time(std::ptr::null_mut()), &mut t) };
    format!("{:02}:{:02}:{:02}", t.tm_hour, t.tm_min, t.tm_sec)
}

#[cfg(windows)]
fn local_time() -> String {
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    format!("{:02}:{:02}:{:02}", t.wHour, t.wMinute, t.wSecond)
}

/// The log of this run; the previous run's is kept as log.old.txt.
fn open_log() -> Option<std::io::LineWriter<std::fs::File>> {
    let path = settings::path().with_file_name("log.txt");
    std::fs::create_dir_all(path.parent()?).ok()?;
    let _ = std::fs::rename(&path, path.with_file_name("log.old.txt"));
    std::fs::File::create(path).ok().map(std::io::LineWriter::new)
}

/// The app icon's shape, as assets/make_icon.py draws it for the program file: a green disc, a darker ring,
/// a white "play" triangle. None outside the disc. (x, y) in a unit square.
fn icon_pixel(x: f32, y: f32) -> Option<[f32; 3]> {
    let r = ((x - 0.5).powi(2) + (y - 0.5).powi(2)).sqrt();
    if r > 0.47 {
        None
    } else if x >= 0.40 && (y - 0.5).abs() <= (0.72 - x) * (0.20 / 0.32) {
        Some([255.0, 255.0, 255.0])
    } else if r > 0.41 {
        Some([24.0, 130.0, 60.0])
    } else {
        Some([40.0, 190.0, 90.0])
    }
}

/// The window's icon: icon_pixel at `size`, 4×4 supersampled for smooth edges.
fn icon_rgba(size: u32) -> Vec<u8> {
    let mut px = Vec::with_capacity((size * size * 4) as usize);
    for py in 0..size {
        for px_x in 0..size {
            let (mut sum, mut hits) = ([0.0f32; 3], 0.0f32);
            for s in 0..16 {
                let x = (px_x as f32 + ((s % 4) as f32 + 0.5) / 4.0) / size as f32;
                let y = (py as f32 + ((s / 4) as f32 + 0.5) / 4.0) / size as f32;
                if let Some(c) = icon_pixel(x, y) {
                    (0..3).for_each(|i| sum[i] += c[i]);
                    hits += 1.0;
                }
            }
            let avg = |i: usize| if hits > 0.0 { (sum[i] / hits).round() as u8 } else { 0 };
            px.extend([avg(0), avg(1), avg(2), (hits / 16.0 * 255.0).round() as u8]);
        }
    }
    px
}

/// Whether new settings go to the engine now. With nothing shared (Linux: the window closed) they only wait
/// for Start: asking the desktop again could bring its dialog up while the pilot moves a slider.
fn settings_restart(status: &Status) -> bool {
    !status.closed
}

struct App {
    settings: Settings,
    engine: Option<Engine>,
    driver: DriverState,
    driver_checked: Option<Instant>,
    setting_up: Option<mpsc::Receiver<Result<(), String>>>,
    note: Option<(Dot, String)>,
    #[cfg(windows)]
    picker: Option<Vec<Entry>>,
    /// Since when the desktop has been asked what to show: longer than a moment means its dialog is open.
    #[cfg(target_os = "linux")]
    asking: Option<Instant>,
    advanced: bool,
    stopped: bool,
    height: f32,
    log: Option<std::io::LineWriter<std::fs::File>>,
    logged: Option<Instant>,
}

impl App {
    fn new() -> App {
        let settings = Settings::load(&settings::path());
        let mut app = App {
            settings,
            engine: None,
            driver: DriverState::NotPlugged,
            driver_checked: None,
            setting_up: None,
            note: None,
            #[cfg(windows)]
            picker: None,
            #[cfg(target_os = "linux")]
            asking: None,
            advanced: false,
            stopped: false,
            height: 0.0,
            log: open_log(),
            logged: None,
        };
        app.start();
        app
    }

    /// Starts the engine once, or hands it new settings: it keeps its goggles session (a new session after a
    /// change was refused by the goggles until replugged). It always runs, to watch the goggles; it streams
    /// unless stopped or nothing is chosen.
    fn start(&mut self) {
        let choice = if self.stopped { None } else { self.settings.choice.clone() };
        let (fps, kbps, fill) = (self.settings.fps, self.settings.kbps_to_use(), self.settings.fill);
        match &self.engine {
            Some(e) => e.update(choice, fps, kbps, fill),
            None => self.engine = Some(Engine::start(choice, fps, kbps, fill)),
        }
    }

    fn save(&mut self) {
        if let Err(e) = self.settings.save(&settings::path()) {
            self.note = Some((Dot::Red, e));
        }
    }

    fn click(&mut self, b: Button) {
        match b {
            #[cfg(windows)]
            Button::ChangeSource => self.picker = Some(sources::list()),
            #[cfg(target_os = "linux")]
            Button::ChangeSource => {
                self.stopped = false;
                if let Some(e) = &self.engine {
                    e.pick();
                }
            }
            Button::Stop => {
                self.stopped = true;
                self.start();
            }
            Button::Start => {
                self.stopped = false;
                self.start();
            }
            Button::SetUpDriver => {
                let (tx, rx) = mpsc::channel();
                std::thread::spawn(move || {
                    let _ = tx.send(driver::setup_elevated());
                });
                self.setting_up = Some(rx);
                #[cfg(windows)]
                let text = "Setting up the USB driver: answer Yes in the Windows prompt";
                #[cfg(target_os = "linux")]
                let text = "Setting up USB access: enter your password";
                self.note = Some((Dot::Yellow, text.into()));
            }
        }
    }

    /// Keeps the newest pick for the next start: the desktop's token for it works only once.
    #[cfg(target_os = "linux")]
    fn follow_pick(&mut self, status: &Status) {
        if status.picked.is_some() && status.picked != self.settings.choice {
            self.settings.choice = status.picked.clone();
            self.save();
        }
        self.asking = if status.asking { self.asking.or(Some(Instant::now())) } else { None };
    }

    fn refresh_driver(&mut self) {
        if let Some(rx) = &self.setting_up {
            match rx.try_recv() {
                Ok(Ok(())) => self.note = None, // the goggles line shows the result
                Ok(Err(e)) => self.note = Some((Dot::Red, e)),
                Err(_) => return,
            }
            self.setting_up = None;
            self.driver_checked = None;
        }
        if self.driver_checked.is_none_or(|t| t.elapsed() > Duration::from_secs(2)) {
            self.driver = driver::detect();
            self.driver_checked = Some(Instant::now());
        }
    }
}

fn dot(ui: &mut egui::Ui, d: Dot) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(14.0, 14.0), egui::Sense::hover());
    let color = match d {
        Dot::Green => egui::Color32::from_rgb(40, 190, 90),
        Dot::Yellow => egui::Color32::from_rgb(230, 180, 30),
        Dot::Grey => egui::Color32::from_gray(140),
        Dot::Red => egui::Color32::from_rgb(220, 60, 50),
        Dot::None => return,
    };
    ui.painter().circle_filled(rect.center(), 5.0, color);
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.refresh_driver();
        #[cfg(target_os = "linux")]
        if let Some(status) = self.engine.as_ref().map(Engine::status) {
            self.follow_pick(&status);
        }
        if self.logged.is_none_or(|t| t.elapsed() >= Duration::from_secs(1)) {
            self.logged = Some(Instant::now());
            let status = self.engine.as_ref().map(Engine::status).unwrap_or_default();
            if let Some(log) = &mut self.log {
                let mut line = log_line(&local_time(), &status, &self.driver);
                if let Some((_, note)) = &self.note {
                    line += &format!(" | note: {note}");
                }
                let _ = writeln!(log, "{line}");
            }
        }
        ctx.request_repaint_after(Duration::from_millis(250));
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let status = self.engine.as_ref().map(Engine::status).unwrap_or_default();
        let lines = view::lines(&status, &self.driver, self.settings.choice.as_ref(), !self.stopped);
        let mut clicked = None;
        egui::CentralPanel::default().show(ui, |ui| {
            for (i, l) in lines.iter().enumerate() {
                ui.horizontal(|ui| {
                    dot(ui, l.dot);
                    // buttons first, from the right, so a long line wraps instead of pushing them out; one
                    // line's height to start from (a plain with_layout here took the panel's whole height)
                    let row = egui::vec2(ui.available_width(), ui.spacing().interact_size.y);
                    ui.allocate_ui_with_layout(row, egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if i == lines.len() - 1 {
                            let arrow = if self.advanced { "Advanced v" } else { "Advanced >" }; // ▸ isn't in egui's font
                            if ui.selectable_label(self.advanced, arrow).clicked() {
                                self.advanced = !self.advanced;
                            }
                        }
                        let label = match l.button {
                            Some(Button::ChangeSource) => "Change",
                            Some(Button::SetUpDriver) => "Set up",
                            Some(Button::Stop) => "Stop",
                            Some(Button::Start) => "Start",
                            None => "",
                        };
                        let busy = |b| (b == Button::SetUpDriver && self.setting_up.is_some()) || (b == Button::ChangeSource && status.asking);
                        if let Some(b) = l.button
                            && ui.add_enabled(!busy(b), egui::Button::new(label)).clicked()
                        {
                            clicked = Some(b);
                        }
                        // the rest of the row, text from the left
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            ui.add(egui::Label::new(&l.text).wrap());
                        });
                    });
                });
            }
            #[cfg(target_os = "linux")]
            if self.asking.is_some_and(|t| t.elapsed() > Duration::from_millis(700)) {
                ui.horizontal(|ui| {
                    dot(ui, Dot::Yellow);
                    ui.label("Pick a window or screen in GNOME's dialog");
                });
            }
            if let Some((d, text)) = &self.note {
                ui.horizontal(|ui| {
                    dot(ui, *d);
                    ui.add(egui::Label::new(text).wrap());
                });
            }
            if self.advanced {
                ui.separator();
                let fps = ui.add(egui::Slider::new(&mut self.settings.fps, 30..=120).text("frames per second"));
                // the quality's ceiling follows the frame rate: bigger frames freeze the goggles
                let top = goggles::duml::max_kbps(self.settings.fps) / 1000;
                let mut mbit = self.settings.kbps_to_use() / 1000;
                let q = ui.add(egui::Slider::new(&mut mbit, 5..=top).text("quality (Mbit/s)"));
                if q.changed() {
                    self.settings.kbps = mbit * 1000; // only the pilot's own change is saved
                }
                // Fill cuts the source's edges, where simulators put readouts: Fit stays the default
                let fill_before = self.settings.fill;
                ui.horizontal(|ui| {
                    ui.label("Picture:");
                    ui.radio_value(&mut self.settings.fill, false, "Fit (black bars)");
                    ui.radio_value(&mut self.settings.fill, true, "Fill (edges cut off)");
                });
                let encoder = self.engine.as_ref().map(|e| e.status().encoder).unwrap_or_default();
                if !encoder.is_empty() {
                    ui.label(format!("Encoder: {encoder}"));
                }
                let done = |r: &egui::Response| r.drag_stopped() || (r.changed() && !r.dragged());
                if done(&fps) || done(&q) || self.settings.fill != fill_before {
                    self.save();
                    if settings_restart(&status) {
                        self.start();
                    }
                }
            }
            #[cfg(windows)]
            if let Some(entries) = &self.picker {
                let mut picked = None;
                let mut close = false;
                ui.separator();
                ui.label("Show:");
                egui::ScrollArea::vertical().max_height(180.0).show(ui, |ui| {
                    for e in entries {
                        if ui.selectable_label(false, &e.label).clicked() {
                            picked = Some(e.choice.clone());
                        }
                    }
                });
                if ui.button("Cancel").clicked() {
                    close = true;
                }
                if let Some(c) = picked {
                    self.settings.choice = Some(c);
                    self.save();
                    self.start();
                    close = true;
                }
                if close {
                    self.picker = None;
                }
            }
        });
        if let Some(b) = clicked {
            self.click(b);
        }
        // room for the lines (a long one wraps), plus the list or Advanced while open. Fixed sizes: measuring
        // the panel's content fed back into the window size and grew it off the screen
        #[cfg(windows)]
        let list = if self.picker.is_some() { 230.0 } else { 0.0 };
        #[cfg(target_os = "linux")]
        let list = 0.0; // the desktop's dialog has the list
        let height = 190.0 + list + if self.advanced { 118.0 } else { 0.0 };
        if (self.height - height).abs() > 1.0 {
            self.height = height;
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::InnerSize(egui::vec2(480.0, height)));
        }
    }
}

fn window(width: f32, height: f32) -> egui::ViewportBuilder {
    let icon = egui::IconData { rgba: icon_rgba(64), width: 64, height: 64 };
    let window = egui::ViewportBuilder::default().with_title(APP_NAME).with_inner_size([width, height]).with_resizable(false).with_icon(icon);
    // Wayland finds the icon and the name through the .desktop file of this id
    if cfg!(target_os = "linux") { window.with_app_id("goggles2stream") } else { window }
}

pub fn run() -> Result<(), String> {
    #[cfg(windows)]
    let name = "Goggles2Stream-6990E3ED";
    #[cfg(target_os = "linux")]
    let name = "goggles2stream";
    let Some(_one_copy) = InstanceGuard::acquire(name) else {
        show_running_copy();
        return Ok(());
    };
    let options = eframe::NativeOptions { viewport: window(480.0, 160.0), ..Default::default() };
    eframe::run_native(APP_NAME, options, Box::new(|_| Ok(Box::new(App::new())))).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::view::READY;

    #[test]
    fn only_one_copy_holds_the_guard() {
        // a second copy couldn't reach the goggles anyway ("can't open … another copy"): it shows the first instead
        let name = format!("Goggles2Stream-test-{}", std::process::id());
        let first = InstanceGuard::acquire(&name).expect("the first copy gets it");
        assert!(InstanceGuard::acquire(&name).is_none(), "a second copy must not");
        drop(first);
        assert!(InstanceGuard::acquire(&name).is_some(), "free again once the first copy quits");
    }

    #[test]
    fn the_log_has_the_time_of_day() {
        let t = local_time();
        let parts: Vec<u32> = t.split(':').map(|p| p.parse().unwrap()).collect();
        assert!(t.len() == 8 && parts.len() == 3 && parts[0] < 24 && parts[1] < 60 && parts[2] < 61, "{t}");
    }

    #[test]
    fn new_settings_wait_for_start_when_nothing_is_shared() {
        // moving a slider after the window closed must not bring the desktop's dialog up
        let closed = Status { closed: true, ..Status::default() };
        assert!(!settings_restart(&closed) && settings_restart(&Status::default()));
    }

    #[test]
    fn log_line_counts_frames_too_big() {
        // dropped as too big for the goggles: the reason for a frozen picture, in the log users attach
        let s = Status { fps: 3.0, oversize: 12, ..Status::default() };
        assert!(log_line("10:14:05", &s, &READY).ends_with(" | 12 frames too big"));
        let s = Status { fps: 99.0, ..Status::default() };
        assert!(!log_line("10:14:05", &s, &READY).contains("too big"));
    }

    #[test]
    fn log_line_has_what_support_needs() {
        let s = Status {
            goggles: "Virtual Flight session up".into(),
            ready: true,
            source: Some("Liftoff — Liftoff.exe".into()),
            streaming: true,
            fps: 99.6,
            delay_p50_ms: 6.24,
            error: None,
            encoder: "NVIDIA NVENC".into(),
            ..Status::default()
        };
        assert_eq!(
            log_line("10:14:05", &s, &READY),
            format!("10:14:05 {READY:?} | Virtual Flight session up | Liftoff — Liftoff.exe | NVIDIA NVENC | 100 fps | PC delay 6.2 ms")
        );
        let e = Status { error: Some("capture failed".into()), ..Status::default() };
        assert!(log_line("10:14:06", &e, &DriverState::NotPlugged).ends_with("| error: capture failed"));
    }
}
