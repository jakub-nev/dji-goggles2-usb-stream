//! The pilot's choices, in %APPDATA%\Goggles2Stream\settings.txt as key=value lines.
//! Loading never fails: a missing or damaged file gives the defaults, and keys this version doesn't
//! know (a newer version's) are kept when saving.
use crate::sources::Choice;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub choice: Option<Choice>,
    pub fps: u32,
    pub kbps: u32,
    /// Fill the goggles' screen, cutting the edges, instead of fitting with black bars (`picture=fill|fit`).
    pub fill: bool,
    other: Vec<(String, String)>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { choice: None, fps: 100, kbps: 25_000, fill: false, other: Vec::new() }
    }
}

const KNOWN: [&str; 7] = ["source", "monitor", "exe", "title", "fps", "kbps", "picture"];

pub fn path() -> PathBuf {
    let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    base.join("Goggles2Stream").join("settings.txt")
}

impl Settings {
    pub fn load(path: &Path) -> Settings {
        let text = std::fs::read(path).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
        let pairs: Vec<(String, String)> = text
            .lines()
            .filter_map(|l| l.split_once('='))
            .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
            .collect();
        let get = |key: &str| pairs.iter().rev().find(|(k, _)| k == key).map(|(_, v)| v.as_str());
        let d = Settings::default();
        let choice = match get("source") {
            Some("monitor") => get("monitor").and_then(|v| v.parse().ok()).map(Choice::Monitor),
            Some("window") => match (get("exe"), get("title")) {
                (Some(exe), title) if !exe.is_empty() => Some(Choice::Window { exe: exe.into(), title: title.unwrap_or("").into() }),
                _ => None,
            },
            _ => None,
        };
        let fps = get("fps").and_then(|v| v.parse().ok()).filter(|n| (1..=240).contains(n)).unwrap_or(d.fps);
        let kbps: u32 = get("kbps").and_then(|v| v.parse().ok()).filter(|n| (500..=100_000).contains(n)).unwrap_or(d.kbps);
        Settings {
            choice,
            fps,
            kbps,
            fill: get("picture") == Some("fill"),
            other: pairs.into_iter().filter(|(k, _)| !KNOWN.contains(&k.as_str())).collect(),
        }
    }

    /// The quality to stream with: the saved one, held under the frame-size ceiling of the frame rate
    /// (more would freeze the picture). Kept apart from `kbps`, so trying a lower frame rate doesn't lower
    /// the saved quality for good.
    pub fn kbps_to_use(&self) -> u32 {
        self.kbps.min(goggles::duml::max_kbps(self.fps))
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        let mut text = String::new();
        match &self.choice {
            Some(Choice::Monitor(n)) => text += &format!("source=monitor\nmonitor={n}\n"),
            Some(Choice::Window { exe, title }) => text += &format!("source=window\nexe={exe}\ntitle={}\n", title.replace('\n', " ")),
            None => {}
        }
        text += &format!("fps={}\nkbps={}\npicture={}\n", self.fps, self.kbps, if self.fill { "fill" } else { "fit" });
        for (k, v) in &self.other {
            text += &format!("{k}={v}\n");
        }
        let fail = |e: std::io::Error| format!("can't save the settings in {}: {e}", path.display());
        std::fs::create_dir_all(path.parent().unwrap_or(Path::new("."))).map_err(fail)?;
        std::fs::write(path, text).map_err(fail)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sources::Choice;

    fn temp(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("goggles2stream-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d.join("settings.txt")
    }

    #[test]
    fn settings_round_trip() {
        let p = temp("round");
        let s = Settings { choice: Some(Choice::Window { exe: "Liftoff.exe".into(), title: "Liftoff".into() }), fps: 60, kbps: 18_000, ..Settings::default() };
        s.save(&p).unwrap();
        assert_eq!(Settings::load(&p), s);
        let m = Settings { choice: Some(Choice::Monitor(1)), ..Settings::default() };
        m.save(&p).unwrap();
        assert_eq!(Settings::load(&p), m);
    }

    #[test]
    fn fill_is_remembered_and_fit_is_the_default() {
        let p = temp("picture");
        assert!(!Settings::default().fill, "Fit by default: Fill cuts edges, where simulators put readouts");
        let s = Settings { fill: true, ..Settings::default() };
        s.save(&p).unwrap();
        assert!(std::fs::read_to_string(&p).unwrap().contains("picture=fill"));
        assert_eq!(Settings::load(&p), s);
        std::fs::write(&p, "picture=stretch\n").unwrap();
        assert!(!Settings::load(&p).fill, "an unknown value is Fit");
    }

    #[test]
    fn a_lower_frame_rate_does_not_lower_the_saved_quality() {
        // trying 30 fps caps the quality at ~10 Mbit/s for that rate; going back to 60 must not keep 10
        let s = Settings { fps: 30, kbps: 25_000, ..Settings::default() };
        assert_eq!(s.kbps_to_use(), 10_752);
        let back = Settings { fps: 60, ..s };
        assert_eq!(back.kbps_to_use(), 21_504);
        assert_eq!(Settings { fps: 100, ..back }.kbps_to_use(), 25_000);
    }

    #[test]
    fn quality_is_held_under_the_frame_cap() {
        // 25 Mbit/s at 60 fps would make ~52 KB frames: right at the goggles' limit
        let p = temp("quality");
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, "fps=60
kbps=25000
").unwrap();
        assert_eq!(Settings::load(&p).kbps_to_use(), 21_504);
        std::fs::write(&p, "fps=100
kbps=50000
").unwrap();
        assert_eq!(Settings::load(&p).kbps_to_use(), 35_840);
    }

    #[test]
    fn settings_survive_garbage() {
        let p = temp("garbage");
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, b"\xff\xfe\x00junk\nfps=abc\nfps=0\nkbps=99999999\nsource=window\ncolor=blue\n").unwrap();
        let s = Settings::load(&p);
        assert_eq!((s.fps, s.kbps), (100, 25_000));
        assert_eq!(s.choice, None, "a window choice without exe is no choice");
        s.save(&p).unwrap();
        assert!(std::fs::read_to_string(&p).unwrap().contains("color=blue"), "a newer version's keys survive");
        assert_eq!(Settings::load(&temp("missing")), Settings::default());
    }
}
