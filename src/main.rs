// Redbull — a minimal macOS menu-bar app that keeps your Mac awake.
//
// Clicking the menu-bar bolt opens a popover whose UI is an embedded WKWebView
// rendering a styled slider: drag left to "Off", right to "∞", with stops at
// 15m / 1h / 2h / 3h / 6h / 12h. Under the hood it runs the system `caffeinate`
// tool (caffeinate -i [-d]); timers are counted here, not by caffeinate.
//
// JS -> Rust: the web view posts "set:<index>" / "quit" via a script message
// handler. Rust -> JS: refresh() pushes the live countdown via evaluateJavaScript.
//
// A second web view, in an ordinary window, shows what each coding agent is
// doing (activity.rs); the popover's list button opens it.

use std::cell::RefCell;
use std::io::Read;
use std::process::{Child, Command};
use std::time::{Duration, Instant, SystemTime};

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{define_class, msg_send, sel, AllocAnyThread, DefinedClass, MainThreadOnly};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSCellImagePosition, NSFont, NSFontWeightRegular,
    NSAppearance, NSAppearanceNameDarkAqua, NSBackingStoreType, NSImage, NSPopover,
    NSPopoverBehavior, NSStatusBar, NSStatusItem, NSVariableStatusItemLength, NSView,
    NSViewController, NSWindow, NSWindowStyleMask,
};
use objc2_foundation::{
    MainThreadMarker, NSData, NSPoint, NSRect, NSRectEdge, NSSize, NSString, NSTimer,
};
use objc2_web_kit::{
    WKScriptMessage, WKScriptMessageHandler, WKUserContentController, WKWebView,
    WKWebViewConfiguration,
};

/// Slider stops. Index 0 = Off, 7 = indefinite; the rest are timed (seconds).
const SECS: [u64; 7] = [0, 15 * 60, 60 * 60, 2 * 3600, 3 * 3600, 6 * 3600, 12 * 3600];
const STOPS: usize = 8; // Off, 15m, 1h, 2h, 3h, 6h, 12h, ∞

const POPOVER_W: f64 = 296.0;
const POPOVER_H: f64 = 154.0; // settings closed; the page reports its real height

// --- Agent auto-watch ---------------------------------------------------------
// Detection lives in agents.rs; the monitor samples it every few seconds.
mod activity;
mod agents;
mod json;
mod hotkey;
mod login;
mod notify;
mod power;
mod prefs;
mod update;

/// Seconds between agent scans (each costs two `ps` calls plus a few stats).
const SCAN_SECS: u64 = 5;
/// …and while the activity window is open, so it feels live.
const WATCH_SECS: u64 = 2;
/// Seconds between battery checks while "pause on low battery" is in use.
const POWER_SECS: u64 = 30;
/// A gap this long between two ticks means the Mac was asleep in between.
const SLEEP_GAP_SECS: u64 = 30;

struct AppState {
    child: Option<Child>,    // the running caffeinate, if any
    expiry: Option<Instant>, // when a timed run ends
    index: usize,
    // Saved settings (prefs.rs), and the battery pause they can ask for.
    prefs: prefs::Prefs,
    low: bool, // paused: on battery at or under prefs.battery percent
    last_power: Option<Instant>,
    keep: bool, // auto mode: agents are working (or within the grace period)
    last: (bool, usize), // what the hotkey switches back on: (auto, slider stop)
    // Notifications (notify.rs).
    watch: notify::Watch,
    jobs: Vec<Child>, // osascript runs to reap
    last_tick: Option<SystemTime>,
    sleep_job: Option<Child>, // "why did the Mac sleep?" lookup in flight
    // Auto-watch mode: keep awake while coding agents are working.
    auto: bool,
    working: usize, // agent sessions currently working
    present: bool,  // any known agent process is running at all
    detector: agents::Detector,
    tracker: activity::Tracker,
    last_scan: Option<Instant>,
    // Start at login + daily update check (login.rs, update.rs).
    login: bool,
    update_job: Option<Child>,
    last_check: Option<Instant>,
    latest: Option<String>, // a newer release, once one is seen
}

impl Default for AppState {
    /// Picks up where the last run left off: Auto mode, or the slider with
    /// whatever time its timer still has.
    fn default() -> Self {
        let prefs = prefs::load();
        let (index, left) = if prefs.auto { (0, None) } else { prefs.resume(prefs::now()) };
        let mut detector = agents::Detector::new(agents::Env::from_process());
        detector.grace = prefs.grace;
        AppState {
            child: None,
            expiry: left.map(|s| Instant::now() + Duration::from_secs(s)),
            index,
            auto: prefs.auto,
            prefs,
            low: false,
            last_power: None,
            keep: false,
            last: (false, 7),
            watch: notify::Watch::default(),
            jobs: Vec::new(),
            last_tick: None,
            sleep_job: None,
            working: 0,
            present: false,
            detector,
            tracker: activity::Tracker::new(),
            last_scan: None,
            login: login::enabled(),
            update_job: None,
            last_check: None,
            latest: None,
        }
    }
}

impl AppState {
    /// Whether the current mode asks for the Mac to be awake right now.
    fn wanted(&self) -> bool {
        if self.auto {
            self.keep
        } else {
            self.index != 0
        }
    }

    /// Make caffeinate match: running exactly when awake is wanted and the
    /// battery isn't low.
    fn sync(&mut self) {
        if !self.wanted() || self.low {
            kill(&mut self.child);
        } else if self.child.is_none() {
            match caffeinate(self.prefs.display) {
                Ok(c) => self.child = Some(c),
                Err(e) => {
                    eprintln!("redbull: failed to launch caffeinate: {e}");
                    if !self.auto {
                        self.index = 0;
                        self.expiry = None;
                    }
                }
            }
        }
    }

    /// Re-read the battery every POWER_SECS, but only while the option is on
    /// and something wants the Mac awake.
    fn check_power(&mut self) {
        if self.prefs.battery == 0 || !(self.auto || self.index != 0) {
            self.low = false;
            self.last_power = None;
            return;
        }
        if self.last_power.is_some_and(|t| t.elapsed().as_secs() < POWER_SECS) {
            return;
        }
        self.last_power = Some(Instant::now());
        self.low = power::read().is_some_and(|p| p.low(self.prefs.battery));
    }

