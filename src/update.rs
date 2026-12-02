// Update check: once a day, ask GitHub where "latest release" redirects to and
// compare its tag with this build. One HEAD request via the system `curl`; no
// API, no token, nothing sent but the request itself. The popover shows a link
// when a newer release exists; nothing is downloaded or installed.

use std::process::{Child, Command, Stdio};

pub const RELEASES: &str = "https://github.com/tsgates/redbull/releases/latest";
/// Seconds between checks.
pub const EVERY_SECS: u64 = 24 * 3600;

/// Start the request; its stdout is the redirect target.
pub fn spawn() -> Option<Child> {
    Command::new("/usr/bin/curl")
        .args(["-fsI", "-m", "15", "-o", "/dev/null", "-w", "%{redirect_url}", RELEASES])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()
}

/// The version in a `…/releases/tag/vX.Y.Z` URL.
pub fn parse(redirect: &str) -> Option<String> {
    let v = redirect.trim().rsplit_once("/releases/tag/v")?.1;
    let ok = !v.is_empty()
        && v.len() <= 20
        && v.split('.').all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()));
    ok.then(|| v.to_string())
}

/// Is version `a` newer than `b`? (dotted numbers; missing parts count as 0)
pub fn newer(a: &str, b: &str) -> bool {
    let nums = |s: &str| -> Vec<u64> { s.split('.').map(|p| p.parse().unwrap_or(0)).collect() };
    let (a, b) = (nums(a), nums(b));
    for i in 0..a.len().max(b.len()) {
        let (x, y) = (a.get(i).copied().unwrap_or(0), b.get(i).copied().unwrap_or(0));
        if x != y {
            return x > y;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_release_redirect() {
        let url = "https://github.com/tsgates/redbull/releases/tag/v0.2.6\n";
        assert_eq!(parse(url).as_deref(), Some("0.2.6"));
        assert_eq!(parse(""), None);
        assert_eq!(parse("https://github.com/tsgates/redbull/releases"), None);
        assert_eq!(parse("https://x/releases/tag/v1.2-beta"), None);
        assert_eq!(parse("https://x/releases/tag/v1..2"), None);
        assert_eq!(parse("https://x/releases/tag/v\");alert(1)//"), None);
    }

    #[test]
    fn compares_versions() {
        assert!(newer("0.2.7", "0.2.6"));
        assert!(newer("0.10.0", "0.9.9"));
        assert!(newer("1.0", "0.9.9"));
        assert!(newer("0.2.6.1", "0.2.6"));
        assert!(!newer("0.2.6", "0.2.6"));
        assert!(!newer("0.2.5", "0.2.6"));
        assert!(!newer("0.2", "0.2.0"));
    }
}
