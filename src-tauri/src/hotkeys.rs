//! Global keyboard hook (key down AND key up) used for push-to-talk,
//! hands-free and command mode. Port of `src/main/hotkeys.js`.
//!
//! Flow for the default bindings:
//!   Ctrl+Win held           -> Start { mode: Dictate }
//!   ...+Space while held    -> Lock   (hands-free; keeps recording after release)
//!   ...+Alt while held      -> ModeChange(Command)
//!   release (not locked)    -> Stop
//!   double-tap Ctrl+Win     -> Start then Lock (hands-free, no audio lost)
//!   single short tap        -> Stop once the double-tap window has passed
//!   Ctrl+Win again (locked) -> Stop
//!   Esc while recording     -> Cancel { silent: false }; Esc otherwise -> Escape
//! Any other key within 350 ms of start means the user was typing a shortcut
//! such as Ctrl+Win+D, so the session is cancelled silently.
//!
//! Layout: [`HotkeyMachine`] is the pure state machine (fed key codes, up/down
//! and a monotonic time; returns actions and a timer deadline). The Win32 glue
//! below runs a `WH_KEYBOARD_LL` hook on a dedicated thread with its own
//! message loop and a thread timer (`SetTimer`) for the tap windows, and sends
//! events out through a tokio channel.
//!
//! A second thread watches the hook (`hookwatch.rs` decides): if Windows has
//! dropped it, or the PC slept, the hook is installed again.

use crate::hookwatch::{self, HookWatch, Step, Tick};
use crate::types::*;
use std::cell::{Cell, OnceCell};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use tokio::sync::{mpsc::UnboundedSender, oneshot};

/// A press shorter than this counts as a tap.
pub const TAP_MS: i64 = 300;
/// Max gap between the two taps of a double-tap.
pub const DOUBLE_TAP_MS: i64 = 450;
/// Another key this soon after start means "this was a shortcut, not dictation".
pub const SHORTCUT_GRACE_MS: i64 = 350;
/// While keys are held, the hook thread re-checks them against the OS this
/// often, so missed key-ups (Win+L, secure desktop) cannot leave keys stuck.
const POLL_MS: i64 = 500;
/// Unassigned virtual key used to keep the Start menu closed.
const MASK_VK: u16 = 0xE8;
/// Reserved key some tools (PowerToys) inject as their own Start-menu mask.
const VK_NONE: u16 = 0xFF;

// ---------------------------------------------------------------------------
// Public types
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Dictate,
    Command,
}

impl Mode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Mode::Dictate => "dictate",
            Mode::Command => "command",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum HotkeyEvent {
    Start {
        mode: Mode,
        hands_free: bool,
    },
    Stop,
    Cancel {
        silent: bool,
    },
    Lock,
    ModeChange(Mode),
    Escape,
    /// Alt+Shift+Z: paste the last dictation again.
    PasteLast,
    /// Alt+Shift+F: the Fix-last window.
    FixLast,
    /// A Mode's own shortcut: dictate in that Mode (by id), whatever window
    /// is in front.
    StartMode {
        id: String,
        hands_free: bool,
    },
    /// A Mode's shortcut was completed just after Dictate started (Ctrl+Win,
    /// then T for Ctrl+Win+T): the dictation goes on in that Mode.
    SwitchMode(String),
}

/// Id of the Alt+Shift+Z hotkey registered with RegisterHotKey.
const PASTE_LAST_ID: i32 = 0x5641;
/// Id of the Alt+Shift+F hotkey.
const FIX_LAST_ID: i32 = 0x5642;

// ---------------------------------------------------------------------------
// Key names <-> codes
// ---------------------------------------------------------------------------

/// Internal key code: the Windows virtual-key code, plus `EXT` for the few
/// keys that only the extended flag tells apart (NumpadEnter).
pub type KeyCode = u16;
const EXT: u16 = 0x100;

const VK_ESCAPE: u16 = 0x1B;
const VK_RETURN: u16 = 0x0D;
const VK_LSHIFT: u16 = 0xA0;
const VK_RSHIFT: u16 = 0xA1;
const VK_LCONTROL: u16 = 0xA2;
const VK_RCONTROL: u16 = 0xA3;
const VK_LMENU: u16 = 0xA4;
const VK_RMENU: u16 = 0xA5;
const VK_LWIN: u16 = 0x5B;
const VK_RWIN: u16 = 0x5C;
const NUMPAD_ENTER: KeyCode = EXT | VK_RETURN;

const NAMED: &[(&str, KeyCode)] = &[
    ("Backspace", 0x08),
    ("Tab", 0x09),
    ("Enter", VK_RETURN),
    ("CapsLock", 0x14),
    ("Escape", VK_ESCAPE),
    ("Space", 0x20),
    ("PageUp", 0x21),
    ("PageDown", 0x22),
    ("End", 0x23),
    ("Home", 0x24),
    ("ArrowLeft", 0x25),
    ("ArrowUp", 0x26),
    ("ArrowRight", 0x27),
    ("ArrowDown", 0x28),
    ("PrintScreen", 0x2C),
    ("Insert", 0x2D),
    ("Delete", 0x2E),
    ("NumpadMultiply", 0x6A),
    ("NumpadAdd", 0x6B),
    ("NumpadSubtract", 0x6D),
    ("NumpadDecimal", 0x6E),
    ("NumpadDivide", 0x6F),
    ("NumpadEnter", NUMPAD_ENTER),
    ("NumLock", 0x90),
    ("ScrollLock", 0x91),
    ("Semicolon", 0xBA),
    ("Equal", 0xBB),
    ("Comma", 0xBC),
    ("Minus", 0xBD),
    ("Period", 0xBE),
    ("Slash", 0xBF),
    ("Backquote", 0xC0),
    ("BracketLeft", 0xDB),
    ("Backslash", 0xDC),
    ("BracketRight", 0xDD),
    ("Quote", 0xDE),
    ("Ctrl", VK_LCONTROL),
    ("CtrlRight", VK_RCONTROL),
    ("Alt", VK_LMENU),
    ("AltRight", VK_RMENU),
    ("Shift", VK_LSHIFT),
    ("ShiftRight", VK_RSHIFT),
    ("Meta", VK_LWIN),
    ("MetaRight", VK_RWIN),
];

const DIGITS: [&str; 10] = ["0", "1", "2", "3", "4", "5", "6", "7", "8", "9"];
const LETTERS: [&str; 26] = [
    "A", "B", "C", "D", "E", "F", "G", "H", "I", "J", "K", "L", "M", "N", "O", "P", "Q", "R", "S",
    "T", "U", "V", "W", "X", "Y", "Z",
];
const NUMPAD: [&str; 10] = [
    "Numpad0", "Numpad1", "Numpad2", "Numpad3", "Numpad4", "Numpad5", "Numpad6", "Numpad7",
    "Numpad8", "Numpad9",
];
const FKEYS: [&str; 24] = [
    "F1", "F2", "F3", "F4", "F5", "F6", "F7", "F8", "F9", "F10", "F11", "F12", "F13", "F14", "F15",
    "F16", "F17", "F18", "F19", "F20", "F21", "F22", "F23", "F24",
];

fn name_to_code(name: &str) -> Option<KeyCode> {
    if let Some(&(_, c)) = NAMED.iter().find(|(n, _)| *n == name) {
        return Some(c);
    }
    let pos = |list: &[&str]| list.iter().position(|n| *n == name).map(|i| i as u16);
    if let Some(i) = pos(&DIGITS) {
        return Some(0x30 + i);
    }
    if let Some(i) = pos(&LETTERS) {
        return Some(0x41 + i);
    }
    if let Some(i) = pos(&NUMPAD) {
        return Some(0x60 + i);
    }
    if let Some(i) = pos(&FKEYS) {
        return Some(0x70 + i);
    }
    // Keys without a name are reported as "Key<code>" (like the JS did).
    name.strip_prefix("Key")
        .and_then(|n| n.parse::<u16>().ok())
        .filter(|c| (1..0x200).contains(c))
}

/// Windows virtual-key code for a saved key name ("Ctrl" -> VK_LCONTROL,
/// "CtrlRight" -> VK_RCONTROL, "Meta" -> VK_LWIN, "NumpadEnter" -> VK_RETURN).
#[cfg(test)]
pub fn key_name_to_vk(name: &str) -> Option<u16> {
    name_to_code(name).map(|c| c & 0xFF)
}

/// Name of a canonical code, as saved in settings and returned by record().
fn code_name(code: KeyCode) -> String {
    if let Some(&(n, _)) = NAMED.iter().find(|(_, c)| *c == code) {
        return n.to_string();
    }
    match code {
        0x30..=0x39 => DIGITS[(code - 0x30) as usize].to_string(),
        0x41..=0x5A => LETTERS[(code - 0x41) as usize].to_string(),
        0x60..=0x69 => NUMPAD[(code - 0x60) as usize].to_string(),
        0x70..=0x87 => FKEYS[(code - 0x70) as usize].to_string(),
        _ => format!("Key{code}"),
    }
}

/// Left and right modifiers count as the same key (the JS mapped both
/// uiohook codes to "Ctrl"/"Alt"/"Shift"/"Meta"); generic VK_CONTROL etc. too.
fn canon(code: KeyCode) -> KeyCode {
    match code {
        VK_RCONTROL | 0x11 => VK_LCONTROL,
        VK_RMENU | 0x12 => VK_LMENU,
        VK_RSHIFT | 0x10 => VK_LSHIFT,
        VK_RWIN => VK_LWIN,
        c => c,
    }
}

fn is_modifier(code: KeyCode) -> bool {
    matches!(canon(code), VK_LCONTROL | VK_LMENU | VK_LSHIFT | VK_LWIN)
}

/// Human label for a combo, e.g. ["Ctrl","Meta"] -> "Ctrl + Win".
pub fn combo_label(combo: &[String]) -> String {
    combo
        .iter()
        .map(|k| if k == "Meta" { "Win" } else { k.as_str() })
        .collect::<Vec<_>>()
        .join(" + ")
}

/// Canonical, de-duplicated codes of a saved combo; None if it can never match.
fn parse_combo(names: &[String]) -> Option<Vec<KeyCode>> {
    let mut out = Vec::new();
    for n in names {
        let c = canon(name_to_code(n)?);
        if !out.contains(&c) {
            out.push(c);
        }
    }
    (!out.is_empty()).then_some(out)
}

// ---------------------------------------------------------------------------
// Pure state machine
// ---------------------------------------------------------------------------

/// Something the glue must do after feeding the machine.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    Emit(HotkeyEvent),
    /// Win is part of the combo just used: send the harmless mask key now so
    /// Win's key-up does not open the Start menu.
    MaskStartMenu,
    /// A record() session ended (None: cancelled, timed out or Esc alone).
    Recorded {
        id: u64,
        keys: Option<Vec<String>>,
    },
}

#[derive(Debug, Default, PartialEq)]
pub struct Outcome {
    pub actions: Vec<Action>,
    /// Do not pass the key on (while record() is active, and the key that
    /// completes a Mode's shortcut).
    pub swallow: bool,
}