    /// Notification housekeeping, once a tick: reap finished `osascript`
    /// runs, and after the Mac slept while it was being kept awake, look up
    /// why, so a lid-closed sleep can be explained.
    fn check_sleep(&mut self) {
        self.jobs.retain_mut(|c| matches!(c.try_wait(), Ok(None)));
        let now = SystemTime::now();
        let gap = self.last_tick.and_then(|t| now.duration_since(t).ok()).map_or(0, |d| d.as_secs());
        self.last_tick = Some(now);
        if gap >= SLEEP_GAP_SECS && self.prefs.notify && self.child.is_some() && self.sleep_job.is_none() {
            self.sleep_job = notify::sleep_cause();
        }
        let Some(job) = self.sleep_job.as_mut() else { return };
        if let Ok(Some(_)) = job.try_wait() {
            let mut out = String::new();
            if let Some(mut pipe) = job.stdout.take() {
                let _ = pipe.read_to_string(&mut out);
            }
            self.sleep_job = None;
            if notify::lid_closed(&out) {
                self.jobs.extend(notify::send(notify::LID_TEXT));
            }
        }
    }

    /// Write the mode and settings to disk so a relaunch can restore them.
    fn save(&mut self) {
        self.prefs.auto = self.auto;
        self.prefs.index = self.index;
        self.prefs.until = self
            .expiry
            .map(|t| prefs::now() + t.saturating_duration_since(Instant::now()).as_secs());
        prefs::save(&self.prefs);
    }
}

struct Ivars {
    state: RefCell<AppState>,
    status_item: Retained<NSStatusItem>,
    popover: Retained<NSPopover>,
    webview: Retained<WKWebView>,
    window: Retained<NSWindow>,    // agent activity
    actview: Retained<WKWebView>, // its content
    _vc: Retained<NSViewController>,
    hotkey: RefCell<Option<hotkey::HotKey>>,
    mtm: MainThreadMarker,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "RedbullController"]
    #[ivars = Ivars]
    struct Controller;

    impl Controller {
        #[unsafe(method(togglePopover:))]
        fn toggle_popover(&self, _sender: Option<&AnyObject>) {
            let iv = self.ivars();
            if iv.popover.isShown() {
                unsafe { iv.popover.performClose(None) };
            } else if let Some(button) = iv.status_item.button(iv.mtm) {
                self.refresh();
                let view: &NSView = &button;
                iv.popover.showRelativeToRect_ofView_preferredEdge(
                    view.bounds(),
                    view,
                    NSRectEdge::MinY,
                );
            }
        }

        #[unsafe(method(tick:))]
        fn tick(&self, _timer: Option<&AnyObject>) {
            {
                let mut st = self.ivars().state.borrow_mut();
                let st = &mut *st;
                st.check_sleep();
                if let Some(c) = st.child.as_mut() {
                    if matches!(c.try_wait(), Ok(Some(_))) {
                        st.child = None; // died on its own: sync() restarts it
                    }
                }
                if st.expiry.is_some_and(|t| t <= Instant::now()) {
                    st.index = 0; // timer ran out
                    st.expiry = None;
                    st.save();
                }
                st.check_power();
                st.sync();
            }
            self.monitor();
            self.check_update();
            self.refresh();
            // Debug builds: `REDBULL_POPOVER=1 cargo run` opens the popover
            // and, a moment later, its settings.
            if cfg!(debug_assertions) && std::env::var_os("REDBULL_POPOVER").is_some() {
                use std::sync::atomic::{AtomicU32, Ordering};
                static TICKS: AtomicU32 = AtomicU32::new(0);
                match TICKS.fetch_add(1, Ordering::Relaxed) {
                    1 => {
                        let _: () = unsafe { msg_send![self, togglePopover: None::<&AnyObject>] };
                    }
                    3 => {
                        let js = ns("document.getElementById('more').click()");
                        unsafe { self.ivars().webview.evaluateJavaScript_completionHandler(&js, None) };
                    }
                    _ => {}
                }
            }
        }
    }

    unsafe impl NSObjectProtocol for Controller {}

    unsafe impl WKScriptMessageHandler for Controller {
        #[unsafe(method(userContentController:didReceiveScriptMessage:))]
        fn did_receive(&self, _ucc: &WKUserContentController, message: &WKScriptMessage) {
            let body = unsafe { message.body() };
            if let Ok(s) = body.downcast::<NSString>() {
                let cmd = s.to_string();
                if cmd == "quit" {
                    self.quit_now();
                } else if cmd == "auto:1" {
                    self.set_auto(true);
                } else if cmd == "auto:0" {
                    self.set_auto(false);
                } else if cmd == "activity" {
                    self.open_activity();
                } else if cmd == "login:1" || cmd == "login:0" {
                    self.set_login(cmd == "login:1");
                } else if let Some(v) = cmd.strip_prefix("display:") {
                    self.set_option(|p| p.display = v == "1");
                } else if let Some(v) = cmd.strip_prefix("battery:") {
                    self.set_option(|p| p.battery = if v == "1" { prefs::BATTERY_PCT } else { 0 });
                } else if let Some(v) = cmd.strip_prefix("notify:") {
                    self.set_option(|p| p.notify = v == "1");
                } else if let Some(v) = cmd.strip_prefix("updates:") {
                    self.set_option(|p| p.updates = v == "1");
                } else if let Some(v) = cmd.strip_prefix("grace:") {
                    if let Ok(mins) = v.parse::<u64>() {
                        self.set_option(|p| p.grace = (mins * 60).clamp(60, 3600));
                    }
                } else if let Some(v) = cmd.strip_prefix("hotkey:") {
                    let on = self.set_hotkey(v == "1");
                    self.set_option(|p| p.hotkey = on);
                } else if let Some(v) = cmd.strip_prefix("for:") {
                    if let Ok(secs) = v.parse::<u64>() {
                        self.apply_for(secs);
                    }
                } else if let Some(v) = cmd.strip_prefix("h:") {
                    // The page's height changed (settings opened or closed).
                    if let Ok(h) = v.parse::<f64>() {
                        let size = NSSize::new(POPOVER_W, h.clamp(100.0, 420.0));
                        self.ivars().popover.setContentSize(size);
                        if cfg!(debug_assertions) {
                            eprintln!("redbull: popover height {}", size.height);
                        }
                    }
                } else if cmd == "update" {
                    let _ = Command::new("/usr/bin/open").arg(update::RELEASES).spawn();
                } else if cmd == "activity:close" {
                    self.ivars().window.orderOut(None);
                } else if let Some(n) = cmd.strip_prefix("set:") {
                    if let Ok(i) = n.parse::<usize>() {
                        self.apply(i.min(STOPS - 1));
                    }
                }
            }
        }
    }
);

