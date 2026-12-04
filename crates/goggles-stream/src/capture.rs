//! Windows Graphics Capture of one window or one monitor, polled from the sender thread.
//!
//! The frame pool is free-threaded and polled with TryGetNextFrame: no FrameArrived handler, no locks.
//! Each new frame is copied on the GPU into the capture's own texture, so the pool's buffer goes back
//! at once and the last picture stays available for repeats.
use std::sync::Arc;
use std::sync::mpsc::{Receiver, sync_channel};
use std::time::Duration;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use windows::Foundation::{TimeSpan, TypedEventHandler};
use windows::Graphics::Capture::{Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Graphics::SizeInt32;
use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::Graphics::Gdi::{EnumDisplayMonitors, HDC, HMONITOR, MONITOR_DEFAULTTOPRIMARY, MonitorFromPoint};
use windows::Win32::System::WinRT::Direct3D11::{CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, GetWindowTextW, IsWindowVisible};
use windows::core::{BOOL, Interface};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Source {
    Window(HWND),
    Monitor(HMONITOR),
}

/// The newest captured picture. width and height are the content size, at most the texture's size.
pub struct CapturedFrame<'a> {
    pub texture: &'a ID3D11Texture2D,
    pub width: u32,
    pub height: u32,
    /// The frame's own timestamp (SystemRelativeTime): for a window, when it will show on the monitor,
    /// which can be a few ms after it reaches us. QPC-based, 100 ns units.
    pub time_100ns: i64,
    /// When Windows handed the newest frame to us (FrameArrived), on the qpc_100ns() clock.
    pub arrived_100ns: i64,
}

impl Drop for Capture {
    /// Ends the capture now rather than at the last COM release, so a restarted stream starts clean.
    /// Never capture a window of the dropping thread itself: releasing then waits for that thread and
    /// deadlocks (seen in tests; the app only captures other programs' windows and monitors).
    fn drop(&mut self) {
        let _ = self._session.Close();
        let _ = self.pool.Close();
    }
}

/// Now on the clock Graphics.Capture uses: QPC, in 100 ns units.
pub fn qpc_100ns() -> i64 {
    let (mut count, mut freq) = (0, 0);
    unsafe {
        let _ = QueryPerformanceCounter(&mut count);
        let _ = QueryPerformanceFrequency(&mut freq);
    }
    (count as i128 * 10_000_000 / freq.max(1) as i128) as i64
}

pub struct Capture {
    context: ID3D11DeviceContext,
    device: ID3D11Device,
    winrt_device: IDirect3DDevice,
    pool: Direct3D11CaptureFramePool,
    _session: GraphicsCaptureSession,
    _item: GraphicsCaptureItem,
    pool_size: SizeInt32,
    closed: Arc<AtomicBool>,
    arrived: Arc<AtomicI64>,
    window: Option<HWND>,
    wake: Receiver<()>, // one token per burst of arrivals since the last wait
    own: Option<ID3D11Texture2D>,
}

const FORMAT: DirectXPixelFormat = DirectXPixelFormat::B8G8R8A8UIntNormalized;

impl Capture {
    pub fn start(device: &ID3D11Device, source: Source) -> Result<Capture, String> {
        Self::start_inner(device, source).map_err(|e| format!("can't start the capture: {e}"))
    }

    fn start_inner(device: &ID3D11Device, source: Source) -> windows::core::Result<Capture> {
        let winrt_device: IDirect3DDevice = unsafe { CreateDirect3D11DeviceFromDXGIDevice(&device.cast::<IDXGIDevice>()?)? }.cast()?;
        let interop = windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
        let item: GraphicsCaptureItem = unsafe {
            match source {
                Source::Window(hwnd) => interop.CreateForWindow(hwnd)?,
                Source::Monitor(mon) => interop.CreateForMonitor(mon)?,
            }
        };
        let closed = Arc::new(AtomicBool::new(false));
        let flag = closed.clone();
        item.Closed(&TypedEventHandler::new(move |_, _| {
            flag.store(true, Ordering::SeqCst);
            Ok(())
        }))?;
        let pool_size = item.Size()?;
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(&winrt_device, FORMAT, 2, pool_size)?;
        // only a timestamp: the frames themselves are polled from the sender thread
        let arrived = Arc::new(AtomicI64::new(0));
        let stamp = arrived.clone();
        let (wake_tx, wake) = sync_channel(1);
        pool.FrameArrived(&TypedEventHandler::new(move |_, _| {
            stamp.store(qpc_100ns(), Ordering::SeqCst);
            let _ = wake_tx.try_send(()); // full: a wake is already pending
            Ok(())
        }))?;
        let session = pool.CreateCaptureSession(&item)?;
        // not on every Windows version; the defaults still work
        let _ = session.SetIsCursorCaptureEnabled(true); // drawn only while visible: a sim in flight hides it
        let _ = session.SetIsBorderRequired(false);
        let _ = session.SetMinUpdateInterval(TimeSpan { duration: 10_000 }); // 1 ms: WGC is not the limiter
        session.StartCapture()?;
        Ok(Capture {
            context: unsafe { device.GetImmediateContext()? },
            device: device.clone(),
            winrt_device,
            pool,
            _session: session,
            _item: item,
            pool_size,
            closed,
            arrived,
            window: match source {
                Source::Window(h) => Some(h),
                Source::Monitor(_) => None,
            },
            wake,
            own: None,
        })
    }

