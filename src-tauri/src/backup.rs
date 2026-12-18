//! Backup and restore of what Vocalis has learned, in one file protected by
//! a password the person chooses.
//!
//! A backup holds the settings, the dictionary, snippets and corrections,
//! and (if asked) the written history. It never holds API keys, recordings,
//! or things that belong to this PC (microphone, start with Windows).
//!
//! File = `"VOCBAK" 0x00 0x01` | Argon2id memory KiB (u32) | passes (u32) |
//! lanes (u32) | salt (16) | nonce (12) | AES-256-GCM tag (16) | ciphertext.
//! The first 48 bytes are authenticated, so changing the cost settings in the
//! header makes the file fail to open. The key comes from the password with
//! Argon2id, which makes every guess slow; a wrong password and a changed file
//! look the same, because AES-GCM cannot tell them apart.
//!
//! Restoring never changes anything by itself: `plan` says what the file
//! would add or change, and `apply` only does what the person ticked. Words,
//! snippets and corrections that exist already are kept as they are.

use aes_gcm::Aes256Gcm;
use aes_gcm::aead::{AeadInOut, KeyInit, Nonce, Tag};
use argon2::{Algorithm, Argon2, Params, Version};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::store::{self, Store};
use crate::types::{Settings, now_ms};

const MAGIC: &[u8; 8] = b"VOCBAK\x00\x01";
const HEADER: usize = 8 + 4 + 4 + 4 + 16 + 12;
const TAG: usize = 16;
/// Largest file that is read (a full history is a few MB).
pub const MAX_FILE: usize = 64 << 20;
pub const MIN_PASSWORD: usize = 8;
const KIND: &str = "vocalis-backup";
const VERSION: u64 = 1;
/// Settings that belong to this PC or this moment, not to the person.
const LEFT_OUT: [&str; 4] = ["micDeviceId", "micPriority", "launchAtLogin", "paused"];
/// The lists that are merged one by one.
const LISTS: [&str; 3] = ["dictionary", "snippets", "corrections"];

#[derive(Clone, Copy)]
struct Kdf {
    memory_kib: u32,
    passes: u32,
    lanes: u32,
}

/// 64 MiB and 3 passes: about a quarter of a second on a current PC.
const KDF: Kdf = Kdf {
    memory_kib: 64 * 1024,
    passes: 3,
    lanes: 1,
};

impl Kdf {
    /// A file that asks for much less than the default is not trusted, and
    /// one that asks for much more could use all the memory of the PC.
    fn acceptable(&self) -> bool {
        let least = if cfg!(test) { 64 } else { 19 * 1024 };
        (least..=256 * 1024).contains(&self.memory_kib)
            && (1..=10).contains(&self.passes)
            && (1..=4).contains(&self.lanes)
    }

