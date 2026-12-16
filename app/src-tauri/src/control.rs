//! Beam control: the assistant clicks and types on the student's PC.
//!
//! Only after a second approval. The student first allows the assistant to
//! see the screen (beam.rs), then separately allows control. The hub passes
//! `beam_input` events on only while the student's control approval stands,
//! and this PC applies them only while its own page said yes (`allow`), so
//! neither side alone can turn control on. Either side can end it at any
//! time; the screen stays shared until the Beam itself stops.
//!
//! Positions are fractions (0 to 1) of the shared screen, the primary monitor,
//! so they do not depend on either PC's resolution or scaling.

use std::sync::Mutex;

use serde::{Deserialize, Serialize};

/// Largest wheel step in one event (10 notches of 120).
const MAX_WHEEL: i32 = 1200;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MouseButton {
    Left,
    Right,
    Middle,
}

/// One mouse or keyboard event from the assistant.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Input {
    /// Move the pointer to (x, y), fractions of the screen.
    Move { x: f32, y: f32 },
    /// Press or release a button at (x, y).
    Button { button: MouseButton, down: bool, x: f32, y: f32 },
    /// Scroll. 120 is one notch; positive `dy` scrolls down, positive `dx` right.
    Wheel { dx: i32, dy: i32 },
    /// Press or release a key, named like the web's `KeyboardEvent.code`
    /// ("KeyA", "Enter", "ShiftLeft"). Only keys in `virtual_key` exist.
    Key { code: String, down: bool },
}

impl Input {
    /// The hub passes on only events that make sense, so a tampered assistant
    /// app cannot send anything else to the student's PC.
    pub fn is_valid(&self) -> bool {
        let on_screen = |v: f32| v.is_finite() && (0.0..=1.0).contains(&v);
        match self {
            Input::Move { x, y } | Input::Button { x, y, .. } => on_screen(*x) && on_screen(*y),
            Input::Wheel { dx, dy } => dx.abs() <= MAX_WHEEL && dy.abs() <= MAX_WHEEL,
            Input::Key { code, .. } => virtual_key(code).is_some(),
        }
    }
}

/// Windows virtual-key code for a `KeyboardEvent.code`, and whether Windows
/// needs the "extended key" flag for it. None for keys we do not send.
pub fn virtual_key(code: &str) -> Option<(u16, bool)> {
    let plain = |vk: u16| Some((vk, false));
    let extended = |vk: u16| Some((vk, true));
    if let Some(letter) = code.strip_prefix("Key") {
        let c = letter.as_bytes();
        return (c.len() == 1 && c[0].is_ascii_uppercase()).then(|| (c[0] as u16, false));
    }
    if let Some(digit) = code.strip_prefix("Digit") {
        let c = digit.as_bytes();
        return (c.len() == 1 && c[0].is_ascii_digit()).then(|| (c[0] as u16, false));
    }
    if let Some(n) = code.strip_prefix("Numpad").and_then(|n| n.parse::<u16>().ok()) {
        return (n <= 9).then(|| (0x60 + n, false));
    }
    if let Some(n) = code.strip_prefix('F').and_then(|n| n.parse::<u16>().ok()) {
        return (1..=12).contains(&n).then(|| (0x6F + n, false));
    }
    match code {
        "Backspace" => plain(0x08),
        "Tab" => plain(0x09),
        "Enter" => plain(0x0D),
        "ShiftLeft" => plain(0xA0),
        "ShiftRight" => plain(0xA1),
        "ControlLeft" => plain(0xA2),
        "ControlRight" => extended(0xA3),
        "AltLeft" => plain(0xA4),
        "AltRight" => extended(0xA5),
        "MetaLeft" => extended(0x5B),
        "MetaRight" => extended(0x5C),
        "ContextMenu" => extended(0x5D),
        "CapsLock" => plain(0x14),
        "Escape" => plain(0x1B),
        "Space" => plain(0x20),
        "PageUp" => extended(0x21),
        "PageDown" => extended(0x22),
        "End" => extended(0x23),
        "Home" => extended(0x24),
        "ArrowLeft" => extended(0x25),
        "ArrowUp" => extended(0x26),
        "ArrowRight" => extended(0x27),
        "ArrowDown" => extended(0x28),
        "Insert" => extended(0x2D),
        "Delete" => extended(0x2E),
        "NumpadMultiply" => plain(0x6A),
        "NumpadAdd" => plain(0x6B),
        "NumpadSubtract" => plain(0x6D),
        "NumpadDecimal" => plain(0x6E),
        "NumpadDivide" => extended(0x6F),
        "NumpadEnter" => extended(0x0D),
        "NumLock" => extended(0x90),
        "Semicolon" => plain(0xBA),
        "Equal" => plain(0xBB),
        "Comma" => plain(0xBC),
        "Minus" => plain(0xBD),
        "Period" => plain(0xBE),
        "Slash" => plain(0xBF),
        "Backquote" => plain(0xC0),
        "BracketLeft" => plain(0xDB),
        "Backslash" => plain(0xDC),
        "BracketRight" => plain(0xDD),
        "Quote" => plain(0xDE),
        "IntlBackslash" => plain(0xE2),
        _ => None,
    }
}

