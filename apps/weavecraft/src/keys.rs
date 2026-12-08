//! The shortcut editor's store: keys the user gave actions in place of their own, kept in
//! `shortcuts.json` in the settings folder and read at launch. [`Action::shortcut`] asks here
//! first. A new key is refused when another binding that can listen at the same time already
//! has it, so the editor never makes a clash the key table's tests would catch.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use egui::{Key, KeyboardShortcut, Modifiers};
use weavecraft_core::Workspace;

use crate::actions::{Action, extras};
use crate::dock::Pane;

/// The file in the settings folder.
pub const FILE: &str = "shortcuts.json";
const VERSION: u32 = 1;
const MAX_BYTES: u64 = 1 << 20;

thread_local! {
    static KEYS: RefCell<Keys> = RefCell::new(Keys::default());
}

#[derive(Default)]
struct Keys {
    over: HashMap<Action, KeyboardShortcut>,
    file: Option<PathBuf>,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq)]
struct SavedKey {
    key: String,
    #[serde(default)]
    ctrl: bool,
    #[serde(default)]
    shift: bool,
    #[serde(default)]
    alt: bool,
    #[serde(default)]
    command: bool,
    #[serde(default)]
    mac_cmd: bool,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Saved {
    version: u32,
    keys: BTreeMap<String, SavedKey>,
}

/// The id an action is saved under.
fn id(a: Action) -> String {
    format!("{a:?}")
}

fn to_saved(s: &KeyboardShortcut) -> SavedKey {
    let m = s.modifiers;
    SavedKey { key: s.logical_key.name().to_string(), ctrl: m.ctrl, shift: m.shift, alt: m.alt, command: m.command, mac_cmd: m.mac_cmd }
}

fn from_saved(k: &SavedKey) -> Option<KeyboardShortcut> {
    let key = Key::from_name(&k.key)?;
    Some(KeyboardShortcut::new(Modifiers { alt: k.alt, ctrl: k.ctrl, shift: k.shift, mac_cmd: k.mac_cmd, command: k.command }, key))
}

/// The key the user gave `a`, if any.
pub fn get(a: Action) -> Option<KeyboardShortcut> {
    KEYS.with(|k| k.borrow().over.get(&a).copied())
}

/// Whether `a` has a key of the user's.
pub fn changed(a: Action) -> bool {
    get(a).is_some()
}

/// Reads the user's keys from `dir`; with `None` (tests, screenshots) nothing is read or written.
/// Unreadable entries and keys that would clash are left out, with a log line.
pub fn load(dir: Option<&Path>) {
    let file = dir.map(|d| d.join(FILE));
    let mut over = HashMap::new();
    if let Some(f) = &file
        && let Some(bytes) = std::fs::metadata(f).ok().filter(|m| m.len() <= MAX_BYTES).and_then(|_| std::fs::read(f).ok())
    {
        match parse(&bytes) {
            Ok(o) => over = o,
            Err(e) => log::warn!("{}: {e}; using the standard keys", f.display()),
        }
    }
    KEYS.with(|k| *k.borrow_mut() = Keys { over, file });
}

/// The overrides a file holds; any that would clash are dropped.
fn parse(bytes: &[u8]) -> Result<HashMap<Action, KeyboardShortcut>, String> {
    let saved: Saved = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
    if saved.version != VERSION {
        return Err(format!("shortcuts of version {}", saved.version));
    }
    let mut over = HashMap::new();
    for &a in Action::ALL {
        let Some(s) = saved.keys.get(&id(a)).and_then(from_saved) else { continue };
        over.insert(a, s);
    }
    let clashing: Vec<Action> = over.iter().filter(|(a, s)| clash_with(&over, **a, s).is_some()).map(|(a, _)| *a).collect();
    for a in clashing {
        over.remove(&a);
    }
    Ok(over)
}

fn write() -> Result<(), String> {
    KEYS.with(|k| {
        let k = k.borrow();
        let Some(file) = &k.file else { return Ok(()) };
        let saved = Saved { version: VERSION, keys: k.over.iter().map(|(a, s)| (id(*a), to_saved(s))).collect() };
        let bytes = serde_json::to_vec_pretty(&saved).map_err(|e| e.to_string())?;
        if let Some(dir) = file.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        craft_atomic::atomic_write(file, &bytes).map_err(|e| format!("{}: {e}", file.display()))
    })
}

/// The binding `s` would clash with if `a` took it, by name; `None` when it is free.
pub fn clash(a: Action, s: &KeyboardShortcut) -> Option<String> {
    KEYS.with(|k| clash_with(&k.borrow().over, a, s))
}

fn clash_with(over: &HashMap<Action, KeyboardShortcut>, a: Action, s: &KeyboardShortcut) -> Option<String> {
    let key_of = |b: Action| over.get(&b).copied().or_else(|| b.default_shortcut());
    for ws in Workspace::ALL {
        for pane in Pane::ALL {
            if !a.scope().live(ws, pane) {
                continue;
            }
            for &b in Action::ALL {
                if b != a && b.scope().live(ws, pane) && key_of(b).as_ref() == Some(s) {
                    return Some(format!("{b:?}"));
                }
            }
            for e in extras() {
                if e.scope.live(ws, pane) && e.binds.contains(s) {
                    return Some(e.name.to_string());
                }
            }
        }
    }
    None
}

/// Gives `a` the key `s`, saved at once. Refuses a key another binding already has (`Err` names
/// it).
pub fn set(a: Action, s: KeyboardShortcut) -> Result<(), String> {
    if let Some(other) = clash(a, &s) {
        return Err(other);
    }
    KEYS.with(|k| {
        let mut k = k.borrow_mut();
        if a.default_shortcut() == Some(s) {
            k.over.remove(&a);
        } else {
            k.over.insert(a, s);
        }
    });
    write()
}

/// Puts `a` back on its own key, or every action with `None`.
pub fn reset(a: Option<Action>) -> Result<(), String> {
    KEYS.with(|k| {
        let mut k = k.borrow_mut();
        match a {
            Some(a) => {
                k.over.remove(&a);
            }
            None => k.over.clear(),
        }
    });
    write()
}

/// The key pressed this frame with its modifiers, for the editor; Escape (which cancels) is not
/// taken.
pub fn pressed(i: &egui::InputState) -> Option<KeyboardShortcut> {
    i.events.iter().find_map(|e| match e {
        egui::Event::Key { key, pressed: true, modifiers, repeat: false, .. } if *key != Key::Escape => Some(KeyboardShortcut::new(*modifiers, *key)),
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("weavecraft-keys-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn a_new_key_is_kept_between_launches() {
        let dir = scratch("roundtrip");
        load(Some(&dir));
        let free = KeyboardShortcut::new(Modifiers::COMMAND | Modifiers::ALT | Modifiers::SHIFT, Key::F9);
        assert!(clash(Action::Render, &free).is_none());
        set(Action::Render, free).unwrap();
        assert_eq!(Action::Render.shortcut(), Some(free));
        load(None);
        assert_eq!(Action::Render.shortcut(), Action::Render.default_shortcut(), "without the file the standard key is back");
        load(Some(&dir));
        assert_eq!(Action::Render.shortcut(), Some(free), "the file brings it back");
        reset(Some(Action::Render)).unwrap();
        assert!(!changed(Action::Render));
        load(None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_key_another_action_has_is_refused() {
        load(None);
        let save = Action::Save.default_shortcut().unwrap();
        assert!(clash(Action::Render, &save).is_some());
        assert!(set(Action::Render, save).is_err());
        assert_eq!(Action::Render.shortcut(), Action::Render.default_shortcut());
        assert!(clash(Action::Save, &save).is_none(), "its own key is no clash");
    }

    #[test]
    fn a_broken_or_clashing_file_keeps_the_standard_keys() {
        assert!(parse(b"{ nope").is_err());
        assert!(parse(br#"{"version":7,"keys":{}}"#).is_err());
        let save = to_saved(&Action::Save.default_shortcut().unwrap());
        let json = serde_json::json!({"version": 1, "keys": {"Render": save, "Nonsense": {"key": "Q"}, "Open": {"key": "NoSuchKey"}}});
        let over = parse(json.to_string().as_bytes()).unwrap();
        assert!(over.is_empty(), "a clash, an unknown action and an unknown key are all dropped");
    }
}
