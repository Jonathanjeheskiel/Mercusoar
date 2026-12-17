//! Keyboard lock on the assistant PC while it controls a student's PC.
//!
//! While locked, every key goes to the student's PC and does nothing here:
//! the Windows key opens the Start menu there, Alt+Tab switches windows there.
//! A web page never sees such keys, because Windows acts on them first, so
//! this uses a low-level keyboard hook, like other remote desktop apps do.
//!
//! **Tapping Alt** (pressed and let go with no other key) leaves the lock, and
//! enters it again. Alt with another key is an ordinary shortcut and goes to
//! whichever PC has the keyboard.
//!
//! The hook exists only while the student allows control (`start` to `stop`),
//! and looks at keys only while the Mercusoar window is in front. Keys are
//! passed on at once and never stored. Ctrl+Alt+Del always stays on this PC:
//! Windows lets no app have it.

use std::sync::{Mutex, MutexGuard};

use serde_json::json;

use crate::client;

/// `KeyboardEvent.code` names of the keys control.rs can press, apart from the
/// letters, digits, F keys and number pad keys, which `code_of` works out.
const CODES: [&str; 43] = [
    "Backspace", "Tab", "ShiftLeft", "ShiftRight", "ControlLeft", "ControlRight", "AltLeft", "AltRight", "MetaLeft",
    "MetaRight", "ContextMenu", "CapsLock", "Escape", "Space", "PageUp", "PageDown", "End", "Home", "ArrowLeft",
    "ArrowUp", "ArrowRight", "ArrowDown", "Insert", "Delete", "NumpadMultiply", "NumpadAdd", "NumpadSubtract",
    "NumpadDecimal", "NumpadDivide", "NumLock", "Semicolon", "Equal", "Comma", "Minus", "Period", "Slash", "Backquote",
    "BracketLeft", "Backslash", "BracketRight", "Quote", "IntlBackslash", "Enter",
];

/// The name of a key Windows reports, or None for keys that stay on this PC
/// (volume, brightness and other keys control.rs does not know).
fn code_of(vk: u16, extended: bool) -> Option<String> {
    match (vk, extended) {
        (0x41..=0x5A, _) => return Some(format!("Key{}", vk as u8 as char)),
        (0x30..=0x39, _) => return Some(format!("Digit{}", vk as u8 as char)),
        (0x60..=0x69, _) => return Some(format!("Numpad{}", vk - 0x60)),
        (0x70..=0x7B, _) => return Some(format!("F{}", vk - 0x6F)),
        (0x0D, true) => return Some("NumpadEnter".into()),
        // The number pad with Num Lock off reports these without "extended".
        (0x21..=0x28 | 0x2D | 0x2E | 0x0C, false) => {
            let key = match vk {
                0x2D => "Numpad0",
                0x23 => "Numpad1",
                0x28 => "Numpad2",
                0x22 => "Numpad3",
                0x25 => "Numpad4",
                0x0C => "Numpad5",
                0x27 => "Numpad6",
                0x24 => "Numpad7",
                0x26 => "Numpad8",
                0x21 => "Numpad9",
                _ => "NumpadDecimal",
            };
            return Some(key.into());
        }
        _ => {}
    }
    let found = CODES.iter().find(|code| crate::control::virtual_key(code).is_some_and(|(v, _)| v == vk));
    found.map(|code| code.to_string())
}

/// Alt, while it is held down.
#[derive(Clone, Debug, PartialEq)]
enum Alt {
    Up,
    /// Pressed, nothing else yet: letting go now counts as a tap.
    Alone(String),
    /// Used with another key.
    Combined(String),
}

/// What the lock decides, apart from Windows so it can be tested.
struct Lock {
    locked: bool,
    alt: Alt,
    /// Keys the student's PC was told are down.
    held: Vec<String>,
}

impl Lock {
    const fn new() -> Lock {
        Lock { locked: false, alt: Alt::Up, held: Vec::new() }
    }