impl Controller {
    /// Apply a slider index: 0 = off, 7 = indefinite, else a timed run.
    /// Using the slider takes over from auto-watch mode.
    fn apply(&self, i: usize) {
        self.run(i, (1..7).contains(&i).then(|| SECS[i]));
    }

    /// "Awake until": a timed run of any length (a minute to a day).
    fn apply_for(&self, secs: u64) {
        self.run(prefs::CUSTOM, Some(secs.clamp(60, 24 * 3600)));
    }

    /// The global hotkey: switch off whatever is on; pressed again, switch
    /// the same thing back on (indefinitely awake if nothing was on before).
    fn toggle(&self) {
        let (auto, index, last) = {
            let st = self.ivars().state.borrow();
            (st.auto, st.index, st.last)
        };
        if auto || index != 0 {
            self.ivars().state.borrow_mut().last = (auto, index.min(7));
            if auto {
                self.set_auto(false);
            } else {
                self.apply(0);
            }
        } else if last.0 {
            self.set_auto(true);
        } else {
            self.apply(last.1);
        }
    }

    /// Register or release the global hotkey; returns whether it is active.
    fn set_hotkey(&self, on: bool) -> bool {
        let mut slot = self.ivars().hotkey.borrow_mut();
        let key = slot.get_or_insert_with(|| {
            hotkey::HotKey::new(hotkey_pressed, self as *const Controller as *mut std::ffi::c_void)
        });
        key.set(on)
    }

    fn run(&self, i: usize, secs: Option<u64>) {
        {
            let mut st = self.ivars().state.borrow_mut();
            let st = &mut *st;
            if st.auto {
                st.detector.reset(); // (otherwise it only feeds the activity window)
            }
            st.auto = false;
            st.keep = false;
            st.working = 0;
            st.present = false;
            st.index = i;
            st.expiry = secs.map(|s| Instant::now() + Duration::from_secs(s));
            st.watch.reset();
            st.check_power();
            st.sync();
            st.save();
        }
        self.refresh();
    }

    /// Toggle auto-watch mode. When on, the slider is ignored and the awake
    /// state is driven by `monitor()` (agents working -> awake).
    fn set_auto(&self, on: bool) {
        {
            let mut st = self.ivars().state.borrow_mut();
            let st = &mut *st;
            st.index = 0; // hand control to the monitor
            st.expiry = None;
            st.keep = false;
            st.auto = on;
            st.watch.reset();
            if !self.ivars().window.isVisible() {
                st.detector.reset(); // start from a fresh baseline
            }
            st.last_scan = None;
            st.working = 0;
            st.present = false;
            st.check_power();
            st.sync();
            st.save();
        }
        if on {
            self.monitor(); // scan immediately so the popover shows status now
        }
        self.refresh();
    }

    /// Change one of the settings and apply it to a run already in progress.
    fn set_option(&self, change: impl FnOnce(&mut prefs::Prefs)) {
        {
            let mut st = self.ivars().state.borrow_mut();
            let st = &mut *st;
            let display = st.prefs.display;
            change(&mut st.prefs);
            if st.prefs.display != display {
                kill(&mut st.child); // restart with the new flags
            }
            st.detector.grace = st.prefs.grace;
            if !st.prefs.notify {
                st.watch.reset();
            }
            st.last_power = None;
            st.check_power();
            st.sync();
            st.save();
        }
        self.refresh();
    }

    /// Show the agent activity window.
    fn open_activity(&self) {
        let iv = self.ivars();
        if iv.popover.isShown() {
            unsafe { iv.popover.performClose(None) };
        }
        if !iv.window.isVisible() {
            let mut st = iv.state.borrow_mut();
            if !st.auto {
                st.tracker = activity::Tracker::new(); // nobody was watching: start over
            }
            st.last_scan = None;
        }
        #[allow(deprecated)] // `activate` needs macOS 14
        NSApplication::sharedApplication(iv.mtm).activateIgnoringOtherApps(true);
        iv.window.makeKeyAndOrderFront(None);
        self.monitor();
    }

    /// Agent scan, every SCAN_SECS in auto mode (WATCH_SECS while the activity
    /// window is open; not at all otherwise). In auto mode it keeps the Mac
    /// awake while any agent session is working, and for a grace period after
    /// the last one goes idle (see agents.rs for the signals).
    fn monitor(&self) {
        let iv = self.ivars();
        let watching = iv.window.isVisible();
        let mut st = iv.state.borrow_mut();
        let st = &mut *st;
        if !st.auto && !watching {
            return;
        }
        let every = if watching { WATCH_SECS } else { SCAN_SECS };
        if st.last_scan.is_some_and(|t| t.elapsed().as_secs() < every) {
            return;
        }
        st.last_scan = Some(Instant::now());
        let procs = agents::ps_table();
        let report = st.detector.step_with(&procs, std::process::id() as i32);
        st.tracker.update(&st.detector.agents, &st.detector.env, &report, &procs, watching);
        st.working = report.working();
        st.present = !report.verdicts.is_empty();

        if st.auto {
            st.keep = st.detector.keep_awake();
            st.sync();
        }
        if st.prefs.notify {
            let sessions = report.verdicts.iter().map(|v| (v.pid, v.agent, v.working));
            for d in st.watch.step(sessions, Instant::now()) {
                let dir = st.tracker.cwd(d.pid).map(|p| p.to_path_buf());
                let dir = dir.or_else(|| agents::cwds(&[d.pid]).remove(&d.pid));
                let project = dir.as_ref().and_then(|p| p.file_name()).map(|n| n.to_string_lossy());
                st.jobs.extend(notify::send(&notify::done_text(&d, project.as_deref())));
            }
        }
        if watching {
            let snap = st.tracker.snapshot(&report, st.auto, st.child.is_some());
            let js = format!("window.rbActivity&&rbActivity({snap})");
            unsafe { iv.actview.evaluateJavaScript_completionHandler(&ns(&js), None) };
        }
    }

