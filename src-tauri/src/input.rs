//! Text insertion into the focused app. Port of src/main/typer.js and
//! src/main/inserter.js.
//!
//! * `type_text` types with SendInput KEYEVENTF_UNICODE, so the clipboard is
//!   never touched and any script works. Line breaks are Shift+Enter so chat
//!   apps add a new line instead of sending.
//! * `insert_text` types, and falls back to a clipboard paste (snapshot ->
//!   our text -> Ctrl+V -> restore) when typing is blocked or the text is long.
//! * `capture_selection` copies the selection with Ctrl+C.
//!
//! Every injected event carries `dwExtraInfo = INJECTED_TAG`, so the keyboard
//! hook can ignore our own keys.
//!
//! `with_held_keys_lifted` lets text go in while the person still holds the
//! push-to-talk shortcut: each SendInput call lifts the held modifiers first
//! and presses them again after, in one atomic batch (as AutoHotkey does).
//! Which modifiers are held is read once, when the run starts: reading the
//! key state again per batch can miss the previous batch's re-press while
//! Windows is busy, and the next batch's letters then become Win+letter.

use crate::types::*;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::thread::sleep;
use std::time::{Duration, Instant};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY,
    KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, MAPVK_VK_TO_VSC, MapVirtualKeyW, SendInput, VK_CONTROL,
    VK_LWIN, VK_MENU, VK_RETURN, VK_RWIN, VK_SHIFT,
};

/// Groups (characters) per SendInput call.
const BATCH: usize = 400;
/// Longer text is pasted, it is much faster.
const TYPE_LIMIT: usize = 8000;
const VK_C: u16 = 0x43;
const VK_V: u16 = 0x56;
const VK_LEFT: u16 = 0x25;
const VK_BACK: u16 = 0x08;
/// Most Left presses sent for one `{cursor}`.
const MAX_CARET_STEPS: usize = 2000;
/// Unassigned key sent around a lifted Win or Alt so Windows does not open
/// the Start menu or the menu bar.
const MASK_VK: u16 = 0xE8;
const SIDED_MODIFIERS: [u16; 8] = [0xA2, 0xA3, 0xA0, 0xA1, 0xA4, 0xA5, 0x5B, 0x5C];
/// Set while `with_held_keys_lifted` runs.
static LIFT: AtomicBool = AtomicBool::new(false);
/// The modifiers held when that run started, one bit per `SIDED_MODIFIERS`.
static HELD: AtomicU8 = AtomicU8::new(0);

/// `SIDED_MODIFIERS` for which `down` is true, as bits.
fn held_mask(down: impl Fn(u16) -> bool) -> u8 {
    SIDED_MODIFIERS
        .iter()
        .enumerate()
        .filter(|&(_, &v)| down(v))
        .fold(0, |m, (i, _)| m | 1 << i)
}

/// The modifiers in `mask`, in `SIDED_MODIFIERS` order.
fn held_keys(mask: u8) -> Vec<u16> {
    SIDED_MODIFIERS
        .iter()
        .enumerate()
        .filter(|&(i, _)| mask & 1 << i != 0)
        .map(|(_, &v)| v)
        .collect()
}

// ---------------------------------------------------------------- typing

/// The text exactly as `type_text` counts it: CRLF and lone CR become LF.
pub fn normalise(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TypeResult {
    pub ok: bool,
    /// UTF-16 code units of `normalise(text)` that went in (as in typer.js).
    /// Never ends inside a surrogate pair.
    pub typed: usize,
}

fn key(vk: u16, scan: u16, flags: u32) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: scan,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: INJECTED_TAG,
            },
        },
    }
}

fn is_extended(vk: u16) -> bool {
    matches!(
        vk,
        0x03 // VK_CANCEL
        | 0x21..=0x28 // PgUp, PgDn, End, Home, arrows
        | 0x2C..=0x2E // PrintScreen, Insert, Delete
        | 0x5B..=0x5D // LWin, RWin, Apps
        | 0x6F // Divide
        | 0x90 // NumLock
        | 0xA3 // RControl
        | 0xA5 // RMenu
    )
}

/// A virtual-key event with its scan code (some apps read only the scan code).
fn vk_event(vk: u16, up: bool) -> INPUT {
    let scan = unsafe { MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC) } as u16;
    let mut flags = if up { KEYEVENTF_KEYUP } else { 0 };
    if is_extended(vk) {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    key(vk, scan, flags)
}