    /// One key event. Calls `send` for what the student's PC should do.
    /// Returns true if this PC must not act on it.
    fn key(&mut self, code: Option<String>, down: bool, send: &mut dyn FnMut(&str, bool)) -> bool {
        let Some(code) = code else { return false };
        let is_alt = code == "AltLeft" || code == "AltRight";
        if !self.locked {
            match (&self.alt, is_alt, down) {
                (Alt::Up, true, true) => self.alt = Alt::Alone(code),
                (Alt::Alone(_), true, false) => {
                    self.alt = Alt::Up;
                    self.locked = true;
                }
                (_, true, false) => self.alt = Alt::Up,
                (Alt::Alone(alt), false, true) => self.alt = Alt::Combined(alt.clone()),
                _ => {}
            }
            return false;
        }
        match (is_alt, down) {
            (true, true) => {
                if self.alt == Alt::Up {
                    self.alt = Alt::Alone(code);
                }
                true
            }
            (true, false) => match std::mem::replace(&mut self.alt, Alt::Up) {
                Alt::Alone(_) => {
                    self.unlock(send);
                    true
                }
                Alt::Combined(_) => {
                    self.let_go(&code, send);
                    true
                }
                Alt::Up => false, // pressed before the lock: this PC needs to see it go
            },
            (false, true) => {
                if let Alt::Alone(alt) = self.alt.clone() {
                    self.press(&alt, send);
                    self.alt = Alt::Combined(alt);
                }
                self.press(&code, send);
                true
            }
            (false, false) => self.let_go(&code, send),
        }
    }

    fn press(&mut self, code: &str, send: &mut dyn FnMut(&str, bool)) {
        if !self.held.iter().any(|c| c == code) {
            self.held.push(code.into());
        }
        send(code, true); // also when repeated, so holding a key repeats there
    }

    /// Returns false if the key was not pressed during the lock.
    fn let_go(&mut self, code: &str, send: &mut dyn FnMut(&str, bool)) -> bool {
        let Some(i) = self.held.iter().position(|c| c == code) else { return false };
        self.held.remove(i);
        send(code, false);
        true
    }

    /// Give the keyboard back to this PC, with nothing left pressed on the other.
    fn unlock(&mut self, send: &mut dyn FnMut(&str, bool)) {
        self.locked = false;
        self.alt = Alt::Up;
        for code in self.held.drain(..) {
            send(&code, false);
        }
    }
}

/// One control session on this PC.
struct Session {
    /// Hub connection and Flare the keys are for.
    conn: u64,
    flare: u64,
    /// The Mercusoar window (an HWND, as a number so it can be shared).
    window: isize,
    /// Thread that runs the hook.
    thread: u32,
    lock: Lock,
    /// Tells the page whether the keyboard is locked.
    on_change: Box<dyn Fn(bool) + Send>,
}

static SESSION: Mutex<Option<Session>> = Mutex::new(None);

fn session() -> MutexGuard<'static, Option<Session>> {
    SESSION.lock().unwrap_or_else(|e| e.into_inner())
}

impl Session {
    /// Run `change` on the lock, send the keys it asks for, and tell the page
    /// if the lock changed.
    fn update<R>(&mut self, change: impl FnOnce(&mut Lock, &mut dyn FnMut(&str, bool)) -> R) -> R {
        let before = self.lock.locked;
        let (conn, flare) = (self.conn, self.flare);
        let result = change(&mut self.lock, &mut |code, down| {
            let input = json!({ "kind": "key", "code": code, "down": down });
            client::send(conn, json!({ "type": "beam_input", "id": flare, "input": input }).to_string());
        });
        if self.lock.locked != before {
            (self.on_change)(self.lock.locked);
        }
        result
    }
}

/// Control of the student with Flare `flare` began: lock the keyboard of
/// `window` to it, over hub connection `conn`.
pub fn start(conn: u64, flare: u64, window: isize, on_change: impl Fn(bool) + Send + 'static) -> Result<(), String> {
    stop();
    let thread = os::start()?;
    let mut lock = Lock::new();
    lock.locked = true;
    on_change(true);
    *session() = Some(Session { conn, flare, window, thread, lock, on_change: Box::new(on_change) });
    Ok(())
}

/// The page asks to lock (the picture was clicked) or unlock (something else was).
pub fn set(locked: bool) {
    if let Some(s) = session().as_mut() {
        s.update(|lock, send| if locked { lock.locked = true } else { lock.unlock(send) });
    }
}

