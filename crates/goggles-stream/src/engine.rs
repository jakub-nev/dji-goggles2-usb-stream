//! The sender as something the app starts and stops: the frame loop on its own thread. It waits for its
//! source and the goggles instead of giving up. Windows looks the source up again every second. Linux can
//! only ask the desktop, which may show a dialog: it asks when the pilot does (or the app starts), never by itself.
use crate::choice::Choice;
#[cfg(target_os = "linux")]
use crate::linux_path::LinuxPath;
#[cfg(target_os = "linux")]
use crate::nvenc::EncoderSettings;
#[cfg(target_os = "linux")]
use crate::portal::{self, Picked};
#[cfg(windows)]
use crate::sources;
#[cfg(target_os = "linux")]
use crate::stream::FramePath;
use crate::stream::{self, Control, Options, Status};
use crate::usb;
use goggles::session::{Opener, Session};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// What the engine streams; changed with update() without reconnecting to the goggles.
#[derive(Clone)]
struct Params {
    choice: Option<Choice>,
    fps: u32,
    kbps: u32,
    fill: bool,
    /// What to ask the desktop for, once.
    #[cfg(target_os = "linux")]
    ask: Option<Ask>,
    /// The pilot stopped: an answer that comes later is remembered, not streamed.
    #[cfg(target_os = "linux")]
    stopped: bool,
}

#[cfg(target_os = "linux")]
#[derive(Clone, Copy, PartialEq)]
enum Ask {
    /// The saved pick again, unless it is still shared.
    Restore,
    /// Change: always the dialog.
    Dialog,
}

/// Where Linux pictures come from; tests put their own here.
#[cfg(target_os = "linux")]
pub struct LinuxSource {
    /// Asks the desktop, with a restore token or for a new pick. It can take as long as the pilot looks at
    /// the dialog, so it runs on a helper thread and the goggles are kept alive meanwhile.
    pub pick: Arc<dyn Fn(Option<String>) -> Result<Picked, String> + Send + Sync>,
    pub make_path: MakePath,
}

#[cfg(target_os = "linux")]
type MakePath = Box<dyn FnMut(&Picked, EncoderSettings, bool) -> Result<Box<dyn FramePath>, String> + Send>;

pub struct Engine {
    ctrl: Control,
    params: Arc<Mutex<Params>>,
    thread: Option<JoinHandle<()>>,
}

impl Engine {
    #[cfg(windows)]
    pub fn start(choice: Option<Choice>, fps: u32, kbps: u32, fill: bool) -> Engine {
        Engine::start_with(Box::new(usb::open_goggles), choice, fps, kbps, fill)
    }

    #[cfg(windows)]
    pub(crate) fn start_with(open: Opener, choice: Option<Choice>, fps: u32, kbps: u32, fill: bool) -> Engine {
        Engine::spawn(Params { choice, fps, kbps, fill }, move |c, p| run(open, &c, &p))
    }