#[derive(Clone, Debug)]
struct Active {
    mode: Mode,
    hands_free: bool,
    /// Started by the Dictate shortcut in toggle mode: Command may still be
    /// reached by adding its key.
    toggled: bool,
    started_at: i64,
    combo: Vec<KeyCode>,
    released_since_lock: bool,
    tapped: bool,
    waiting_tap: bool,
    tap_deadline: i64,
    /// When the second press of a possible double-tap went down. Hands-free
    /// turns on only if that press is a tap too; held, it is hold-to-talk.
    second_press_at: Option<i64>,
    /// The Mode this dictation is in, chosen by its shortcut.
    app_mode: Option<String>,
}

#[derive(Clone, Debug)]
struct Recorder {
    id: u64,
    max: Vec<KeyCode>,
    deadline: i64,
}

/// The hotkey logic without any OS calls. Times are monotonic milliseconds.
#[derive(Debug)]
pub struct HotkeyMachine {
    dictate: Option<Vec<KeyCode>>,
    hands_free: Option<Vec<KeyCode>>,
    command: Option<Vec<KeyCode>>,
    enabled: bool,
    /// Raw codes of keys currently down, in press order.
    held: Vec<KeyCode>,
    active: Option<Active>,
    /// Ignore everything until every key is released.
    blocked: bool,
    recorder: Option<Recorder>,
    /// Keys whose key-down we swallowed; their repeats and key-up are swallowed too.
    swallowed: Vec<KeyCode>,
    /// The Dictate shortcut starts a hands-free recording and a second press
    /// stops it, instead of hold-to-talk.
    toggle: bool,
    /// Modes' own shortcuts: (Mode id, keys).
    modes: Vec<(String, Vec<KeyCode>)>,
}

fn same_set(names: &[KeyCode], combo: &Option<Vec<KeyCode>>) -> bool {
    combo
        .as_ref()
        .is_some_and(|c| names.len() == c.len() && c.iter().all(|k| names.contains(k)))
}

impl HotkeyMachine {
    pub fn new(combos: &HotkeyCombos) -> Self {
        let mut m = HotkeyMachine {
            dictate: None,
            hands_free: None,
            command: None,
            enabled: true,
            held: Vec::new(),
            active: None,
            blocked: false,
            recorder: None,
            swallowed: Vec::new(),
            toggle: false,
            modes: Vec::new(),
        };
        m.set_combos(combos);
        m
    }

    /// New bindings apply to the next key press; a session in progress keeps
    /// the combo it started with for its release (as the JS did).
    pub fn set_combos(&mut self, combos: &HotkeyCombos) {
        self.dictate = parse_combo(&combos.dictate);
        self.hands_free = parse_combo(&combos.hands_free);
        self.command = parse_combo(&combos.command);
    }

    /// Modes' own shortcuts. One that is the same as Dictate, Hands-free or
    /// Command, or as an earlier Mode's, is left out: those win.
    pub fn set_mode_combos(&mut self, modes: &[(String, Vec<String>)]) {
        self.modes.clear();
        for (id, names) in modes {
            let Some(c) = parse_combo(names) else {
                continue;
            };
            let taken = [&self.dictate, &self.hands_free, &self.command]
                .iter()
                .any(|m| same_set(&c, m))
                || self
                    .modes
                    .iter()
                    .any(|(_, o)| same_set(&c, &Some(o.clone())));
            if !taken {
                self.modes.push((id.clone(), c));
            }
        }
    }