    /// Switch "start at login" on or off; the popover shows what took effect.
    fn set_login(&self, on: bool) {
        if let Err(e) = login::set(on) {
            eprintln!("redbull: start at login: {e}");
        }
        self.ivars().state.borrow_mut().login = login::enabled();
        self.refresh();
    }

    /// Daily update check: start the request when one is due, and pick up its
    /// answer on a later tick (never blocks the UI).
    fn check_update(&self) {
        let mut st = self.ivars().state.borrow_mut();
        let st = &mut *st;
        if let Some(job) = st.update_job.as_mut() {
            if let Ok(Some(_)) = job.try_wait() {
                let mut out = String::new();
                if let Some(mut pipe) = job.stdout.take() {
                    let _ = pipe.read_to_string(&mut out);
                }
                st.update_job = None;
                if let Some(v) = update::parse(&out) {
                    if update::newer(&v, env!("CARGO_PKG_VERSION")) {
                        st.latest = Some(v);
                    }
                }
            }
        } else if st.prefs.updates && st.last_check.is_none_or(|t| t.elapsed().as_secs() >= update::EVERY_SECS) {
            st.last_check = Some(Instant::now());
            st.update_job = update::spawn();
        }
    }

    fn quit_now(&self) {
        {
            let mut st = self.ivars().state.borrow_mut();
            let st = &mut *st;
            // Quitting ends a timer for good; Auto mode and the options stay.
            st.index = 0;
            st.expiry = None;
            st.save();
            kill(&mut st.child);
        }
        NSApplication::sharedApplication(self.ivars().mtm).terminate(None);
    }

    /// Sync the menu-bar icon + countdown and push state into the web view.
    fn refresh(&self) {
        let iv = self.ivars();
        let st = iv.state.borrow();
        let active = st.child.is_some();

        if let Some(button) = iv.status_item.button(iv.mtm) {
            let (rgba, w, h) = bolt_rgba(active);
            let png = encode_png(&rgba, w as usize, h as usize);
            let data = NSData::with_bytes(&png);
            if let Some(img) = NSImage::initWithData(NSImage::alloc(), &data) {
                img.setTemplate(true);
                img.setSize(NSSize::new(w as f64 / h as f64 * 18.0, 18.0));
                button.setImage(Some(&img));
            }
            let title = if st.auto {
                // Bolt brightness conveys awake state; the number is how many
                // agent sessions are working.
                if st.working > 0 { format!(" {}", st.working) } else { String::new() }
            } else {
                match (active, st.expiry) {
                    (true, Some(until)) => format!(" {}", remaining_label(until)),
                    (true, None) => " ∞".to_string(),
                    _ => String::new(),
                }
            };
            button.setTitle(&ns(&title));
        }

        let time_str = match (active, st.expiry) {
            (_, Some(until)) => remaining_label(until),
            (true, None) => "∞".to_string(),
            (false, None) => String::new(),
        };
        // Where the thumb sits: on a stop, or for a custom run between two.
        let pos = match (st.index, st.expiry) {
            (prefs::CUSTOM, Some(until)) => {
                slider_pos(until.saturating_duration_since(Instant::now()).as_secs())
            }
            (i, _) => i.min(7) as f64,
        };
        let hotkey_on = iv.hotkey.borrow().as_ref().is_some_and(|k| k.on());
        let n = st.working; // agent sessions currently working
        // Fallback text when nothing is working (active shows count + icon).
        let auto_text = if st.present { "idle" } else { "watching" };
        let js = format!(
            "window.redbullSet&&redbullSet({},{:?});window.redbullAuto&&redbullAuto({},{},{},{:?});\
             window.redbullMeta&&redbullMeta({},{:?});window.redbullOpts&&redbullOpts({},{},{},{});\
             window.redbullMore&&redbullMore({},{},{},{:?},{})",
            pos, time_str, st.auto as u8, active as u8, n, auto_text,
            st.login as u8, st.latest.as_deref().unwrap_or(""),
            st.prefs.display as u8, st.prefs.battery, prefs::BATTERY_PCT, st.low as u8,
            st.prefs.notify as u8, st.prefs.updates as u8, hotkey_on as u8, hotkey::LABEL,
            st.prefs.grace / 60
        );
        unsafe {
            iv.webview
                .evaluateJavaScript_completionHandler(&ns(&js), None);
        }
    }
}

/// The hotkey was pressed (Carbon calls this on the main thread); `user` is
/// the controller, which lives as long as the app.
extern "C" fn hotkey_pressed(
    _call: *mut std::ffi::c_void,
    _event: *mut std::ffi::c_void,
    user: *mut std::ffi::c_void,
) -> i32 {
    let controller = unsafe { &*(user as *const Controller) };
    controller.toggle();
    0
}

/// Thumb position (in slider stops) for a run with `left` seconds to go:
/// between the two stops whose durations bracket it.
fn slider_pos(left: u64) -> f64 {
    for k in 1..SECS.len() {
        if left <= SECS[k] {
            return (k - 1) as f64 + (left - SECS[k - 1]) as f64 / (SECS[k] - SECS[k - 1]) as f64;
        }
    }
    (SECS.len() - 1) as f64
}

fn ns(s: &str) -> Retained<NSString> {
    NSString::from_str(s)
}