struct Group {
    events: Vec<INPUT>,
    /// UTF-16 units of the normalised text this group stands for.
    units: usize,
}

/// One group per character: a line break becomes Shift+Enter, anything else
/// one KEYEVENTF_UNICODE down/up pair per UTF-16 unit (a surrogate pair stays
/// in one group so it is never split between two SendInput calls).
fn groups(normalised: &str) -> Vec<Group> {
    let mut out = Vec::with_capacity(normalised.len());
    let mut buf = [0u16; 2];
    for ch in normalised.chars() {
        if ch == '\n' {
            out.push(Group {
                events: vec![
                    vk_event(VK_SHIFT, false),
                    vk_event(VK_RETURN, false),
                    vk_event(VK_RETURN, true),
                    vk_event(VK_SHIFT, true),
                ],
                units: 1,
            });
        } else {
            let units = ch.encode_utf16(&mut buf);
            let mut events = Vec::with_capacity(units.len() * 2);
            for &u in units.iter() {
                events.push(key(0, u, KEYEVENTF_UNICODE));
                events.push(key(0, u, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP));
            }
            out.push(Group {
                events,
                units: units.len(),
            });
        }
    }
    out
}

fn logically_down(vk: u16) -> bool {
    unsafe { GetAsyncKeyState(vk as i32) as u16 & 0x8000 != 0 }
}

/// `events` wrapped so that the modifiers in `held` are up while they run and
/// down again after. Returns the batch and how many events come before ours.
fn lifted(events: &[INPUT], held: &[u16]) -> (Vec<INPUT>, usize) {
    let mask = held.iter().any(|&v| matches!(v, 0x5B | 0x5C | 0xA4 | 0xA5));
    let mut all = Vec::with_capacity(events.len() + held.len() * 2 + 4);
    if mask {
        all.push(vk_event(MASK_VK, false));
        all.push(vk_event(MASK_VK, true));
    }
    all.extend(held.iter().map(|&v| vk_event(v, true)));
    let pre = all.len();
    all.extend_from_slice(events);
    all.extend(held.iter().rev().map(|&v| vk_event(v, false)));
    if mask {
        all.push(vk_event(MASK_VK, false));
        all.push(vk_event(MASK_VK, true));
    }
    (all, pre)
}

fn send(events: &[INPUT]) -> usize {
    if events.is_empty() {
        return 0;
    }
    if LIFT.load(Ordering::SeqCst) {
        let held = held_keys(HELD.load(Ordering::SeqCst));
        if !held.is_empty() {
            let (all, pre) = lifted(events, &held);
            let sent = send_raw(&all);
            return if sent == all.len() {
                events.len()
            } else {
                sent.saturating_sub(pre).min(events.len())
            };
        }
    }
    send_raw(events)
}

fn send_raw(events: &[INPUT]) -> usize {
    unsafe {
        SendInput(
            events.len() as u32,
            events.as_ptr(),
            std::mem::size_of::<INPUT>() as i32,
        ) as usize
    }
}

/// Types text into the foreground window. When Windows blocks input part way
/// (an elevated window, the secure desktop) `ok` is false and `typed` says
/// how much of `normalise(text)` went in, so the caller can paste the rest.
pub fn type_text(text: &str) -> TypeResult {
    if text.is_empty() {
        return TypeResult {
            ok: false,
            typed: 0,
        };
    }
    let all = groups(&normalise(text));
    let mut typed = 0usize;
    let batches: Vec<&[Group]> = all.chunks(BATCH).collect();
    for (bi, batch) in batches.iter().enumerate() {
        let events: Vec<INPUT> = batch
            .iter()
            .flat_map(|g| g.events.iter().copied())
            .collect();
        let sent = send(&events);
        if sent != events.len() {
            // Count whole characters that made it, and make sure Shift and
            // Enter are not left down.
            let mut used = 0;
            for g in batch.iter() {
                if used + g.events.len() > sent {
                    break;
                }
                used += g.events.len();
                typed += g.units;
            }
            send(&[vk_event(VK_RETURN, true), vk_event(VK_SHIFT, true)]);
            return TypeResult { ok: false, typed };
        }
        typed += batch.iter().map(|g| g.units).sum::<usize>();
        // Let the target app drain its message queue between batches.
        if bi + 1 < batches.len() {
            sleep(Duration::from_millis(15));
        }
    }
    TypeResult { ok: true, typed }
}