    /// The Mode whose shortcut is exactly these keys.
    fn mode_combo(&self, names: &[KeyCode]) -> Option<(String, Vec<KeyCode>)> {
        self.modes
            .iter()
            .find(|(_, c)| same_set(names, &Some(c.clone())))
            .cloned()
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    /// Applies to the next press; a recording in progress ends as it began.
    pub fn set_toggle(&mut self, toggle: bool) {
        self.toggle = toggle;
    }

    /// Programmatic stop (tray menu, max duration): forget the session.
    pub fn reset(&mut self) {
        self.active = None;
    }

    /// True while the person is physically holding keys that typed text would
    /// combine with: a push-to-talk shortcut, or any modifier.
    pub fn holding_keys(&self) -> bool {
        if let Some(a) = &self.active
            && !a.hands_free
            && !a.waiting_tap
        {
            return true;
        }
        self.modifiers_held()
    }

    pub fn modifiers_held(&self) -> bool {
        self.held.iter().any(|&k| is_modifier(k))
    }

    pub fn any_held(&self) -> bool {
        !self.held.is_empty()
    }

    /// Earliest time `tick` has work to do.
    pub fn next_deadline(&self) -> Option<i64> {
        let tap = self
            .active
            .as_ref()
            .filter(|a| a.waiting_tap)
            .map(|a| a.tap_deadline);
        let rec = self.recorder.as_ref().map(|r| r.deadline);
        match (tap, rec) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    /// Captures the next key combination (Settings). Ends any earlier one.
    pub fn start_record(&mut self, id: u64, now: i64, timeout_ms: i64) -> Vec<Action> {
        let mut acts = Vec::new();
        if let Some(old) = self.recorder.take() {
            acts.push(Action::Recorded {
                id: old.id,
                keys: None,
            });
        }
        self.recorder = Some(Recorder {
            id,
            max: Vec::new(),
            deadline: now + timeout_ms.max(0),
        });
        acts
    }

    pub fn cancel_record(&mut self, id: u64) {
        if self.recorder.as_ref().is_some_and(|r| r.id == id) {
            self.recorder = None;
        }
    }

    #[cfg(test)]
    pub fn is_recording(&self) -> bool {
        self.active.is_some()
    }

    #[cfg(test)]
    pub fn is_record_active(&self) -> bool {
        self.recorder.is_some()
    }

    /// Canonical names currently held, de-duplicated, in press order.
    fn names(&self) -> Vec<KeyCode> {
        let mut out: Vec<KeyCode> = Vec::with_capacity(self.held.len());
        for &k in &self.held {
            let c = canon(k);
            if !out.contains(&c) {
                out.push(c);
            }
        }
        out
    }

    /// Feeds one key event that Vocalis did not inject. `injected`: another
    /// program injected it (LLKHF_INJECTED). `os_down`, when given, tells
    /// whether the OS thinks a key is down; held keys it reports as up are
    /// treated as released first (missed key-ups after Win+L etc.).
    pub fn key(
        &mut self,
        code: KeyCode,
        down: bool,
        injected: bool,
        now: i64,
        os_down: Option<&dyn Fn(KeyCode) -> bool>,
    ) -> Outcome {
        let mut out = Outcome::default();
        // Mask keys (ours or other tools') carry no meaning.
        if code == MASK_VK || code == VK_NONE || code == 0 {
            return out;
        }
        if let Some(os) = os_down {
            self.reconcile(Some(code), now, os, &mut out.actions);
        }
        if down {
            self.on_down(code, injected, now, &mut out);
        } else {
            if let Some(i) = self.swallowed.iter().position(|&k| k == code) {
                self.swallowed.swap_remove(i);
                out.swallow = true;
            }
            self.release(code, now, &mut out.actions);
        }
        out
    }

    /// Timer work: end a single tap after the double-tap window, time out a
    /// recording, and (with `os_down`) drop keys the OS no longer holds.
    pub fn tick(&mut self, now: i64, os_down: Option<&dyn Fn(KeyCode) -> bool>) -> Vec<Action> {
        let mut acts = Vec::new();
        if self
            .active
            .as_ref()
            .is_some_and(|a| a.waiting_tap && now >= a.tap_deadline)
        {
            self.active = None;
            acts.push(Action::Emit(HotkeyEvent::Stop));
        }
        if self.recorder.as_ref().is_some_and(|r| now >= r.deadline)
            && let Some(r) = self.recorder.take()
        {
            acts.push(Action::Recorded {
                id: r.id,
                keys: None,
            });
        }
        if let Some(os) = os_down {
            self.reconcile(None, now, os, &mut acts);
        }
        acts
    }

    fn reconcile(
        &mut self,
        except: Option<KeyCode>,
        now: i64,
        os: &dyn Fn(KeyCode) -> bool,
        acts: &mut Vec<Action>,
    ) {
        let stale: Vec<KeyCode> = self
            .held
            .iter()
            .copied()
            .filter(|&k| Some(k) != except && !self.swallowed.contains(&k) && !os(k))
            .collect();
        for k in stale {
            self.release(k, now, acts);
        }
    }

    fn on_down(&mut self, code: KeyCode, injected: bool, now: i64, out: &mut Outcome) {
        let is_new = !self.held.contains(&code);
        if is_new {
            self.held.push(code);
        }
        if self.swallowed.contains(&code) {
            out.swallow = true; // auto-repeat of a key whose press we swallowed
        }
        let c = canon(code);

        if self.recorder.is_some() {
            // Auto-repeat adds nothing (unlike the JS, a key held since before
            // record() started does not count until another key goes down).
            let names = if is_new { self.names() } else { Vec::new() };
            if let Some(r) = self.recorder.as_mut() {
                for n in names {
                    if !r.max.contains(&n) {
                        r.max.push(n);
                    }
                }
            }
            // Swallow only presses that start now, so an app never sees a
            // key-down without its key-up.
            if is_new {
                self.swallowed.push(code);
                out.swallow = true;
            }
            return;
        }
        if !self.enabled || !is_new {
            return;
        }

        let names = self.names();
        let has_meta = names.contains(&VK_LWIN);
        // Other tools tap Shift/Ctrl/Alt while Win is down to keep the Start
        // menu closed (AutoHotkey, the Electron Vocalis...). Such an injected
        // modifier is not "another key", so it must not cancel the session.
        let counts_as_other_key =
            |combo: &Vec<KeyCode>| !combo.contains(&c) && !(injected && is_modifier(c));
        let emit = |out: &mut Outcome, ev: HotkeyEvent| out.actions.push(Action::Emit(ev));

        if c == VK_ESCAPE {
            if self.active.is_none() {
                emit(out, HotkeyEvent::Escape);
            } else {
                self.active = None;
                self.blocked = true;
                emit(out, HotkeyEvent::Cancel { silent: false });
            }
            return;
        }
        if self.blocked {
            return;
        }

        let Some(a) = self.active.as_mut() else {
            let (mode, hands_free, combo) = if same_set(&names, &self.hands_free) {
                (Mode::Dictate, true, self.hands_free.clone())
            } else if same_set(&names, &self.command) {
                (Mode::Command, false, self.command.clone())
            } else if same_set(&names, &self.dictate) {
                (Mode::Dictate, self.toggle, self.dictate.clone())
            } else if let Some((id, combo)) = self.mode_combo(&names) {
                // A Mode's own shortcut: hold to talk, or press once in toggle mode.
                self.active = Some(Active {
                    mode: Mode::Dictate,
                    toggled: false,
                    hands_free: self.toggle,
                    started_at: now,
                    combo,
                    released_since_lock: false,
                    tapped: false,
                    waiting_tap: false,
                    tap_deadline: 0,
                    second_press_at: None,
                    app_mode: Some(id.clone()),
                });
                if !is_modifier(code) {
                    // Its letter must not reach the app (Win+Ctrl+D, say).
                    self.swallowed.push(code);
                    out.swallow = true;
                }
                if has_meta {
                    out.actions.push(Action::MaskStartMenu);
                }
                emit(
                    out,
                    HotkeyEvent::StartMode {
                        id,
                        hands_free: self.toggle,
                    },
                );
                return;
            } else {
                return;
            };
            let toggled =
                self.toggle && mode == Mode::Dictate && !same_set(&names, &self.hands_free);
            self.active = Some(Active {
                mode,
                toggled,
                hands_free,
                started_at: now,
                combo: combo.unwrap_or_default(),
                released_since_lock: false,
                tapped: false,
                waiting_tap: false,
                tap_deadline: 0,
                second_press_at: None,
                app_mode: None,
            });
            if has_meta {
                out.actions.push(Action::MaskStartMenu);
            }
            emit(out, HotkeyEvent::Start { mode, hands_free });
            return;
        };

        // Dictate just began and the keys now make a Mode's shortcut that
        // starts with them (Ctrl+Win, then T): dictate in that Mode instead.
        if a.mode == Mode::Dictate
            && a.app_mode.is_none()
            && !a.released_since_lock
            && now - a.started_at < SHORTCUT_GRACE_MS
            && let Some((id, _)) = self
                .modes
                .iter()
                .find(|(_, c)| same_set(&names, &Some(c.clone())))
                .cloned()
        {
            // Letting go of the added key does not stop the dictation; the
            // Dictate keys still do.
            a.app_mode = Some(id.clone());
            if !is_modifier(code) {
                self.swallowed.push(code);
                out.swallow = true;
            }
            emit(out, HotkeyEvent::SwitchMode(id));
            return;
        }
        if a.hands_free && a.toggled && a.mode == Mode::Dictate && same_set(&names, &self.command) {
            // Command is hold-to-talk: the press that began as a toggle
            // becomes a held Command, as with hold-to-talk dictation.
            if let Some(cmd) = &self.command {
                a.hands_free = false;
                a.toggled = false;
                a.mode = Mode::Command;
                a.combo = cmd.clone();
                emit(out, HotkeyEvent::ModeChange(Mode::Command));
            }
            return;
        }
        if a.hands_free {
            if a.released_since_lock
                && (same_set(&names, &self.dictate)
                    || same_set(&names, &self.hands_free)
                    || same_set(&names, &Some(a.combo.clone())))
            {
                if a.app_mode.is_some() && !is_modifier(code) {
                    self.swallowed.push(code);
                    out.swallow = true;
                }
                if has_meta {
                    out.actions.push(Action::MaskStartMenu);
                }
                self.active = None;
                self.blocked = true;
                emit(out, HotkeyEvent::Stop);
            }
            return;
        }

        // First tap done, waiting to see if a second one follows.
        if a.waiting_tap {
            if same_set(&names, &Some(a.combo.clone())) {
                // Its release decides: a quick tap turns on hands-free, a
                // held press (a finger that slipped and pressed again) is
                // ordinary hold-to-talk and stops when let go.
                a.waiting_tap = false;
                a.second_press_at = Some(now);
                if has_meta {
                    out.actions.push(Action::MaskStartMenu);
                }
            } else if counts_as_other_key(&a.combo) {
                // A tap followed by ordinary typing: end the (empty) recording.
                self.active = None;
                self.blocked = true;
                emit(out, HotkeyEvent::Cancel { silent: true });
            }
            return;
        }

        // Push-to-talk in progress: upgrades first, then shortcut detection.
        if same_set(&names, &self.hands_free) {
            a.hands_free = true;
            emit(out, HotkeyEvent::Lock);
            return;
        }
        if a.mode == Mode::Dictate
            && same_set(&names, &self.command)
            && let Some(cmd) = &self.command
        {
            a.mode = Mode::Command;
            a.combo = cmd.clone();
            emit(out, HotkeyEvent::ModeChange(Mode::Command));
            return;
        }
        if counts_as_other_key(&a.combo) && now - a.started_at < SHORTCUT_GRACE_MS {
            self.active = None;
            self.blocked = true;
            emit(out, HotkeyEvent::Cancel { silent: true });
        }
    }

    fn release(&mut self, code: KeyCode, now: i64, acts: &mut Vec<Action>) {
        self.held.retain(|&k| k != code);
        let c = canon(code);

        if let Some(r) = &self.recorder {
            if self.held.is_empty() && !r.max.is_empty() {
                let keys = if r.max == [VK_ESCAPE] {
                    None
                } else {
                    Some(r.max.iter().map(|&k| code_name(k)).collect())
                };
                acts.push(Action::Recorded { id: r.id, keys });
                self.recorder = None;
            }
            return;
        }

        if self.held.is_empty() {
            self.blocked = false;
        }
        let Some(a) = self.active.as_mut() else {
            return;
        };
        if a.hands_free {
            if self.held.is_empty() {
                a.released_since_lock = true;
            }
            return;
        }
        if a.waiting_tap {
            return;
        }
        if !a.combo.contains(&c) {
            return;
        }
        // Another key of the shortcut is still down: a finger lifted and
        // pressed again while the other key stayed held. Only a press where
        // the whole shortcut goes up counts as a tap; a quick lift like this
        // is ignored so it cannot turn on hands-free.
        let rest_held = self.held.iter().any(|&k| a.combo.contains(&canon(k)));
        if let Some(at) = a.second_press_at {
            if now - at < TAP_MS {
                if rest_held {
                    return;
                }
                // Second quick tap of the whole shortcut: hands-free.
                a.second_press_at = None;
                a.hands_free = true;
                a.released_since_lock = self.held.is_empty();
                acts.push(Action::Emit(HotkeyEvent::Lock));
                return;
            }
            a.second_press_at = None;
        } else if rest_held && a.mode == Mode::Dictate && now - a.started_at < TAP_MS {
            return;
        }
        // A short tap of Dictate may be the first half of a double-tap:
        // keep recording briefly and wait for the second tap.
        if a.mode == Mode::Dictate && !a.tapped && now - a.started_at < TAP_MS {
            a.tapped = true;
            a.waiting_tap = true;
            a.tap_deadline = now + DOUBLE_TAP_MS;
            return;
        }
        self.active = None;
        self.blocked = !self.held.is_empty();
        acts.push(Action::Emit(HotkeyEvent::Stop));
    }
}

// ---------------------------------------------------------------------------
// Win32 glue
// ---------------------------------------------------------------------------

use windows_sys::Win32::Foundation::{GetLastError, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::{
    GetCurrentThread, GetCurrentThreadId, SetThreadPriority, THREAD_PRIORITY_HIGHEST,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetMessageW, HC_ACTION, KBDLLHOOKSTRUCT, KillTimer,
    LLKHF_EXTENDED, LLKHF_INJECTED, MSG, PM_NOREMOVE, PeekMessageW, PostThreadMessageW, SetTimer,
    SetWindowsHookExW, UnhookWindowsHookEx, WH_KEYBOARD_LL, WM_APP, WM_KEYDOWN, WM_KEYUP, WM_QUIT,
    WM_SYSKEYDOWN, WM_SYSKEYUP, WM_TIMER,
};

/// Posted to the hook thread when an API call changed the timer deadlines.
const WM_WAKE: u32 = WM_APP + 0x31;
/// Posted to the hook thread to install the hook again.
const WM_REHOOK: u32 = WM_APP + 0x32;
/// `dwExtraInfo` of the test key that proves the hook still works ("VOHB").
/// The hook counts it and swallows it, so no app ever sees it.
const HEARTBEAT_TAG: usize = 0x564F_4842;

type RecordSender = oneshot::Sender<Option<Vec<String>>>;

struct Shared {
    m: HotkeyMachine,
    recorder: Option<(u64, RecordSender)>,
}

impl Shared {
    /// Delivers actions; returns true if the Start-menu mask must be sent.
    fn apply(&mut self, actions: Vec<Action>, tx: &UnboundedSender<HotkeyEvent>) -> bool {
        let mut mask = false;
        for a in actions {
            match a {
                Action::Emit(ev) => {
                    let _ = tx.send(ev);
                }
                Action::MaskStartMenu => mask = true,
                Action::Recorded { id, keys } => {
                    if self.recorder.as_ref().is_some_and(|(rid, _)| *rid == id)
                        && let Some((_, s)) = self.recorder.take()
                    {
                        let _ = s.send(keys);
                    }
                }
            }
        }
        mask
    }

    fn deadline(&self, now: i64) -> Option<i64> {
        let poll = self.m.any_held().then_some(now + POLL_MS);
        match (self.m.next_deadline(), poll) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }
}

struct Inner {
    state: Mutex<Shared>,
    tx: UnboundedSender<HotkeyEvent>,
    thread_id: u32,
    last_user_key_at: AtomicI64,
    /// Wall-clock ms until which modifier keys other programs inject are
    /// let through without counting (see `Hotkeys::ignore_injected_modifiers`).
    ignore_injected_until: AtomicI64,
    next_record_id: AtomicU64,
    epoch: Instant,
    /// Test keys the hook has seen.
    beats: AtomicU64,
    hook_installed: AtomicBool,
    stop: AtomicBool,
    watch: Mutex<HookWatch>,
}

impl Inner {
    fn lock(&self) -> MutexGuard<'_, Shared> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn mono(&self) -> i64 {
        self.epoch.elapsed().as_millis() as i64
    }

    /// Asks the hook thread to re-arm its timer.
    fn wake(&self) {
        unsafe { PostThreadMessageW(self.thread_id, WM_WAKE, 0, 0) };
    }

    /// Asks the hook thread to remove the hook and install it again.
    fn rehook(&self) {
        unsafe { PostThreadMessageW(self.thread_id, WM_REHOOK, 0, 0) };
    }

    fn watch(&self) -> MutexGuard<'_, HookWatch> {
        self.watch.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Hook thread only. Returns true to swallow the key.
    fn on_hook(&self, vk: u16, flags: u32, down: bool) -> bool {
        let extended = flags & LLKHF_EXTENDED != 0;
        let injected = flags & LLKHF_INJECTED != 0;
        if injected
            && is_modifier(vk)
            && now_ms() < self.ignore_injected_until.load(Ordering::Relaxed)
        {
            return false;
        }
        let code = if vk == VK_RETURN && extended {
            NUMPAD_ENTER
        } else {
            vk
        };
        // Typing counts; holding Alt or Shift, or the Fix-last shortcut
        // itself, does not (Fix-last asks whether anything was typed since).
        let fix_chord = vk == b'F' as u16 && os_key_down(0x12) && os_key_down(0x10);
        if down && vk != MASK_VK && vk != VK_NONE && !is_modifier(code) && !fix_chord {
            self.last_user_key_at.store(now_ms(), Ordering::Relaxed);
        }
        let now = self.mono();
        let (swallow, mask, deadline) = {
            let mut s = self.lock();
            let out = s.m.key(code, down, injected, now, Some(&os_key_down));
            let mask = s.apply(out.actions, &self.tx);
            (out.swallow, mask, s.deadline(now))
        };
        if mask {
            send_mask();
        }
        arm_timer(now, deadline);
        swallow
    }

    /// Hook thread only.
    fn on_timer(&self) {
        let now = self.mono();
        let deadline = {
            let mut s = self.lock();
            let acts = s.m.tick(now, Some(&os_key_down));
            s.apply(acts, &self.tx);
            s.deadline(now)
        };
        arm_timer(now, deadline);
    }

    /// Hook thread only.
    fn on_wake(&self) {
        let now = self.mono();
        let deadline = self.lock().deadline(now);
        arm_timer(now, deadline);
    }
}

thread_local! {
    static CTX: OnceCell<Arc<Inner>> = const { OnceCell::new() };
    /// (timer id, deadline) of the hook thread's single timer; id 0 = none.
    static TIMER: Cell<(usize, i64)> = const { Cell::new((0, 0)) };
}

fn os_key_down(code: KeyCode) -> bool {
    // While Vocalis types past held keys it lifts them for a moment: they
    // still count as down.
    if crate::input::lifting() {
        return true;
    }
    (unsafe { GetAsyncKeyState((code & 0xFF) as i32) } as u16 & 0x8000) != 0
}

/// Arms the thread timer for `deadline` unless one already fires earlier.
fn arm_timer(now: i64, deadline: Option<i64>) {
    let Some(d) = deadline else { return };
    TIMER.with(|t| {
        let (id, at) = t.get();
        if id != 0 && at <= d {
            return;
        }
        unsafe {
            if id != 0 {
                KillTimer(std::ptr::null_mut(), id);
            }
            let ms = (d - now).clamp(10, 0x7FFF_FFFF) as u32;
            let nid = SetTimer(std::ptr::null_mut(), 0, ms, None);
            t.set((nid, d));
        }
    });
}

fn key_input(vk: u16, up: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: if up { KEYEVENTF_KEYUP } else { 0 },
                time: 0,
                dwExtraInfo: INJECTED_TAG,
            },
        },
    }
}

