// Global hotkey (Control-Option-Command-R) through Carbon's hot-key API: the
// one way to get a system-wide shortcut without asking for Accessibility or
// Input Monitoring permission. Off unless switched on in the settings.

use std::ffi::c_void;
use std::ptr::null_mut;

pub const LABEL: &str = "⌃⌥⌘R";

const KEY_R: u32 = 15; // kVK_ANSI_R
const MODS: u32 = 0x0100 | 0x0800 | 0x1000; // cmdKey | optionKey | controlKey
const CLASS_KEYBOARD: u32 = u32::from_be_bytes(*b"keyb"); // kEventClassKeyboard
const HOT_KEY_PRESSED: u32 = 5; // kEventHotKeyPressed

#[repr(C)]
struct EventTypeSpec {
    class: u32,
    kind: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct EventHotKeyID {
    signature: u32,
    id: u32,
}

/// Called on the main thread, from the app's event loop.
pub type Handler = extern "C" fn(call: *mut c_void, event: *mut c_void, user: *mut c_void) -> i32;

#[link(name = "Carbon", kind = "framework")]
extern "C" {
    fn GetApplicationEventTarget() -> *mut c_void;
    fn InstallEventHandler(
        target: *mut c_void,
        handler: Handler,
        count: usize,
        types: *const EventTypeSpec,
        user: *mut c_void,
        out: *mut *mut c_void,
    ) -> i32;
    fn RegisterEventHotKey(
        code: u32,
        modifiers: u32,
        id: EventHotKeyID,
        target: *mut c_void,
        options: u32,
        out: *mut *mut c_void,
    ) -> i32;
    fn UnregisterEventHotKey(hotkey: *mut c_void) -> i32;
}

/// The registered shortcut; dropping it (or `set(false)`) releases the key.
pub struct HotKey {
    handler: Handler,
    user: *mut c_void,
    installed: bool,
    key: *mut c_void,
}

impl HotKey {
    /// `user` is handed back to `handler` on every press; it must outlive
    /// this value.
    pub fn new(handler: Handler, user: *mut c_void) -> HotKey {
        HotKey { handler, user, installed: false, key: null_mut() }
    }

    pub fn on(&self) -> bool {
        !self.key.is_null()
    }

    /// Returns whether the shortcut is registered afterwards. Registering
    /// fails if another app already owns the combination.
    pub fn set(&mut self, on: bool) -> bool {
        unsafe {
            if !on {
                if self.on() {
                    UnregisterEventHotKey(self.key);
                    self.key = null_mut();
                }
                return false;
            }
            if self.on() {
                return true;
            }
            let target = GetApplicationEventTarget();
            if !self.installed {
                let spec = EventTypeSpec { class: CLASS_KEYBOARD, kind: HOT_KEY_PRESSED };
                let err = InstallEventHandler(target, self.handler, 1, &spec, self.user, null_mut());
                if err != 0 {
                    return false;
                }
                self.installed = true;
            }
            let id = EventHotKeyID { signature: u32::from_be_bytes(*b"rdbl"), id: 1 };
            let mut key = null_mut();
            if RegisterEventHotKey(KEY_R, MODS, id, target, 0, &mut key) == 0 {
                self.key = key;
            }
            self.on()
        }
    }
}

impl Drop for HotKey {
    fn drop(&mut self) {
        self.set(false);
    }
}