    fn key(&self, password: &str, salt: &[u8]) -> Option<[u8; 32]> {
        let params = Params::new(self.memory_kib, self.passes, self.lanes, Some(32)).ok()?;
        let mut key = [0u8; 32];
        Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
            .hash_password_into(password.as_bytes(), salt, &mut key)
            .ok()?;
        Some(key)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BackupError {
    ShortPassword,
    NotBackup,
    TooNew,
    Damaged,
    WrongPassword,
    TooBig,
}

impl BackupError {
    pub fn message(self) -> &'static str {
        match self {
            BackupError::ShortPassword => "Use a password of at least 8 characters.",
            BackupError::NotBackup => "This file is not a Vocalis backup.",
            BackupError::TooNew => "This backup was made by a newer Vocalis. Update Vocalis first.",
            BackupError::Damaged => "This backup is damaged or incomplete.",
            BackupError::WrongPassword => {
                "The password is wrong, or the file was changed after it was saved."
            }
            BackupError::TooBig => "This file is too big to be a Vocalis backup.",
        }
    }
}

// ---------------------------------------------------------------- the file

/// Encrypts `payload` with a key made from `password`.
pub fn seal(payload: &Value, password: &str) -> Result<Vec<u8>, BackupError> {
    seal_with(payload, password, KDF)
}

/// `seal` with a cheap key, for other modules' tests.
#[cfg(test)]
pub fn seal_cheap(payload: &Value, password: &str) -> Result<Vec<u8>, BackupError> {
    let kdf = Kdf {
        memory_kib: 64,
        passes: 1,
        lanes: 1,
    };
    seal_with(payload, password, kdf)
}

fn seal_with(payload: &Value, password: &str, kdf: Kdf) -> Result<Vec<u8>, BackupError> {
    if password.chars().count() < MIN_PASSWORD {
        return Err(BackupError::ShortPassword);
    }
    let mut body = serde_json::to_vec(payload).map_err(|_| BackupError::Damaged)?;
    let mut salt = [0u8; 16];
    let mut iv = [0u8; 12];
    store::os_random(&mut salt);
    store::os_random(&mut iv);
    let mut file = Vec::with_capacity(HEADER + TAG + body.len());
    file.extend_from_slice(MAGIC);
    for n in [kdf.memory_kib, kdf.passes, kdf.lanes] {
        file.extend_from_slice(&n.to_le_bytes());
    }
    file.extend_from_slice(&salt);
    file.extend_from_slice(&iv);
    let mut key = kdf.key(password, &salt).ok_or(BackupError::Damaged)?;
    let cipher = Aes256Gcm::new_from_slice(&key).map_err(|_| BackupError::Damaged)?;
    key.fill(0);
    let nonce = Nonce::<Aes256Gcm>::try_from(&iv[..]).map_err(|_| BackupError::Damaged)?;
    let tag = cipher
        .encrypt_inout_detached(&nonce, &file, body.as_mut_slice().into())
        .map_err(|_| BackupError::Damaged)?;
    file.extend_from_slice(&tag);
    file.extend_from_slice(&body);
    Ok(file)
}

/// Decrypts a backup file and checks that it is one.
pub fn open(file: &[u8], password: &str) -> Result<Value, BackupError> {
    open_kind(file, password, KIND)
}

/// Decrypts a file in the backup format holding `kind` (a backup, or the
/// sync file of `sync.rs`).
pub fn open_kind(file: &[u8], password: &str, kind: &str) -> Result<Value, BackupError> {
    if file.len() > MAX_FILE {
        return Err(BackupError::TooBig);
    }
    if file.len() < 6 || &file[..6] != b"VOCBAK" {
        return Err(BackupError::NotBackup);
    }
    if file.len() < HEADER + TAG {
        return Err(BackupError::Damaged);
    }
    if file[6] != 0 {
        return Err(BackupError::NotBackup);
    }
    match file[7] {
        1 => {}
        v if v > 1 => return Err(BackupError::TooNew),
        _ => return Err(BackupError::NotBackup),
    }
    let n = |at: usize| u32::from_le_bytes([file[at], file[at + 1], file[at + 2], file[at + 3]]);
    let kdf = Kdf {
        memory_kib: n(8),
        passes: n(12),
        lanes: n(16),
    };
    if !kdf.acceptable() {
        return Err(BackupError::Damaged);
    }
    let mut key = kdf
        .key(password, &file[20..36])
        .ok_or(BackupError::Damaged)?;
    let cipher = Aes256Gcm::new_from_slice(&key).map_err(|_| BackupError::Damaged)?;
    key.fill(0);
    let nonce =
        Nonce::<Aes256Gcm>::try_from(&file[36..HEADER]).map_err(|_| BackupError::Damaged)?;
    let tag = Tag::<Aes256Gcm>::try_from(&file[HEADER..HEADER + TAG])
        .map_err(|_| BackupError::Damaged)?;
    let mut body = file[HEADER + TAG..].to_vec();
    cipher
        .decrypt_inout_detached(&nonce, &file[..HEADER], body.as_mut_slice().into(), &tag)
        .map_err(|_| BackupError::WrongPassword)?;
    let payload: Value = serde_json::from_slice(&body).map_err(|_| BackupError::Damaged)?;
    if payload["kind"] != kind {
        return Err(BackupError::NotBackup);
    }
    match payload["version"].as_u64() {
        Some(v) if v <= VERSION => Ok(payload),
        Some(_) => Err(BackupError::TooNew),
        None => Err(BackupError::Damaged),
    }
}

// ---------------------------------------------------------------- the content

/// What goes into a backup.
pub fn build(store: &Store, with_history: bool) -> Value {
    let mut settings = serde_json::to_value(store.settings()).unwrap_or(Value::Null);
    let mut lists = Map::new();
    if let Some(o) = settings.as_object_mut() {
        for k in LISTS {
            lists.insert(k.into(), o.remove(k).unwrap_or(Value::Null));
        }
        for k in LEFT_OUT {
            o.remove(k);
        }
    }
    let mut out = json!({
        "kind": KIND,
        "version": VERSION,
        "app": env!("CARGO_PKG_VERSION"),
        "createdAt": now_ms(),
        "settings": settings,
    });
    if let Some(o) = out.as_object_mut() {
        o.extend(lists);
        if with_history {
            // Text only: recordings are never part of a backup.
            let items: Vec<Value> = store
                .query_history("", usize::MAX)
                .into_iter()
                .filter_map(|mut h| {
                    h.has_audio = false;
                    serde_json::to_value(h).ok()
                })
                .collect();
            o.insert("history".into(), Value::Array(items));
        }
    }
    out
}

/// What the file would do to this PC's data.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Plan {
    /// Vocalis version that made the file.
    pub app: String,
    pub created_at: i64,
    /// Settings that would change.
    pub settings: usize,
    pub dictionary_new: usize,
    pub snippets_new: usize,
    /// Snippets whose phrase exists already (yours are kept).
    pub snippets_kept: usize,
    pub corrections_new: usize,
    pub corrections_kept: usize,
    /// Whether the file holds a history at all.
    pub has_history: bool,
    pub history_new: usize,
    /// History is off here, so it would not be restored.
    pub history_off: bool,
}

