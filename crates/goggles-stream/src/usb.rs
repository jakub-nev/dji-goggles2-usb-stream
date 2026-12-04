//! The goggles' video interface through nusb: WinUSB on Windows, usbfs on Linux.
//! Goggles 2 in Virtual Flight: 2ca3:0020, interface 4 (class ff/43), bulk OUT 0x04, bulk IN 0x85.
use goggles::session::{Goggles, UsbError};
use nusb::transfer::{Buffer, Bulk, In, Out, TransferError};
use nusb::{Endpoint, MaybeFuture};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const VID: u16 = 0x2CA3;
const PID: u16 = 0x0020;
const INTERFACE: u8 = 4;
const EP_OUT: u8 = 0x04;
const EP_IN: u8 = 0x85;
const WRITE_TIMEOUT: Duration = Duration::from_millis(500);
const READ_LEN: usize = 4096; // a multiple of the 512-byte high-speed packet

struct UsbGoggles {
    out: Mutex<Endpoint<Bulk, Out>>,
    inp: Mutex<Endpoint<Bulk, In>>,
}

/// A timed-out transfer is cancelled; anything else means the goggles are gone or broken.
fn usb_error(e: TransferError) -> UsbError {
    match e {
        TransferError::Cancelled => UsbError::Timeout,
        e => UsbError::Gone(e.to_string()),
    }
}

impl Goggles for UsbGoggles {
    fn read(&self, timeout: Duration) -> Result<Vec<u8>, UsbError> {
        let c = self.inp.lock().unwrap().transfer_blocking(Buffer::new(READ_LEN), timeout);
        match c.status.map_err(usb_error) {
            Ok(()) => Ok(c.buffer[..c.actual_len].to_vec()),
            Err(UsbError::Timeout) => Ok(Vec::new()),
            Err(e) => Err(e),
        }
    }

    fn write(&self, data: &[u8]) -> Result<(), UsbError> {
        let c = self.out.lock().unwrap().transfer_blocking(Buffer::from(data.to_vec()), WRITE_TIMEOUT);
        c.status.map_err(usb_error)
    }
}

/// The goggles' video interface, or None while no goggles are plugged in: WinUSB (our one-click setup),
/// else DJI Assistant's libusb0 driver.
pub fn open_goggles() -> Result<Option<Arc<dyn Goggles>>, String> {
    match open_winusb() {
        Ok(Some(g)) => Ok(Some(g)),
        #[cfg(windows)]
        winusb => match crate::libusb0::open() {
            Ok(Some(g)) => Ok(Some(g)),
            Ok(None) => winusb, // neither: report what WinUSB said
            Err(e) => Err(e),
        },
        #[cfg(not(windows))]
        other => other,
    }
}

fn open_winusb() -> Result<Option<Arc<dyn Goggles>>, String> {
    let devices = nusb::list_devices().wait().map_err(|e| format!("can't list USB devices: {e}"))?;
    let Some(info) = devices.into_iter().find(|d| (d.vendor_id(), d.product_id()) == (VID, PID)) else {
        return Ok(None);
    };
    let device = info.open().wait().map_err(|e| e.to_string())?;
    let intf = device.detach_and_claim_interface(INTERFACE).wait().map_err(|e| {
        format!("{e} (is DJI Assistant, goggles-bridge or another copy of this app using the goggles, or is no driver installed for interface 4?)")
    })?;
    if intf.descriptor().is_none_or(|d| (d.class(), d.subclass()) != (0xFF, 0x43)) {
        return Err(format!("interface {INTERFACE} is not the DJI video interface; is this Goggles 2?"));
    }
    let out = intf.endpoint::<Bulk, Out>(EP_OUT).map_err(|e| e.to_string())?;
    let inp = intf.endpoint::<Bulk, In>(EP_IN).map_err(|e| e.to_string())?;
    Ok(Some(Arc::new(UsbGoggles { out: Mutex::new(out), inp: Mutex::new(inp) })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timeout_is_not_an_unplug() {
        assert!(matches!(usb_error(TransferError::Cancelled), UsbError::Timeout));
        assert!(matches!(usb_error(TransferError::Disconnected), UsbError::Gone(_)));
        assert!(matches!(usb_error(TransferError::Stall), UsbError::Gone(_)));
    }
}