/// Pressing Win and releasing it with no other key in between opens the
/// Start menu. A tap of an unassigned key while Win is down prevents that.
/// Sent from inside the hook callback so it is queued right behind the
/// current key event, well before Win's key-up.
fn send_mask() {
    let inputs = [key_input(MASK_VK, false), key_input(MASK_VK, true)];
    unsafe {
        SendInput(
            inputs.len() as u32,
            inputs.as_ptr(),
            size_of::<INPUT>() as i32,
        )
    };
}

unsafe extern "system" fn hook_proc(ncode: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if ncode == HC_ACTION as i32 && lparam != 0 {
        // SAFETY: for HC_ACTION, lparam points to a KBDLLHOOKSTRUCT.
        let kb = unsafe { &*(lparam as *const KBDLLHOOKSTRUCT) };
        if kb.dwExtraInfo == HEARTBEAT_TAG {
            let down = wparam as u32 == WM_KEYDOWN || wparam as u32 == WM_SYSKEYDOWN;
            if down {
                CTX.with(|c| {
                    if let Some(i) = c.get() {
                        i.beats.fetch_add(1, Ordering::SeqCst);
                    }
                });
            }
            return 1;
        }
        // Our own typing carries INJECTED_TAG; everything else counts,
        // including keys other tools inject.
        if kb.dwExtraInfo != INJECTED_TAG {
            let msg = wparam as u32;
            let down = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;
            let up = msg == WM_KEYUP || msg == WM_SYSKEYUP;
            // A panic must not unwind into Windows (that aborts the process
            // and can leave keys logically down); treat it as "pass the key on".
            let (vk, flags) = (kb.vkCode as u16, kb.flags);
            if (down || up)
                && std::panic::catch_unwind(|| {
                    CTX.with(|c| c.get().is_some_and(|i| i.on_hook(vk, flags, down)))
                })
                .unwrap_or(false)
            {
                return 1;
            }
        }
    }
    unsafe { CallNextHookEx(std::ptr::null_mut(), ncode, wparam, lparam) }
}

fn hook_thread(
    combos: HotkeyCombos,
    tx: UnboundedSender<HotkeyEvent>,
    ready: std::sync::mpsc::Sender<Result<Arc<Inner>, String>>,
) {
    unsafe {
        let mut msg: MSG = std::mem::zeroed();
        // Create this thread's message queue before anyone posts to it.
        PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_NOREMOVE);
        SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);

        let inner = Arc::new(Inner {
            state: Mutex::new(Shared {
                m: HotkeyMachine::new(&combos),
                recorder: None,
            }),
            tx,
            thread_id: GetCurrentThreadId(),
            last_user_key_at: AtomicI64::new(0),
            ignore_injected_until: AtomicI64::new(0),
            next_record_id: AtomicU64::new(1),
            epoch: Instant::now(),
            beats: AtomicU64::new(0),
            hook_installed: AtomicBool::new(false),
            stop: AtomicBool::new(false),
            watch: Mutex::new(HookWatch::new()),
        });
        CTX.with(|c| {
            let _ = c.set(inner.clone());
        });

        let install = || {
            SetWindowsHookExW(
                WH_KEYBOARD_LL,
                Some(hook_proc),
                GetModuleHandleW(std::ptr::null()),
                0,
            )
        };
        let mut hook = install();
        if hook.is_null() {
            let _ = ready.send(Err(format!(
                "SetWindowsHookExW failed (error {})",
                GetLastError()
            )));
            return;
        }
        inner.hook_installed.store(true, Ordering::SeqCst);
        let _ = ready.send(Ok(inner.clone()));
        {
            use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
                MOD_ALT, MOD_NOREPEAT, MOD_SHIFT, RegisterHotKey,
            };
            // Taken by another app: the tray item still works.
            RegisterHotKey(
                std::ptr::null_mut(),
                PASTE_LAST_ID,
                MOD_ALT | MOD_SHIFT | MOD_NOREPEAT,
                b'Z' as u32,
            );
            RegisterHotKey(
                std::ptr::null_mut(),
                FIX_LAST_ID,
                MOD_ALT | MOD_SHIFT | MOD_NOREPEAT,
                b'F' as u32,
            );
        }

        loop {
            let r = GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0);
            if r == 0 || r == -1 {
                break;
            }
            if msg.hwnd.is_null() && msg.message == WM_TIMER {
                let (id, _) = TIMER.with(|t| t.get());
                if msg.wParam == id {
                    KillTimer(std::ptr::null_mut(), id);
                    TIMER.with(|t| t.set((0, 0)));
                    let _ =
                        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| inner.on_timer()));
                }
            } else if msg.hwnd.is_null()
                && msg.message == windows_sys::Win32::UI::WindowsAndMessaging::WM_HOTKEY
                && msg.wParam == PASTE_LAST_ID as usize
            {
                let _ = inner.tx.send(HotkeyEvent::PasteLast);
            } else if msg.hwnd.is_null()
                && msg.message == windows_sys::Win32::UI::WindowsAndMessaging::WM_HOTKEY
                && msg.wParam == FIX_LAST_ID as usize
            {
                let _ = inner.tx.send(HotkeyEvent::FixLast);
            } else if msg.hwnd.is_null() && msg.message == WM_REHOOK {
                if !hook.is_null() {
                    UnhookWindowsHookEx(hook);
                }
                hook = install();
                inner
                    .hook_installed
                    .store(!hook.is_null(), Ordering::SeqCst);
            } else if msg.hwnd.is_null() && msg.message == WM_WAKE {
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| inner.on_wake()));
            } else {
                DispatchMessageW(&msg);
            }
        }
        windows_sys::Win32::UI::Input::KeyboardAndMouse::UnregisterHotKey(
            std::ptr::null_mut(),
            PASTE_LAST_ID,
        );
        windows_sys::Win32::UI::Input::KeyboardAndMouse::UnregisterHotKey(
            std::ptr::null_mut(),
            FIX_LAST_ID,
        );
        inner.stop.store(true, Ordering::SeqCst);
        inner.hook_installed.store(false, Ordering::SeqCst);
        if !hook.is_null() {
            UnhookWindowsHookEx(hook);
        }
    }
}

/// Tick of the person's last keyboard or mouse input (any program's).
fn last_input_tick() -> u32 {
    let mut info = LASTINPUTINFO {
        cbSize: size_of::<LASTINPUTINFO>() as u32,
        dwTime: 0,
    };
    // SAFETY: `info` is a valid LASTINPUTINFO with its size set.
    unsafe { GetLastInputInfo(&mut info) };
    info.dwTime
}

/// Injects the test key. False if Windows refused it (locked screen, a
/// window of a higher privilege), which says nothing about the hook.
fn send_beat() -> bool {
    let mut down = key_input(MASK_VK, false);
    let mut up = key_input(MASK_VK, true);
    // SAFETY: both are fully initialised keyboard inputs.
    unsafe {
        down.Anonymous.ki.dwExtraInfo = HEARTBEAT_TAG;
        up.Anonymous.ki.dwExtraInfo = HEARTBEAT_TAG;
        let inputs = [down, up];
        SendInput(
            inputs.len() as u32,
            inputs.as_ptr(),
            size_of::<INPUT>() as i32,
        ) == inputs.len() as u32
    }
}

/// Watches the hook while the app runs; see `hookwatch.rs`.
fn watchdog(inner: Arc<Inner>) {
    let mut prev_input = last_input_tick();
    while !inner.stop.load(Ordering::SeqCst) {
        std::thread::sleep(Duration::from_millis(hookwatch::TICK_MS as u64));
        let now_input = last_input_tick();
        let input = now_input != prev_input;
        prev_input = now_input;
        if !inner.hook_installed.load(Ordering::SeqCst) {
            // An earlier install failed: try again.
            inner.rehook();
            continue;
        }
        let busy = {
            let s = inner.lock();
            s.m.any_held() || s.m.holding_keys()
        };
        let now = now_ms();
        let beats = inner.beats.load(Ordering::SeqCst);
        let step = inner.watch().tick(Tick {
            now,
            input,
            busy,
            beats,
        });
        match step {
            Step::Idle => {}
            Step::SendBeat => {
                let ok = send_beat();
                inner.watch().beat_sent(now, ok, beats);
                // Our own test key is not the person's input.
                prev_input = last_input_tick();
            }
            Step::Reinstall(_) => inner.rehook(),
        }
    }
}

/// What a test of the hook found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HookCheck {
    Working,
    /// It did not answer; it is being installed again.
    Reinstalled,
    /// Windows would not take the test key (locked screen, other privileges).
    Unknown,
}

/// Handle to the global keyboard hook. Cheap to clone.
#[derive(Clone)]
pub struct Hotkeys {
    inner: Arc<Inner>,
}

impl Hotkeys {
    /// Installs the hook on a dedicated thread. Events go to `tx`.
    pub fn start(
        combos: HotkeyCombos,
        tx: UnboundedSender<HotkeyEvent>,
    ) -> Result<Hotkeys, String> {
        let (rtx, rrx) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .name("vocalis-hotkeys".into())
            .spawn(move || hook_thread(combos, tx, rtx))
            .map_err(|e| format!("could not start the keyboard hook thread: {e}"))?;
        let inner = rrx
            .recv()
            .map_err(|_| "keyboard hook thread exited".to_string())??;
        let watched = inner.clone();
        std::thread::Builder::new()
            .name("vocalis-hook-watch".into())
            .spawn(move || watchdog(watched))
            .map_err(|e| format!("could not start the hook watcher: {e}"))?;
        Ok(Hotkeys { inner })
    }

