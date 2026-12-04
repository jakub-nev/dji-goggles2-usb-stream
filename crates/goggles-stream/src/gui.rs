//! The app window (eframe/egui) and its tray icon. What it says comes from view::lines; this file only
//! draws it and turns clicks into engine, settings and driver calls.
//!
//! Closing the window hides it to the tray and streaming goes on; the tray's menu has Show and Quit.
//! While hidden, eframe runs only App::logic (on request_repaint), so the tray shows the window itself
//! (Win32 ShowWindow) and Quit is handled in logic.
use crate::driver::{self, DriverState};
use crate::engine::Engine;
use crate::settings::{self, Settings};
use crate::sources::{self, Entry};
use crate::view::{self, Button, Dot};
use eframe::egui;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};
use tray_icon::menu::{Menu, MenuEvent, MenuItem};
use tray_icon::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{SW_HIDE, SW_SHOW, SetForegroundWindow, ShowWindow};

pub const APP_NAME: &str = "Goggles 2 Stream";

fn show(hwnd: isize, visible: bool) {
    unsafe {
        let _ = ShowWindow(HWND(hwnd as _), if visible { SW_SHOW } else { SW_HIDE });
        if visible {
            let _ = SetForegroundWindow(HWND(hwnd as _));
        }
    }
}

/// A 32×32 green dot: window and tray icon.
fn icon_rgba() -> Vec<u8> {
    let mut px = Vec::with_capacity(32 * 32 * 4);
    for y in 0..32 {
        for x in 0..32 {
            let (dx, dy) = (x as f32 - 15.5, y as f32 - 15.5);
            let inside = dx * dx + dy * dy <= 14.0 * 14.0;
            px.extend(if inside { [40, 190, 90, 255] } else { [0, 0, 0, 0] });
        }
    }
    px
}

struct App {
    settings: Settings,
    engine: Option<Engine>,
    driver: DriverState,
    driver_checked: Option<Instant>,
    setting_up: Option<mpsc::Receiver<Result<(), String>>>,
    note: Option<(Dot, String)>,
    picker: Option<Vec<Entry>>,
    advanced: bool,
    stopped: bool,
    height: f32,
    hwnd: isize,
    quit: Arc<AtomicBool>,
    _tray: Option<TrayIcon>,
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>) -> App {
        let hwnd = match cc.window_handle().map(|h| h.as_raw()) {
            Ok(RawWindowHandle::Win32(h)) => h.hwnd.get(),
            _ => 0,
        };
        let quit = Arc::new(AtomicBool::new(false));
        let (show_item, quit_item) = (MenuItem::new("Show", true, None), MenuItem::new("Quit", true, None));
        let (show_id, quit_id) = (show_item.id().clone(), quit_item.id().clone());
        let menu = Menu::with_items(&[&show_item, &quit_item]).ok();
        let tray = tray_icon::Icon::from_rgba(icon_rgba(), 32, 32).ok().and_then(|icon| {
            let mut b = TrayIconBuilder::new().with_icon(icon).with_tooltip(APP_NAME);
            if let Some(m) = menu {
                b = b.with_menu(Box::new(m));
            }
            b.build().ok()
        });
        TrayIconEvent::set_event_handler(Some(move |e| {
            if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = e {
                show(hwnd, true);
            }
        }));
        let (q, ctx) = (quit.clone(), cc.egui_ctx.clone());
        MenuEvent::set_event_handler(Some(Arc::new(move |e: MenuEvent| {
            if e.id == show_id {
                show(hwnd, true);
            } else if e.id == quit_id {
                q.store(true, Ordering::SeqCst);
                ctx.request_repaint(); // runs App::logic even while hidden
            }
        })));
        let settings = Settings::load(&settings::path());
        let mut app = App {
            settings,
            engine: None,
            driver: DriverState::NotPlugged,
            driver_checked: None,
            setting_up: None,
            note: None,
            picker: None,
            advanced: false,
            stopped: false,
            height: 0.0,
            hwnd,
            quit,
            _tray: tray,
        };
        app.start();
        app
    }

    /// (Re)starts the engine. It always runs, to watch the goggles; it streams unless stopped or nothing is chosen.
    fn start(&mut self) {
        self.engine = None; // stops the old one first
        let choice = if self.stopped { None } else { self.settings.choice.clone() };
        self.engine = Some(Engine::start(choice, self.settings.fps, self.settings.kbps));
    }

    fn save(&mut self) {
        if let Err(e) = self.settings.save(&settings::path()) {
            self.note = Some((Dot::Red, e));
        }
    }

    fn click(&mut self, b: Button) {
        match b {
            Button::ChangeSource => self.picker = Some(sources::list()),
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
                self.note = Some((Dot::Yellow, "Setting up the USB driver: answer Yes in the Windows prompt".into()));
            }
        }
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
        if self.quit.load(Ordering::SeqCst) {
            self.engine = None;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        if ctx.input(|i| i.viewport().close_requested()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            show(self.hwnd, false); // to the tray; streaming goes on
        }
        self.refresh_driver();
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
                    ui.label(&l.text);
                    let label = match l.button {
                        Some(Button::ChangeSource) => "Change",
                        Some(Button::SetUpDriver) => "Set up",
                        Some(Button::Stop) => "Stop",
                        Some(Button::Start) => "Start",
                        None => "",
                    };
                    if let Some(b) = l.button
                        && ui.add_enabled(self.setting_up.is_none() || b != Button::SetUpDriver, egui::Button::new(label)).clicked()
                    {
                        clicked = Some(b);
                    }
                    if i == lines.len() - 1 {
                        let arrow = if self.advanced { "Advanced v" } else { "Advanced >" }; // ▸ isn't in egui's font
                        if ui.selectable_label(self.advanced, arrow).clicked() {
                            self.advanced = !self.advanced;
                        }
                    }
                });
            }
            if let Some((d, text)) = &self.note {
                ui.horizontal(|ui| {
                    dot(ui, *d);
                    ui.label(text);
                });
            }
            if self.advanced {
                ui.separator();
                let fps = ui.add(egui::Slider::new(&mut self.settings.fps, 30..=120).text("frames per second"));
                // the quality's ceiling follows the frame rate: bigger frames freeze the goggles
                let top = goggles::duml::max_kbps(self.settings.fps) / 1000;
                let mut mbit = (self.settings.kbps / 1000).min(top);
                let q = ui.add(egui::Slider::new(&mut mbit, 5..=top).text("quality (Mbit/s)"));
                self.settings.kbps = mbit * 1000;
                let done = |r: &egui::Response| r.drag_stopped() || (r.changed() && !r.dragged());
                if done(&fps) || done(&q) {
                    self.save();
                    self.start();
                }
            }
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
        // fit the lines; grow while the list or Advanced is open
        let height = 140.0 + if self.picker.is_some() { 230.0 } else { 0.0 } + if self.advanced { 70.0 } else { 0.0 };
        if self.height != height {
            self.height = height;
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::InnerSize(egui::vec2(480.0, height)));
        }
    }
}

pub fn run() -> Result<(), String> {
    let icon = egui::IconData { rgba: icon_rgba(), width: 32, height: 32 };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_title(APP_NAME).with_inner_size([480.0, 200.0]).with_icon(icon),
        ..Default::default()
    };
    eframe::run_native(APP_NAME, options, Box::new(|cc| Ok(Box::new(App::new(cc))))).map_err(|e| e.to_string())
}
