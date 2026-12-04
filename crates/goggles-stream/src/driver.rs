//! Which driver the goggles' interface 4 has, and the one-click WinUSB setup for PCs without DJI Assistant.
//!
//! The setup binds Windows' own WinUSB driver (winusb.inf's generic node, Microsoft-signed), as Device
//! Manager's "Let me pick" does: no custom INF, no certificate. nusb then needs DeviceInterfaceGUIDs in the
//! device's hardware key, which a vendor INF would normally write. Never touches another driver: with DJI
//! Assistant, interface 4 has DJI's driver, which DJI Assistant and its firmware updates need.
use std::os::windows::ffi::OsStrExt;
use windows::Win32::Devices::DeviceAndDriverInstallation::*;
use windows::Win32::Foundation::{CloseHandle, ERROR_SUCCESS, HWND, WAIT_OBJECT_0};
use windows::Win32::System::Registry::{HKEY, KEY_READ, KEY_SET_VALUE, REG_MULTI_SZ, RRF_RT_REG_MULTI_SZ, RegCloseKey, RegGetValueW, RegSetValueExW};
use windows::Win32::System::Threading::{GetExitCodeProcess, INFINITE, WaitForSingleObject};
use windows::Win32::UI::Shell::{SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW};
use windows::core::{HSTRING, PCWSTR, w};

const INTERFACE_4: &str = r"USB\VID_2CA3&PID_0020&MI_04\";
/// goggles-stream's interface GUID; any fixed GUID works, nusb only needs one to be there.
const INTERFACE_GUID: &str = "{6990E3ED-001A-4873-985E-CCDBEEF076AE}";
const WINUSB_NODE: &str = r"USB\MS_COMP_WINUSB"; // winusb.inf's generic node, by ID (its name is translated)

#[derive(Clone, Debug, PartialEq)]
pub enum DriverState {
    NotPlugged,
    NoDriver,
    /// Ready for the app.
    WinUsb,
    WinUsbNoGuid,
    /// DJI Assistant's driver: used as it is (part 2, Task 5), never replaced.
    Dji(String),
    Other(String),
}

pub fn classify(service: Option<&str>, has_guid: bool) -> DriverState {
    match service {
        None | Some("") => DriverState::NoDriver,
        Some(s) if s.eq_ignore_ascii_case("winusb") => if has_guid { DriverState::WinUsb } else { DriverState::WinUsbNoGuid },
        Some(s) if ["libusb0", "libusbk", "dji"].iter().any(|k| s.to_lowercase().contains(k)) => {
            DriverState::Dji(s.into())
        }
        Some(s) => DriverState::Other(s.into()),
    }
}

/// Only an interface without a driver, or with our WinUSB lacking its GUID, is ours to set up.
pub fn setup_allowed(state: &DriverState) -> bool {
    matches!(state, DriverState::NoDriver | DriverState::WinUsbNoGuid)
}

/// %SystemRoot%\System32\pnputil.exe: the setup runs as administrator from a user-writable install
/// folder, where a program found by name could be planted.
pub fn pnputil() -> std::path::PathBuf {
    let root = std::env::var_os("SystemRoot").map(std::path::PathBuf::from).unwrap_or_else(|| r"C:\Windows".into());
    root.join("System32").join("pnputil.exe")
}

pub fn elevation_error(code: u32) -> String {
    if code == 1223 {
        "the setup needs admin rights: click Set up again and choose Yes".into()
    } else {
        format!("couldn't start the setup as administrator (error {code})")
    }
}

/// The present goggles' interface 4, in its own device information set.
struct Interface {
    set: HDEVINFO,
    data: SP_DEVINFO_DATA,
    id: String,
}

impl Drop for Interface {
    fn drop(&mut self) {
        unsafe {
            let _ = SetupDiDestroyDeviceInfoList(self.set);
        }
    }
}

fn find() -> Option<Interface> {
    let set = unsafe { SetupDiGetClassDevsW(None, w!("USB"), None, DIGCF_PRESENT | DIGCF_ALLCLASSES) }.ok()?;
    for i in 0.. {
        let mut data = SP_DEVINFO_DATA { cbSize: size_of::<SP_DEVINFO_DATA>() as u32, ..Default::default() };
        if unsafe { SetupDiEnumDeviceInfo(set, i, &mut data) }.is_err() {
            break;
        }
        let mut buf = [0u16; 512];
        if unsafe { SetupDiGetDeviceInstanceIdW(set, &data, Some(&mut buf), None) }.is_ok() {
            let id = String::from_utf16_lossy(&buf[..buf.iter().position(|&c| c == 0).unwrap_or(buf.len())]);
            if id.to_uppercase().starts_with(INTERFACE_4) {
                return Some(Interface { set, data, id });
            }
        }
    }
    unsafe {
        let _ = SetupDiDestroyDeviceInfoList(set);
    }
    None
}