/// Control ended: the keyboard works normally again.
pub fn stop() {
    let ended = session().take();
    if let Some(mut s) = ended {
        s.update(|lock, send| lock.unlock(send));
        os::stop(s.thread);
    }
}

/// A key event from the hook. True if this PC must not act on it.
#[cfg_attr(test, allow(dead_code))]
fn on_key(vk: u16, extended: bool, down: bool, front: isize) -> bool {
    let mut session = session();
    let Some(s) = session.as_mut() else { return false };
    if front != s.window || !client::is_open(s.conn) {
        // Another window is in front, or the hub is gone: never hold on to
        // the keyboard then.
        s.update(|lock, send| lock.unlock(send));
        return false;
    }
    s.update(|lock, send| lock.key(code_of(vk, extended), down, send))
}

#[cfg(all(windows, not(test)))]
mod os {
    use std::ptr::{null, null_mut};
    use std::sync::mpsc;

    use windows_sys::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::System::Threading::GetCurrentThreadId;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, GetForegroundWindow, GetMessageW, HC_ACTION, KBDLLHOOKSTRUCT, LLKHF_EXTENDED, LLKHF_INJECTED, MSG,
        PM_NOREMOVE, PeekMessageW, PostThreadMessageW, SetWindowsHookExW, UnhookWindowsHookEx, WH_KEYBOARD_LL, WM_KEYDOWN,
        WM_QUIT, WM_SYSKEYDOWN,
    };

    /// Install the hook on a thread of its own, which Windows needs to have a
    /// message loop. Returns the thread's id.
    pub fn start() -> Result<u32, String> {
        let (ready, started) = mpsc::channel();
        std::thread::spawn(move || {
            // SAFETY: plain Win32 calls with valid pointers to local values.
            // `hook` stays loaded as long as the app, and the hook is removed
            // by the thread that installed it.
            unsafe {
                let mut msg: MSG = std::mem::zeroed();
                // Makes the message queue, so that `stop` can reach it.
                PeekMessageW(&mut msg, null_mut(), 0, 0, PM_NOREMOVE);
                let handle = SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook), GetModuleHandleW(null()), 0);
                if handle.is_null() {
                    let _ = ready.send(Err(format!("could not lock the keyboard: {}", std::io::Error::last_os_error())));
                    return;
                }
                let _ = ready.send(Ok(GetCurrentThreadId()));
                // Windows calls `hook` inside GetMessageW. Ends on WM_QUIT.
                while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {}
                UnhookWindowsHookEx(handle);
            }
        });
        started.recv().map_err(|_| "could not lock the keyboard".to_string())?
    }

    pub fn stop(thread: u32) {
        // SAFETY: only posts a message; a thread that is gone makes it fail.
        unsafe { PostThreadMessageW(thread, WM_QUIT, 0, 0) };
    }

    unsafe extern "system" fn hook(action: i32, message: WPARAM, data: LPARAM) -> LRESULT {
        if action == HC_ACTION as i32 {
            // SAFETY: for HC_ACTION, Windows passes a valid KBDLLHOOKSTRUCT.
            let key = unsafe { &*(data as *const KBDLLHOOKSTRUCT) };
            // Keys pressed by programs are not the assistant's. On one laptop
            // they include the ones control.rs presses for this very lock.
            if key.flags & LLKHF_INJECTED == 0 {
                let down = matches!(message as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
                // SAFETY: GetForegroundWindow takes nothing and only returns a handle.
                let front = unsafe { GetForegroundWindow() } as isize;
                if super::on_key(key.vkCode as u16, key.flags & LLKHF_EXTENDED != 0, down, front) {
                    return 1;
                }
            }
        }
        // SAFETY: passes on exactly what Windows gave us.
        unsafe { CallNextHookEx(null_mut(), action, message, data) }
    }
}

