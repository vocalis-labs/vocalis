//! Voice macros: say a macro's name alone, as a whole dictation, and Vocalis
//! carries out the steps the person built for it: press keys, type a text
//! they wrote, wait.
//!
//! The steps come only from the macro editor in the app window. The spoken
//! words only choose which macro runs, by exact match of its whole name;
//! keys are never read out of what was said, so dictated text can never
//! become key presses. Macros live in their own encrypted file
//! (`macros.bin`), outside the settings, so a backup, sync, a recipe or the
//! local API cannot add or change one.
//!
//! The keys a step may press are a fixed list without the Windows key, and
//! the shortcuts that switch away from the app (Alt+Tab, Alt+Esc, Ctrl+Esc,
//! Ctrl+Shift+Esc) are refused.

use serde_json::Value;

use crate::types::{Macro, MacroStep};
use crate::voice_commands;

pub const MAX_MACROS: usize = 20;
pub const MAX_STEPS: usize = 20;
const MAX_NAME: usize = 40;
const MAX_NAME_WORDS: usize = 6;
pub const MAX_TEXT: usize = 500;
const WAIT_MS: std::ops::RangeInclusive<u32> = 50..=5000;

pub const VK_SHIFT: u16 = 0x10;
pub const VK_CONTROL: u16 = 0x11;
pub const VK_MENU: u16 = 0x12;

/// The keys a step may press, by the name the editor shows.
pub fn vk_of(name: &str) -> Option<u16> {
    let fixed = match name {
        "Enter" => 0x0D,
        "Tab" => 0x09,
        "Esc" => 0x1B,
        "Backspace" => 0x08,
        "Delete" => 0x2E,
        "Insert" => 0x2D,
        "Space" => 0x20,
        "Up" => 0x26,
        "Down" => 0x28,
        "Left" => 0x25,
        "Right" => 0x27,
        "Home" => 0x24,
        "End" => 0x23,
        "PageUp" => 0x21,
        "PageDown" => 0x22,
        // Punctuation keys, by their place on a US keyboard (Windows
        // sends the same key code whatever the layout prints on it).
        "Minus" => 0xBD,
        "Equals" => 0xBB,
        "Comma" => 0xBC,
        "Period" => 0xBE,
        "Slash" => 0xBF,
        "Semicolon" => 0xBA,
        "Quote" => 0xDE,
        "LeftBracket" => 0xDB,
        "RightBracket" => 0xDD,
        "Backslash" => 0xDC,
        "Backtick" => 0xC0,
        _ => 0,
    };
    if fixed != 0 {
        return Some(fixed);
    }
    let mut chars = name.chars();
    match (chars.next(), chars.next()) {
        (Some(c @ ('A'..='Z' | '0'..='9')), None) => Some(c as u16),
        _ => name
            .strip_prefix('F')
            .and_then(|n| n.parse::<u16>().ok())
            .filter(|n| (1..=12).contains(n))
            .map(|n| 0x6F + n),
    }
}

/// Virtual-key codes for a keys step: the key and its modifiers.
pub fn keys_of(step: &MacroStep) -> Option<(u16, Vec<u16>)> {
    let MacroStep::Keys {
        key,
        ctrl,
        alt,
        shift,
    } = step
    else {
        return None;
    };
    let vk = vk_of(key)?;
    let mods = [(*ctrl, VK_CONTROL), (*alt, VK_MENU), (*shift, VK_SHIFT)]
        .into_iter()
        .filter_map(|(on, m)| on.then_some(m))
        .collect();
    Some((vk, mods))
}

fn refused(key: &str, ctrl: bool, alt: bool) -> bool {
    matches!(
        (key, ctrl, alt),
        ("Tab", false, true) | ("Esc", false, true) | ("Esc", true, false)
    )
}

/// How a macro's name is matched: as said, without punctuation or case.
fn spoken(name: &str) -> String {
    voice_commands::normalize(name)
}

/// The macros the editor sent, checked. Errors name the first problem.
pub fn clean(input: &Value) -> Result<Vec<Macro>, &'static str> {
    let list: Vec<Macro> =
        serde_json::from_value(input.clone()).map_err(|_| "These macros could not be read.")?;
    if list.len() > MAX_MACROS {
        return Err("Up to 20 macros.");
    }
    let mut names: Vec<String> = Vec::new();
    let mut out = Vec::new();
    for m in list {
        let name = m.name.trim().to_string();
        let key = spoken(&name);
        if key.is_empty() {
            return Err("Give every macro a name to say.");
        }
        if name.chars().count() > MAX_NAME || key.split(' ').count() > MAX_NAME_WORDS {
            return Err("A macro name can have up to 6 words.");
        }
        if names.contains(&key) {
            return Err("Two macros have the same name.");
        }
        if voice_commands::parse(&name).is_some() {
            return Err("That name is a voice command already.");
        }
        if m.steps.is_empty() {
            return Err("Give every macro at least one step.");
        }
        if m.steps.len() > MAX_STEPS {
            return Err("A macro can have up to 20 steps.");
        }
        for step in &m.steps {
            match step {
                MacroStep::Keys { key, ctrl, alt, .. } => {
                    if vk_of(key).is_none() {
                        return Err("A step presses a key Vocalis does not press.");
                    }
                    if refused(key, *ctrl, *alt) {
                        return Err("Shortcuts that switch away from the app are not allowed.");
                    }
                }
                MacroStep::Text { text } => {
                    if text.is_empty() {
                        return Err("A text step is empty.");
                    }
                    if text.chars().count() > MAX_TEXT {
                        return Err("A text step can have up to 500 characters.");
                    }
                }
                MacroStep::Wait { ms } => {
                    if !WAIT_MS.contains(ms) {
                        return Err("A wait is between 0.05 and 5 seconds.");
                    }
                }
            }
        }
        names.push(key);
        out.push(Macro {
            name,
            steps: m.steps,
        });
    }
    Ok(out)
}