fn service(i: &Interface) -> Option<String> {
    let mut buf = [0u8; 512];
    unsafe { SetupDiGetDeviceRegistryPropertyW(i.set, &i.data, SPDRP_SERVICE, None, Some(&mut buf), None) }.ok()?;
    let wide: Vec<u16> = buf.chunks(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&c| c != 0).collect();
    Some(String::from_utf16_lossy(&wide))
}

fn hardware_key(i: &Interface, access: u32) -> Result<HKEY, String> {
    unsafe { SetupDiOpenDevRegKey(i.set, &i.data, DICS_FLAG_GLOBAL.0, 0, DIREG_DEV, access) }
        .map_err(|e| format!("can't open the goggles' registry key: {e}"))
}

fn has_guid(i: &Interface) -> bool {
    let Ok(key) = hardware_key(i, KEY_READ.0) else { return false };
    let found = unsafe { RegGetValueW(key, None, w!("DeviceInterfaceGUIDs"), RRF_RT_REG_MULTI_SZ, None, None, None) } == ERROR_SUCCESS;
    unsafe {
        let _ = RegCloseKey(key);
    }
    found
}

pub fn detect() -> DriverState {
    match find() {
        None => DriverState::NotPlugged,
        Some(i) => classify(service(&i).as_deref(), has_guid(&i)),
    }
}

/// Binds winusb.inf's generic node to the interface (it has no class yet, so all of winusb.inf's nodes are offered).
fn bind_winusb(i: &mut Interface) -> Result<(), String> {
    let fail = |what: &str, e: windows::core::Error| format!("WinUSB setup: {what} failed: {e}");
    unsafe {
        let mut params = SP_DEVINSTALL_PARAMS_W { cbSize: size_of::<SP_DEVINSTALL_PARAMS_W>() as u32, ..Default::default() };
        SetupDiGetDeviceInstallParamsW(i.set, Some(&i.data), &mut params).map_err(|e| fail("reading install parameters", e))?;
        params.Flags |= DI_ENUMSINGLEINF;
        params.FlagsEx |= DI_FLAGSEX_ALLOWEXCLUDEDDRVS;
        let inf: Vec<u16> = std::env::var_os("SystemRoot").map(std::path::PathBuf::from).unwrap_or_else(|| r"C:\Windows".into())
            .join(r"INF\winusb.inf").as_os_str().encode_wide().collect();
        if inf.len() >= params.DriverPath.len() {
            return Err("WinUSB setup: the Windows folder's path is too long".into());
        }
        params.DriverPath[..inf.len()].copy_from_slice(&inf);
        params.DriverPath[inf.len()] = 0;
        SetupDiSetDeviceInstallParamsW(i.set, Some(&i.data), &params).map_err(|e| fail("setting install parameters", e))?;
        SetupDiBuildDriverInfoList(i.set, Some(&mut i.data), SPDIT_CLASSDRIVER).map_err(|e| fail("listing drivers", e))?;
        for n in 0.. {
            let mut drv = SP_DRVINFO_DATA_V2_W { cbSize: size_of::<SP_DRVINFO_DATA_V2_W>() as u32, ..Default::default() };
            if SetupDiEnumDriverInfoW(i.set, Some(&i.data), SPDIT_CLASSDRIVER, n, &mut drv).is_err() {
                break;
            }
            // the detail's HardwareID runs past the struct: give it room
            let mut room = vec![0u64; 1024];
            let detail = room.as_mut_ptr() as *mut SP_DRVINFO_DETAIL_DATA_W;
            (*detail).cbSize = size_of::<SP_DRVINFO_DETAIL_DATA_W>() as u32;
            let mut needed = 0;
            if SetupDiGetDriverInfoDetailW(i.set, Some(&i.data), &drv, Some(detail), (room.len() * 8) as u32, Some(&mut needed)).is_err() {
                continue;
            }
            // read from the buffer itself: HardwareID is declared as one element but runs on
            let at = std::mem::offset_of!(SP_DRVINFO_DETAIL_DATA_W, HardwareID);
            let hw = std::slice::from_raw_parts((room.as_ptr() as *const u8).add(at) as *const u16, 128);
            let hw = String::from_utf16_lossy(&hw[..hw.iter().position(|&c| c == 0).unwrap_or(hw.len())]);
            if !hw.eq_ignore_ascii_case(WINUSB_NODE) {
                continue;
            }
            SetupDiSetSelectedDriverW(i.set, Some(&mut i.data), Some(&mut drv)).map_err(|e| fail("selecting WinUSB", e))?;
            let ok = DiInstallDevice(None, i.set, &i.data, Some(&drv), DIINSTALLDEVICE_FLAGS(0), None);
            return ok.map_err(|e| fail("installing WinUSB", e));
        }
    }
    Err("WinUSB setup: Windows offered no WinUSB driver for the goggles".into())
}

