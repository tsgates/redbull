// "Start at login": a per-user LaunchAgent that opens Redbull when you log in.
// Off unless switched on in the popover. The agent is a single plist in
// ~/Library/LaunchAgents; switching it off deletes the file.

use std::path::{Path, PathBuf};

const LABEL: &str = "com.redbull.stayawake.login";

fn plist_path() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    Some(Path::new(&home).join("Library/LaunchAgents").join(format!("{LABEL}.plist")))
}

pub fn enabled() -> bool {
    plist_path().is_some_and(|p| p.exists())
}

pub fn set(on: bool) -> std::io::Result<()> {
    let path = plist_path().ok_or(std::io::ErrorKind::NotFound)?;
    if !on {
        return match std::fs::remove_file(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        };
    }
    let exe = std::env::current_exe()?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(&path, plist(&program_args(&exe.to_string_lossy())))
}

/// If the app has moved since the agent was written, point it at this copy.
pub fn repair() {
    let (Some(path), Ok(exe)) = (plist_path(), std::env::current_exe()) else { return };
    let want = plist(&program_args(&exe.to_string_lossy()));
    if std::fs::read_to_string(&path).is_ok_and(|have| have != want) {
        let _ = std::fs::write(&path, want);
    }
}

/// Inside an app bundle, launch the bundle through `open` (in the background),
/// like a login item would; a bare binary (`cargo run`) is run directly.
fn program_args(exe: &str) -> Vec<String> {
    match exe.find(".app/Contents/MacOS/") {
        Some(i) => vec!["/usr/bin/open".into(), "-g".into(), exe[..i + 4].into()],
        None => vec![exe.into()],
    }
}

fn plist(args: &[String]) -> String {
    let esc = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    let args: String =
        args.iter().map(|a| format!("        <string>{}</string>\n", esc(a))).collect();
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>{LABEL}</string>
    <key>ProgramArguments</key>
    <array>
{args}    </array>
    <key>RunAtLoad</key>
    <true/>
</dict>
</plist>
"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundle_is_opened_through_open() {
        assert_eq!(
            program_args("/Applications/Redbull.app/Contents/MacOS/redbull"),
            ["/usr/bin/open", "-g", "/Applications/Redbull.app"]
        );
        assert_eq!(program_args("/src/target/debug/redbull"), ["/src/target/debug/redbull"]);
    }

    #[test]
    fn plist_escapes_paths() {
        let p = plist(&program_args("/Users/a&b/My <Apps>/Redbull.app/Contents/MacOS/redbull"));
        assert!(p.contains("<string>/Users/a&amp;b/My &lt;Apps&gt;/Redbull.app</string>"));
        assert!(p.contains("<key>RunAtLoad</key>"));
    }

    #[test]
    fn plist_is_well_formed() {
        let file = std::env::temp_dir().join(format!("redbull-login-{}.plist", std::process::id()));
        std::fs::write(&file, plist(&program_args("/Users/a&b/Redbull.app/Contents/MacOS/redbull"))).unwrap();
        let lint = std::process::Command::new("/usr/bin/plutil").arg("-lint").arg(&file).output().unwrap();
        let _ = std::fs::remove_file(&file);
        assert!(lint.status.success(), "{}", String::from_utf8_lossy(&lint.stdout));
    }
}