/// The macro a whole dictation names, if it names one.
pub fn find<'a>(macros: &'a [Macro], heard: &str) -> Option<&'a Macro> {
    let said = voice_commands::phrase(heard)?;
    macros.iter().find(|m| spoken(&m.name) == said)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn send() -> Value {
        json!([{ "name": "Send it", "steps": [
            { "kind": "keys", "key": "Enter", "ctrl": true },
            { "kind": "wait", "ms": 200 },
            { "kind": "text", "text": "Sent from Vocalis" }
        ] }])
    }

    #[test]
    fn a_macro_is_found_by_its_whole_name_only() {
        let list = clean(&send()).unwrap();
        for said in [
            "Send it.",
            "send it",
            "Please send it!",
            "OK Vocalis, send it.",
        ] {
            assert_eq!(
                find(&list, said).map(|m| m.name.as_str()),
                Some("Send it"),
                "{said}"
            );
        }
        for said in ["Send it to Rahim.", "I will send it", "send", ""] {
            assert!(find(&list, said).is_none(), "{said}");
        }
    }

    #[test]
    fn keys_map_to_fixed_codes() {
        let list = clean(&send()).unwrap();
        assert_eq!(keys_of(&list[0].steps[0]), Some((0x0D, vec![VK_CONTROL])));
        assert_eq!(vk_of("F12"), Some(0x7B));
        assert_eq!(vk_of("Slash"), Some(0xBF));
        assert_eq!(vk_of("Backtick"), Some(0xC0));
        assert_eq!(vk_of("/"), None);
        assert_eq!(vk_of("Q"), Some(0x51));
        assert_eq!(vk_of("7"), Some(0x37));
        for no in ["Win", "LWin", "F13", "F0", "q", "Enter;", "", "AltGr"] {
            assert_eq!(vk_of(no), None, "{no}");
        }
    }

    #[test]
    fn unsafe_or_broken_macros_are_refused() {
        let one = |steps: Value| json!([{ "name": "go", "steps": steps }]);
        for (bad, why) in [
            (
                one(json!([{ "kind": "keys", "key": "Tab", "alt": true }])),
                "switch away",
            ),
            (
                one(json!([{ "kind": "keys", "key": "Esc", "ctrl": true }])),
                "switch away",
            ),
            (
                one(json!([{ "kind": "keys", "key": "Esc", "ctrl": true, "shift": true }])),
                "switch away",
            ),
            (
                one(json!([{ "kind": "keys", "key": "Win" }])),
                "does not press",
            ),
            (
                one(json!([{ "kind": "keys", "key": "R", "win": true }])),
                "could not be read",
            ),
            (one(json!([{ "kind": "wait", "ms": 60000 }])), "wait"),
            (one(json!([{ "kind": "text", "text": "" }])), "empty"),
            (
                one(json!([{ "kind": "text", "text": "x".repeat(501) }])),
                "500",
            ),
            (one(json!([])), "at least one step"),
            (
                json!([{ "name": "scratch that", "steps": [{ "kind": "wait", "ms": 100 }] }]),
                "voice command",
            ),
            (
                json!([{ "name": " . ", "steps": [{ "kind": "wait", "ms": 100 }] }]),
                "name",
            ),
            (
                json!([{ "name": "a b c d e f g", "steps": [{ "kind": "wait", "ms": 100 }] }]),
                "6 words",
            ),
            (
                json!([{ "name": "Go!", "steps": [{ "kind": "wait", "ms": 100 }] },
                    { "name": "go", "steps": [{ "kind": "wait", "ms": 100 }] }]),
                "same name",
            ),
        ] {
            let err = clean(&bad).unwrap_err();
            assert!(err.contains(why), "{bad} -> {err}");
        }
        assert!(
            clean(&one(
                json!([{ "kind": "keys", "key": "Esc", "ctrl": true, "shift": true }])
            ))
            .is_err()
        );
        let many: Vec<Value> = (0..21)
            .map(|i| json!({ "name": format!("m {i}"), "steps": [{ "kind": "wait", "ms": 100 }] }))
            .collect();
        assert!(clean(&Value::Array(many)).is_err());
    }
}