fn main() {
    // Debug: `redbull scan [secs]` samples agents twice and reports, per
    // session, each signal and whether it counts as working.
    // `redbull activity [secs]` prints what the activity window would show.
    let gap = std::env::args().nth(2).and_then(|s| s.parse().ok()).unwrap_or(2.0);
    match std::env::args().nth(1).as_deref() {
        Some("scan") => return scan(gap),
        Some("activity") => return dump_activity(gap),
        _ => {}
    }

    let mtm = MainThreadMarker::new().expect("must run on the main thread");
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);

    login::repair();
    let controller = build_controller(mtm);
    {
        // Resume what the saved settings ask for (a timer, or Auto mode).
        let mut st = controller.ivars().state.borrow_mut();
        st.check_power();
        st.sync();
    }
    if controller.ivars().state.borrow().prefs.hotkey {
        controller.set_hotkey(true);
    }
    controller.monitor();
    controller.refresh();
    // Debug builds: `REDBULL_ACTIVITY=1 cargo run` opens the activity window.
    if cfg!(debug_assertions) && std::env::var_os("REDBULL_ACTIVITY").is_some() {
        controller.open_activity();
    }

    let target: &AnyObject = &controller;
    unsafe {
        NSTimer::scheduledTimerWithTimeInterval_target_selector_userInfo_repeats(
            1.0,
            target,
            sel!(tick:),
            None,
            true,
        );
    }

    app.run();
}

fn build_controller(mtm: MainThreadMarker) -> Retained<Controller> {
    let status_item =
        NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
    if let Some(button) = status_item.button(mtm) {
        button.setImagePosition(NSCellImagePosition::ImageLeft);
        // Tabular (monospaced) digits so the countdown never changes width.
        let font = unsafe {
            NSFont::monospacedDigitSystemFontOfSize_weight(NSFont::systemFontSize(), NSFontWeightRegular)
        };
        button.setFont(Some(&font));
    }

    // --- WKWebView hosting the slider UI ----------------------------------
    let config = unsafe { WKWebViewConfiguration::new(mtm) };
    let ucc = unsafe { config.userContentController() };
    let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(POPOVER_W, POPOVER_H));
    let webview =
        unsafe { WKWebView::initWithFrame_configuration(WKWebView::alloc(mtm), frame, &config) };
    unsafe { webview.loadHTMLString_baseURL(&ns(HTML), None) };

    let vc = NSViewController::new(mtm);
    vc.setView(&webview);

    let popover = NSPopover::new(mtm);
    popover.setBehavior(NSPopoverBehavior::Transient);
    popover.setContentSize(NSSize::new(POPOVER_W, POPOVER_H));
    popover.setContentViewController(Some(&vc));

    // --- Agent activity window (shown on demand) ---------------------------
    let act_config = unsafe { WKWebViewConfiguration::new(mtm) };
    let act_ucc = unsafe { act_config.userContentController() };
    let rect = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(860.0, 540.0));
    let actview =
        unsafe { WKWebView::initWithFrame_configuration(WKWebView::alloc(mtm), rect, &act_config) };
    unsafe { actview.loadHTMLString_baseURL(&ns(ACTIVITY_HTML), None) };
    let style = NSWindowStyleMask::Titled
        | NSWindowStyleMask::Closable
        | NSWindowStyleMask::Miniaturizable
        | NSWindowStyleMask::Resizable;
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            rect,
            style,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    unsafe { window.setReleasedWhenClosed(false) }; // closing just hides it
    window.setTitle(&ns("Agent activity"));
    window.setContentMinSize(NSSize::new(600.0, 320.0));
    window.setContentView(Some(&actview));
    window.center();
    if let Some(dark) = NSAppearance::appearanceNamed(unsafe { NSAppearanceNameDarkAqua }) {
        let _: () = unsafe { msg_send![&*window, setAppearance: &*dark] };
    }

    let ivars = Ivars {
        state: RefCell::new(AppState::default()),
        status_item: status_item.clone(),
        popover,
        webview,
        window,
        actview,
        _vc: vc,
        hotkey: RefCell::new(None),
        mtm,
    };
    let this = Controller::alloc(mtm).set_ivars(ivars);
    let controller: Retained<Controller> = unsafe { msg_send![super(this), init] };

    // Wire JS -> Rust message handler and the status-button click.
    let handler = ProtocolObject::from_ref(&*controller);
    unsafe { ucc.addScriptMessageHandler_name(handler, &ns("rb")) };
    unsafe { act_ucc.addScriptMessageHandler_name(handler, &ns("rb")) };

    let target: &AnyObject = &controller;
    if let Some(button) = status_item.button(mtm) {
        unsafe {
            button.setTarget(Some(target));
            button.setAction(Some(sel!(togglePopover:)));
        }
    }

    controller
}

// --- caffeinate process management -------------------------------------------

/// Start caffeinate: always holds off idle sleep (-i), and display sleep
/// too (-d) when asked. `-w` ties it to this process, so it can't outlive
/// Redbull if the app is killed.
fn caffeinate(display: bool) -> std::io::Result<Child> {
    let mut cmd = Command::new("caffeinate");
    cmd.arg("-i");
    if display {
        cmd.arg("-d");
    }
    cmd.arg("-w").arg(std::process::id().to_string());
    cmd.spawn()
}

fn kill(child: &mut Option<Child>) {
    if let Some(mut c) = child.take() {
        let _ = c.kill();
        let _ = c.wait();
    }
}

// --- `redbull scan` -----------------------------------------------------------

fn scan(gap_secs: f64) {
    let mut d = agents::Detector::new(agents::Env::from_process());
    d.step();
    std::thread::sleep(Duration::from_secs_f64(gap_secs));
    let report = d.step();
    if report.verdicts.is_empty() {
        println!("no coding agents running");
    }
    for v in &report.verdicts {
        let status = match v.status {
            Some(true) => "busy",
            Some(false) => "idle",
            None => "-",
        };
        let tty = v.tty_age.map_or("-".to_string(), |a| format!("{a}s"));
        let reason = v.reason.map_or("-".to_string(), |r| format!("{r:?}").to_lowercase());
        println!(
            "{:<13} pid:{:<6} procs:{:<3} status:{status:<4} tty:{tty:>6}  cpu:{:>5.2}  {} ({reason})",
            v.agent,
            v.pid,
            v.procs,
            v.cores,
            if v.working { "WORKING" } else { "idle" },
        );
    }
    println!("working: {}", report.working());
}