    #[cfg(target_os = "linux")]
    pub fn start(choice: Option<Choice>, fps: u32, kbps: u32, fill: bool) -> Engine {
        let src = LinuxSource {
            pick: Arc::new(|token| portal::open(token.as_deref())),
            make_path: Box::new(|picked, s, fill| Ok(Box::new(LinuxPath::new(picked, s, fill)?))),
        };
        Engine::start_with(Box::new(usb::open_goggles), src, choice, fps, kbps, fill)
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn start_with(open: Opener, src: LinuxSource, choice: Option<Choice>, fps: u32, kbps: u32, fill: bool) -> Engine {
        let ask = choice.is_some().then_some(Ask::Restore);
        Engine::spawn(Params { choice, fps, kbps, fill, ask, stopped: false }, move |c, p| run(open, src, &c, &p))
    }

    fn spawn(params: Params, run: impl FnOnce(Control, Arc<Mutex<Params>>) + Send + 'static) -> Engine {
        let ctrl = Control::default();
        let params = Arc::new(Mutex::new(params));
        let (c, p) = (ctrl.clone(), params.clone());
        Engine { ctrl, params, thread: Some(std::thread::spawn(move || run(c, p))) }
    }

    /// New choice or settings, keeping the goggles' session: the current run ends and the next one starts at once.
    /// Linux: with nothing shared this asks the desktop for `choice`, so it is for the pilot's own clicks only.
    pub fn update(&self, choice: Option<Choice>, fps: u32, kbps: u32, fill: bool) {
        {
            let mut p = self.params.lock().unwrap();
            #[cfg(target_os = "linux")]
            {
                p.stopped = choice.is_none();
                p.ask = if p.stopped { None } else { p.ask.or(Some(Ask::Restore)) };
            }
            (p.choice, p.fps, p.kbps, p.fill) = (choice, fps, kbps, fill);
        }
        self.ctrl.restart.store(true, Ordering::SeqCst);
    }

    /// New picture settings: what is shown goes on with them. Never asks the desktop, so a slider can't bring
    /// its dialog up; with nothing shared they wait for the next pick or Start.
    pub fn settings(&self, fps: u32, kbps: u32, fill: bool) {
        {
            let mut p = self.params.lock().unwrap();
            (p.fps, p.kbps, p.fill) = (fps, kbps, fill);
        }
        self.ctrl.restart.store(true, Ordering::SeqCst);
    }

    /// Change: the desktop's dialog. What was picked arrives in `Status.picked` and is streamed; until then,
    /// and after a cancel, the current source goes on.
    #[cfg(target_os = "linux")]
    pub fn pick(&self) {
        {
            let mut p = self.params.lock().unwrap();
            (p.ask, p.stopped) = (Some(Ask::Dialog), false);
        }
        self.ctrl.restart.store(true, Ordering::SeqCst);
    }

    pub fn status(&self) -> Status {
        self.ctrl.status.lock().unwrap().clone()
    }

    #[cfg(test)]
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

/// Keeps the goggles' heartbeat and their status going until there is something to do, or `until`.
fn watch_goggles(session: &mut Session, c: &Control, until: Option<Instant>) {
    while until.is_none_or(|t| Instant::now() < t) && !c.stop.load(Ordering::SeqCst) && !c.restart.load(Ordering::SeqCst) {
        session.poll(Instant::now());
        session.take_messages();
        let mut st = c.status.lock().unwrap();
        (st.goggles, st.ready) = (session.message().to_string(), session.ready());
        drop(st);
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(windows)]
fn run(open: Opener, c: &Control, params: &Mutex<Params>) {
    crate::d3d::init_process();
    // one session for the engine's life: the goggles refused a second one after a settings change
    // (simulator mode, status d6) until replugged; it also keeps their status live while the source is away
    let mut session = Session::new(open);
    while !c.stop.load(Ordering::SeqCst) {
        c.restart.store(false, Ordering::SeqCst);
        let Params { choice, fps, kbps, fill } = params.lock().unwrap().clone();
        let o = Options { window: None, monitor: 0, fps, kbps, seconds: None, trace: None, encoder: Default::default(), fill };
        // without a choice the engine only watches the goggles, for the app's top line
        let found = choice.as_ref().and_then(|ch| sources::resolve(ch, &sources::list()).map(|e| (e.source, e.label.clone())));
        match found {
            Some((source, label)) => {
                if let Err(e) = stream::run_source(source, label, &o, c, &mut session) {
                    c.status.lock().unwrap().error = Some(e);
                }
            }
            None => {
                let mut st = c.status.lock().unwrap();
                (st.source, st.streaming, st.fps, st.error) = (None, false, 0.0, None);
            }
        }
        // look again in a second (at once after new settings)
        watch_goggles(&mut session, c, Some(Instant::now() + Duration::from_secs(1)));
    }
}

#[cfg(target_os = "linux")]
fn run(open: Opener, mut src: LinuxSource, c: &Control, params: &Mutex<Params>) {
    // one session for the engine's life, as on Windows
    let mut session = Session::new(open);
    let (answer, answers) = std::sync::mpsc::channel();
    let mut shared: Option<Picked> = None; // what the desktop shares with us; dropping it ends that
    while !c.stop.load(Ordering::SeqCst) {
        c.restart.store(false, Ordering::SeqCst);
        if let Ok(picked) = answers.try_recv() {
            shared = answered(picked, shared, c, params);
        }
        let p = {
            let mut p = params.lock().unwrap();
            let now = p.clone();
            // one dialog at a time: with one open, another request is dropped
            p.ask = None;
            now
        };
        if p.choice.is_none() {
            shared = None; // stopped, or nothing picked yet
        }
        let asking = c.status.lock().unwrap().asking;
        let token = match (p.ask, &p.choice) {
            (Some(Ask::Dialog), _) => Some(None),
            (Some(Ask::Restore), Some(Choice::Picked { token, .. })) if shared.is_none() => Some(Some(token.clone()).filter(|t| !t.is_empty())),
            _ => None,
        };
        if let Some(token) = token.filter(|_| !asking) {
            {
                let mut st = c.status.lock().unwrap();
                (st.asking, st.closed, st.error) = (true, false, None);
            }
            let (pick, answer, restart) = (src.pick.clone(), answer.clone(), c.restart.clone());
            std::thread::spawn(move || {
                let _ = answer.send(pick(token));
                restart.store(true, Ordering::SeqCst);
            });
        }

        let mut again = None; // when to try the same share again
        let mut ended = false;
        if let Some(picked) = &shared {
            let o = Options { fps: p.fps, kbps: p.kbps, seconds: None, trace: None, fill: p.fill };
            let r = (src.make_path)(picked, EncoderSettings { fps: p.fps, kbps: p.kbps }, p.fill)
                .and_then(|mut path| stream::run_path(&mut *path, picked.label().into(), &o, c, &mut session));
            let mut st = c.status.lock().unwrap();
            if let Err(e) = r {
                // a share that has ended can't be tried again
                st.closed |= picked.ended.check();
                st.error = Some(e).filter(|_| !st.closed);
                again = Some(Instant::now() + Duration::from_secs(1)).filter(|_| !st.closed);
            }
            ended = st.closed;
        }
        if ended {
            shared = None; // it can't come back: only the pilot asks for it again
        }
        if shared.is_none() {
            let mut st = c.status.lock().unwrap();
            (st.source, st.streaming, st.fps) = (None, false, 0.0);
            if p.choice.is_none() && p.stopped {
                (st.error, st.closed) = (None, false);
            }
        }
        watch_goggles(&mut session, c, again);
    }
}

/// The desktop's answer: what is shared from now on.
#[cfg(target_os = "linux")]
fn answered(picked: Result<Picked, String>, shared: Option<Picked>, c: &Control, params: &Mutex<Params>) -> Option<Picked> {
    let mut p = params.lock().unwrap();
    let mut st = c.status.lock().unwrap();
    st.asking = false;
    match picked {
        Ok(new) => {
            let choice = Choice::Picked { window: new.window, token: new.token.clone().unwrap_or_default() };
            st.picked = Some(choice.clone()); // stopped or not: the old token is used up
            if p.stopped {
                return None;
            }
            p.choice = Some(choice);
            (st.error, st.closed) = (None, false);
            Some(new)
        }
        // a cancelled Change leaves what is shown
        Err(e) => {
            if shared.is_none() && !p.stopped {
                (st.error, st.closed) = (Some(e), true);
            }
            shared
        }
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    /// Tests never open the real goggles: quick sessions in a row are what made them refuse one (status d6).
    fn no_goggles() -> goggles::session::Opener {
        Box::new(|| Ok(None))
    }

    fn started(e: &Engine) -> bool {
        let s = e.status();
        s.source.is_some() || s.error.is_some()
    }

    #[test]
    fn engine_restarts_without_leaking() {
        // GeForce NVENC refuses past a set number of open sessions (12 here, driver 610.88): a leak fails
        for cycle in 0..20 {
            let e = Engine::start_with(no_goggles(), Some(Choice::Monitor(0)), 100, 25_000, false);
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
    fn goggles_are_watched_before_anything_is_chosen() {
        // the app's top line comes from the engine's session: it must run without a choice too
        let e = Engine::start_with(no_goggles(), None, 100, 25_000, false);
        let end = Instant::now() + Duration::from_secs(3);
        while e.status().goggles.is_empty() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!e.status().goggles.is_empty(), "no goggles status without a choice");
        e.stop();
    }

    #[test]
    fn settings_changes_keep_the_goggles_session() {
        // a new session after a settings change was refused by the goggles (simulator mode, status d6)
        // until a replug: changes must reuse the one session
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};
        let opens = Arc::new(AtomicUsize::new(0));
        let n = opens.clone();
        let e = Engine::start_with(Box::new(move || {
            n.fetch_add(1, Ordering::SeqCst);
            Ok(None)
        }), None, 100, 25_000, false);
        let end = Instant::now() + Duration::from_secs(2);
        while opens.load(Ordering::SeqCst) == 0 && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(opens.load(Ordering::SeqCst), 1);
        e.update(Some(Choice::Monitor(0)), 60, 20_000, true);
        e.update(None, 100, 25_000, false);
        e.update(Some(Choice::Monitor(0)), 100, 25_000, false);
        std::thread::sleep(Duration::from_millis(300)); // a new session would open at once; retries wait 1 s
        assert_eq!(opens.load(Ordering::SeqCst), 1, "the session was recreated");
        e.stop();
    }

    #[test]
    fn stop_is_prompt() {
        let e = Engine::start_with(no_goggles(), Some(Choice::Monitor(0)), 100, 25_000, false);
        let end = Instant::now() + Duration::from_secs(3);
        while !started(&e) && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(20));
        }
        let t = Instant::now();
        e.stop();
        assert!(t.elapsed() < Duration::from_millis(500), "stop took {:?}", t.elapsed());
    }
}

#[cfg(all(test, target_os = "linux"))]
mod linux_tests {
    use super::*;
    use crate::portal::Ended;
    use crate::stream::FrameTimes;
    use std::sync::atomic::{AtomicBool, AtomicUsize};

    /// A frame path without a picture; its source can go away.
    struct FakePath(Arc<AtomicBool>);

    impl FramePath for FakePath {
        fn latest(&mut self) -> Result<Option<FrameTimes>, String> {
            Ok(None)
        }
        fn wait_frame(&mut self, timeout: Duration) {
            std::thread::sleep(timeout);
        }
        fn encode(&mut self, _: bool) -> Result<Vec<u8>, String> {
            Err("no picture".into())
        }
        fn encoder_name(&self) -> String {
            "fake".into()
        }
        fn gone(&self) -> Option<String> {
            self.0.load(Ordering::SeqCst).then(|| "The window was closed".into())
        }
    }

    /// Counts what the engine asks for. Tests never open the real goggles or the real portal.
    #[derive(Clone, Default)]
    struct Fake {
        picks: Arc<Mutex<Vec<Option<String>>>>,
        /// The settings of every path made: fps and Fill.
        paths: Arc<Mutex<Vec<(u32, bool)>>>,
        gone: Arc<AtomicBool>,
        /// No path can be made.
        broken: Arc<AtomicBool>,
        opens: Arc<AtomicUsize>,
    }

    impl Fake {
        fn start(&self, choice: Option<Choice>, pick: impl Fn(usize) -> Result<Picked, String> + Send + Sync + 'static) -> Engine {
            let (picks, paths, gone, broken, opens) = (self.picks.clone(), self.paths.clone(), self.gone.clone(), self.broken.clone(), self.opens.clone());
            let src = LinuxSource {
                pick: Arc::new(move |token| {
                    let n = {
                        let mut p = picks.lock().unwrap();
                        p.push(token);
                        p.len()
                    };
                    pick(n)
                }),
                make_path: Box::new(move |_, s, fill| {
                    paths.lock().unwrap().push((s.fps, fill));
                    if broken.load(Ordering::SeqCst) {
                        return Err("no picture".into());
                    }
                    Ok(Box::new(FakePath(gone.clone())))
                }),
            };
            let open: Opener = Box::new(move || {
                opens.fetch_add(1, Ordering::SeqCst);
                Ok(None)
            });
            Engine::start_with(open, src, choice, 100, 25_000, false)
        }
        fn picks(&self) -> usize {
            self.picks.lock().unwrap().len()
        }
        fn paths(&self) -> usize {
            self.paths.lock().unwrap().len()
        }
    }

    fn saved(token: &str) -> Option<Choice> {
        Some(Choice::Picked { window: true, token: token.into() })
    }

    fn wait(what: &str, ok: impl Fn() -> bool) {
        let end = Instant::now() + Duration::from_secs(3);
        while !ok() {
            assert!(Instant::now() < end, "never happened: {what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn the_portal_opens_once_at_start_not_again_by_itself() {
        let f = Fake::default();
        let e = f.start(saved("t1"), |_| Err("nothing picked".into()));
        std::thread::sleep(Duration::from_millis(2500));
        assert_eq!(*f.picks.lock().unwrap(), [Some("t1".to_string())]);
        let s = e.status();
        assert!(s.error.as_ref().is_some_and(|m| m.contains("nothing picked")), "{s:?}");
        assert!(s.closed, "the window must offer Start");
    }

    #[test]
    fn nothing_chosen_opens_no_portal_but_watches_the_goggles() {
        let f = Fake::default();
        let e = f.start(None, |_| Err("must not be asked".into()));
        wait("goggles status", || !e.status().goggles.is_empty());
        e.settings(60, 20_000, true);
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!((f.picks(), f.opens.load(Ordering::SeqCst)), (0, 1));
    }

    #[test]
    fn a_closed_source_does_not_reopen_the_portal() {
        let f = Fake::default();
        f.gone.store(true, Ordering::SeqCst);
        let e = f.start(saved("t1"), |n| Ok(Picked::fake(true, &format!("t{}", n + 1))));
        wait("closed", || e.status().closed);
        std::thread::sleep(Duration::from_millis(2500));
        let s = e.status();
        assert_eq!((f.picks(), f.paths(), s.closed, s.source, s.streaming), (1, 1, true, None, false));
        // Start: once more, with the newest token
        f.gone.store(false, Ordering::SeqCst);
        e.update(s.picked, 100, 25_000, false);
        wait("streaming again", || f.paths() == 2);
        assert_eq!(*f.picks.lock().unwrap(), [Some("t1".to_string()), Some("t2".into())]);
        wait("shown", || e.status().source.is_some());
        assert!(!e.status().closed);
    }

    #[test]
    fn settings_changes_keep_the_portal_session() {
        let f = Fake::default();
        let e = f.start(saved("t1"), |_| Ok(Picked::fake(true, "t2")));
        wait("first path", || f.paths() == 1);
        e.settings(60, 20_000, true);
        wait("second path", || f.paths() == 2);
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!((f.picks(), f.paths(), f.opens.load(Ordering::SeqCst)), (1, 2, 1));
    }

    #[test]
    fn settings_changed_while_nothing_is_shared_wait_for_the_next_pick() {
        let f = Fake::default();
        let e = f.start(saved("t1"), |n| if n == 1 { Err("nothing picked".into()) } else { Ok(Picked::fake(true, "t2")) });
        wait("cancelled", || e.status().closed);
        e.settings(60, 20_000, true);
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!((f.picks(), e.status().closed), (1, true), "a slider must not open the portal");
        e.pick();
        wait("streaming", || f.paths() == 1);
        assert_eq!(*f.paths.lock().unwrap(), [(60, true)]);
    }

    #[test]
    fn settings_changed_during_the_first_dialog_keep_the_pick() {
        let f = Fake::default();
        let e = f.start(None, |_| {
            std::thread::sleep(Duration::from_millis(300));
            Ok(Picked::fake(true, "t2"))
        });
        e.pick();
        wait("asked", || f.picks() == 1);
        e.settings(60, 20_000, true);
        wait("streaming", || f.paths() == 1);
        assert_eq!((f.picks(), f.paths.lock().unwrap()[0]), (1, (60, true)));
    }

    #[test]
    fn a_run_that_fails_because_the_share_ended_offers_start() {
        // the window closed before its first picture: retrying every second would never bring it back
        let f = Fake::default();
        f.broken.store(true, Ordering::SeqCst);
        let e = f.start(saved("t1"), |_| {
            let mut picked = Picked::fake(true, "t2");
            picked.ended = Ended::new(|| true);
            Ok(picked)
        });
        wait("closed", || e.status().closed);
        std::thread::sleep(Duration::from_millis(1300));
        let s = e.status();
        assert_eq!((f.picks(), s.closed, s.error, s.source), (1, true, None, None));
    }

    #[test]
    fn a_closed_source_clears_the_no_picture_hint() {
        // the hint would stand where the window says that the source was closed
        let f = Fake::default();
        let e = f.start(saved("t1"), |_| Ok(Picked::fake(true, "t2")));
        wait("the hint", || e.status().error.is_some());
        f.gone.store(true, Ordering::SeqCst);
        wait("closed", || e.status().closed);
        assert_eq!(e.status().error, None);
    }

    #[test]
    fn a_new_pick_reports_its_token() {
        let f = Fake::default();
        let e = f.start(None, |_| Ok(Picked::fake(true, "t2")));
        e.pick();
        wait("picked", || e.status().picked == saved("t2"));
        wait("shown", || e.status().source.as_deref() == Some("a window"));
        assert_eq!(e.status().picked, saved("t2"), "kept while it streams");
        assert_eq!(*f.picks.lock().unwrap(), [None], "Change shows the dialog: no token");
    }

    #[test]
    fn a_cancelled_change_keeps_what_is_shown() {
        let f = Fake::default();
        let e = f.start(saved("t1"), |n| if n == 1 { Ok(Picked::fake(true, "t2")) } else { Err("nothing picked".into()) });
        wait("shown", || e.status().source.is_some());
        e.pick();
        wait("asked", || f.picks() == 2);
        std::thread::sleep(Duration::from_millis(300));
        let s = e.status();
        assert_eq!((s.source.as_deref(), s.closed, s.error, s.picked), (Some("a window"), false, None, saved("t2")));
    }

    #[test]
    fn the_goggles_are_polled_while_the_dialog_is_open() {
        let f = Fake::default();
        let e = f.start(saved("t1"), |_| {
            std::thread::sleep(Duration::from_secs(1));
            Err("nothing picked".into())
        });
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!((f.picks(), f.opens.load(Ordering::SeqCst)), (1, 1));
        assert!(e.status().asking);
        wait("answered", || !e.status().asking);
    }

    #[test]
    fn stop_ends_the_share_and_a_late_answer_stays_stopped() {
        let f = Fake::default();
        let e = f.start(saved("t1"), |_| {
            std::thread::sleep(Duration::from_millis(300));
            Ok(Picked::fake(true, "t2"))
        });
        wait("asked", || f.picks() == 1);
        e.update(None, 100, 25_000, false); // Stop, while the desktop is still answering
        wait("answered", || e.status().picked == saved("t2")); // the old token is used up: the new one is kept
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!((f.paths(), e.status().source), (0, None));
        e.update(saved("t2"), 100, 25_000, false);
        wait("started", || f.paths() == 1);
    }

    #[test]
    fn stop_is_prompt() {
        let f = Fake::default();
        let e = f.start(saved("t1"), |_| Ok(Picked::fake(true, "t2")));
        wait("shown", || e.status().source.is_some());
        let t = Instant::now();
        e.stop();
        assert!(t.elapsed() < Duration::from_millis(500), "stop took {:?}", t.elapsed());
    }
}