fn tap_inner(vk: u16, modifiers: &[u16]) -> bool {
    let mut ev = Vec::with_capacity(2 + modifiers.len() * 2);
    for &m in modifiers {
        ev.push(vk_event(m, false));
    }
    ev.push(vk_event(vk, false));
    ev.push(vk_event(vk, true));
    for &m in modifiers.iter().rev() {
        ev.push(vk_event(m, true));
    }
    let sent = send(&ev);
    if sent != ev.len() {
        // Never leave a modifier down.
        let mut ups = vec![vk_event(vk, true)];
        ups.extend(modifiers.iter().rev().map(|&m| vk_event(m, true)));
        send(&ups);
        return false;
    }
    true
}

/// Sends a key with optional modifiers (virtual-key codes), e.g.
/// `tap(0x5A, &[VK_CONTROL])` for Ctrl+Z.
pub fn tap(vk: u16, modifiers: &[u16]) {
    tap_inner(vk, modifiers);
}

/// `tap` for a voice macro: waits for the person's own modifier keys to be
/// up first, so a held Ctrl never joins the macro's keys. False if Windows
/// blocked the keys.
pub fn press(vk: u16, modifiers: &[u16]) -> bool {
    wait_modifiers_released(Duration::from_millis(1500));
    tap_inner(vk, modifiers)
}

/// Presses the Left arrow `n` times, to bring the cursor back to the spot a
/// snippet's `{cursor}` asked for. False if Windows blocked the keys.
pub fn caret_left(n: usize) -> bool {
    if n == 0 {
        return true;
    }
    // A paste is handled by the target app a moment after Ctrl+V.
    sleep(Duration::from_millis(80));
    wait_modifiers_released(Duration::from_millis(1500));
    let events: Vec<INPUT> = (0..n.min(MAX_CARET_STEPS))
        .flat_map(|_| [vk_event(VK_LEFT, false), vk_event(VK_LEFT, true)])
        .collect();
    events.chunks(BATCH * 2).all(|chunk| {
        let ok = send(chunk) == chunk.len();
        sleep(Duration::from_millis(5));
        ok
    })
}

/// Presses Backspace `n` times, to take back text that was just typed.
/// Nothing is sent when `n` is more than a dictation can be, so a wrong
/// count can never wipe a page.
pub fn erase(n: usize) -> bool {
    if n == 0 {
        return true;
    }
    if n > MAX_CARET_STEPS {
        return false;
    }
    wait_modifiers_released(Duration::from_millis(1500));
    let events: Vec<INPUT> = (0..n)
        .flat_map(|_| [vk_event(VK_BACK, false), vk_event(VK_BACK, true)])
        .collect();
    events.chunks(BATCH * 2).all(|chunk| {
        let ok = send(chunk) == chunk.len();
        sleep(Duration::from_millis(5));
        ok
    })
}

fn modifier_down() -> bool {
    [VK_SHIFT, VK_CONTROL, VK_MENU, VK_LWIN, VK_RWIN]
        .iter()
        .any(|&vk| unsafe { GetAsyncKeyState(vk as i32) } as u16 & 0x8000 != 0)
}

/// Waits (polling every 25 ms, at most `timeout`) until no Shift, Ctrl, Alt
/// or Windows key is physically held, so injected keys do not combine with them.
pub fn wait_modifiers_released(timeout: Duration) {
    if LIFT.load(Ordering::SeqCst) {
        return;
    }
    let t0 = Instant::now();
    while t0.elapsed() < timeout {
        if !modifier_down() {
            return;
        }
        sleep(Duration::from_millis(25));
    }
}

/// True while `with_held_keys_lifted` runs.
pub fn lifting() -> bool {
    LIFT.load(Ordering::SeqCst)
}

/// Runs `f` (typing or pasting) while the person holds keys: every batch it
/// sends lifts the modifiers held when the run started and presses them
/// again. Afterwards a modifier the person let go of meanwhile (`still_held`
/// asks the keyboard hook, which sees only real keys) is released, so none
/// stays down.
pub fn with_held_keys_lifted<R>(f: impl FnOnce() -> R, still_held: impl Fn(u16) -> bool) -> R {
    HELD.store(
        held_mask(|v| logically_down(v) || still_held(v)),
        Ordering::SeqCst,
    );
    LIFT.store(true, Ordering::SeqCst);
    let r = f();
    LIFT.store(false, Ordering::SeqCst);
    HELD.store(0, Ordering::SeqCst);
    let stuck: Vec<INPUT> = SIDED_MODIFIERS
        .iter()
        .copied()
        .filter(|&v| logically_down(v) && !still_held(v))
        .map(|v| vk_event(v, true))
        .collect();
    if !stuck.is_empty() {
        send_raw(&stuck);
    }
    r
}