    /// Tests the hook now (blocking, about a second at most): a test key
    /// goes out and the hook must see it. A hook that does not answer is
    /// installed again.
    pub fn check_now(&self) -> HookCheck {
        let i = &self.inner;
        if !i.hook_installed.load(Ordering::SeqCst) {
            i.rehook();
            return HookCheck::Reinstalled;
        }
        let before = i.beats.load(Ordering::SeqCst);
        if !send_beat() {
            return HookCheck::Unknown;
        }
        let t0 = Instant::now();
        while t0.elapsed() < Duration::from_millis(1000) {
            if i.beats.load(Ordering::SeqCst) > before {
                i.watch().verified(now_ms(), true);
                return HookCheck::Working;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        i.watch().verified(now_ms(), false);
        i.rehook();
        HookCheck::Reinstalled
    }

    /// What the watcher knows, and whether the hook is installed.
    pub fn health(&self) -> (hookwatch::Health, bool) {
        (
            self.inner.watch().health(now_ms()),
            self.inner.hook_installed.load(Ordering::SeqCst),
        )
    }

    pub fn set_mode_combos(&self, modes: &[(String, Vec<String>)]) {
        self.inner.lock().m.set_mode_combos(modes);
    }

    pub fn set_combos(&self, combos: HotkeyCombos) {
        self.inner.lock().m.set_combos(&combos);
    }

    pub fn set_enabled(&self, enabled: bool) {
        self.inner.lock().m.set_enabled(enabled);
    }

    pub fn set_toggle(&self, toggle: bool) {
        self.inner.lock().m.set_toggle(toggle);
    }

    /// Programmatic stop (tray menu, max duration).
    pub fn reset(&self) {
        self.inner.lock().m.reset();
    }

    /// True while the person is physically holding keys that typed text would
    /// combine with: a push-to-talk shortcut, or any modifier.
    pub fn holding_keys(&self) -> bool {
        self.inner.lock().m.holding_keys()
    }

    /// For the next `ms`, modifier keys that another program injects pass
    /// through without counting. Bringing a window back in front of PowerToys
    /// Shortcut Guide makes PowerToys send a Win key-up (and down again),
    /// which would otherwise end a held push-to-talk.
    pub fn ignore_injected_modifiers(&self, ms: i64) {
        self.inner
            .ignore_injected_until
            .store(now_ms() + ms, Ordering::Relaxed);
    }

    /// True while the person physically holds this virtual key (the hook
    /// ignores keys Vocalis injects; codes it keeps may carry EXT).
    pub fn is_held(&self, vk: KeyCode) -> bool {
        self.inner.lock().m.held.iter().any(|&k| k & 0xFF == vk)
    }

    /// Wall-clock ms of the last key press not injected by Vocalis.
    pub fn last_user_key_at(&self) -> i64 {
        self.inner.last_user_key_at.load(Ordering::Relaxed)
    }

    /// Captures the next key combination the user presses (Settings): press
    /// the keys, then release them all. None on timeout, on Esc alone, or
    /// when another record() call takes over. The keys pressed meanwhile are
    /// swallowed so the chosen shortcut does not act on other apps.
    pub async fn record(&self, timeout: Duration) -> Option<Vec<String>> {
        let id = self.inner.next_record_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        {
            let mut s = self.inner.lock();
            let now = self.inner.mono();
            let ms = timeout.as_millis().min(i64::MAX as u128) as i64;
            let acts = s.m.start_record(id, now, ms);
            s.apply(acts, &self.inner.tx);
            s.recorder = Some((id, tx));
        }
        self.inner.wake();

        struct Guard<'a>(&'a Inner, u64);
        impl Drop for Guard<'_> {
            fn drop(&mut self) {
                let mut s = self.0.lock();
                s.m.cancel_record(self.1);
                if s.recorder.as_ref().is_some_and(|(rid, _)| *rid == self.1) {
                    s.recorder = None;
                }
            }
        }
        let _guard = Guard(&self.inner, id);
        // The hook thread enforces the timeout; this is only a safety net.
        tokio::time::timeout(timeout + Duration::from_secs(1), rx)
            .await
            .ok()
            .and_then(|r| r.ok())
            .flatten()
    }

