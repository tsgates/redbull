// Settings and state that survive a relaunch: Auto mode, the slider position
// (with the time its timer ends), and the two options in the popover footer.
// One small `key=value` file in ~/Library/Application Support/Redbull.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Battery level (percent) under which "pause on low battery" kicks in.
pub const BATTERY_PCT: u8 = 20;
/// Slider stop used for a run with a custom end time ("awake until").
pub const CUSTOM: usize = 8;
/// Auto mode's grace period: default, and the range a saved value may have.
pub const GRACE_SECS: u64 = 300;
const GRACE_RANGE: std::ops::RangeInclusive<u64> = 60..=3600;

#[derive(Clone, Debug, PartialEq)]
pub struct Prefs {
    /// Auto mode (awake while agents work) is on.
    pub auto: bool,
    /// Slider stop: 0 = off, 7 = indefinite, else a timed run (CUSTOM: one
    /// with its own end time).
    pub index: usize,
    /// When a timed run ends, in seconds since the Unix epoch.
    pub until: Option<u64>,
    /// Keep the display on too (otherwise only the Mac stays awake).
    pub display: bool,
    /// Pause on battery at or under this level; 0 = never pause.
    pub battery: u8,
    /// Post a notification when an agent finishes (and after a lid sleep).
    pub notify: bool,
    /// Check GitHub once a day for a newer release.
    pub updates: bool,
    /// The global hotkey is registered.
    pub hotkey: bool,
    /// Auto mode: seconds to stay awake after the last agent goes idle.
    pub grace: u64,
}

impl Default for Prefs {
    fn default() -> Self {
        Prefs {
            auto: false,
            index: 0,
            until: None,
            display: true,
            battery: 0,
            notify: false,
            updates: true,
            hotkey: false,
            grace: GRACE_SECS,
        }
    }
}

impl Prefs {
    /// Unknown keys and unreadable values are skipped, so a damaged file
    /// falls back to the defaults instead of failing.
    pub fn parse(s: &str) -> Prefs {
        let mut p = Prefs::default();
        for line in s.lines() {
            let Some((k, v)) = line.split_once('=') else { continue };
            let (k, v) = (k.trim(), v.trim());
            match k {
                "auto" => p.auto = v == "1",
                "display" => p.display = v != "0",
                "index" => p.index = v.parse().ok().filter(|&i| i <= CUSTOM).unwrap_or(0),
                "notify" => p.notify = v == "1",
                "updates" => p.updates = v != "0",
                "hotkey" => p.hotkey = v == "1",
                "grace" => {
                    p.grace = v.parse().ok().filter(|g| GRACE_RANGE.contains(g)).unwrap_or(GRACE_SECS)
                }
                "until" => p.until = v.parse().ok(),
                "battery" => p.battery = v.parse().ok().filter(|&b| b <= 100).unwrap_or(0),
                _ => {}
            }
        }
        p
    }

    pub fn serialize(&self) -> String {
        let mut s = format!(
            "auto={}\nindex={}\ndisplay={}\nbattery={}\nnotify={}\nupdates={}\nhotkey={}\ngrace={}\n",
            self.auto as u8,
            self.index,
            self.display as u8,
            self.battery,
            self.notify as u8,
            self.updates as u8,
            self.hotkey as u8,
            self.grace
        );
        if let Some(u) = self.until {
            s.push_str(&format!("until={u}\n"));
        }
        s
    }

    /// What the slider should come back as at `now`: the stop, and for a
    /// timed run the seconds it still has. A run that ended while the app
    /// was closed (or that has no end time) comes back as Off.
    pub fn resume(&self, now: u64) -> (usize, Option<u64>) {
        match self.index {
            0 => (0, None),
            7 => (7, None),
            i => match self.until.and_then(|u| u.checked_sub(now)).filter(|&left| left > 0) {
                Some(left) => (i, Some(left)),
                None => (0, None),
            },
        }
    }
}

pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// `REDBULL_PREFS` overrides the location (for tests and debug runs).
fn path() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("REDBULL_PREFS") {
        return Some(PathBuf::from(p));
    }
    let home = std::env::var_os("HOME")?;
    Some(Path::new(&home).join("Library/Application Support/Redbull/prefs"))
}

pub fn load() -> Prefs {
    path().and_then(|p| std::fs::read_to_string(p).ok()).map_or_else(Prefs::default, |s| Prefs::parse(&s))
}

pub fn save(p: &Prefs) {
    let Some(path) = path() else { return };
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Err(e) = std::fs::write(&path, p.serialize()) {
        eprintln!("redbull: saving settings: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips() {
        let p = Prefs {
            auto: true,
            index: CUSTOM,
            until: Some(1_800_000_000),
            display: false,
            battery: 20,
            notify: true,
            updates: false,
            hotkey: true,
            grace: 900,
        };
        assert_eq!(Prefs::parse(&p.serialize()), p);
        assert_eq!(Prefs::parse(&Prefs::default().serialize()), Prefs::default());
    }

    #[test]
    fn damaged_file_falls_back_to_defaults() {
        assert_eq!(Prefs::parse(""), Prefs::default());
        assert_eq!(
            Prefs::parse("garbage\nindex=99\nbattery=250\nuntil=soon\nwhat=1\ngrace=5\nnotify=x\n"),
            Prefs::default()
        );
        // Updates stay on unless the file plainly says otherwise.
        assert!(Prefs::parse("updates=").updates);
        assert!(!Prefs::parse("updates=0").updates);
        // The display stays on unless the file plainly says otherwise.
        assert!(Prefs::parse("display=yes").display);
        assert!(!Prefs::parse(" display = 0 ").display);
    }

    #[test]
    fn timed_run_resumes_with_the_time_left() {
        let p = Prefs { index: 2, until: Some(1000), ..Prefs::default() };
        assert_eq!(p.resume(400), (2, Some(600)));
        let p = Prefs { index: CUSTOM, until: Some(1000), ..Prefs::default() };
        assert_eq!(p.resume(900), (CUSTOM, Some(100)));
        assert_eq!(p.resume(1001), (0, None));
    }

    #[test]
    fn expired_or_endless_timed_run_comes_back_off() {
        let p = Prefs { index: 2, until: Some(1000), ..Prefs::default() };
        assert_eq!(p.resume(1000), (0, None));
        assert_eq!(p.resume(5000), (0, None));
        let p = Prefs { index: 2, until: None, ..Prefs::default() };
        assert_eq!(p.resume(0), (0, None));
    }

    #[test]
    fn off_and_indefinite_resume_as_they_were() {
        assert_eq!(Prefs::default().resume(123), (0, None));
        let p = Prefs { index: 7, until: Some(1), ..Prefs::default() };
        assert_eq!(p.resume(123), (7, None));
    }
}