// ---------------------------------------------------------------- clipboard

/// Puts `text` on the clipboard, for the person to paste. False if it failed.
pub fn copy_text(text: &str) -> bool {
    clip::set_text(text).is_some()
}

mod clip {
    use std::thread::sleep;
    use std::time::Duration;
    use windows_sys::Win32::Foundation::{GlobalFree, HANDLE};
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, EnumClipboardFormats, GetClipboardData,
        GetClipboardSequenceNumber, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
    };
    use windows_sys::Win32::System::Memory::{
        GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
    };

    const CF_UNICODETEXT: u32 = 13;

    /// An open clipboard; closed on drop.
    pub struct Open(());

    impl Drop for Open {
        fn drop(&mut self) {
            unsafe { CloseClipboard() };
        }
    }

    /// OpenClipboard with retry (another app may hold it for a moment).
    pub fn open() -> Option<Open> {
        for _ in 0..30 {
            if unsafe { OpenClipboard(std::ptr::null_mut()) } != 0 {
                return Some(Open(()));
            }
            sleep(Duration::from_millis(10));
        }
        None
    }

    pub fn sequence() -> u32 {
        unsafe { GetClipboardSequenceNumber() }
    }

    /// Formats whose data is a GDI/metafile handle (or no data at all), not
    /// an HGLOBAL. Their HGLOBAL siblings (CF_DIB, CF_DIBV5, ...) are kept.
    fn is_handle_format(f: u32) -> bool {
        matches!(
            f,
            2 // CF_BITMAP
            | 3 // CF_METAFILEPICT (HGLOBAL, but holds an HMETAFILE)
            | 9 // CF_PALETTE
            | 14 // CF_ENHMETAFILE
            | 0x80 // CF_OWNERDISPLAY
            | 0x82 // CF_DSPBITMAP
            | 0x83 // CF_DSPMETAFILEPICT
            | 0x8E // CF_DSPENHMETAFILE
            | 0x200..=0x2FF // CF_PRIVATEFIRST..LAST: owner-managed handles
            | 0x300..=0x3FF // CF_GDIOBJFIRST..LAST
        )
    }

    fn read_hglobal(h: HANDLE) -> Option<Vec<u8>> {
        unsafe {
            let size = GlobalSize(h);
            if size == 0 {
                return None;
            }
            let p = GlobalLock(h) as *const u8;
            if p.is_null() {
                return None;
            }
            let v = std::slice::from_raw_parts(p, size).to_vec();
            GlobalUnlock(h);
            Some(v)
        }
    }

    fn alloc(bytes: &[u8]) -> Option<HANDLE> {
        unsafe {
            let h = GlobalAlloc(GMEM_MOVEABLE, bytes.len().max(1));
            if h.is_null() {
                return None;
            }
            let p = GlobalLock(h) as *mut u8;
            if p.is_null() {
                GlobalFree(h);
                return None;
            }
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
            GlobalUnlock(h);
            Some(h)
        }
    }

    /// SetClipboardData with an HGLOBAL copy of `bytes` (clipboard must be open).
    fn put(_open: &Open, format: u32, bytes: &[u8]) -> bool {
        let Some(h) = alloc(bytes) else { return false };
        unsafe {
            if SetClipboardData(format, h).is_null() {
                GlobalFree(h);
                return false;
            }
        }
        true
    }

    fn register(name: &str) -> u32 {
        let w: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        unsafe { RegisterClipboardFormatW(w.as_ptr()) }
    }

    /// Keeps the content out of Windows clipboard history, cloud clipboard
    /// and clipboard managers that honour the convention.
    fn mark_private(open: &Open, existing: &[u32]) {
        let zero = 0u32.to_le_bytes();
        for name in [
            "ExcludeClipboardContentFromMonitorProcessing",
            "CanIncludeInClipboardHistory",
            "CanUploadToCloudClipboard",
        ] {
            let f = register(name);
            if f != 0 && !existing.contains(&f) {
                put(open, f, &zero);
            }
        }
    }

    /// The user's clipboard, every HGLOBAL format copied into memory.
    pub struct Snapshot {
        items: Vec<(u32, Vec<u8>)>,
    }

    /// None when the clipboard could not be opened.
    pub fn snapshot() -> Option<Snapshot> {
        let _open = open()?;
        let mut items = Vec::new();
        let mut f = 0u32;
        loop {
            f = unsafe { EnumClipboardFormats(f) };
            if f == 0 {
                break;
            }
            if is_handle_format(f) {
                continue;
            }
            let h = unsafe { GetClipboardData(f) };
            if h.is_null() {
                continue;
            }
            if let Some(bytes) = read_hglobal(h) {
                items.push((f, bytes));
            }
        }
        Some(Snapshot { items })
    }

    /// Puts a snapshot back (an empty one clears the clipboard). Returns the
    /// sequence number afterwards, or None when the clipboard was busy.
    pub fn restore(s: &Snapshot) -> Option<u32> {
        {
            let open = open()?;
            unsafe { EmptyClipboard() };
            for (f, bytes) in &s.items {
                put(&open, *f, bytes);
            }
            if !s.items.is_empty() {
                // The user's content is already in their history; putting
                // it back must not add it a second time.
                let formats: Vec<u32> = s.items.iter().map(|(f, _)| *f).collect();
                mark_private(&open, &formats);
            }
        }
        Some(sequence())
    }

    /// Replaces the clipboard with `text` (LF -> CRLF, the Windows text
    /// convention), marked private. Returns the sequence number afterwards.
    pub fn set_text(text: &str) -> Option<u32> {
        let crlf = text.replace("\r\n", "\n").replace('\n', "\r\n");
        let mut bytes: Vec<u8> = Vec::with_capacity(crlf.len() * 2 + 2);
        for u in crlf.encode_utf16().chain(std::iter::once(0)) {
            bytes.extend_from_slice(&u.to_le_bytes());
        }
        {
            let open = open()?;
            if unsafe { EmptyClipboard() } == 0 {
                return None;
            }
            if !put(&open, CF_UNICODETEXT, &bytes) {
                return None;
            }
            mark_private(&open, &[]);
        }
        Some(sequence())
    }

    /// CF_UNICODETEXT of the clipboard; Some("") when there is no text.
    /// None when the clipboard could not be opened.
    pub fn read_text() -> Option<String> {
        let _open = open()?;
        let h = unsafe { GetClipboardData(CF_UNICODETEXT) };
        if h.is_null() {
            return Some(String::new());
        }
        let bytes = read_hglobal(h).unwrap_or_default();
        let units: Vec<u16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| u16::from_le_bytes(*b))
            .collect();
        let end = units.iter().position(|&u| u == 0).unwrap_or(units.len());
        Some(String::from_utf16_lossy(&units[..end]))
    }
}

