//! What can be shown: monitors and app windows, and finding the pilot's choice again later.
use crate::capture::{Source, monitor, window_title};
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, RECT};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITORINFO};
use windows::Win32::System::Threading::{
    GetCurrentProcessId, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GW_OWNER, GWL_EXSTYLE, GetWindow, GetWindowLongPtrW, GetWindowThreadProcessId, IsWindowVisible, WS_EX_TOOLWINDOW,
};
use windows::core::{BOOL, PWSTR};

/// The pilot's pick, as saved: a monitor by number, or a window by program and title.
#[derive(Clone, Debug, PartialEq)]
pub enum Choice {
    Monitor(usize),
    Window { exe: String, title: String },
}

/// Something showable right now.
#[derive(Clone, Debug)]
pub struct Entry {
    pub choice: Choice,
    pub label: String,
    pub source: Source,
}

/// The entry for `choice`: a window of the same program (exe), preferring one whose title still contains
/// the saved title (a browser's changes with the tab); a monitor by its number.
pub fn resolve<'a>(choice: &Choice, entries: &'a [Entry]) -> Option<&'a Entry> {
    match choice {
        Choice::Monitor(_) => entries.iter().find(|e| e.choice == *choice),
        Choice::Window { exe, title } => {
            let title = title.to_lowercase();
            let same_exe = |e: &&Entry| matches!(&e.choice, Choice::Window { exe: x, .. } if x.eq_ignore_ascii_case(exe));
            let titled = |e: &&Entry| matches!(&e.choice, Choice::Window { title: t, .. } if t.to_lowercase().contains(&title));
            entries.iter().filter(same_exe).find(titled).or_else(|| entries.iter().find(same_exe))
        }
    }
}

fn exe_of(hwnd: HWND) -> Option<String> {
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    if pid == unsafe { GetCurrentProcessId() } {
        return None; // never offer ourselves
    }
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
    let mut buf = [0u16; 1024];
    let mut len = buf.len() as u32;
    let ok = unsafe { QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len) };
    unsafe {
        let _ = CloseHandle(process);
    }
    ok.ok()?;
    let path = String::from_utf16_lossy(&buf[..len as usize]);
    Some(path.rsplit('\\').next().unwrap_or(&path).to_string())
}

/// A window a pilot would pick: visible, titled, top-level, not a tool window, on this virtual desktop.
fn showable(hwnd: HWND) -> bool {
    let mut cloaked = 0u32;
    unsafe {
        IsWindowVisible(hwnd).as_bool()
            && GetWindow(hwnd, GW_OWNER).is_err()
            && GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW.0 == 0
            && (DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, &mut cloaked as *mut u32 as _, 4).is_err() || cloaked == 0)
    }
}

/// Monitors first (the primary is 0, as capture::monitor counts), then other programs' windows.
pub fn list() -> Vec<Entry> {
    let mut out = Vec::new();
    for i in 0.. {
        let Some(m) = monitor(i) else { break };
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let RECT { left, top, right, bottom } = if unsafe { GetMonitorInfoW(m, &mut info) }.as_bool() { info.rcMonitor } else { RECT::default() };
        out.push(Entry {
            choice: Choice::Monitor(i),
            label: format!("Whole screen {} ({}×{})", i + 1, right - left, bottom - top),
            source: Source::Monitor(m),
        });
    }
    unsafe extern "system" fn each(hwnd: HWND, data: LPARAM) -> BOOL {
        let out = unsafe { &mut *(data.0 as *mut Vec<Entry>) };
        let title = window_title(hwnd);
        if !title.is_empty() && showable(hwnd) && let Some(exe) = exe_of(hwnd) {
            out.push(Entry {
                label: format!("{title} — {exe}"),
                choice: Choice::Window { exe, title },
                source: Source::Window(hwnd),
            });
        }
        true.into()
    }
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut out as *mut Vec<Entry> as isize));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Gdi::HMONITOR;

    fn window(exe: &str, title: &str, h: isize) -> Entry {
        Entry {
            choice: Choice::Window { exe: exe.into(), title: title.into() },
            label: format!("{title} — {exe}"),
            source: Source::Window(HWND(h as _)),
        }
    }

    fn entries() -> Vec<Entry> {
        vec![
            Entry { choice: Choice::Monitor(0), label: "Whole screen 1".into(), source: Source::Monitor(HMONITOR(9 as _)) },
            window("brave.exe", "News – Brave", 1),
            window("brave.exe", "YouTube – Brave", 2),
            window("notepad.exe", "notes.txt - Notepad", 3),
        ]
    }

    #[test]
    fn resolve_prefers_same_exe_and_title() {
        let want = Choice::Window { exe: "Brave.exe".into(), title: "YouTube".into() };
        let mut list = entries();
        assert_eq!(resolve(&want, &list).map(|e| e.source), Some(Source::Window(HWND(2 as _))));
        list.remove(2); // the YouTube tab is gone: any Brave window will do
        assert_eq!(resolve(&want, &list).map(|e| e.source), Some(Source::Window(HWND(1 as _))));
        list.remove(1); // no Brave at all
        assert!(resolve(&want, &list).is_none());
        assert_eq!(resolve(&Choice::Monitor(0), &list).map(|e| e.source), Some(Source::Monitor(HMONITOR(9 as _))));
    }

    #[test]
    fn resolve_finds_a_window_that_appears_later() {
        let sim = Choice::Window { exe: "Liftoff.exe".into(), title: "Liftoff".into() };
        let mut list = entries();
        assert!(resolve(&sim, &list).is_none());
        list.push(window("Liftoff.exe", "Liftoff", 7));
        assert_eq!(resolve(&sim, &list).map(|e| e.source), Some(Source::Window(HWND(7 as _))));
    }

    #[test]
    fn list_has_the_primary_monitor_first_and_not_ourselves() {
        crate::d3d::init_process();
        let list = list();
        assert_eq!(list[0].choice, Choice::Monitor(0));
        // by process, as list() does: other test processes of this same exe (capture tests) open windows too
        let me = unsafe { GetCurrentProcessId() };
        let ours = |e: &Entry| match e.source {
            Source::Window(hwnd) => {
                let mut pid = 0;
                unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
                pid == me
            }
            _ => false,
        };
        assert!(!list.iter().any(ours));
    }
}
