//! USB access to the goggles on Linux: without a udev rule only root may open them. Stands in for the
//! Windows driver.rs, with the same names: `DriverState`, `detect`, `setup_elevated`.
use crate::usb::{PID, VID};
use nusb::MaybeFuture;
use std::process::Command;

/// The logged-in user (`uaccess`), not everyone (`MODE="0666"`).
pub const RULE: &str = "SUBSYSTEM==\"usb\", ATTR{idVendor}==\"2ca3\", ATTR{idProduct}==\"0020\", TAG+=\"uaccess\"\n";
/// Has to sort before 73-seat-late.rules, which acts on the uaccess tag.
pub const RULE_PATH: &str = "/etc/udev/rules.d/70-goggles2-stream.rules";

#[derive(Debug, Clone, PartialEq)]
pub enum DriverState {
    NotPlugged,
    /// Plugged in, but this user may not open them: the Set up button's job.
    NoAccess,
    Ready,
}

pub fn classify(plugged: bool, can_open: bool) -> DriverState {
    match (plugged, can_open) {
        (false, _) => DriverState::NotPlugged,
        (true, false) => DriverState::NoAccess,
        (true, true) => DriverState::Ready,
    }
}

/// Whether this user may open the goggles. Claims nothing, so a running stream isn't disturbed.
pub fn detect() -> DriverState {
    let found = nusb::list_devices().wait().ok().and_then(|mut all| all.find(|d| (d.vendor_id(), d.product_id()) == (VID, PID)));
    let can_open = found.as_ref().is_some_and(|d| {
        let node = format!("/dev/bus/usb/{:03}/{:03}", d.busnum(), d.device_address());
        std::fs::OpenOptions::new().read(true).write(true).open(node).is_ok()
    });
    classify(found.is_some(), can_open)
}

/// Writes the rule and applies it to goggles that are already plugged in. RULE has no single quotes.
pub fn setup_script() -> String {
    format!(
        "set -e\nprintf '%s' '{RULE}' > {RULE_PATH}\nudevadm control --reload\n\
         udevadm trigger --subsystem-match=usb --attr-match=idVendor=2ca3\nudevadm settle\n"
    )
}

/// Runs the script as root: one password prompt from the desktop.
pub fn setup_elevated() -> Result<(), String> {
    match Command::new("pkexec").args(["sh", "-c", &setup_script()]).status() {
        Ok(s) if s.success() => Ok(()),
        Ok(s) => Err(elevation_error(s.code().unwrap_or(-1))),
        Err(_) => Err(elevation_error(127)), // no pkexec
    }
}

/// pkexec's exit codes: 126 the prompt was dismissed, 127 not authorized.
fn elevation_error(code: i32) -> String {
    match code {
        126 => "Set up was cancelled".into(),
        127 => "Set up failed: the password wasn't accepted, or pkexec is missing".into(),
        code => format!("Set up failed (code {code})"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_rule_gives_the_logged_in_user_the_goggles_only() {
        assert_eq!(RULE, "SUBSYSTEM==\"usb\", ATTR{idVendor}==\"2ca3\", ATTR{idProduct}==\"0020\", TAG+=\"uaccess\"\n");
        assert_eq!(RULE_PATH, "/etc/udev/rules.d/70-goggles2-stream.rules"); // before 73-seat-late, which applies uaccess
        let s = setup_script();
        assert!(s.contains(RULE_PATH) && s.contains("udevadm control --reload") && s.contains("udevadm trigger"), "{s}");
        assert!(!s.contains("0666"), "uaccess, not everyone");
    }

    #[test]
    fn the_shell_writes_the_rule_unchanged() {
        // the rule is full of quotes and braces: run the script itself, on a temp file and without udevadm
        let file = std::env::temp_dir().join(format!("goggles2stream-rule-{}", std::process::id()));
        let script = setup_script().replace(RULE_PATH, file.to_str().unwrap()).replace("udevadm", "true");
        assert!(std::process::Command::new("sh").args(["-c", &script]).status().unwrap().success());
        let written = std::fs::read_to_string(&file);
        let _ = std::fs::remove_file(&file);
        assert_eq!(written.unwrap(), RULE);
    }

    #[test]
    fn access_is_classified() {
        assert_eq!(classify(false, false), DriverState::NotPlugged);
        assert_eq!(classify(true, false), DriverState::NoAccess);
        assert_eq!(classify(true, true), DriverState::Ready);
    }

    #[test]
    fn a_cancelled_password_prompt_is_said_plainly() {
        assert!(elevation_error(126).contains("cancelled"));
    }
}