fn dump_activity(gap_secs: f64) {
    let mut d = agents::Detector::new(agents::Env::from_process());
    let mut t = activity::Tracker::new();
    let me = std::process::id() as i32;
    let mut sample = |d: &mut agents::Detector| {
        let procs = agents::ps_table();
        let report = d.step_with(&procs, me);
        t.update(&d.agents, &d.env, &report, &procs, true);
        report
    };
    sample(&mut d);
    std::thread::sleep(Duration::from_secs_f64(gap_secs));
    let report = sample(&mut d);
    println!("{}", t.snapshot(&report, false, false));
}

/// Remaining-time label whose resolution sharpens as the timer winds down:
///   ≥ 1h → whole hours; 10–59m → nearest 5 min; < 10m → every minute.
fn remaining_label(until: Instant) -> String {
    let secs = until.saturating_duration_since(Instant::now()).as_secs();
    let m = secs.div_ceil(60).max(1);
    if m >= 60 {
        format!("{}h", m / 60)
    } else if m >= 10 {
        format!("{}m", (((m + 2) / 5) * 5).min(55))
    } else {
        format!("{}m", m)
    }
}

// --- Lightning-bolt template icon (anti-aliased; dimmed when idle) ------------

fn bolt_rgba(active: bool) -> (Vec<u8>, u32, u32) {
    const BOLT: [(f64, f64); 6] = [
        (13.0, 2.0), (3.0, 14.0), (12.0, 14.0), (11.0, 22.0), (21.0, 10.0), (12.0, 10.0),
    ];
    const SCALE: f64 = 4.0;
    const MARGIN: f64 = 2.0;
    let (min_x, min_y) = (3.0 - MARGIN, 2.0 - MARGIN);
    let w = ((21.0 - 3.0 + 2.0 * MARGIN) * SCALE).ceil() as usize;
    let h = ((22.0 - 2.0 + 2.0 * MARGIN) * SCALE).ceil() as usize;
    let poly: Vec<(f64, f64)> = BOLT
        .iter()
        .map(|&(x, y)| ((x - min_x) * SCALE, (y - min_y) * SCALE))
        .collect();
    let opacity = if active { 1.0 } else { 0.40 };

    let inside = |px: f64, py: f64| -> bool {
        let n = poly.len();
        let mut c = false;
        let mut j = n - 1;
        for i in 0..n {
            let (xi, yi) = poly[i];
            let (xj, yj) = poly[j];
            if ((yi > py) != (yj > py)) && (px < (xj - xi) * (py - yi) / (yj - yi) + xi) {
                c = !c;
            }
            j = i;
        }
        c
    };

    let mut rgba = vec![0u8; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            let mut hits = 0u32;
            for sy in 0..4 {
                for sx in 0..4 {
                    let px = x as f64 + (sx as f64 + 0.5) / 4.0;
                    let py = y as f64 + (sy as f64 + 0.5) / 4.0;
                    if inside(px, py) {
                        hits += 1;
                    }
                }
            }
            rgba[(y * w + x) * 4 + 3] = (hits as f64 / 16.0 * opacity * 255.0).round() as u8;
        }
    }
    (rgba, w as u32, h as u32)
}

// --- Minimal PNG encoder: 8-bit RGBA, stored (uncompressed) deflate ----------

fn encode_png(rgba: &[u8], w: usize, h: usize) -> Vec<u8> {
    let mut raw = Vec::with_capacity(h * (1 + w * 4));
    for y in 0..h {
        raw.push(0);
        raw.extend_from_slice(&rgba[y * w * 4..(y + 1) * w * 4]);
    }
    let mut out = Vec::new();
    out.extend_from_slice(&[137, 80, 78, 71, 13, 10, 26, 10]);
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&(w as u32).to_be_bytes());
    ihdr.extend_from_slice(&(h as u32).to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &ihdr);
    let mut zlib = vec![0x78, 0x01];
    let mut pos = 0;
    while pos < raw.len() {
        let n = (raw.len() - pos).min(65535);
        zlib.push(if pos + n >= raw.len() { 1 } else { 0 });
        zlib.extend_from_slice(&(n as u16).to_le_bytes());
        zlib.extend_from_slice(&(!(n as u16)).to_le_bytes());
        zlib.extend_from_slice(&raw[pos..pos + n]);
        pos += n;
    }
    zlib.extend_from_slice(&adler32(&raw).to_be_bytes());
    chunk(&mut out, b"IDAT", &zlib);
    chunk(&mut out, b"IEND", &[]);
    out
}

fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let mut crc_in = Vec::with_capacity(4 + data.len());
    crc_in.extend_from_slice(kind);
    crc_in.extend_from_slice(data);
    out.extend_from_slice(&crc32(&crc_in).to_be_bytes());
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
        }
    }
    crc ^ 0xFFFF_FFFF
}

fn adler32(data: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for &byte in data {
        a = (a + byte as u32) % 65521;
        b = (b + a) % 65521;
    }
    (b << 16) | a
}

const ACTIVITY_HTML: &str = include_str!("activity.html");

// --- Embedded slider UI ------------------------------------------------------