/// What the person ticked.
#[derive(Clone, Copy, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Choices {
    pub settings: bool,
    pub dictionary: bool,
    pub snippets: bool,
    pub corrections: bool,
    pub history: bool,
}

/// The file's lists, cleaned by the same rules as settings the person types.
fn lists_of(payload: &Value) -> Settings {
    let mut input = Map::new();
    for k in LISTS {
        input.insert(k.into(), payload[k].clone());
    }
    store::sanitize(&Value::Object(input), &store::defaults())
}

/// The file's settings as they would be after restoring them here.
fn settings_after(payload: &Value, now: &Settings) -> Settings {
    let mut input = payload["settings"].as_object().cloned().unwrap_or_default();
    for k in LEFT_OUT.iter().chain(LISTS.iter()) {
        input.remove(*k);
    }
    store::sanitize(&Value::Object(input), now)
}

fn lower(s: &str) -> String {
    s.trim().to_lowercase()
}

pub fn plan(store: &Store, payload: &Value) -> Plan {
    let now = store.settings();
    let theirs = lists_of(payload);
    let changed = {
        let (a, b) = (
            serde_json::to_value(now).unwrap_or_default(),
            serde_json::to_value(settings_after(payload, now)).unwrap_or_default(),
        );
        let (a, b) = (
            a.as_object().cloned().unwrap_or_default(),
            b.as_object().cloned().unwrap_or_default(),
        );
        b.iter()
            .filter(|(k, v)| !LISTS.contains(&k.as_str()) && a.get(*k) != Some(v))
            .count()
    };
    let words: Vec<String> = now.dictionary.iter().map(|w| lower(w)).collect();
    let phrases: Vec<String> = now.snippets.iter().map(|s| lower(&s.trigger)).collect();
    let froms: Vec<String> = now.corrections.iter().map(|c| lower(&c.from)).collect();
    let snippets_new = theirs
        .snippets
        .iter()
        .filter(|s| !phrases.contains(&lower(&s.trigger)))
        .count();
    let corrections_new = theirs
        .corrections
        .iter()
        .filter(|c| !froms.contains(&lower(&c.from)))
        .count();
    let history = payload["history"].as_array();
    Plan {
        app: payload["app"]
            .as_str()
            .unwrap_or("")
            .chars()
            .take(20)
            .collect(),
        created_at: payload["createdAt"].as_i64().unwrap_or(0),
        settings: changed,
        dictionary_new: theirs
            .dictionary
            .iter()
            .filter(|w| !words.contains(&lower(w)))
            .count(),
        snippets_new,
        snippets_kept: theirs.snippets.len() - snippets_new,
        corrections_new,
        corrections_kept: theirs.corrections.len() - corrections_new,
        has_history: history.is_some(),
        history_new: history.map_or(0, |h| store.count_importable(h)),
        history_off: history.is_some() && !now.history_enabled,
    }
}