/// The hub connection control is allowed on, and what the assistant is
/// holding down, so it can all be let go when control ends.
struct State {
    conn: Option<u64>,
    /// Keys held down: (virtual key, extended). A handful at most.
    keys: Vec<(u16, bool)>,
    buttons: Vec<MouseButton>,
}

static STATE: Mutex<State> = Mutex::new(State { conn: None, keys: Vec::new(), buttons: Vec::new() });

fn state() -> std::sync::MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

/// The student allowed control: apply input that arrives on hub connection `conn`.
pub fn allow(conn: u64) {
    let mut s = state();
    release_all(&mut s);
    s.conn = Some(conn);
}

/// Control ended: apply no more input, and let go of anything still held.
pub fn stop() {
    let mut s = state();
    release_all(&mut s);
    s.conn = None;
}

/// Connection `conn` closed: if control was on it, end it.
pub fn stop_if(conn: u64) {
    let mut s = state();
    if s.conn == Some(conn) {
        release_all(&mut s);
        s.conn = None;
    }
}

/// A message from the hub on connection `conn`. Returns true if it was a
/// `beam_input` (applied or not), which the page does not need to see.
pub fn handle_from_hub(conn: u64, text: &str) -> bool {
    // Cheap test first: almost every message is something else.
    if !text.contains("\"beam_input\"") {
        return false;
    }
    #[derive(Deserialize)]
    struct Wrapped {
        #[serde(rename = "type")]
        kind: String,
        input: Input,
    }
    let Ok(Wrapped { kind, input }) = serde_json::from_str::<Wrapped>(text) else { return false };
    if kind != "beam_input" {
        return false;
    }
    let mut s = state();
    if s.conn == Some(conn) && input.is_valid() {
        apply(&mut s, &input);
    }
    true
}

/// Note what is held, then send the event to Windows.
fn apply(s: &mut State, input: &Input) {
    match input {
        // A release is always sent, even of something pressed before
        // control started, so nothing stays stuck.
        Input::Button { button, down, .. } => {
            s.buttons.retain(|b| b != button);
            if *down {
                s.buttons.push(*button);
            }
        }
        Input::Key { code, down } => {
            if let Some(key) = virtual_key(code) {
                s.keys.retain(|k| *k != key);
                if *down {
                    s.keys.push(key);
                }
            }
        }
        _ => {}
    }
    os::send(input);
}

fn release_all(s: &mut State) {
    for (vk, ext) in s.keys.drain(..) {
        os::key(vk, ext, false);
    }
    for button in s.buttons.drain(..) {
        os::button(button, false);
    }
}