/// Elsewhere, and in tests, there is no hook.
#[cfg(any(not(windows), test))]
mod os {
    pub fn start() -> Result<u32, String> {
        Err("the keyboard lock only works on Windows".into())
    }
    pub fn stop(_: u32) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Presses keys ("+KeyA" down, "-KeyA" up) and returns what the student's
    /// PC gets, with the keys this PC acts on itself in brackets.
    fn type_keys(lock: &mut Lock, keys: &str) -> String {
        let mut out: Vec<String> = Vec::new();
        for key in keys.split(' ') {
            let (down, code) = (key.starts_with('+'), key[1..].to_string());
            let mark = |down: bool| if down { '+' } else { '-' };
            let swallowed = lock.key(Some(code), down, &mut |code, down| out.push(format!("{}{code}", mark(down))));
            if !swallowed {
                out.push(format!("({key})"));
            }
        }
        out.join(" ")
    }

    fn locked() -> Lock {
        Lock { locked: true, ..Lock::new() }
    }

    #[test]
    fn locked_keys_go_to_the_student_only() {
        let mut lock = locked();
        assert_eq!(type_keys(&mut lock, "+MetaLeft -MetaLeft"), "+MetaLeft -MetaLeft");
        assert_eq!(type_keys(&mut lock, "+MetaLeft +KeyR -KeyR -MetaLeft"), "+MetaLeft +KeyR -KeyR -MetaLeft");
        assert_eq!(type_keys(&mut lock, "+KeyA +KeyA -KeyA"), "+KeyA +KeyA -KeyA", "a held key repeats");
        assert!(lock.locked);
        assert!(!lock.key(None, true, &mut |_, _| panic!("volume keys stay here")));
    }

    #[test]
    fn tapping_alt_leaves_and_enters() {
        let mut lock = locked();
        assert_eq!(type_keys(&mut lock, "+AltLeft +AltLeft -AltLeft"), "", "neither PC sees the tap");
        assert!(!lock.locked);
        assert_eq!(type_keys(&mut lock, "+MetaLeft -MetaLeft"), "(+MetaLeft) (-MetaLeft)");
        assert_eq!(type_keys(&mut lock, "+AltRight -AltRight"), "(+AltRight) (-AltRight)");
        assert!(lock.locked);
        assert_eq!(type_keys(&mut lock, "+KeyA -KeyA"), "+KeyA -KeyA");
    }

    #[test]
    fn alt_with_another_key_is_a_shortcut() {
        let mut lock = locked();
        assert_eq!(type_keys(&mut lock, "+AltLeft +Tab -Tab +Tab -Tab -AltLeft"), "+AltLeft +Tab -Tab +Tab -Tab -AltLeft");
        assert!(lock.locked);
        lock.locked = false;
        assert_eq!(type_keys(&mut lock, "+AltLeft +Tab -Tab -AltLeft"), "(+AltLeft) (+Tab) (-Tab) (-AltLeft)");
        assert!(!lock.locked, "Alt+Tab here does not lock");
    }

    #[test]
    fn nothing_stays_pressed_on_either_pc() {
        let mut lock = locked();
        assert_eq!(type_keys(&mut lock, "+ControlLeft +AltLeft -AltLeft"), "+ControlLeft -ControlLeft");
        assert!(!lock.locked);
        assert_eq!(type_keys(&mut lock, "-ControlLeft"), "(-ControlLeft)");
        // Shift went down here before the lock, so this PC also sees it go up.
        lock.locked = true;
        assert_eq!(type_keys(&mut lock, "-ShiftLeft"), "(-ShiftLeft)");
    }

    #[test]
    fn every_key_goes_there_and_back() {
        let letters = ('A'..='Z').map(|c| format!("Key{c}"));
        let digits = (0..=9).flat_map(|n| [format!("Digit{n}"), format!("Numpad{n}")]);
        let functions = (1..=12).map(|n| format!("F{n}"));
        for code in letters.chain(digits).chain(functions).chain(CODES.map(String::from)) {
            let (vk, extended) = crate::control::virtual_key(&code).unwrap_or_else(|| panic!("{code}"));
            assert_eq!(code_of(vk, extended).as_deref(), Some(code.as_str()));
        }
        assert_eq!(code_of(0xA1, true).as_deref(), Some("ShiftRight"), "Windows marks right Shift as extended");
        assert_eq!(code_of(0x24, false).as_deref(), Some("Numpad7"), "Num Lock off");
        assert_eq!(code_of(0xAF, false), None, "volume up");
    }
}