    /// Removes the hook and ends its thread.
    pub fn shutdown(&self) {
        unsafe { PostThreadMessageW(self.inner.thread_id, WM_QUIT, 0, 0) };
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use HotkeyEvent::*;

    fn combos() -> HotkeyCombos {
        let v = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        HotkeyCombos {
            dictate: v(&["Ctrl", "Meta"]),
            hands_free: v(&["Ctrl", "Meta", "Space"]),
            command: v(&["Ctrl", "Meta", "Alt"]),
        }
    }

    fn k(name: &str) -> KeyCode {
        name_to_code(name).unwrap_or_else(|| panic!("unknown key {name}"))
    }

    struct Rig {
        m: HotkeyMachine,
        t: i64,
        events: Vec<HotkeyEvent>,
        masks: usize,
        recorded: Vec<(u64, Option<Vec<String>>)>,
        /// Keys the "OS" reports as up even though the machine holds them.
        os_up: Vec<KeyCode>,
        use_os: bool,
    }

    impl Rig {
        fn new() -> Self {
            Rig {
                m: HotkeyMachine::new(&combos()),
                t: 1_000,
                events: vec![],
                masks: 0,
                recorded: vec![],
                os_up: vec![],
                use_os: false,
            }
        }
        fn take(&mut self, acts: Vec<Action>) {
            for a in acts {
                match a {
                    Action::Emit(e) => self.events.push(e),
                    Action::MaskStartMenu => self.masks += 1,
                    Action::Recorded { id, keys } => self.recorded.push((id, keys)),
                }
            }
        }
        fn feed(&mut self, code: KeyCode, down: bool) -> bool {
            self.feed_ex(code, down, false)
        }
        fn feed_ex(&mut self, code: KeyCode, down: bool, injected: bool) -> bool {
            let os_up = self.os_up.clone();
            let oracle = move |c: KeyCode| !os_up.contains(&c);
            let os: Option<&dyn Fn(KeyCode) -> bool> =
                if self.use_os { Some(&oracle) } else { None };
            let out = self.m.key(code, down, injected, self.t, os);
            self.take(out.actions);
            out.swallow
        }
        fn down(&mut self, name: &str) -> bool {
            self.feed(k(name), true)
        }
        fn up(&mut self, name: &str) -> bool {
            self.feed(k(name), false)
        }
        /// Advances time, firing the timer like the hook thread would.
        fn wait(&mut self, ms: i64) {
            let end = self.t + ms;
            while let Some(d) = self.m.next_deadline() {
                if d > end {
                    break;
                }
                self.t = d;
                let acts = self.m.tick(self.t, None);
                self.take(acts);
            }
            self.t = end;
        }
        fn poll(&mut self) {
            let os_up = self.os_up.clone();
            let oracle = move |c: KeyCode| !os_up.contains(&c);
            let acts = self.m.tick(self.t, Some(&oracle));
            self.take(acts);
        }
        fn press_combo(&mut self) {
            self.down("Ctrl");
            self.down("Meta");
        }
        fn release_combo(&mut self) {
            self.up("Meta");
            self.up("Ctrl");
        }
        fn tap_combo(&mut self) {
            self.press_combo();
            self.wait(40);
            self.release_combo();
        }
    }

    const START: HotkeyEvent = Start {
        mode: Mode::Dictate,
        hands_free: false,
    };

    // ---- Modes' own shortcuts ----

    fn with_modes(list: &[(&str, &[&str])]) -> Rig {
        let mut r = Rig::new();
        let modes: Vec<(String, Vec<String>)> = list
            .iter()
            .map(|(id, keys)| (id.to_string(), keys.iter().map(|k| k.to_string()).collect()))
            .collect();
        r.m.set_mode_combos(&modes);
        r
    }

    fn start_mode(id: &str, hands_free: bool) -> HotkeyEvent {
        StartMode {
            id: id.into(),
            hands_free,
        }
    }

    #[test]
    fn a_modes_shortcut_dictates_in_that_mode_while_held() {
        let mut r = with_modes(&[("translate", &["Ctrl", "Alt", "T"])]);
        r.down("Ctrl");
        r.down("Alt");
        assert!(r.events.is_empty());
        assert!(r.down("T"), "the T never reaches the app");
        assert_eq!(r.events, vec![start_mode("translate", false)]);
        r.wait(2000);
        assert!(r.up("T"), "its key-up is swallowed too");
        assert_eq!(r.events, vec![start_mode("translate", false), Stop]);
        r.up("Alt");
        r.up("Ctrl");
        assert!(r.m.swallowed.is_empty());
    }

    #[test]
    fn in_toggle_mode_a_modes_shortcut_starts_and_a_second_press_stops() {
        let mut r = with_modes(&[("translate", &["Ctrl", "Alt", "T"])]);
        r.m.set_toggle(true);
        for name in ["Ctrl", "Alt", "T"] {
            r.down(name);
        }
        r.wait(50);
        for name in ["T", "Alt", "Ctrl"] {
            r.up(name);
        }
        assert_eq!(r.events, vec![start_mode("translate", true)]);
        r.wait(3000);
        for name in ["Ctrl", "Alt", "T"] {
            r.down(name);
        }
        assert_eq!(r.events, vec![start_mode("translate", true), Stop]);
    }

    #[test]
    fn completing_a_modes_shortcut_right_after_dictate_switches_to_it() {
        let mut r = with_modes(&[("translate", &["Ctrl", "Meta", "T"])]);
        r.press_combo();
        r.wait(100);
        assert!(
            r.down("T"),
            "swallowed, so Win+Ctrl+T does nothing in the app"
        );
        assert_eq!(r.events, vec![START, SwitchMode("translate".into())]);
        r.up("T");
        r.wait(2000);
        assert_eq!(r.events.len(), 2, "letting go of T does not stop it");
        r.release_combo();
        assert_eq!(r.events.last(), Some(&Stop));
    }

    #[test]
    fn too_late_the_added_key_is_just_a_key() {
        let mut r = with_modes(&[("translate", &["Ctrl", "Meta", "T"])]);
        r.press_combo();
        r.wait(SHORTCUT_GRACE_MS + 50);
        assert!(!r.down("T"));
        assert_eq!(r.events, vec![START]);
    }

    #[test]
    fn a_mode_shortcut_that_is_already_taken_is_left_out() {
        let mut r = with_modes(&[
            ("a", &["Ctrl", "Meta"]),
            ("b", &["Ctrl", "Alt", "T"]),
            ("c", &["Alt", "Ctrl", "T"]),
        ]);
        r.press_combo();
        assert_eq!(r.events, vec![START], "Dictate wins");
        r.release_combo();
        r.wait(2000);
        r.events.clear();
        for name in ["Ctrl", "Alt", "T"] {
            r.down(name);
        }
        assert_eq!(
            r.events,
            vec![start_mode("b", false)],
            "the first Mode wins"
        );
    }

    #[test]
    fn a_double_tap_of_a_modes_shortcut_turns_on_hands_free() {
        let mut r = with_modes(&[("translate", &["Ctrl", "Alt", "T"])]);
        for _ in 0..2 {
            for name in ["Ctrl", "Alt", "T"] {
                r.down(name);
            }
            r.wait(40);
            for name in ["T", "Alt", "Ctrl"] {
                r.up(name);
            }
            r.wait(60);
        }
        assert_eq!(r.events, vec![start_mode("translate", false), Lock]);
    }

    // ---- ported from test/flow.test.js ----

    #[test]
    fn double_tap_turns_on_hands_free_without_restarting() {
        let mut r = Rig::new();
        r.press_combo();
        r.release_combo();
        r.wait(120);
        r.press_combo();
        r.release_combo();
        assert_eq!(r.events, vec![START, Lock]);
        assert!(r.m.active.as_ref().is_some_and(|a| a.hands_free));
        // A single press of Ctrl+Win stops it.
        r.wait(50);
        r.press_combo();
        assert_eq!(r.events, vec![START, Lock, Stop]);
        r.release_combo();
        r.wait(1000);
        assert_eq!(r.events, vec![START, Lock, Stop]);
    }

    #[test]
    fn single_tap_stops_after_the_double_tap_window() {
        let mut r = Rig::new();
        r.press_combo();
        r.release_combo();
        assert_eq!(r.events, vec![START]);
        r.wait(DOUBLE_TAP_MS - 1);
        assert_eq!(r.events, vec![START]);
        r.wait(100);
        assert_eq!(r.events, vec![START, Stop]);
    }

    #[test]
    fn holding_to_talk_stops_on_release() {
        let mut r = Rig::new();
        r.press_combo();
        r.wait(400);
        r.up("Meta");
        assert_eq!(r.events, vec![START, Stop]);
        r.up("Ctrl");
        assert_eq!(r.events, vec![START, Stop]);
    }

    #[test]
    fn ctrl_win_space_locks_hands_free() {
        let mut r = Rig::new();
        r.press_combo();
        r.down("Space");
        r.up("Space");
        r.release_combo();
        assert_eq!(r.events, vec![START, Lock]);
        r.wait(2000);
        assert_eq!(r.events, vec![START, Lock]);
        // Next press of the combo stops.
        r.press_combo();
        assert_eq!(r.events, vec![START, Lock, Stop]);
    }

    // ---- more behaviour ----

    #[test]
    fn alt_switches_to_command_mode() {
        let mut r = Rig::new();
        r.press_combo();
        r.wait(100);
        r.down("Alt");
        assert_eq!(r.events, vec![START, ModeChange(Mode::Command)]);
        r.wait(500);
        r.up("Alt"); // Alt is part of the command combo now: releasing it stops
        assert_eq!(r.events, vec![START, ModeChange(Mode::Command), Stop]);
        r.release_combo();
        assert_eq!(r.events.len(), 3);
    }

    #[test]
    fn command_combo_pressed_directly_starts_command_and_has_no_tap_window() {
        let mut r = Rig::new();
        r.down("Ctrl");
        r.down("Alt");
        r.down("Meta");
        assert_eq!(
            r.events,
            vec![Start {
                mode: Mode::Command,
                hands_free: false
            }]
        );
        r.up("Meta");
        assert_eq!(r.events.last(), Some(&Stop));
    }

    #[test]
    fn hands_free_combo_pressed_directly_starts_hands_free() {
        let mut r = Rig::new();
        r.down("Space");
        r.down("Ctrl");
        r.down("Meta");
        assert_eq!(
            r.events,
            vec![Start {
                mode: Mode::Dictate,
                hands_free: true
            }]
        );
        // Still holding: pressing the combo again does nothing until all released.
        r.up("Space");
        r.down("Space");
        assert_eq!(r.events.len(), 1);
        r.up("Space");
        r.release_combo();
        r.press_combo();
        assert_eq!(r.events.last(), Some(&Stop));
    }

    #[test]
    fn esc_cancels_while_recording_and_emits_escape_otherwise() {
        let mut r = Rig::new();
        r.down("Escape");
        r.up("Escape");
        assert_eq!(r.events, vec![Escape]);
        r.press_combo();
        r.wait(500);
        r.down("Escape");
        assert_eq!(r.events, vec![Escape, START, Cancel { silent: false }]);
        // Blocked until every key is up: releasing the combo does nothing.
        r.up("Escape");
        r.release_combo();
        assert_eq!(r.events.len(), 3);
        r.press_combo();
        assert_eq!(r.events.last(), Some(&START));
    }

    #[test]
    fn esc_during_hands_free_cancels() {
        let mut r = Rig::new();
        r.tap_combo();
        r.wait(100);
        r.tap_combo();
        assert_eq!(r.events, vec![START, Lock]);
        r.wait(3000);
        r.down("Escape");
        r.up("Escape");
        assert_eq!(r.events, vec![START, Lock, Cancel { silent: false }]);
        assert!(!r.m.is_recording());
    }

    #[test]
    fn esc_repeat_does_not_emit_twice() {
        let mut r = Rig::new();
        r.down("Escape");
        r.down("Escape");
        r.down("Escape");
        r.up("Escape");
        assert_eq!(r.events, vec![Escape]);
    }

    #[test]
    fn tap_followed_by_another_key_is_a_silent_cancel() {
        let mut r = Rig::new();
        r.tap_combo();
        r.wait(100);
        r.down("D");
        assert_eq!(r.events, vec![START, Cancel { silent: true }]);
        r.up("D");
        r.wait(1000);
        assert_eq!(r.events.len(), 2);
    }

    #[test]
    fn shortcut_within_grace_is_cancelled_silently() {
        let mut r = Rig::new();
        r.press_combo();
        r.wait(100);
        r.down("D"); // Ctrl+Win+D
        assert_eq!(r.events, vec![START, Cancel { silent: true }]);
        r.up("D");
        r.release_combo();
        assert_eq!(r.events.len(), 2);
    }

    #[test]
    fn other_keys_after_grace_are_ignored() {
        let mut r = Rig::new();
        r.press_combo();
        r.wait(SHORTCUT_GRACE_MS + 50);
        r.down("D");
        r.up("D");
        assert_eq!(r.events, vec![START]);
        r.up("Meta");
        assert_eq!(r.events, vec![START, Stop]);
    }

    #[test]
    fn key_repeat_while_held_does_nothing() {
        let mut r = Rig::new();
        r.press_combo();
        for _ in 0..20 {
            r.wait(33);
            r.down("Meta"); // auto-repeat
        }
        r.down("Ctrl");
        assert_eq!(r.events, vec![START]);
        r.up("Meta");
        assert_eq!(r.events, vec![START, Stop]);
    }

    #[test]
    fn combo_keys_released_in_any_order() {
        for first in ["Ctrl", "Meta"] {
            let other = if first == "Ctrl" { "Meta" } else { "Ctrl" };
            let mut r = Rig::new();
            r.down(other);
            r.down(first);
            r.wait(500);
            r.up(first);
            assert_eq!(r.events, vec![START, Stop]);
            assert!(r.m.blocked);
            // Pressing the released key again while the other is held: blocked.
            r.down(first);
            assert_eq!(r.events.len(), 2);
            r.up(first);
            r.up(other);
            assert!(!r.m.blocked);
            r.press_combo();
            assert_eq!(r.events.last(), Some(&START));
        }
    }

    #[test]
    fn tap_released_in_either_order_then_second_tap_locks() {
        let mut r = Rig::new();
        r.down("Meta");
        r.down("Ctrl");
        r.up("Ctrl");
        r.up("Meta");
        r.wait(200);
        r.down("Meta");
        r.down("Ctrl");
        // Nothing yet: the second press might be held.
        assert_eq!(r.events, vec![START]);
        r.up("Ctrl");
        // Meta is still down, so the tap is not finished yet.
        assert_eq!(r.events, vec![START]);
        r.up("Meta");
        assert_eq!(r.events, vec![START, Lock]);
        r.wait(1000);
        assert_eq!(r.events, vec![START, Lock]);
    }

    #[test]
    fn ctrl_lifted_twice_while_win_held_is_not_hands_free() {
        // Pressing Ctrl+Win, the Ctrl finger lifts and presses again twice
        // in quick succession while Win stays down, then holds for the
        // sentence. That is hold-to-talk: letting go must stop.
        let mut r = Rig::new();
        r.press_combo();
        r.wait(60);
        r.up("Ctrl");
        r.wait(40);
        r.down("Ctrl");
        r.wait(60);
        r.up("Ctrl");
        r.wait(40);
        r.down("Ctrl");
        assert_eq!(r.events, vec![START]);
        r.wait(3000);
        assert!(r.m.holding_keys());
        r.release_combo();
        r.wait(1000);
        assert_eq!(r.events, vec![START, Stop]);
        assert!(!r.m.is_recording());
    }

    #[test]
    fn quick_lift_of_one_key_keeps_recording() {
        // Right after the start one key lifts for a moment and comes back:
        // the dictation goes on and stops only when the shortcut is let go.
        let mut r = Rig::new();
        r.press_combo();
        r.wait(80);
        r.up("Meta");
        r.wait(50);
        r.down("Meta");
        assert_eq!(r.events, vec![START]);
        r.wait(2000);
        r.up("Ctrl");
        assert_eq!(r.events, vec![START, Stop]);
    }

    #[test]
    fn win_l_with_missing_key_ups_recovers_on_next_press() {
        let mut r = Rig::new();
        r.use_os = true;
        // Win+L locks the PC; the key-ups go to the secure desktop.
        r.down("Meta");
        r.down("L");
        assert!(r.events.is_empty());
        r.os_up = vec![k("Meta"), k("L")];
        r.wait(60_000);
        // Back from the lock screen: Ctrl+Win must work at once.
        r.down("Ctrl");
        assert_eq!(r.m.held, vec![k("Ctrl")]);
        r.down("Meta");
        assert_eq!(r.events, vec![START]);
    }

    #[test]
    fn locking_while_holding_push_to_talk_stops_via_poll() {
        let mut r = Rig::new();
        r.press_combo();
        r.wait(1000);
        r.down("L"); // after the grace period: ignored
        assert_eq!(r.events, vec![START]);
        // Lock screen: no key-ups arrive, the OS reports all keys up.
        r.os_up = vec![k("Ctrl"), k("Meta"), k("L")];
        r.wait(POLL_MS);
        r.poll();
        assert_eq!(r.events, vec![START, Stop]);
        assert!(r.m.held.is_empty());
        assert!(!r.m.blocked);
        assert!(!r.m.holding_keys());
    }

    #[test]
    fn poll_with_keys_still_down_changes_nothing() {
        let mut r = Rig::new();
        r.press_combo();
        for _ in 0..10 {
            r.wait(POLL_MS);
            r.poll();
        }
        assert_eq!(r.events, vec![START]);
        assert!(r.m.holding_keys());
    }

    #[test]
    fn stuck_modifier_is_dropped_like_js_reconcile() {
        let mut r = Rig::new();
        r.use_os = true;
        // Alt went down, its key-up was lost.
        r.down("Alt");
        r.os_up = vec![k("Alt")];
        r.press_combo();
        // Without reconcile this would be Ctrl+Win+Alt (command).
        assert_eq!(r.events, vec![START]);
        assert_eq!(r.m.held, vec![k("Ctrl"), k("Meta")]);
    }

    #[test]
    fn stuck_non_modifier_is_dropped_too() {
        let mut r = Rig::new();
        r.use_os = true;
        r.down("Space");
        r.os_up = vec![k("Space")];
        r.press_combo();
        // Without reconcile this would be the hands-free combo.
        assert_eq!(r.events, vec![START]);
    }

    #[test]
    fn current_key_is_never_reconciled_away() {
        let mut r = Rig::new();
        r.use_os = true;
        // The OS state for the key being processed is not updated yet.
        r.os_up = vec![k("Meta")];
        r.down("Ctrl");
        r.down("Meta");
        assert_eq!(r.events, vec![START]);
    }

    #[test]
    fn re_press_during_tap_window() {
        // Only one combo key pressed again: nothing; the window still ends it.
        let mut r = Rig::new();
        r.tap_combo();
        r.wait(100);
        r.down("Ctrl");
        r.up("Ctrl");
        assert_eq!(r.events, vec![START]);
        r.wait(DOUBLE_TAP_MS);
        assert_eq!(r.events, vec![START, Stop]);
        // A fresh press after the window starts a new session.
        r.press_combo();
        assert_eq!(r.events, vec![START, Stop, START]);
    }

    #[test]
    fn held_second_press_is_hold_to_talk_not_hands_free() {
        // A finger slips right after pressing Ctrl+Win and presses again,
        // then holds for the whole sentence: letting go must stop.
        let mut r = Rig::new();
        r.tap_combo();
        r.wait(100);
        r.press_combo();
        assert!(r.m.holding_keys()); // nothing is typed while held
        r.wait(2000); // holding the second press while speaking
        r.up("Meta");
        assert_eq!(r.events, vec![START, Stop]);
        r.up("Ctrl");
        r.wait(1000);
        assert_eq!(r.events, vec![START, Stop]);
        assert!(!r.m.is_recording());
        // The next press is a fresh dictation.
        r.press_combo();
        assert_eq!(r.events, vec![START, Stop, START]);
    }

    #[test]
    fn second_press_just_over_a_tap_is_hold_to_talk() {
        let mut r = Rig::new();
        r.tap_combo();
        r.wait(100);
        r.press_combo();
        r.wait(TAP_MS);
        r.release_combo();
        assert_eq!(r.events, vec![START, Stop]);
    }

    #[test]
    fn hands_free_after_double_tap_ignores_the_tail_of_the_second_tap() {
        // Second tap released one key at a time: Lock once the whole
        // shortcut is up, and nothing after that counts as "pressed again".
        let mut r = Rig::new();
        r.tap_combo();
        r.wait(100);
        r.press_combo();
        r.wait(40);
        r.up("Ctrl");
        assert_eq!(r.events, vec![START]);
        r.up("Meta");
        assert_eq!(r.events, vec![START, Lock]);
        assert!(!r.m.holding_keys());
        r.wait(3000);
        assert_eq!(r.events, vec![START, Lock]);
        r.press_combo();
        assert_eq!(r.events, vec![START, Lock, Stop]);
    }

    #[test]
    fn hands_free_ignores_combo_until_released_once() {
        let mut r = Rig::new();
        r.press_combo();
        r.down("Space");
        assert_eq!(r.events, vec![START, Lock]);
        r.up("Space");
        // Still holding Ctrl+Win: re-pressing keys does not stop.
        r.down("Space");
        r.up("Space");
        r.up("Meta");
        r.down("Meta");
        assert_eq!(r.events, vec![START, Lock]);
        r.release_combo();
        r.down("Ctrl");
        r.down("Meta");
        assert_eq!(r.events, vec![START, Lock, Stop]);
    }

    #[test]
    fn toggle_mode_starts_on_one_press_and_stops_on_the_next() {
        let mut r = Rig::new();
        r.m.set_toggle(true);
        r.press_combo();
        assert_eq!(
            r.events,
            vec![Start {
                mode: Mode::Dictate,
                hands_free: true
            }]
        );
        r.wait(2_000);
        r.release_combo();
        r.wait(3_000);
        assert_eq!(r.events.len(), 1, "letting go does not stop it");
        r.press_combo();
        assert_eq!(r.events.last(), Some(&Stop));
        r.release_combo();
        // And it can start again.
        r.press_combo();
        assert_eq!(r.events.len(), 3);
    }

    #[test]
    fn toggle_mode_ignores_a_press_while_the_keys_are_still_down() {
        let mut r = Rig::new();
        r.m.set_toggle(true);
        r.press_combo();
        r.up("Meta");
        r.down("Meta");
        assert_eq!(r.events.len(), 1, "no stop before everything was released");
    }

    #[test]
    fn toggle_mode_escape_cancels() {
        let mut r = Rig::new();
        r.m.set_toggle(true);
        r.press_combo();
        r.release_combo();
        r.down("Escape");
        assert_eq!(r.events.last(), Some(&Cancel { silent: false }));
    }

    #[test]
    fn toggle_mode_still_reaches_command_by_holding() {
        let mut r = Rig::new();
        r.m.set_toggle(true);
        r.press_combo();
        r.down("Alt");
        assert_eq!(r.events.last(), Some(&ModeChange(Mode::Command)));
        r.up("Alt");
        r.release_combo();
        assert_eq!(r.events.last(), Some(&Stop), "held Command ends on release");
    }

    #[test]
    fn toggle_off_is_hold_to_talk_as_before() {
        let mut r = Rig::new();
        r.press_combo();
        assert_eq!(r.events, vec![START]);
        r.wait(2_000);
        r.release_combo();
        assert_eq!(r.events.last(), Some(&Stop));
    }

    #[test]
    fn third_tap_stops_after_double_tap() {
        let mut r = Rig::new();
        r.tap_combo();
        r.wait(100);
        r.tap_combo();
        r.wait(100);
        r.tap_combo();
        assert_eq!(r.events, vec![START, Lock, Stop]);
        r.wait(1000);
        assert_eq!(r.events, vec![START, Lock, Stop]);
    }

    #[test]
    fn long_hold_then_quick_second_press_is_a_new_session() {
        let mut r = Rig::new();
        r.press_combo();
        r.wait(TAP_MS + 10);
        r.release_combo();
        assert_eq!(r.events, vec![START, Stop]);
        r.wait(50);
        r.press_combo();
        assert_eq!(r.events, vec![START, Stop, START]);
    }

    #[test]
    fn start_menu_mask_when_win_is_used() {
        let mut r = Rig::new();
        r.tap_combo(); // start
        r.wait(100);
        r.tap_combo(); // lock
        r.wait(100);
        r.tap_combo(); // stop
        assert_eq!(r.masks, 3);
        let mut c = combos();
        c.dictate = vec!["Ctrl".into(), "Shift".into()];
        let mut r = Rig::new();
        r.m.set_combos(&c);
        r.down("Ctrl");
        r.down("Shift");
        assert_eq!(r.events, vec![START]);
        assert_eq!(r.masks, 0);
    }

    #[test]
    fn holding_keys_semantics() {
        let mut r = Rig::new();
        assert!(!r.m.holding_keys());
        r.down("Shift");
        assert!(r.m.holding_keys());
        r.up("Shift");
        r.down("A");
        assert!(!r.m.holding_keys());
        r.up("A");
        r.press_combo();
        assert!(r.m.holding_keys());
        r.release_combo(); // a tap: waiting for a second one
        assert!(r.m.is_recording());
        assert!(!r.m.holding_keys());
        r.wait(100);
        r.tap_combo(); // locked hands-free
        assert!(r.m.is_recording());
        assert!(!r.m.holding_keys());
        r.down("Ctrl");
        assert!(r.m.holding_keys()); // a modifier is down
    }

    #[test]
    fn reset_during_tap_window_drops_the_pending_stop() {
        let mut r = Rig::new();
        r.tap_combo();
        r.m.reset();
        assert_eq!(r.m.next_deadline(), None);
        r.wait(1000);
        assert_eq!(r.events, vec![START]);
        r.tap_combo();
        assert_eq!(r.events, vec![START, START]);
    }

    #[test]
    fn reset_while_holding_then_release_emits_nothing() {
        let mut r = Rig::new();
        r.press_combo();
        r.wait(500);
        r.m.reset();
        r.release_combo();
        assert_eq!(r.events, vec![START]);
    }

    #[test]
    fn disabled_ignores_presses() {
        let mut r = Rig::new();
        r.m.set_enabled(false);
        r.press_combo();
        r.down("Escape");
        r.up("Escape");
        r.release_combo();
        r.wait(1000);
        assert!(r.events.is_empty());
        r.m.set_enabled(true);
        r.press_combo();
        assert_eq!(r.events, vec![START]);
    }

    #[test]
    fn disabled_mid_hold_still_ends_the_session_on_release() {
        // JS parity: only key-downs check `enabled`.
        let mut r = Rig::new();
        r.press_combo();
        r.wait(500);
        r.m.set_enabled(false);
        r.down("Escape"); // ignored while disabled
        r.up("Escape");
        r.up("Meta");
        assert_eq!(r.events, vec![START, Stop]);
    }

    #[test]
    fn combo_changed_mid_hold() {
        let mut r = Rig::new();
        r.press_combo();
        r.wait(500);
        let mut c = combos();
        c.dictate = vec!["Ctrl".into(), "Shift".into()];
        r.m.set_combos(&c);
        // The running session ends on its own combo.
        r.up("Meta");
        assert_eq!(r.events, vec![START, Stop]);
        r.up("Ctrl");
        // The old combo no longer starts; the new one does.
        r.press_combo();
        assert_eq!(r.events.len(), 2);
        r.release_combo();
        r.down("Shift");
        r.down("Ctrl");
        assert_eq!(r.events, vec![START, Stop, START]);
    }

    #[test]
    fn both_ctrl_keys() {
        let mut r = Rig::new();
        r.down("Ctrl");
        r.down("CtrlRight");
        r.down("Meta");
        assert_eq!(r.events, vec![START]); // names are {Ctrl, Meta}
        r.wait(500);
        r.up("CtrlRight"); // a "Ctrl" was released: stop (JS parity)
        assert_eq!(r.events, vec![START, Stop]);
        r.up("Meta");
        r.up("Ctrl");
        // Right Ctrl and right Win count as Ctrl and Win.
        r.down("CtrlRight");
        r.down("MetaRight");
        assert_eq!(r.events, vec![START, Stop, START]);
        assert_eq!(r.masks, 2);
    }

    #[test]
    fn ctrl_right_in_a_saved_combo_matches_either_ctrl() {
        let mut c = combos();
        c.dictate = vec!["CtrlRight".into(), "Meta".into()];
        let mut r = Rig::new();
        r.m.set_combos(&c);
        r.down("Ctrl");
        r.down("Meta");
        assert_eq!(r.events, vec![START]);
    }

    #[test]
    fn invalid_combo_never_matches() {
        let mut c = combos();
        c.dictate = vec!["Ctrl".into(), "Bogus".into()];
        c.hands_free = vec![];
        let mut r = Rig::new();
        r.m.set_combos(&c);
        r.down("Ctrl");
        r.down("Meta");
        assert!(r.events.is_empty());
    }

    #[test]
    fn mask_key_and_zero_are_ignored() {
        let mut r = Rig::new();
        r.press_combo();
        r.feed(MASK_VK, true);
        r.feed(MASK_VK, false);
        r.feed(VK_NONE, true);
        r.feed(VK_NONE, false);
        r.feed(0, true);
        assert_eq!(r.events, vec![START]);
        assert_eq!(r.m.held, vec![k("Ctrl"), k("Meta")]);
    }

    #[test]
    fn other_tools_injected_mask_tap_does_not_cancel() {
        let mut r = Rig::new();
        r.press_combo();
        r.feed_ex(k("Shift"), true, true);
        r.feed_ex(k("Shift"), false, true);
        r.wait(500);
        r.up("Meta");
        assert_eq!(r.events, vec![START, Stop]);
        // Same during the double-tap window.
        let mut r = Rig::new();
        r.tap_combo();
        r.feed_ex(k("Ctrl"), true, true);
        r.feed_ex(k("Ctrl"), false, true);
        r.feed_ex(k("Shift"), true, true);
        r.feed_ex(k("Shift"), false, true);
        r.wait(100);
        r.tap_combo();
        assert_eq!(r.events, vec![START, Lock]);
    }

    #[test]
    fn other_tools_injected_letter_still_cancels() {
        let mut r = Rig::new();
        r.press_combo();
        r.feed_ex(k("D"), true, true);
        assert_eq!(r.events, vec![START, Cancel { silent: true }]);
        // A real Shift press right after a tap still cancels (JS parity).
        let mut r = Rig::new();
        r.tap_combo();
        r.down("Shift");
        assert_eq!(r.events, vec![START, Cancel { silent: true }]);
    }

    #[test]
    fn single_key_combo() {
        let mut c = combos();
        c.dictate = vec!["F9".into()];
        let mut r = Rig::new();
        r.m.set_combos(&c);
        r.down("F9");
        r.wait(1000);
        r.up("F9");
        assert_eq!(r.events, vec![START, Stop]);
        r.down("F9");
        r.up("F9");
        r.wait(100);
        r.down("F9");
        r.up("F9");
        assert_eq!(r.events, vec![START, Stop, START, Lock]);
        assert_eq!(r.masks, 0);
    }

    #[test]
    fn numpad_enter_is_distinct_from_enter() {
        let mut c = combos();
        c.dictate = vec!["NumpadEnter".into()];
        let mut r = Rig::new();
        r.m.set_combos(&c);
        r.down("Enter");
        assert!(r.events.is_empty());
        r.up("Enter");
        r.down("NumpadEnter");
        assert_eq!(r.events, vec![START]);
    }

    // ---- record() ----

    #[test]
    fn record_returns_the_combo_and_swallows_it() {
        let mut r = Rig::new();
        let acts = r.m.start_record(7, r.t, 10_000);
        r.take(acts);
        assert!(r.down("Ctrl"));
        assert!(r.down("Meta"));
        assert!(r.down("Meta")); // repeat
        assert!(r.up("Meta"));
        assert!(r.recorded.is_empty());
        assert!(r.up("Ctrl"));
        assert_eq!(
            r.recorded,
            vec![(7, Some(vec!["Ctrl".to_string(), "Meta".to_string()]))]
        );
        assert!(r.events.is_empty());
        assert!(!r.m.is_record_active());
        // Afterwards keys pass through again.
        assert!(!r.down("Ctrl"));
        assert!(!r.up("Ctrl"));
    }

    #[test]
    fn record_uses_the_largest_set_and_canonical_names() {
        let mut r = Rig::new();
        let acts = r.m.start_record(1, r.t, 10_000);
        r.take(acts);
        r.down("CtrlRight");
        r.down("Shift");
        r.up("Shift");
        r.down("F5");
        r.up("F5");
        r.up("CtrlRight");
        assert_eq!(
            r.recorded,
            vec![(1, Some(vec!["Ctrl".into(), "Shift".into(), "F5".into()]))]
        );
    }

    #[test]
    fn record_escape_alone_returns_none() {
        let mut r = Rig::new();
        let acts = r.m.start_record(1, r.t, 10_000);
        r.take(acts);
        r.down("Escape");
        r.up("Escape");
        assert_eq!(r.recorded, vec![(1, None)]);
        assert!(r.events.is_empty());
    }

    #[test]
    fn record_times_out() {
        let mut r = Rig::new();
        let acts = r.m.start_record(1, r.t, 10_000);
        r.take(acts);
        r.down("Ctrl"); // still held at timeout
        r.wait(10_001);
        assert_eq!(r.recorded, vec![(1, None)]);
        // Its key-up is still swallowed, matching the swallowed key-down.
        assert!(r.up("Ctrl"));
        assert!(r.m.swallowed.is_empty());
    }

    #[test]
    fn new_record_ends_the_previous_one() {
        let mut r = Rig::new();
        let acts = r.m.start_record(1, r.t, 10_000);
        r.take(acts);
        let acts = r.m.start_record(2, r.t, 10_000);
        r.take(acts);
        assert_eq!(r.recorded, vec![(1, None)]);
        r.down("A");
        r.up("A");
        assert_eq!(r.recorded, vec![(1, None), (2, Some(vec!["A".into()]))]);
    }

    #[test]
    fn record_does_not_swallow_keys_held_before_it_started() {
        let mut r = Rig::new();
        r.down("Enter"); // pressed the Record button with Enter
        let acts = r.m.start_record(1, r.t, 10_000);
        r.take(acts);
        assert!(!r.down("Enter")); // auto-repeat: must reach the app
        assert!(!r.up("Enter"));
        assert!(r.recorded.is_empty());
        r.down("B");
        r.up("B");
        assert_eq!(r.recorded, vec![(1, Some(vec!["B".into()]))]);
    }

    #[test]
    fn record_counts_a_modifier_held_before_it_started() {
        // JS parity: keys already held when a new key goes down join the set.
        let mut r = Rig::new();
        r.down("Ctrl");
        let acts = r.m.start_record(1, r.t, 10_000);
        r.take(acts);
        assert!(r.down("Meta"));
        assert!(r.up("Meta"));
        assert!(!r.up("Ctrl"));
        assert_eq!(
            r.recorded,
            vec![(1, Some(vec!["Ctrl".into(), "Meta".into()]))]
        );
    }

    #[test]
    fn record_suspends_hotkeys() {
        let mut r = Rig::new();
        let acts = r.m.start_record(1, r.t, 10_000);
        r.take(acts);
        r.press_combo();
        r.release_combo();
        r.wait(1000);
        assert!(r.events.is_empty());
        assert_eq!(r.masks, 0);
    }

    #[test]
    fn cancel_record() {
        let mut r = Rig::new();
        let acts = r.m.start_record(3, r.t, 10_000);
        r.take(acts);
        r.m.cancel_record(2);
        assert!(r.m.is_record_active());
        r.m.cancel_record(3);
        assert!(!r.m.is_record_active());
    }

    #[test]
    fn swallowed_keys_are_not_reconciled_away() {
        let mut r = Rig::new();
        r.use_os = true;
        let acts = r.m.start_record(1, r.t, 10_000);
        r.take(acts);
        // Swallowed presses never reach the OS key state.
        r.os_up = vec![k("Ctrl"), k("Meta")];
        r.down("Ctrl");
        r.down("Meta");
        r.up("Meta");
        assert!(r.recorded.is_empty());
        r.up("Ctrl");
        assert_eq!(
            r.recorded,
            vec![(1, Some(vec!["Ctrl".into(), "Meta".into()]))]
        );
    }

    // ---- names ----

    #[test]
    fn key_names_round_trip() {
        let mut names: Vec<String> = NAMED.iter().map(|(n, _)| n.to_string()).collect();
        names.extend(
            DIGITS
                .iter()
                .chain(&LETTERS)
                .chain(&NUMPAD)
                .chain(&FKEYS)
                .map(|s| s.to_string()),
        );
        for n in &names {
            let c = name_to_code(n).unwrap_or_else(|| panic!("{n}"));
            assert_eq!(&code_name(c), n);
        }
        assert_eq!(key_name_to_vk("Ctrl"), Some(0xA2));
        assert_eq!(key_name_to_vk("CtrlRight"), Some(0xA3));
        assert_eq!(key_name_to_vk("Meta"), Some(0x5B));
        assert_eq!(key_name_to_vk("A"), Some(0x41));
        assert_eq!(key_name_to_vk("7"), Some(0x37));
        assert_eq!(key_name_to_vk("F24"), Some(0x87));
        assert_eq!(key_name_to_vk("Numpad3"), Some(0x63));
        assert_eq!(key_name_to_vk("NumpadEnter"), Some(0x0D));
        assert_eq!(key_name_to_vk("Space"), Some(0x20));
        assert_eq!(key_name_to_vk("Quote"), Some(0xDE));
        assert_eq!(key_name_to_vk("Key255"), Some(0xFF));
        assert_eq!(key_name_to_vk("Bogus"), None);
        assert_eq!(key_name_to_vk("a"), None);
        assert_eq!(key_name_to_vk("F25"), None);
        assert_eq!(code_name(0xFF), "Key255");
    }

    #[test]
    fn combo_labels() {
        let v = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(combo_label(&v(&["Ctrl", "Meta"])), "Ctrl + Win");
        assert_eq!(
            combo_label(&v(&["Ctrl", "Meta", "Space"])),
            "Ctrl + Win + Space"
        );
        assert_eq!(combo_label(&[]), "");
        assert_eq!(Mode::Dictate.as_str(), "dictate");
        assert_eq!(Mode::Command.as_str(), "command");
    }

    #[test]
    fn hotkeys_is_send_sync_clone() {
        fn ok<T: Send + Sync + Clone + 'static>() {}
        ok::<Hotkeys>();
    }

    /// Needs a desktop session: installs the real hook, then tests it and
    /// installs it again, as the Diagnostics page does.
    /// Run with `cargo test real_hook -- --ignored`.
    #[test]
    #[ignore = "installs a real keyboard hook"]
    fn real_hook_answers_the_test_key_and_comes_back_after_a_reinstall() {
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let h = Hotkeys::start(combos(), tx).expect("hook");
        assert_eq!(h.check_now(), HookCheck::Working);
        assert!(h.health().1, "installed");
        // Ask for a reinstall like the watcher does, and test again.
        h.inner.rehook();
        std::thread::sleep(Duration::from_millis(300));
        assert!(h.health().1);
        assert_eq!(h.check_now(), HookCheck::Working);
        h.shutdown();
    }
}