const HTML: &str = r##"<!DOCTYPE html><html><head><meta charset="utf-8"><style>
*{margin:0;padding:0;box-sizing:border-box}
html,body{background:#26262b;color:#f2f2f4;font-family:-apple-system,BlinkMacSystemFont,'SF Pro Text',sans-serif;-webkit-user-select:none;user-select:none;overflow:hidden}
.wrap{padding:16px 18px 12px}
.head{display:flex;align-items:center;gap:9px;margin-bottom:4px}
.logo{width:22px;height:22px;background:#E24B4A;border-radius:6px;display:flex;align-items:center;justify-content:center}
.name{font-size:14px;font-weight:600}
.pill{margin-left:6px;flex:none;font-size:12px;padding:3px 9px;border-radius:999px;font-weight:600;white-space:nowrap;background:#E24B4A;color:#26262b}
.name{flex:none}
.pill.off{background:rgba(255,255,255,.14);color:#cdcdd1}
.auto{width:24px;height:24px;flex:none;display:flex;align-items:center;justify-content:center;padding:0;border:1px solid rgba(255,255,255,.16);background:transparent;color:#a9a9ad;border-radius:7px;cursor:pointer}
.auto:hover{color:#fff;border-color:rgba(255,255,255,.32)}
.auto.on{background:#E24B4A;border-color:transparent;color:#fff}
.auto svg{display:block}
.act{margin-left:auto}
.auto.on svg{transform-origin:center;animation:rbpulse 1.1s ease-in-out infinite}
@keyframes rbpulse{0%,100%{opacity:1;transform:scale(1)}50%{opacity:.4;transform:scale(.8)}}
.x{margin-left:6px;width:20px;height:20px;flex:none;display:flex;align-items:center;justify-content:center;border:none;background:transparent;color:#8e8e93;font-size:16px;line-height:1;cursor:pointer;border-radius:5px;font-family:inherit}
.x:hover{background:rgba(255,255,255,.12);color:#fff}
.slider{position:relative;height:28px;margin:18px 8px 0}
.track{position:absolute;top:12px;left:0;right:0;height:4px;background:rgba(255,255,255,.15);border-radius:2px}
.fill{position:absolute;top:12px;left:0;height:4px;background:#E24B4A;border-radius:2px}
.tick{position:absolute;top:9px;width:2px;height:10px;margin-left:-1px;border-radius:1px;background:rgba(255,255,255,.28)}
.thumb{position:absolute;top:5px;width:18px;height:18px;margin-left:-9px;background:#fff;border-radius:50%;box-shadow:0 1px 3px rgba(0,0,0,.5)}
.range{position:absolute;top:3px;left:-9px;width:calc(100% + 18px);height:22px;margin:0;opacity:0;cursor:pointer}
.labels{display:flex;justify-content:space-between;margin:7px 2px 0;font-size:10px;color:#8e8e93}
.foot{display:flex;align-items:center;justify-content:space-between;height:18px;margin-top:10px;padding-top:9px;box-sizing:content-box;border-top:1px solid rgba(255,255,255,.09);font-size:11px;color:#a9a9ad}
.more{border:none;background:transparent;padding:0;font:inherit;color:inherit;cursor:pointer}
.more:hover{color:#fff}
.opts{display:none;margin-top:9px;font-size:11px;color:#a9a9ad;color-scheme:dark}
.opts.open{display:block}
.row{display:flex;align-items:center;justify-content:space-between;height:18px;margin-top:6px}
.row label{display:flex;align-items:center;gap:6px;cursor:pointer}
.row input[type=checkbox]{margin:0;accent-color:#E24B4A}
.row select,.row input[type=time],.row button{font:inherit;color:#f2f2f4;background:#3a3a40;border:1px solid rgba(255,255,255,.16);border-radius:5px;padding:0 5px;height:18px}
.row button{margin-left:5px;cursor:pointer}
.row button:hover{border-color:rgba(255,255,255,.32)}
.upd{display:none;border:none;background:transparent;padding:0;font:inherit;font-weight:600;color:#ff7a78;cursor:pointer}
.upd:hover{color:#fff}
</style></head><body><div class="wrap">
<div class="head">
<span class="logo"><svg width="13" height="13" viewBox="0 0 24 24"><polygon points="13 2 3 14 12 14 11 22 21 10 12 10 13 2" fill="#fff"/></svg></span>
<span class="name">Redbull</span>
<button class="auto act" title="Agent activity: what each coding agent is doing" aria-label="Agent activity" onclick="post('activity')">
<svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round" stroke-linejoin="round"><path d="M9 6h12M9 12h12M9 18h12"/><circle cx="4" cy="6" r="1" fill="currentColor"/><circle cx="4" cy="12" r="1" fill="currentColor"/><circle cx="4" cy="18" r="1" fill="currentColor"/></svg></button>
<button class="auto" id="auto" title="Keep awake while coding agents (Claude Code, Codex, Copilot, Gemini, Cursor, Aider, …) are working">
<svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round" stroke-linejoin="round"><polyline points="3 12 7 12 10 5 14 19 17 12 21 12"/></svg></button>
<span class="pill off" id="pill">Off</span>
<button class="x" onclick="post('quit')" title="Quit" aria-label="Quit">&times;</button>
</div>
<div class="slider">
<div class="track"></div><div class="fill" id="fill"></div><div id="ticks"></div>
<div class="thumb" id="thumb"></div>
<input class="range" id="rng" type="range" min="0" max="7" step="1" value="0">
</div>
<div class="labels" id="labels"></div>
<div class="foot">
<button class="more" id="more" aria-expanded="false">Settings &#9656;</button>
<button class="upd" id="upd" title="Open the download page" onclick="post('update')"></button>
</div>
<div class="opts" id="opts">
<div class="row">
<label title="Open Redbull when you log in"><input type="checkbox" id="login">Start at login</label>
<label title="Keep the screen on too. Off: the Mac stays awake but the display may sleep"><input type="checkbox" id="disp">Keep display on</label>
</div>
<div class="row">
<label title="On battery at or under this level, let the Mac sleep; resumes when plugged in"><input type="checkbox" id="batt"><span id="battText">Pause on low battery</span></label>
</div>
<div class="row">
<label title="A notification when an agent session stops after working a minute or more (Auto mode), and after a lid-closed sleep"><input type="checkbox" id="notif">Notify when agents finish</label>
</div>
<div class="row">
<label title="Once a day, ask GitHub whether a newer release exists"><input type="checkbox" id="upchk">Check for updates</label>
<label title="Switch Redbull off and back on from anywhere"><input type="checkbox" id="hot"><span id="hotText">Hotkey</span></label>
</div>
<div class="row" title="Auto mode: how long to stay awake after the last agent goes idle">
<span>After agents stop, stay awake</span>
<select id="grace"><option value="1">1 min</option><option value="5">5 min</option><option value="15">15 min</option><option value="30">30 min</option><option value="60">1 hour</option></select>
</div>
<div class="row" title="Stay awake until a time of day (today, or tomorrow if it has passed)">
<span>Stay awake until</span>
<span><input type="time" id="until" aria-label="Stay awake until"><button id="untilSet">Set</button></span>
</div>
</div>
</div><script>
var LAB=["Off","15m","1h","2h","3h","6h","12h","∞"];
var BOLT_ICON='<svg width="11" height="11" viewBox="0 0 24 24" fill="currentColor" style="vertical-align:-1px"><polygon points="13 2 3 14 12 14 11 22 21 10 12 10 13 2"/></svg>';
var AGENT_ICON='<svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" style="vertical-align:-3px"><rect x="4" y="8" width="16" height="11" rx="3.5"/><path d="M12 8V4.6"/><circle cx="12" cy="3.3" r="1.3" fill="currentColor" stroke="none"/><circle cx="9" cy="13.4" r="1.35" fill="currentColor" stroke="none"/><circle cx="15" cy="13.4" r="1.35" fill="currentColor" stroke="none"/><path d="M2.5 13v3M21.5 13v3"/></svg>';
var rng=document.getElementById('rng'),fill=document.getElementById('fill'),thumb=document.getElementById('thumb'),pill=document.getElementById('pill'),labels=document.getElementById('labels'),ticks=document.getElementById('ticks');
LAB.forEach(function(s,i){var p=i/7*100;var t=document.createElement('div');t.className='tick';t.style.left=p+'%';ticks.appendChild(t);var l=document.createElement('span');l.textContent=s;labels.appendChild(l);});
function post(m){try{window.webkit.messageHandlers.rb.postMessage(m);}catch(e){}}
function paint(v,time){var p=v/7*100;if(time==null||time==='')time=LAB[Math.round(v)];fill.style.width=p+'%';thumb.style.left=p+'%';var off=(v==0);fill.style.opacity=off?0:1;if(off){pill.textContent='Off';pill.className='pill off';}else{var t=(time!=null&&time!=='')?time:LAB[v];pill.innerHTML=BOLT_ICON+' '+t;pill.className='pill';}for(var i=0;i<labels.children.length;i++){labels.children[i].style.color=(i==v)?'#fff':'#8e8e93';}}
rng.addEventListener('input',function(){var v=+rng.value;paint(v);post('set:'+v);});
window.redbullSet=function(v,text){rng.value=v;paint(v,text);};
var autoBtn=document.getElementById('auto'),slider=document.querySelector('.slider');
autoBtn.addEventListener('click',function(){post('auto:'+(autoBtn.classList.contains('on')?0:1));});
window.redbullAuto=function(on,awake,count,text){
  on=!!on;autoBtn.classList.toggle('on',on);
  slider.style.opacity=on?0.35:1;slider.style.pointerEvents=on?'none':'auto';rng.disabled=on;
  if(on){
    if(awake&&count>0){pill.innerHTML=count+' '+AGENT_ICON;pill.className='pill';}
    else{pill.textContent=text;pill.className='pill off';}
  }
};
var loginBox=document.getElementById('login'),upd=document.getElementById('upd');
loginBox.addEventListener('change',function(){post('login:'+(loginBox.checked?1:0));});
window.redbullMeta=function(login,latest){
  loginBox.checked=!!login;
  upd.textContent=latest?('v'+latest+' available \u2197'):'';upd.style.display=latest?'block':'none';
};
var disp=document.getElementById('disp'),batt=document.getElementById('batt'),battText=document.getElementById('battText');
disp.addEventListener('change',function(){post('display:'+(disp.checked?1:0));});
batt.addEventListener('change',function(){post('battery:'+(batt.checked?1:0));});
var more=document.getElementById('more'),opts=document.getElementById('opts'),wrap=document.querySelector('.wrap');
function fit(){post('h:'+Math.ceil(wrap.getBoundingClientRect().height));}
more.addEventListener('click',function(){var open=opts.classList.toggle('open');more.innerHTML='Settings '+(open?'&#9662;':'&#9656;');more.setAttribute('aria-expanded',open);fit();});
var notif=document.getElementById('notif'),upchk=document.getElementById('upchk'),hot=document.getElementById('hot'),hotText=document.getElementById('hotText'),grace=document.getElementById('grace'),until=document.getElementById('until');
notif.addEventListener('change',function(){post('notify:'+(notif.checked?1:0));});
upchk.addEventListener('change',function(){post('updates:'+(upchk.checked?1:0));});
hot.addEventListener('change',function(){post('hotkey:'+(hot.checked?1:0));});
grace.addEventListener('change',function(){post('grace:'+grace.value);});
document.getElementById('untilSet').addEventListener('click',function(){
  if(!until.value)return;var p=until.value.split(':'),n=new Date(),t=new Date(n);
  t.setHours(+p[0],+p[1],0,0);if(t<=n)t.setDate(t.getDate()+1);
  post('for:'+Math.round((t-n)/1000));
});
window.redbullMore=function(notify,updates,hotkey,hotLabel,graceMin){
  notif.checked=!!notify;upchk.checked=!!updates;hot.checked=!!hotkey;hotText.textContent='Hotkey '+hotLabel;
  if(document.activeElement!==grace){
    if(!grace.querySelector('option[value="'+graceMin+'"]')){var o=document.createElement('option');o.value=graceMin;o.textContent=graceMin+' min';grace.appendChild(o);}
    grace.value=graceMin;
  }
};
window.redbullOpts=function(display,pct,defPct,low){
  disp.checked=!!display;batt.checked=pct>0;
  battText.textContent='Pause under '+(pct||defPct)+'% battery';
  if(low){pill.textContent='Low battery';pill.className='pill off';}
};
paint(0);
</script></body></html>"##;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_run_sits_between_the_stops_that_bracket_it() {
        assert_eq!(slider_pos(0), 0.0);
        assert_eq!(slider_pos(15 * 60), 1.0);
        assert_eq!(slider_pos(3600), 2.0);
        assert_eq!(slider_pos(90 * 60), 2.5); // halfway from 1h to 2h
        assert_eq!(slider_pos(12 * 3600), 6.0);
        assert_eq!(slider_pos(24 * 3600), 6.0); // past the last timed stop
    }
}