/// Restores what was ticked. Returns what was done, in the shape of a plan.
pub fn apply(store: &mut Store, payload: &Value, choices: Choices) -> Plan {
    let before = plan(store, payload);
    let now = store.settings().clone();
    let theirs = lists_of(payload);
    let mut partial = Map::new();
    if choices.settings {
        let mut input = payload["settings"].as_object().cloned().unwrap_or_default();
        for k in LEFT_OUT.iter().chain(LISTS.iter()) {
            input.remove(*k);
        }
        partial.extend(input);
    }
    if choices.dictionary {
        let mut words = now.dictionary.clone();
        let have: Vec<String> = words.iter().map(|w| lower(w)).collect();
        words.extend(
            theirs
                .dictionary
                .iter()
                .filter(|w| !have.contains(&lower(w)))
                .cloned(),
        );
        partial.insert("dictionary".into(), json!(words));
    }
    if choices.snippets {
        let mut list = now.snippets.clone();
        let have: Vec<String> = list.iter().map(|s| lower(&s.trigger)).collect();
        list.extend(
            theirs
                .snippets
                .iter()
                .filter(|s| !have.contains(&lower(&s.trigger)))
                .cloned(),
        );
        partial.insert("snippets".into(), json!(list));
    }
    if choices.corrections {
        let mut list = now.corrections.clone();
        let have: Vec<String> = list.iter().map(|c| lower(&c.from)).collect();
        list.extend(
            theirs
                .corrections
                .iter()
                .filter(|c| !have.contains(&lower(&c.from)))
                .cloned(),
        );
        partial.insert("corrections".into(), json!(list));
    }
    if !partial.is_empty() {
        store.update_settings(&Value::Object(partial));
    }
    let history_new = match payload["history"].as_array() {
        Some(h) if choices.history && now.history_enabled => store.import_history(h),
        _ => 0,
    };
    Plan {
        settings: if choices.settings { before.settings } else { 0 },
        dictionary_new: if choices.dictionary {
            before.dictionary_new
        } else {
            0
        },
        snippets_new: if choices.snippets {
            before.snippets_new
        } else {
            0
        },
        snippets_kept: before.snippets_kept,
        corrections_new: if choices.corrections {
            before.corrections_new
        } else {
            0
        },
        corrections_kept: before.corrections_kept,
        history_new,
        ..before
    }
}

// ---------------------------------------------------------------- between steps

/// A file the person chose and, once the password was right, what it holds.
/// Kept in memory only, for a few minutes, until it is restored or dropped.
#[derive(Default)]
pub struct Pending {
    file: Option<std::path::PathBuf>,
    opened: Option<(std::time::Instant, Value)>,
}

const KEEP_OPEN: std::time::Duration = std::time::Duration::from_secs(600);

static PENDING: std::sync::Mutex<Pending> = std::sync::Mutex::new(Pending {
    file: None,
    opened: None,
});

fn pending() -> std::sync::MutexGuard<'static, Pending> {
    PENDING.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn choose_file(path: std::path::PathBuf) {
    let mut p = pending();
    p.file = Some(path);
    p.opened = None;
}

pub fn chosen_file() -> Option<std::path::PathBuf> {
    pending().file.clone()
}

pub fn keep_opened(payload: Value) {
    pending().opened = Some((std::time::Instant::now(), payload));
}

/// What `keep_opened` kept, if it is still fresh. Taken, so a file is restored once.
pub fn take_opened() -> Option<Value> {
    let (at, v) = pending().opened.take()?;
    (at.elapsed() < KEEP_OPEN).then_some(v)
}

