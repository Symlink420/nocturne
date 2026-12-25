//! Shortcuts that work while another window is in front. Windows delivers them
//! to one sleeping thread, so they cost nothing until pressed.
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use serde_json::{json, Value};
use std::sync::mpsc::Sender;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Action {
    PlayPause,
    Next,
    Previous,
    VolumeUp,
    VolumeDown,
    Like,
}

/// (action, name in the file, label on screen, default shortcut, media key)
pub const ACTIONS: [(Action, &str, &str, &str, u32); 6] = [
    (Action::PlayPause, "play_pause", "Play / pause", "ctrl+alt+space", 0xB3),
    (Action::Next, "next", "Next song", "ctrl+alt+right", 0xB0),
    (Action::Previous, "previous", "Previous song", "ctrl+alt+left", 0xB1),
    (Action::VolumeUp, "volume_up", "Volume up", "ctrl+alt+up", 0),
    (Action::VolumeDown, "volume_down", "Volume down", "ctrl+alt+down", 0),
    (Action::Like, "like", "Like the song", "", 0),
];

const ALT: u32 = 1;
const CTRL: u32 = 2;
const SHIFT: u32 = 4;

const NAMES: [(&str, u32); 11] = [
    ("space", 0x20),
    ("pageup", 0x21),
    ("pagedown", 0x22),
    ("end", 0x23),
    ("home", 0x24),
    ("left", 0x25),
    ("up", 0x26),
    ("right", 0x27),
    ("down", 0x28),
    ("insert", 0x2D),
    ("delete", 0x2E),
];

/// "ctrl+alt+right" to Windows' (modifiers, virtual key).
pub fn parse(text: &str) -> Option<(u32, u32)> {
    let (mut mods, mut key) = (0, None);
    for part in text.to_lowercase().split('+').map(str::trim) {
        match part {
            "ctrl" => mods |= CTRL,
            "alt" => mods |= ALT,
            "shift" => mods |= SHIFT,
            name => {
                let named = NAMES.iter().find(|(n, _)| *n == name).map(|(_, k)| *k);
                let function = name.strip_prefix('f').and_then(|n| n.parse::<u32>().ok()).filter(|n| (1..=24).contains(n));
                let single = name.chars().next().filter(|c| name.len() == 1 && c.is_ascii_alphanumeric());
                key = Some(named.or(function.map(|n| 0x6F + n)).or(single.map(|c| c.to_ascii_uppercase() as u32))?);
            }
        }
    }
    let key = key?;
    // A plain letter would be taken away from every other program.
    let function_key = (0x70..=0x87).contains(&key);
    (mods & (CTRL | ALT) != 0 || function_key).then_some((mods, key))
}

/// The text for a key press made inside the app, if it can be a shortcut.
pub fn describe(key: KeyEvent) -> Option<String> {
    let name = match key.code {
        KeyCode::Char(' ') => "space".to_string(),
        KeyCode::Char(c) if c.is_ascii_alphanumeric() => c.to_ascii_lowercase().to_string(),
        KeyCode::F(n) => format!("f{n}"),
        other => {
            let name = format!("{other:?}").to_lowercase();
            NAMES.iter().find(|(n, _)| *n == name)?.0.to_string()
        }
    };
    let mut text = String::new();
    for (held, word) in [(KeyModifiers::CONTROL, "ctrl+"), (KeyModifiers::ALT, "alt+"), (KeyModifiers::SHIFT, "shift+")] {
        if key.modifiers.contains(held) {
            text.push_str(word);
        }
    }
    text.push_str(&name);
    parse(&text).map(|_| text)
}

/// The shortcut of each action, in the order of `ACTIONS` ("" means none).
#[derive(Clone, PartialEq, Debug)]
pub struct Bindings(pub Vec<String>);

impl Default for Bindings {
    fn default() -> Self {
        Self(ACTIONS.iter().map(|a| a.3.to_string()).collect())
    }
}

impl Bindings {
    fn file() -> std::path::PathBuf {
        crate::auth::data_dir().join("keys.json")
    }

    pub fn load() -> Self {
        let saved: Value = std::fs::read_to_string(Self::file())
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
        Self(ACTIONS.iter().map(|a| saved[a.1].as_str().unwrap_or(a.3).to_string()).collect())
    }

    pub fn save(&self) {
        let all: serde_json::Map<String, Value> =
            ACTIONS.iter().zip(&self.0).map(|(a, k)| (a.1.to_string(), json!(k))).collect();
        let _ = std::fs::create_dir_all(crate::auth::data_dir());
        let _ = std::fs::write(Self::file(), Value::Object(all).to_string());
    }

    /// Give `action` this shortcut, taking it away from any other action.
    pub fn set(&mut self, action: usize, text: String) {
        for other in &mut self.0 {
            if !text.is_empty() && *other == text {
                other.clear();
            }
        }
        self.0[action] = text;
    }
}

/// Handle to the listening thread.
pub struct Hotkeys {
    thread: u32,
    commands: Sender<Option<Bindings>>,
}