#[cfg(all(windows, not(test)))]
mod os {
    use super::{Input, MouseButton};
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, MAPVK_VK_TO_VSC,
        MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN,
        MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_WHEEL, MOUSEINPUT,
        MapVirtualKeyW, SendInput,
    };

    /// Without MOUSEEVENTF_VIRTUALDESK, absolute positions 0 to 65535 cover
    /// the primary monitor: the one beam.rs shares.
    fn absolute(v: f32) -> i32 {
        (v.clamp(0.0, 1.0) * 65535.0).round() as i32
    }

    fn mouse(dx: i32, dy: i32, data: i32, flags: u32) -> INPUT {
        INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 { mi: MOUSEINPUT { dx, dy, mouseData: data as u32, dwFlags: flags, time: 0, dwExtraInfo: 0 } },
        }
    }

    fn move_to(x: f32, y: f32) -> INPUT {
        mouse(absolute(x), absolute(y), 0, MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE)
    }

    fn button_flag(button: MouseButton, down: bool) -> u32 {
        match (button, down) {
            (MouseButton::Left, true) => MOUSEEVENTF_LEFTDOWN,
            (MouseButton::Left, false) => MOUSEEVENTF_LEFTUP,
            (MouseButton::Right, true) => MOUSEEVENTF_RIGHTDOWN,
            (MouseButton::Right, false) => MOUSEEVENTF_RIGHTUP,
            (MouseButton::Middle, true) => MOUSEEVENTF_MIDDLEDOWN,
            (MouseButton::Middle, false) => MOUSEEVENTF_MIDDLEUP,
        }
    }

    fn send_all(inputs: &[INPUT]) {
        // SAFETY: `inputs` is a valid slice of fully initialised INPUT structs,
        // and the size passed is that of one INPUT, as SendInput requires.
        let sent = unsafe { SendInput(inputs.len() as u32, inputs.as_ptr(), size_of::<INPUT>() as i32) };
        if sent as usize != inputs.len() {
            // e.g. a Windows admin prompt (UAC) has the focus: Windows blocks
            // input from normal apps there, by design.
            eprintln!("beam control: Windows accepted {sent} of {} input events", inputs.len());
        }
    }

    pub fn button(button: MouseButton, down: bool) {
        send_all(&[mouse(0, 0, 0, button_flag(button, down))]);
    }

    pub fn key(vk: u16, extended: bool, down: bool) {
        // SAFETY: MapVirtualKeyW only reads its two integer arguments.
        let scan = unsafe { MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC) } as u16;
        let mut flags = if down { 0 } else { KEYEVENTF_KEYUP };
        if extended {
            flags |= KEYEVENTF_EXTENDEDKEY;
        }
        send_all(&[INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: vk, wScan: scan, dwFlags: flags, time: 0, dwExtraInfo: 0 } },
        }]);
    }

    pub fn send(input: &Input) {
        match input {
            Input::Move { x, y } => send_all(&[move_to(*x, *y)]),
            // Move first, so the click lands where the assistant clicked.
            Input::Button { button, down, x, y } => {
                send_all(&[move_to(*x, *y), mouse(0, 0, 0, button_flag(*button, *down))]);
            }
            Input::Wheel { dx, dy } => {
                let mut events = Vec::new();
                // Windows counts a positive vertical wheel as scrolling up.
                if *dy != 0 {
                    events.push(mouse(0, 0, -dy, MOUSEEVENTF_WHEEL));
                }
                if *dx != 0 {
                    events.push(mouse(0, 0, *dx, MOUSEEVENTF_HWHEEL));
                }
                send_all(&events);
            }
            Input::Key { code, down } => {
                if let Some((vk, extended)) = super::virtual_key(code) {
                    key(vk, extended, *down);
                }
            }
        }
    }
}