pub fn forget() {
    *pending() = Pending::default();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::HistoryEntry;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const FAST: Kdf = Kdf {
        memory_kib: 64,
        passes: 1,
        lanes: 1,
    };
    const KEY: &str = "test-key-0000000000000000000000";
    static DIRS: AtomicUsize = AtomicUsize::new(0);

    struct Dir(std::path::PathBuf);
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn store() -> (Store, Dir) {
        let dir = std::env::temp_dir().join(format!(
            "vocalis-bak-{}-{}",
            std::process::id(),
            DIRS.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let mut s = Store::open(dir.clone());
        s.set_api_key(KEY.into());
        (s, Dir(dir))
    }

    fn entry(text: &str, ts: i64) -> HistoryEntry {
        HistoryEntry {
            status: "ok".into(),
            text: text.into(),
            raw: text.into(),
            mode: "dictate".into(),
            ts,
            ..Default::default()
        }
    }

    fn filled() -> (Store, Dir) {
        let (mut s, d) = store();
        s.update_settings(&json!({
            "defaultStyle": "formal",
            "trailingSpace": false,
            "micDeviceId": "Studio mic 7",
            "dictionary": ["Zentrix", "Dhaka"],
            "snippets": [{ "trigger": "my phone", "text": "+8801700000000" }],
            "corrections": [{ "from": "teh", "to": "the" }],
        }));
        s.add_history(entry("first words", 0), None);
        s.add_history(entry("second words", 0), None);
        (s, d)
    }

    #[test]
    fn a_backup_opens_with_its_password_and_holds_what_was_saved() {
        let (s, _d) = filled();
        let file = seal_with(&build(&s, true), "correct horse", FAST).unwrap();
        let back = open(&file, "correct horse").unwrap();
        assert_eq!(back["settings"]["defaultStyle"], "formal");
        assert_eq!(back["dictionary"], json!(["Zentrix", "Dhaka"]));
        assert_eq!(back["snippets"][0]["text"], "+8801700000000");
        assert_eq!(back["corrections"][0]["to"], "the");
        assert_eq!(back["history"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn the_real_cost_settings_work_too() {
        let (s, _d) = filled();
        let file = seal(&build(&s, false), "a longer password").unwrap();
        assert_eq!(&file[8..12], &(64u32 * 1024).to_le_bytes());
        assert!(open(&file, "a longer password").is_ok());
    }

    #[test]
    fn the_file_never_holds_keys_recordings_or_pc_settings() {
        let (s, _d) = filled();
        let payload = build(&s, true);
        let text = payload.to_string();
        assert!(!text.contains(KEY) && !text.contains("apiKey"));
        assert!(!text.contains("Studio mic 7"), "device name is left out");
        for k in LEFT_OUT {
            assert!(payload["settings"].get(k).is_none(), "{k}");
        }
        assert!(!text.contains("\"hasAudio\":true"));
        // The sealed bytes are not readable either.
        let file = seal_with(&payload, "correct horse", FAST).unwrap();
        assert!(!file.windows(7).any(|w| w == b"Zentrix"));
        assert!(!file.windows(4).any(|w| w == b"Dhak"));
    }

    #[test]
    fn a_wrong_password_a_changed_file_and_a_cut_file_do_not_open() {
        let (s, _d) = filled();
        let file = seal_with(&build(&s, false), "correct horse", FAST).unwrap();
        assert_eq!(
            open(&file, "wrong horse").unwrap_err(),
            BackupError::WrongPassword
        );
        assert_eq!(open(&file, "").unwrap_err(), BackupError::WrongPassword);
        // One changed byte anywhere after the magic: body, tag, nonce, salt, costs.
        for at in [file.len() - 1, HEADER + 3, 40, 25, 9, 12, 16] {
            let mut bad = file.clone();
            bad[at] ^= 1;
            assert!(open(&bad, "correct horse").is_err(), "byte {at}");
        }
        for len in [
            0,
            3,
            8,
            HEADER,
            HEADER + TAG - 1,
            HEADER + TAG,
            file.len() - 1,
        ] {
            assert!(open(&file[..len], "correct horse").is_err(), "cut at {len}");
        }
        let mut grown = file.clone();
        grown.push(0);
        assert!(open(&grown, "correct horse").is_err());
    }

    #[test]
    fn things_that_are_not_backups_are_told_apart() {
        assert_eq!(open(b"", "x").unwrap_err(), BackupError::NotBackup);
        assert_eq!(
            open(b"just some text, long enough to have a header", "x").unwrap_err(),
            BackupError::NotBackup
        );
        assert_eq!(
            open(b"VCL\x01....", "x").unwrap_err(),
            BackupError::NotBackup
        );
        let mut future = vec![0u8; HEADER + TAG + 4];
        future[..6].copy_from_slice(b"VOCBAK");
        future[7] = 2;
        assert_eq!(open(&future, "x").unwrap_err(), BackupError::TooNew);
        future[7] = 1;
        // Cost settings that would use all the memory, or almost none.
        future[8..12].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(open(&future, "x").unwrap_err(), BackupError::Damaged);
        assert_eq!(
            open(&vec![b'V'; MAX_FILE + 1], "x").unwrap_err(),
            BackupError::TooBig
        );
        // A valid file with another meaning.
        let other = seal_with(
            &json!({ "kind": "something-else", "version": 1 }),
            "long enough",
            FAST,
        )
        .unwrap();
        assert_eq!(
            open(&other, "long enough").unwrap_err(),
            BackupError::NotBackup
        );
        let newer = seal_with(&json!({ "kind": KIND, "version": 9 }), "long enough", FAST).unwrap();
        assert_eq!(
            open(&newer, "long enough").unwrap_err(),
            BackupError::TooNew
        );
    }

    #[test]
    fn short_passwords_are_refused_and_every_file_is_different() {
        let p = json!({ "kind": KIND, "version": 1 });
        assert_eq!(
            seal_with(&p, "1234567", FAST).unwrap_err(),
            BackupError::ShortPassword
        );
        assert_eq!(
            seal_with(&p, "বাংলা", FAST).unwrap_err(),
            BackupError::ShortPassword
        );
        assert!(
            seal_with(&p, "বাংলা পাসওয়ার্ড", FAST).is_ok(),
            "any script, counted in characters"
        );
        let a = seal_with(&p, "same password", FAST).unwrap();
        let b = seal_with(&p, "same password", FAST).unwrap();
        assert_ne!(a, b, "new salt and nonce each time");
        assert!(open(&a, "same password").is_ok() && open(&b, "same password").is_ok());
    }

    #[test]
    fn restoring_on_a_new_pc_brings_everything_back() {
        let (s, _d) = filled();
        let file = seal_with(&build(&s, true), "correct horse", FAST).unwrap();
        let (mut fresh, _d2) = store();
        let payload = open(&file, "correct horse").unwrap();
        let p = plan(&fresh, &payload);
        assert_eq!(
            (
                p.dictionary_new,
                p.snippets_new,
                p.corrections_new,
                p.history_new
            ),
            (2, 1, 1, 2)
        );
        assert!(p.settings >= 2 && p.has_history && !p.history_off);
        let all = Choices {
            settings: true,
            dictionary: true,
            snippets: true,
            corrections: true,
            history: true,
        };
        let done = apply(&mut fresh, &payload, all);
        assert_eq!(done.history_new, 2);
        let now = fresh.settings();
        assert_eq!(now.default_style, "formal");
        assert!(!now.trailing_space);
        assert_eq!(now.dictionary, ["Zentrix", "Dhaka"]);
        assert_eq!(now.snippets[0].trigger, "my phone");
        assert_eq!(now.corrections[0].from, "teh");
        assert_eq!(now.mic_device_id, "default", "this PC's microphone stays");
        let texts: Vec<_> = fresh
            .query_history("", 10)
            .into_iter()
            .map(|h| h.text)
            .collect();
        assert_eq!(texts.len(), 2);
        assert!(texts.contains(&"first words".to_string()));
        assert_eq!(fresh.api_key(), KEY, "keys untouched");
    }

    #[test]
    fn nothing_changes_unless_it_is_ticked_and_yours_are_kept() {
        let (s, _d) = filled();
        let payload = build(&s, true);
        let (mut other, _d2) = store();
        other.update_settings(&json!({
            "dictionary": ["dhaka", "Maria"],
            "snippets": [{ "trigger": "My Phone", "text": "000" }],
            "corrections": [{ "from": "TEH", "to": "THE" }],
            "defaultStyle": "casual",
        }));
        let before = other.settings().clone();
        // Only looking: nothing is touched.
        let p = plan(&other, &payload);
        assert_eq!(other.settings(), &before);
        assert_eq!(
            (p.dictionary_new, p.snippets_new, p.snippets_kept),
            (1, 0, 1)
        );
        assert_eq!((p.corrections_new, p.corrections_kept), (0, 1));
        // Nothing ticked: nothing happens.
        let done = apply(&mut other, &payload, Choices::default());
        assert_eq!(other.settings(), &before);
        assert_eq!(done.history_new, 0);
        assert!(other.query_history("", 10).is_empty());
        // Words only: no settings, no snippets.
        apply(
            &mut other,
            &payload,
            Choices {
                dictionary: true,
                ..Default::default()
            },
        );
        assert_eq!(other.settings().dictionary, ["dhaka", "Maria", "Zentrix"]);
        assert_eq!(other.settings().default_style, "casual");
        assert_eq!(other.settings().snippets, before.snippets);
        // Everything: the same phrase and the same correction keep your version.
        let all = Choices {
            settings: true,
            dictionary: true,
            snippets: true,
            corrections: true,
            history: true,
        };
        apply(&mut other, &payload, all);
        assert_eq!(other.settings().snippets[0].text, "000");
        assert_eq!(other.settings().corrections[0].to, "THE");
        assert_eq!(
            other.settings().default_style,
            "formal",
            "settings were ticked"
        );
        // Restoring the same file again adds nothing.
        let again = apply(&mut other, &payload, all);
        assert_eq!((again.dictionary_new, again.history_new), (0, 0));
        assert_eq!(other.query_history("", 10).len(), 2);
    }

    #[test]
    fn history_is_only_restored_where_history_is_on() {
        let (s, _d) = filled();
        let payload = build(&s, true);
        let (mut other, _d2) = store();
        other.update_settings(&json!({ "historyEnabled": false }));
        let p = plan(&other, &payload);
        assert!(p.history_off);
        apply(
            &mut other,
            &payload,
            Choices {
                history: true,
                ..Default::default()
            },
        );
        assert!(other.query_history("", 10).is_empty());
        // And a backup made without history says so.
        let p = plan(&other, &build(&s, false));
        assert!(!p.has_history && p.history_new == 0);
    }

    #[test]
    fn a_hostile_file_cannot_put_bad_values_in() {
        let (mut s, _d) = store();
        let evil = json!({
            "kind": KIND, "version": 1, "app": "x".repeat(500), "createdAt": "soon",
            "settings": {
                "engine": "rm -rf", "textModel": "../../etc", "maxRecordSeconds": 1e300,
                "hotkeys": { "dictate": ["Ctrl", "<script>"] }, "micDeviceId": "x",
                "launchAtLogin": true, "dictionary": ["leaks in"], "apiKey": "stolen"
            },
            "dictionary": [1, null, "ok", "w".repeat(500), { "a": 1 }],
            "snippets": [5, { "trigger": "", "text": "t" }, { "trigger": "t", "text": "x".repeat(6000) }, { "trigger": "good", "text": "fine" }],
            "corrections": "not a list",
            "history": [1, null, { "id": "../../evil", "ts": 1, "text": "x" }, { "id": "abcdef12", "ts": 5, "text": "kept", "hasAudio": true }, { "id": "abcdef12", "ts": 6, "text": "twice" }]
        });
        let d = store::defaults();
        let before = s.settings().clone();
        let p = plan(&s, &evil);
        assert_eq!(p.app.chars().count(), 20);
        assert_eq!(
            (p.dictionary_new, p.snippets_new, p.corrections_new),
            (1, 1, 0)
        );
        assert_eq!(p.history_new, 1, "one valid id, once");
        let all = Choices {
            settings: true,
            dictionary: true,
            snippets: true,
            corrections: true,
            history: true,
        };
        apply(&mut s, &evil, all);
        let now = s.settings();
        assert_eq!(now.engine, d.engine);
        assert_eq!(now.text_model, d.text_model);
        assert_eq!(now.hotkeys, d.hotkeys);
        assert_eq!(now.max_record_seconds, 360);
        assert_eq!(now.launch_at_login, before.launch_at_login);
        assert_eq!(
            now.dictionary,
            ["ok"],
            "the dictionary key inside settings is ignored"
        );
        assert_eq!(now.snippets.len(), 1);
        let h = s.query_history("", 10);
        assert_eq!(h.len(), 1);
        assert!(!h[0].has_audio, "no recording came with it");
        assert_eq!(s.api_key(), KEY);
    }
}