    /// Waits up to `timeout` for a frame to arrive; true if one did (or had already, unclaimed).
    pub fn wait_frame(&self, timeout: Duration) -> bool {
        self.wake.recv_timeout(timeout).is_ok()
    }

    /// The newest frame since the last call; Ok(None) if nothing new (a still or minimized window).
    pub fn latest(&mut self) -> Result<Option<CapturedFrame<'_>>, String> {
        // hidden counts as closed: Brave "quits" by hiding its window and opens a new one later (minimized
        // windows are still visible, and just stop sending frames)
        let hidden = self.window.is_some_and(|h| !unsafe { IsWindowVisible(h) }.as_bool());
        if self.closed.load(Ordering::SeqCst) || hidden {
            return Err("the captured window was closed".into());
        }
        let mut newest = None;
        while let Ok(frame) = self.pool.TryGetNextFrame() {
            newest = Some(frame);
        }
        let Some(frame) = newest else { return Ok(None) };
        if frame.ContentSize().is_ok_and(|s| s.Width <= 0 || s.Height <= 0) {
            return Ok(None); // nothing to show (and fit_rect would divide by zero)
        }
        self.take(&frame).map(Some).map_err(|e| format!("capture failed: {e}"))
    }

    fn take(&mut self, frame: &windows::Graphics::Capture::Direct3D11CaptureFrame) -> windows::core::Result<CapturedFrame<'_>> {
        let content = frame.ContentSize()?;
        let time_100ns = frame.SystemRelativeTime()?.duration;
        let surface: ID3D11Texture2D = unsafe { frame.Surface()?.cast::<IDirect3DDxgiInterfaceAccess>()?.GetInterface()? };
        if (content.Width, content.Height) != (self.pool_size.Width, self.pool_size.Height) {
            // a resize: later frames come at the new size. ponytail: this frame is still clipped to the old
            // size, so a window that doesn't redraw shows it clipped until its next change; a sim redraws
            // every frame. Fix if still windows matter: size the pool to the monitor once.
            self.pool.Recreate(&self.winrt_device, FORMAT, 2, content)?;
            self.pool_size = content;
        }
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { surface.GetDesc(&mut desc) };
        let mut own_desc = D3D11_TEXTURE2D_DESC::default();
        if let Some(own) = &self.own {
            unsafe { own.GetDesc(&mut own_desc) };
        }
        if self.own.is_none() || (own_desc.Width, own_desc.Height) != (desc.Width, desc.Height) {
            let new = D3D11_TEXTURE2D_DESC {
                Width: desc.Width,
                Height: desc.Height,
                MipLevels: 1,
                ArraySize: 1,
                Format: desc.Format,
                SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32,
                ..Default::default()
            };
            let mut tex = None;
            unsafe { self.device.CreateTexture2D(&new, None, Some(&mut tex))? };
            self.own = tex;
        }
        let own = self.own.as_ref().unwrap();
        unsafe { self.context.CopyResource(own, &surface) };
        Ok(CapturedFrame {
            texture: own,
            width: (content.Width.max(0) as u32).min(desc.Width),
            height: (content.Height.max(0) as u32).min(desc.Height),
            time_100ns,
            arrived_100ns: self.arrived.load(Ordering::SeqCst),
        })
    }
}

pub fn window_title(hwnd: HWND) -> String {
    let mut buf = [0u16; 512];
    let n = unsafe { GetWindowTextW(hwnd, &mut buf) } as usize;
    String::from_utf16_lossy(&buf[..n])
}

