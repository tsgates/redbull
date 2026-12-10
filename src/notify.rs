// Notifications: "an agent finished", and "the Mac slept because the lid was
// closed". Posted through the system `osascript`, so there is no framework to
// link and no permission prompt; macOS files them under Script Editor.

use std::collections::HashMap;
use std::process::{Child, Command, Stdio};
use std::time::Instant;

/// A session must have worked this long before its finish is worth a banner
/// (short replies at the prompt aren't).
pub const MIN_WORK_SECS: u64 = 60;

pub struct Done {
    pub agent: &'static str,
    pub pid: i32,
    pub secs: u64,
}

/// Follows each session from the sample it starts working to the one it stops.
#[derive(Default)]
pub struct Watch {
    since: HashMap<i32, (Instant, &'static str)>,
}

impl Watch {
    /// Feed one sample of (pid, agent, working); returns the sessions that
    /// just stopped (went idle or exited) after working long enough.
    pub fn step(
        &mut self,
        sessions: impl Iterator<Item = (i32, &'static str, bool)>,
        now: Instant,
    ) -> Vec<Done> {
        let mut working: HashMap<i32, &'static str> = HashMap::new();
        for (pid, agent, busy) in sessions {
            if busy {
                working.insert(pid, agent);
            }
        }
        let mut done = Vec::new();
        self.since.retain(|pid, (start, agent)| {
            if working.contains_key(pid) {
                return true;
            }
            let secs = now.duration_since(*start).as_secs();
            if secs >= MIN_WORK_SECS {
                done.push(Done { agent, pid: *pid, secs });
            }
            false
        });
        for (pid, agent) in working {
            self.since.entry(pid).or_insert((now, agent));
        }
        done.sort_by_key(|d| d.pid);
        done
    }

    pub fn reset(&mut self) {
        self.since.clear();
    }
}

fn duration(secs: u64) -> String {
    let m = (secs / 60).max(1);
    if m >= 60 {
        format!("{}h {}m", m / 60, m % 60)
    } else {
        format!("{m} min")
    }
}

/// "claude finished in redbull after 12 min"
pub fn done_text(d: &Done, project: Option<&str>) -> String {
    match project {
        Some(p) => format!("{} finished in {p} after {}", d.agent, duration(d.secs)),
        None => format!("{} finished after {}", d.agent, duration(d.secs)),
    }
}

pub const LID_TEXT: &str = "Your Mac slept because the lid was closed. Nothing can prevent that \
unless it is plugged in with an external display.";

/// The AppleScript that shows `body`. Quotes and backslashes are escaped and
/// control characters dropped, so text from a path can't end the string.
pub fn script(body: &str) -> String {
    let mut s = String::from("display notification \"");
    for c in body.chars().filter(|c| !c.is_control()) {
        if c == '"' || c == '\\' {
            s.push('\\');
        }
        s.push(c);
    }
    s.push_str("\" with title \"Redbull\"");
    s
}

pub fn send(body: &str) -> Option<Child> {
    Command::new("/usr/bin/osascript")
        .args(["-e", &script(body)])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .ok()
}

/// Ask the power log why the Mac last went to sleep; stdout is that one line.
pub fn sleep_cause() -> Option<Child> {
    Command::new("/bin/sh")
        .args(["-c", "/usr/bin/pmset -g log | /usr/bin/grep 'Entering Sleep' | /usr/bin/tail -1"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()
}

/// e.g. "… Entering Sleep state due to 'Clamshell Sleep':TCPKeepAlive=active Using Batt"
pub fn lid_closed(line: &str) -> bool {
    line.contains("Clamshell")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn at(t0: Instant, secs: u64) -> Instant {
        t0 + Duration::from_secs(secs)
    }

    #[test]
    fn reports_a_session_that_stops_after_working_long_enough() {
        let (t0, mut w) = (Instant::now(), Watch::default());
        assert!(w.step([(7, "claude", true)].into_iter(), t0).is_empty());
        assert!(w.step([(7, "claude", true)].into_iter(), at(t0, 300)).is_empty());
        let done = w.step([(7, "claude", false)].into_iter(), at(t0, 720));
        assert_eq!(done.len(), 1);
        assert_eq!((done[0].agent, done[0].pid, done[0].secs), ("claude", 7, 720));
        // Only once.
        assert!(w.step([(7, "claude", false)].into_iter(), at(t0, 725)).is_empty());
    }

    #[test]
    fn short_bursts_and_idle_sessions_are_quiet() {
        let (t0, mut w) = (Instant::now(), Watch::default());
        w.step([(7, "claude", true), (8, "codex", false)].into_iter(), t0);
        assert!(w.step([(7, "claude", false), (8, "codex", false)].into_iter(), at(t0, 59)).is_empty());
    }

    #[test]
    fn a_session_that_exits_while_working_counts_as_finished() {
        let (t0, mut w) = (Instant::now(), Watch::default());
        w.step([(7, "codex", true)].into_iter(), t0);
        let done = w.step(std::iter::empty(), at(t0, 90));
        assert_eq!(done.len(), 1);
        assert_eq!(done[0].agent, "codex");
    }

    #[test]
    fn reset_forgets_sessions_in_progress() {
        let (t0, mut w) = (Instant::now(), Watch::default());
        w.step([(7, "claude", true)].into_iter(), t0);
        w.reset();
        assert!(w.step([(7, "claude", false)].into_iter(), at(t0, 600)).is_empty());
    }

    #[test]
    fn text_names_the_project_and_how_long_it_ran() {
        let d = Done { agent: "claude", pid: 1, secs: 12 * 60 + 5 };
        assert_eq!(done_text(&d, Some("redbull")), "claude finished in redbull after 12 min");
        let d = Done { agent: "codex", pid: 1, secs: 3900 };
        assert_eq!(done_text(&d, None), "codex finished after 1h 5m");
    }

    #[test]
    fn script_escapes_what_could_end_the_string() {
        assert_eq!(
            script("a \"b\" c\\d\ne"),
            "display notification \"a \\\"b\\\" c\\\\de\" with title \"Redbull\""
        );
    }

    #[test]
    fn only_a_clamshell_sleep_is_a_lid_sleep() {
        assert!(lid_closed("2026-12-01 23:10:02 +0900 Sleep  Entering Sleep state due to 'Clamshell Sleep':TCPKeepAlive=active Using Batt (Charge:80%)"));
        assert!(!lid_closed("2026-12-01 23:10:02 +0900 Sleep  Entering Sleep state due to 'Software Sleep pid=123':TCPKeepAlive=active Using AC"));
        assert!(!lid_closed(""));
    }
}
