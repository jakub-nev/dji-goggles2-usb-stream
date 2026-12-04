//! DJI Assistant's USB driver: libusb-win32 1.2.6 (libusb0_device.sys), used as it is.
//!
//! DJI Assistant binds it to the goggles' interfaces 3-7 and needs it for firmware updates, so it is never
//! replaced. We talk to the kernel driver directly with DeviceIoControl, not through DJI's DLLs (goggles-
//! bridge's notes: DJI's 64-bit libusb0 DLL has a different structure layout). Only the request layout and
//! the IOCTL codes are re-declared, from libusb-win32's driver_api.h (GPL-2.0-or-later). Each interface is a
//! \\.\libusb0-NNNN device; the goggles' interface 4 is found by its hardware ID.
use goggles::session::{Goggles, UsbError};
use std::sync::Arc;
use std::time::Duration;
use windows::Win32::Foundation::{CloseHandle, ERROR_IO_PENDING, GENERIC_READ, GENERIC_WRITE, HANDLE, WAIT_OBJECT_0};
use windows::Win32::Storage::FileSystem::{CreateFileW, FILE_FLAG_OVERLAPPED, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING};
use windows::Win32::System::IO::{CancelIoEx, DeviceIoControl, GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::core::HSTRING;

/// libusb_request (pshpack1): timeout, then the union; endpoint = [endpoint, packet_size,
/// max_transfer_size, transfer_flags, iso_start_frame_latency], interface = [number, altsetting, ..],
/// device_property = [property, ..].
#[repr(C, packed)]
#[derive(Default)]
struct Request {
    timeout: u32,
    union: [u32; 5],
}

const fn ctl(function: u32, method: u32) -> u32 {
    (0x22 << 16) | (function << 2) | method // CTL_CODE(FILE_DEVICE_UNKNOWN, function, method, FILE_ANY_ACCESS)
}
const BULK_WRITE: u32 = ctl(0x80A, 1);
const BULK_READ: u32 = ctl(0x80B, 2);
const ABORT_ENDPOINT: u32 = ctl(0x80F, 0);
const CLAIM_INTERFACE: u32 = ctl(0x815, 0);
const GET_DEVICE_PROPERTY: u32 = ctl(0x900, 0);
const DEVICE_PROPERTY_HARDWARE_ID: u32 = 1;
const INTERFACE: u32 = 4;
const EP_OUT: u32 = 0x04;
const EP_IN: u32 = 0x85;
const WRITE_TIMEOUT: Duration = Duration::from_millis(500);

fn is_goggles_interface_4(hardware_id: &str) -> bool {
    let id = hardware_id.to_uppercase();
    id.contains("VID_2CA3&PID_0020") && id.contains("&MI_04")
}

struct Device(HANDLE);

// the handle is used with overlapped I/O, one OVERLAPPED per call: safe from several threads
unsafe impl Send for Device {}
unsafe impl Sync for Device {}

impl Drop for Device {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

impl Device {
    /// One DeviceIoControl, waiting at most `timeout`: (bytes transferred) or Timeout, after cancelling it.
    fn ioctl(&self, code: u32, req: &Request, data: *mut u8, len: usize, timeout: Duration) -> Result<usize, UsbError> {
        let gone = |e: windows::core::Error| UsbError::Gone(e.message());
        let event = unsafe { CreateEventW(None, true, false, None) }.map_err(gone)?;
        let mut ov = OVERLAPPED { hEvent: event, ..Default::default() };
        let mut n = 0u32;
        let result = (|| unsafe {
            let started = DeviceIoControl(
                self.0,
                code,
                Some(req as *const Request as *const _),
                size_of::<Request>() as u32,
                (len > 0).then_some(data as *mut _),
                len as u32,
                None,
                Some(&mut ov),
            );
            if let Err(e) = started
                && e.code() != ERROR_IO_PENDING.to_hresult()
            {
                return Err(gone(e));
            }
            if WaitForSingleObject(event, timeout.as_millis() as u32) != WAIT_OBJECT_0 {
                let _ = CancelIoEx(self.0, Some(&ov));
                let _ = GetOverlappedResult(self.0, &ov, &mut n, true); // the buffer is ours again
                return Err(UsbError::Timeout);
            }
            GetOverlappedResult(self.0, &ov, &mut n, false).map_err(gone)?;
            Ok(n as usize)
        })();
        unsafe {
            let _ = CloseHandle(event);
        }
        result
    }

    fn endpoint(endpoint: u32) -> Request {
        Request { timeout: 0, union: [endpoint, 0, 0, 0, 0] }
    }
}

struct Libusb0Goggles(Device);

impl Goggles for Libusb0Goggles {
    fn read(&self, timeout: Duration) -> Result<Vec<u8>, UsbError> {
        let mut buf = vec![0u8; 4096];
        match self.0.ioctl(BULK_READ, &Device::endpoint(EP_IN), buf.as_mut_ptr(), buf.len(), timeout) {
            Ok(n) => {
                buf.truncate(n);
                Ok(buf)
            }
            Err(UsbError::Timeout) => Ok(Vec::new()),
            Err(e) => Err(e),
        }
    }

    fn write(&self, data: &[u8]) -> Result<(), UsbError> {
        let mut buf = data.to_vec(); // the driver locks the buffer for the transfer
        self.0.ioctl(BULK_WRITE, &Device::endpoint(EP_OUT), buf.as_mut_ptr(), buf.len(), WRITE_TIMEOUT).map(|_| ())
    }
}

impl Drop for Libusb0Goggles {
    fn drop(&mut self) {
        // stop anything still pending on our endpoints before the handle closes
        for ep in [EP_OUT, EP_IN] {
            let _ = self.0.ioctl(ABORT_ENDPOINT, &Device::endpoint(ep), std::ptr::null_mut(), 0, Duration::from_millis(200));
        }
    }
}

/// The goggles' interface 4 through DJI Assistant's driver; None if no libusb0 device is it.
pub fn open() -> Result<Option<Arc<dyn Goggles>>, String> {
    for i in 1..=255 {
        let name = HSTRING::from(format!(r"\\.\libusb0-{i:04}"));
        let Ok(h) = (unsafe {
            CreateFileW(&name, (GENERIC_READ | GENERIC_WRITE).0, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, FILE_FLAG_OVERLAPPED, None)
        }) else {
            continue;
        };
        let dev = Device(h);
        let req = Request { timeout: 1000, union: [DEVICE_PROPERTY_HARDWARE_ID, 0, 0, 0, 0] };
        let mut id = vec![0u8; 1024];
        let Ok(n) = dev.ioctl(GET_DEVICE_PROPERTY, &req, id.as_mut_ptr(), id.len(), Duration::from_secs(1)) else { continue };
        let wide: Vec<u16> = id[..n].chunks(2).map(|c| u16::from_le_bytes([c[0], c.get(1).copied().unwrap_or(0)])).collect();
        let first = String::from_utf16_lossy(&wide[..wide.iter().position(|&c| c == 0).unwrap_or(wide.len())]);
        if !is_goggles_interface_4(&first) {
            continue;
        }
        let claim = Request { timeout: 1000, union: [INTERFACE, 0, 0, 0, 0] };
        dev.ioctl(CLAIM_INTERFACE, &claim, std::ptr::null_mut(), 0, Duration::from_secs(1)).map_err(|e| match e {
            UsbError::Gone(m) => format!("{m} (is DJI Assistant or another program using the goggles?)"),
            UsbError::Timeout => "the goggles' driver didn't answer".into(),
        })?;
        return Ok(Some(Arc::new(Libusb0Goggles(dev))));
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn libusb0_request_layout() {
        // libusb-win32 driver_api.h: #include <pshpack1.h>; libusb_request = u32 timeout + a union whose
        // largest members (endpoint, vendor, version) are 5 x u32
        assert_eq!(size_of::<Request>(), 24);
        // CTL_CODE(FILE_DEVICE_UNKNOWN 0x22, function, method, FILE_ANY_ACCESS 0)
        assert_eq!(BULK_WRITE, 0x0022_2029); // 0x80A, METHOD_IN_DIRECT
        assert_eq!(BULK_READ, 0x0022_202E); // 0x80B, METHOD_OUT_DIRECT
        assert_eq!(CLAIM_INTERFACE, 0x0022_2054); // 0x815, METHOD_BUFFERED
        assert_eq!(GET_DEVICE_PROPERTY, 0x0022_2400); // 0x900, METHOD_BUFFERED
        assert_eq!(ABORT_ENDPOINT, 0x0022_203C); // 0x80F, METHOD_BUFFERED
    }

    #[test]
    fn only_interface_4_of_goggles_2_is_ours() {
        assert!(is_goggles_interface_4(r"USB\VID_2CA3&PID_0020&REV_0409&MI_04"));
        assert!(!is_goggles_interface_4(r"USB\VID_2CA3&PID_0020&REV_0409&MI_03"));
        assert!(!is_goggles_interface_4(r"USB\VID_2CA3&PID_001F&REV_0409&MI_04"));
    }
}