/// The text on the clipboard, "" when there is none or it is busy. Only used
/// for the `{clipboard}` snippet variable.
pub fn clipboard_text() -> String {
    clip::read_text().unwrap_or_default()
}

// ---------------------------------------------------------------- insertion

/// Puts text at the cursor. Default: types it (clipboard untouched). Falls
/// back to a clipboard paste for what could not be typed, for text over
/// 8000 UTF-16 units and for `method == "paste"`; the user's clipboard is
/// put back afterwards if `restore_clipboard` and nobody changed it since.
/// Returns "typed", "pasted" or "failed" (clipboard busy or Ctrl+V blocked).
/// Empty text is a no-op that returns "typed".
pub fn insert_text(text: &str, restore_clipboard: bool, method: &str) -> &'static str {
    if text.is_empty() {
        return "typed";
    }
    wait_modifiers_released(Duration::from_millis(1500));
    let mut rest = text.to_string();
    if method != "paste" && text.encode_utf16().count() <= TYPE_LIMIT {
        let r = type_text(text);
        if r.ok {
            return "typed";
        }
        // Blocked part way (or from the start): paste only what is missing.
        let units: Vec<u16> = normalise(text).encode_utf16().collect();
        rest = String::from_utf16_lossy(&units[r.typed.min(units.len())..]);
        if rest.is_empty() {
            return "typed";
        }
    }
    let saved = if restore_clipboard {
        clip::snapshot()
    } else {
        None
    };
    let Some(seq) = clip::set_text(&rest) else {
        return "failed";
    };
    sleep(Duration::from_millis(20));
    wait_modifiers_released(Duration::from_millis(1500));
    let pasted = tap_inner(VK_V, &[VK_CONTROL]);
    if let Some(saved) = saved {
        if pasted {
            // Give the target app time to read the clipboard, then restore
            // it. This happens before the next insertion starts, so a quick
            // second paste can never snapshot our text as the user's.
            sleep(Duration::from_millis(700));
        }
        if clip::sequence() == seq {
            clip::restore(&saved);
        }
    }
    if pasted { "pasted" } else { "failed" }
}