/// The first visible top-level window whose title contains `title_part`, case-insensitive.
pub fn find_window(title_part: &str) -> Option<HWND> {
    struct Search {
        part: String,
        found: Option<HWND>,
    }
    unsafe extern "system" fn each(hwnd: HWND, data: LPARAM) -> BOOL {
        let search = unsafe { &mut *(data.0 as *mut Search) };
        let title = window_title(hwnd).to_lowercase();
        // not our own terminal: cmd.exe puts the command line, search text included, in its title
        let ours = hwnd == unsafe { windows::Win32::System::Console::GetConsoleWindow() };
        if !ours && unsafe { IsWindowVisible(hwnd) }.as_bool() && title.contains(&search.part) {
            search.found = Some(hwnd);
            return false.into(); // stop
        }
        true.into()
    }
    let mut search = Search { part: title_part.to_lowercase(), found: None };
    let _ = unsafe { EnumWindows(Some(each), LPARAM(&mut search as *mut Search as isize)) };
    search.found
}

/// Monitor `index`: 0 is the primary, then the others in Windows' order.
pub fn monitor(index: usize) -> Option<HMONITOR> {
    unsafe extern "system" fn each(mon: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> BOOL {
        unsafe { (*(data.0 as *mut Vec<HMONITOR>)).push(mon) };
        true.into()
    }
    let primary = unsafe { MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY) };
    let mut all = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(each), LPARAM(&mut all as *mut Vec<HMONITOR> as isize));
    }
    all.retain(|m| *m != primary);
    all.insert(0, primary);
    all.get(index).copied()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::d3d;
    use std::time::{Duration, Instant};
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITORINFO, MONITOR_DEFAULTTOPRIMARY, MonitorFromPoint};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::*;
    use windows::core::w;

    fn pump() {
        let mut msg = MSG::default();
        unsafe {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }

    /// Polls latest() for up to `secs`, pumping this thread's window messages, until `want` accepts a result.
    fn poll_until(cap: &mut Capture, secs: f64, want: impl Fn(&Result<Option<(u32, u32)>, String>) -> bool) -> bool {
        let end = Instant::now() + Duration::from_secs_f64(secs);
        while Instant::now() < end {
            pump();
            let got = cap.latest().map(|f| f.map(|f| (f.width, f.height)));
            if want(&got) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        false
    }

    #[test]
    fn find_window_skips_our_own_console() {
        // cmd.exe puts the command line in its title, so "--window Liftoff" would match the terminal
        use windows::Win32::System::Console::{GetConsoleWindow, SetConsoleTitleW};
        let console = unsafe { GetConsoleWindow() };
        if console.is_invalid() {
            return; // no console window in this test run
        }
        unsafe { SetConsoleTitleW(windows::core::w!("goggles-stream --window zq7unique")).unwrap() };
        std::thread::sleep(Duration::from_millis(100));
        assert_ne!(find_window("zq7unique"), Some(console));
    }

    #[test]
    fn captures_primary_monitor() {
        d3d::init_process();
        let device = d3d::create_device().unwrap();
        let mon = monitor(0).unwrap();
        assert_eq!(mon, unsafe { MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY) });
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        assert!(unsafe { GetMonitorInfoW(mon, &mut info) }.as_bool());
        let r = info.rcMonitor;
        let size = ((r.right - r.left) as u32, (r.bottom - r.top) as u32);
        let mut cap = Capture::start(&device, Source::Monitor(mon)).unwrap();
        assert!(poll_until(&mut cap, 2.0, |g| matches!(g, Ok(Some(s)) if *s == size)), "a {size:?} frame");
    }

    #[test]
    fn frames_carry_their_arrival_time() {
        // the PC delay starts when Windows hands the frame over, not at the next tick
        d3d::init_process();
        let device = d3d::create_device().unwrap();
        let mut cap = Capture::start(&device, Source::Monitor(monitor(0).unwrap())).unwrap();
        let end = Instant::now() + Duration::from_secs(2);
        let before = qpc_100ns();
        let arrived = loop {
            assert!(Instant::now() < end, "no frame");
            if let Some(f) = cap.latest().unwrap() {
                break f.arrived_100ns;
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        assert!(before <= arrived && arrived <= qpc_100ns(), "{before} <= {arrived} <= now");
    }

    #[test]
    fn wait_frame_wakes_on_arrival_and_times_out_when_still() {
        d3d::init_process();
        let device = d3d::create_device().unwrap();
        let mut cap = Capture::start(&device, Source::Monitor(monitor(0).unwrap())).unwrap();
        assert!(cap.wait_frame(Duration::from_secs(2)), "the first frame wakes the wait");
        assert!(cap.latest().unwrap().is_some());
        // a still desktop: a short wait times out (a frame may still slip in; then it must be one)
        let t = Instant::now();
        if !cap.wait_frame(Duration::from_millis(30)) {
            assert!(t.elapsed() >= Duration::from_millis(25), "timed out early: {:?}", t.elapsed());
        }
        // and a short wait ends on time, not on Windows' default 15.6 ms timer tick
        for _ in 0..5 {
            let t = Instant::now();
            if !cap.wait_frame(Duration::from_millis(5)) {
                assert!(t.elapsed() < Duration::from_millis(9), "a 5 ms wait took {:?}", t.elapsed());
            }
        }
    }

    /// A visible 640x480 top-level window with the given title, owned by its own thread with a message
    /// loop, as any app's window is. Captured from the window's own thread, releasing the capture can
    /// deadlock (it waits for that thread, blocked in the release); the app only captures other programs.
    /// Close it with close().
    fn test_window(title: &'static str) -> HWND {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || unsafe {
            let instance = GetModuleHandleW(None).unwrap().into();
            let class = WNDCLASSW {
                lpfnWndProc: Some(wndproc),
                hInstance: instance,
                lpszClassName: w!("GogglesStreamCaptureTest"),
                hbrBackground: windows::Win32::Graphics::Gdi::HBRUSH((windows::Win32::Graphics::Gdi::COLOR_WINDOW.0 + 1) as _),
                ..Default::default()
            };
            RegisterClassW(&class); // a second registration fails harmlessly
            let title = windows::core::HSTRING::from(title);
            let style = WS_OVERLAPPEDWINDOW | WS_VISIBLE;
            let hwnd = CreateWindowExW(WINDOW_EX_STYLE::default(), w!("GogglesStreamCaptureTest"), &title, style, 100, 100, 640, 480, None, None, Some(instance), None)
                .unwrap();
            tx.send(hwnd.0 as isize).unwrap();
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        });
        HWND(rx.recv().unwrap() as _)
    }

    fn close(hwnd: HWND) {
        unsafe { PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)).unwrap() };
    }

    unsafe extern "system" fn wndproc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        if m == WM_DESTROY {
            unsafe { PostQuitMessage(0) }; // ends the window's thread
        }
        unsafe { DefWindowProcW(h, m, w, l) }
    }

    #[test]
    fn hidden_window_counts_as_gone() {
        // Brave "quits" by hiding its window and opens a new one later: a hidden window must end the
        // capture so the app looks for the program's window again, instead of freezing on the old one
        d3d::init_process();
        let device = d3d::create_device().unwrap();
        let hwnd = test_window("goggles-stream hide test");
        let mut cap = Capture::start(&device, Source::Window(hwnd)).unwrap();
        assert!(poll_until(&mut cap, 2.0, |g| matches!(g, Ok(Some(_)))));
        unsafe {
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
        assert!(poll_until(&mut cap, 2.0, |g| matches!(g, Err(e) if e.contains("closed"))), "a hidden window is gone");
        close(hwnd);
    }

    #[test]
    fn window_resize_minimize_close() {
        d3d::init_process();
        let device = d3d::create_device().unwrap();
        let hwnd = test_window("goggles-stream capture test");
        assert_eq!(find_window("GOGGLES-STREAM capture"), Some(hwnd), "found case-insensitively");

        let mut cap = Capture::start(&device, Source::Window(hwnd)).unwrap();
        assert!(poll_until(&mut cap, 2.0, |g| matches!(g, Ok(Some((w, _))) if *w <= 700)), "a ~640-wide frame");
        unsafe { SetWindowPos(hwnd, None, 100, 100, 1000, 700, SWP_NOZORDER).unwrap() };
        // keep redrawing, as an app does: the frame that reveals a resize is still clipped to the old size
        let redraw = |g: &Result<Option<(u32, u32)>, String>| {
            unsafe {
                let _ = windows::Win32::Graphics::Gdi::InvalidateRect(Some(hwnd), None, true);
            }
            matches!(g, Ok(Some((w, _))) if *w > 700)
        };
        assert!(poll_until(&mut cap, 2.0, redraw), "a wider frame after resize");

        unsafe {
            let _ = ShowWindow(hwnd, SW_MINIMIZE);
        }
        assert!(!poll_until(&mut cap, 1.0, |g| g.is_err()), "minimized is not an error");

        close(hwnd);
        assert!(poll_until(&mut cap, 2.0, |g| matches!(g, Err(e) if e == "the captured window was closed")));
    }
}