/// Mercusoar only runs on Windows; elsewhere control does nothing. Tests use
/// this too, so running them never presses keys on the PC.
#[cfg(any(not(windows), test))]
mod os {
    use super::{Input, MouseButton};
    pub fn button(_: MouseButton, _: bool) {}
    pub fn key(_: u16, _: bool, _: bool) {}
    pub fn send(_: &Input) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(json: &str) -> Input {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn events_read_the_way_the_page_writes_them() {
        assert_eq!(parse(r#"{"kind":"move","x":0.5,"y":0.25}"#), Input::Move { x: 0.5, y: 0.25 });
        assert_eq!(
            parse(r#"{"kind":"button","button":"right","down":true,"x":0,"y":1}"#),
            Input::Button { button: MouseButton::Right, down: true, x: 0.0, y: 1.0 }
        );
        assert_eq!(parse(r#"{"kind":"wheel","dx":0,"dy":120}"#), Input::Wheel { dx: 0, dy: 120 });
        assert_eq!(parse(r#"{"kind":"key","code":"KeyA","down":false}"#), Input::Key { code: "KeyA".into(), down: false });
        assert!(serde_json::from_str::<Input>(r#"{"kind":"run","command":"calc"}"#).is_err());
    }

    #[test]
    fn only_sensible_events_are_valid() {
        assert!(Input::Move { x: 0.0, y: 1.0 }.is_valid());
        assert!(!Input::Move { x: 1.5, y: 0.5 }.is_valid(), "off the screen");
        assert!(!Input::Move { x: f32::NAN, y: 0.5 }.is_valid());
        assert!(!Input::Button { button: MouseButton::Left, down: true, x: -0.1, y: 0.5 }.is_valid());
        assert!(Input::Wheel { dx: 0, dy: -240 }.is_valid());
        assert!(!Input::Wheel { dx: 0, dy: 100_000 }.is_valid());
        assert!(Input::Key { code: "Enter".into(), down: true }.is_valid());
        assert!(!Input::Key { code: "LaunchApp1".into(), down: true }.is_valid());
        assert!(!Input::Key { code: "Keyé".into(), down: true }.is_valid());
    }

    #[test]
    fn keys_map_to_windows_virtual_keys() {
        assert_eq!(virtual_key("KeyA"), Some((0x41, false)));
        assert_eq!(virtual_key("KeyZ"), Some((0x5A, false)));
        assert_eq!(virtual_key("Digit0"), Some((0x30, false)));
        assert_eq!(virtual_key("Numpad7"), Some((0x67, false)));
        assert_eq!(virtual_key("F1"), Some((0x70, false)));
        assert_eq!(virtual_key("F12"), Some((0x7B, false)));
        assert_eq!(virtual_key("ArrowLeft"), Some((0x25, true)));
        assert_eq!(virtual_key("ControlLeft"), Some((0xA2, false)));
        assert_eq!(virtual_key("Semicolon"), Some((0xBA, false)));
        for bad in ["Key", "KeyAB", "Keya", "Digit10", "F0", "F13", "Numpad10", "Fn", ""] {
            assert_eq!(virtual_key(bad), None, "{bad}");
        }
    }

    // Only this test touches the shared STATE, so its steps run in order.
    // Its connection ids are far above any the network tests open (which
    // call stop_if when they close).
    #[test]
    fn input_is_applied_only_on_the_allowed_connection() {
        const MINE: u64 = u64::MAX - 1;
        const OTHER: u64 = u64::MAX - 2;
        let key = r#"{"type":"beam_input","input":{"kind":"key","code":"ShiftLeft","down":true}}"#;
        let other = r#"{"type":"my_flare","flare":null}"#;
        assert_eq!(state().conn, None);
        // Before the student allows control, input is swallowed, not applied.
        assert!(handle_from_hub(MINE, key));
        assert!(state().keys.is_empty());
        assert!(!handle_from_hub(MINE, other), "other messages go to the page");

        allow(MINE);
        assert!(handle_from_hub(MINE, key));
        assert!(handle_from_hub(MINE, key), "a repeated key-down is held once");
        assert_eq!(state().keys, [(0xA0, false)], "held keys are tracked");
        assert!(handle_from_hub(OTHER, &key.replace("ShiftLeft", "KeyQ")));
        assert_eq!(state().keys.len(), 1, "another connection is ignored");

        stop_if(OTHER);
        assert_eq!(state().conn, Some(MINE), "closing another connection changes nothing");
        stop_if(MINE);
        assert_eq!(state().conn, None);
        assert!(state().keys.is_empty(), "held keys are let go");
    }
}