impl Hotkeys {
    /// Change what is registered; `None` releases everything for a moment.
    pub fn apply(&self, bindings: Option<Bindings>) {
        if self.commands.send(bindings).is_ok() {
            os::wake(self.thread);
        }
    }
}

#[cfg(windows)]
pub fn listen(pressed: Sender<Action>, taken: Sender<Vec<usize>>) -> Option<Hotkeys> {
    os::listen(pressed, taken)
}

#[cfg(not(windows))]
pub fn listen(_: Sender<Action>, _: Sender<Vec<usize>>) -> Option<Hotkeys> {
    None
}

#[cfg(windows)]
mod os {
    use super::*;
    use std::{ffi::c_void, sync::mpsc::channel, thread};

    #[repr(C)]
    struct Message {
        window: *mut c_void,
        message: u32,
        wparam: usize,
        lparam: isize,
        time: u32,
        x: i32,
        y: i32,
    }

    const WM_HOTKEY: u32 = 0x0312;
    const WM_APP: u32 = 0x8000;
    const NO_REPEAT: u32 = 0x4000;

    #[link(name = "user32")]
    extern "system" {
        fn RegisterHotKey(window: *mut c_void, id: i32, mods: u32, key: u32) -> i32;
        fn UnregisterHotKey(window: *mut c_void, id: i32) -> i32;
        fn GetMessageW(out: *mut Message, window: *mut c_void, low: u32, high: u32) -> i32;
        fn PeekMessageW(out: *mut Message, window: *mut c_void, low: u32, high: u32, remove: u32) -> i32;
        fn PostThreadMessageW(thread: u32, message: u32, wparam: usize, lparam: isize) -> i32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentThreadId() -> u32;
    }

    pub fn wake(thread: u32) {
        // SAFETY: posting a message with no pointers in it.
        unsafe { PostThreadMessageW(thread, WM_APP, 0, 0) };
    }

    /// Ids 0..n are the chosen shortcuts, 100.. the media keys.
    fn register(bindings: Option<&Bindings>) -> Vec<usize> {
        let mut taken = Vec::new();
        for (i, action) in ACTIONS.iter().enumerate() {
            // SAFETY: plain values; a null window means "this thread".
            unsafe {
                UnregisterHotKey(std::ptr::null_mut(), i as i32);
                UnregisterHotKey(std::ptr::null_mut(), 100 + i as i32);
                let Some(b) = bindings else { continue };
                if let Some((mods, key)) = parse(&b.0[i]) {
                    if RegisterHotKey(std::ptr::null_mut(), i as i32, mods | NO_REPEAT, key) == 0 {
                        taken.push(i);
                    }
                }
                if action.4 != 0 {
                    RegisterHotKey(std::ptr::null_mut(), 100 + i as i32, NO_REPEAT, action.4);
                }
            }
        }
        taken
    }

    pub fn listen(pressed: Sender<Action>, taken: Sender<Vec<usize>>) -> Option<Hotkeys> {
        let (commands, inbox) = channel::<Option<Bindings>>();
        let (ready, id) = channel();
        thread::spawn(move || {
            let mut m = Message { window: std::ptr::null_mut(), message: 0, wparam: 0, lparam: 0, time: 0, x: 0, y: 0 };
            // SAFETY: `m` is a valid MSG; peeking first creates the message queue.
            unsafe {
                PeekMessageW(&mut m, std::ptr::null_mut(), 0, 0, 0);
                let _ = ready.send(GetCurrentThreadId());
                while GetMessageW(&mut m, std::ptr::null_mut(), 0, 0) > 0 {
                    if m.message == WM_HOTKEY {
                        if let Some(a) = ACTIONS.get(m.wparam % 100) {
                            if pressed.send(a.0).is_err() {
                                break;
                            }
                        }
                    } else if m.message == WM_APP {
                        while let Ok(bindings) = inbox.try_recv() {
                            let _ = taken.send(register(bindings.as_ref()));
                        }
                    }
                }
            }
        });
        Some(Hotkeys { thread: id.recv().ok()?, commands })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_and_writes_shortcuts() {
        assert_eq!(parse("ctrl+alt+right"), Some((CTRL | ALT, 0x27)));
        assert_eq!(parse("F9"), Some((0, 0x78)));
        assert_eq!(parse("ctrl+shift+p"), Some((CTRL | SHIFT, 'P' as u32)));
        assert_eq!(parse("p"), None, "a bare letter must not be taken from other programs");
        let press = KeyEvent::new(KeyCode::PageDown, KeyModifiers::CONTROL | KeyModifiers::ALT);
        assert_eq!(describe(press).as_deref(), Some("ctrl+alt+pagedown"));
        assert!(ACTIONS.iter().all(|a| a.3.is_empty() || parse(a.3).is_some()));
    }

    #[test]
    fn a_shortcut_belongs_to_one_action() {
        let mut b = Bindings::default();
        b.set(5, "ctrl+alt+space".into());
        assert_eq!((b.0[0].as_str(), b.0[5].as_str()), ("", "ctrl+alt+space"));
    }
}