/// Binds WinUSB and sets the interface GUID, then restarts the interface. Needs admin rights.
pub fn setup() -> Result<(), String> {
    let state = detect();
    if !setup_allowed(&state) {
        return Err(match state {
            DriverState::NotPlugged => "plug the goggles in first".into(),
            DriverState::WinUsb => "the driver is already set up".into(),
            other => format!("interface 4 already has a driver ({other:?}): leaving it alone"),
        });
    }
    let mut i = find().ok_or("plug the goggles in first")?;
    if state == DriverState::NoDriver {
        bind_winusb(&mut i)?;
    }
    let key = hardware_key(&i, KEY_SET_VALUE.0)?;
    let value: Vec<u8> = format!("{INTERFACE_GUID}\0\0").encode_utf16().flat_map(u16::to_le_bytes).collect();
    let set = unsafe { RegSetValueExW(key, w!("DeviceInterfaceGUIDs"), None, REG_MULTI_SZ, Some(&value)) };
    unsafe {
        let _ = RegCloseKey(key);
    }
    if set != ERROR_SUCCESS {
        return Err(format!("can't write the goggles' interface GUID (error {})", set.0));
    }
    // WinUSB reads the GUID when it starts: restart just this interface
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let out = std::process::Command::new(pnputil())
        .args(["/restart-device", &i.id])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        let why = String::from_utf8_lossy(&out.stdout);
        Err(format!("the driver is set up, but restarting the goggles' interface failed ({}): unplug them and plug them back in", why.trim()))
    }
}

/// Runs `setup()` in a copy of this program as administrator (one Windows prompt) and waits for it.
pub fn setup_elevated() -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let report = std::env::temp_dir().join(format!("goggles2stream-setup-{}.txt", std::process::id()));
    let _ = std::fs::remove_file(&report);
    let (file, params) = (HSTRING::from(exe.as_os_str()), HSTRING::from(format!("--setup-driver \"{}\"", report.display())));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS,
        hwnd: HWND::default(),
        lpVerb: w!("runas"),
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: PCWSTR(params.as_ptr()),
        nShow: 0, // SW_HIDE
        ..Default::default()
    };
    if let Err(e) = unsafe { ShellExecuteExW(&mut info) } {
        return Err(elevation_error((e.code().0 as u32) & 0xFFFF));
    }
    let mut code = 1;
    unsafe {
        if WaitForSingleObject(info.hProcess, INFINITE) == WAIT_OBJECT_0 {
            let _ = GetExitCodeProcess(info.hProcess, &mut code);
        }
        let _ = CloseHandle(info.hProcess);
    }
    if code == 0 {
        return Ok(());
    }
    Err(std::fs::read_to_string(&report).unwrap_or_else(|_| format!("the driver setup failed (exit code {code})")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_states() {
        assert_eq!(classify(None, false), DriverState::NoDriver);
        assert_eq!(classify(Some("WinUSB"), true), DriverState::WinUsb);
        assert_eq!(classify(Some("WINUSB"), false), DriverState::WinUsbNoGuid);
        assert_eq!(classify(Some("libusb0"), false), DriverState::Dji("libusb0".into()));
        assert_eq!(classify(Some("libusbK"), false), DriverState::Dji("libusbK".into()));
        // DJI Assistant 2.1.42's driver (device_bulk.inf, libusb-win32 5.0.0.7) runs as service libusb0_device
        assert_eq!(classify(Some("libusb0_device"), false), DriverState::Dji("libusb0_device".into()));
        assert_eq!(classify(Some("DJI_USB"), false), DriverState::Dji("DJI_USB".into()));
        assert_eq!(classify(Some("usbser"), false), DriverState::Other("usbser".into()));
    }

    #[test]
    fn setup_refuses_other_drivers() {
        // never replace DJI's driver (DJI Assistant and its firmware updates need it) or anyone else's
        assert!(!setup_allowed(&DriverState::Dji("libusb0".into())));
        assert!(!setup_allowed(&DriverState::Other("usbser".into())));
        assert!(!setup_allowed(&DriverState::NotPlugged));
        assert!(!setup_allowed(&DriverState::WinUsb));
        assert!(setup_allowed(&DriverState::NoDriver));
        assert!(setup_allowed(&DriverState::WinUsbNoGuid));
    }

    #[test]
    fn pnputil_is_the_system_one() {
        // the setup runs as administrator from a user-writable install folder: never find pnputil by name
        let p = pnputil();
        assert!(p.is_absolute(), "{}", p.display());
        assert!(p.ends_with(r"System32\pnputil.exe"), "{}", p.display());
    }

    #[test]
    fn cancelled_prompt_is_reported() {
        assert!(elevation_error(1223).contains("choose Yes"));
        assert!(elevation_error(5).contains("5"));
    }
}