/// Copies the current selection of the focused app; "" when nothing is
/// selected (or the clipboard is unavailable). The user's clipboard is put
/// back afterwards.
pub fn capture_selection() -> String {
    wait_modifiers_released(Duration::from_millis(1500));
    // Without a snapshot the user's clipboard could not be put back, so do
    // not touch it at all.
    let Some(saved) = clip::snapshot() else {
        return String::new();
    };
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let marker = format!("\u{2063}vocalis-{millis}");
    let Some(mut seq) = clip::set_text(&marker) else {
        return String::new();
    };
    let mut sel = String::new();
    if tap_inner(VK_C, &[VK_CONTROL]) {
        for _ in 0..16 {
            sleep(Duration::from_millis(25));
            let now = clip::sequence();
            if now == seq {
                continue;
            }
            // Something was copied; the copying app has closed the clipboard
            // once we can open it, so the text is complete.
            match clip::read_text() {
                Some(t) => {
                    seq = clip::sequence();
                    if t != marker {
                        sel = t;
                        break;
                    }
                }
                None => continue,
            }
        }
    }
    if clip::sequence() == seq {
        clip::restore(&saved);
    }
    sel
}

#[cfg(test)]
mod tests {
    use super::*;

    fn summary(ev: &[INPUT]) -> Vec<(u16, bool)> {
        ev.iter()
            .map(|e| unsafe {
                (
                    e.Anonymous.ki.wVk,
                    e.Anonymous.ki.dwFlags & KEYEVENTF_KEYUP != 0,
                )
            })
            .collect()
    }

    #[test]
    fn the_keys_held_at_the_start_are_the_ones_every_batch_lifts() {
        // Ctrl+Win, the default hold shortcut, read once at the start.
        let mask = held_mask(|v| v == 0xA2 || v == 0x5B);
        assert_eq!(held_keys(mask), vec![0xA2, 0x5B]);
        assert_eq!(held_keys(0), Vec::<u16>::new());
        assert_eq!(held_keys(held_mask(|_| true)), SIDED_MODIFIERS.to_vec());
    }

    #[test]
    fn held_win_and_ctrl_are_lifted_around_the_text_and_masked() {
        let text = [vk_event(0x41, false), vk_event(0x41, true)];
        let (all, pre) = lifted(&text, &[0xA2, 0x5B]);
        assert_eq!(pre, 4);
        assert_eq!(
            summary(&all),
            vec![
                (MASK_VK, false),
                (MASK_VK, true),
                (0xA2, true),
                (0x5B, true),
                (0x41, false),
                (0x41, true),
                (0x5B, false),
                (0xA2, false),
                (MASK_VK, false),
                (MASK_VK, true),
            ],
            "Ctrl and Win up, the text, both down again; the mask keeps Start closed"
        );
        // Shift alone needs no mask.
        let (all, pre) = lifted(&text, &[0xA0]);
        assert_eq!(pre, 1);
        assert_eq!(all.len(), 4);
    }

    #[test]
    fn normalise_line_breaks() {
        assert_eq!(normalise("a\r\nb\rc\nd"), "a\nb\nc\nd");
        assert_eq!(normalise("\r\r\n"), "\n\n");
    }

    #[test]
    fn groups_count_utf16_units() {
        let t = "a\n\u{1F600}\u{0995}\u{09CD}";
        let g = groups(t);
        assert_eq!(g.len(), 5);
        assert_eq!(
            g.iter().map(|g| g.units).sum::<usize>(),
            t.encode_utf16().count()
        );
        assert_eq!(g[1].events.len(), 4); // Shift+Enter
        assert_eq!(g[2].units, 2); // surrogate pair in one group
        assert_eq!(g[2].events.len(), 4);
        for gr in &g {
            for e in &gr.events {
                assert_eq!(unsafe { e.Anonymous.ki.dwExtraInfo }, INJECTED_TAG);
            }
        }
    }

    #[test]
    fn input_struct_size() {
        assert_eq!(
            std::mem::size_of::<INPUT>(),
            if cfg!(target_pointer_width = "64") {
                40
            } else {
                28
            }
        );
    }
}
