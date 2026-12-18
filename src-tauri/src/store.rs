//! Persistent storage (port of src/main/store.js).
//!
//! Settings and stats are plain JSON. The API key, the personal settings
//! (dictionary, snippets, corrections) and the dictation history are
//! encrypted at rest with Windows DPAPI; recordings are AES-256-GCM with a
//! random data key that lives in the encrypted secrets file. Nothing
//! sensitive is ever logged.
//!
//! All file writes and deletes go through one background writer thread, so
//! the app mutex around [`Store`] is held only briefly, writes to one file
//! land in call order and a delete queued after a write wins.
//!
//! Files in the data folder:
//! - `settings.json`  public settings, pretty JSON
//! - `stats.json`     usage counters, JSON
//! - `secrets.bin`    `{"apiKey","apiKeys","keyIndex","providerKeys","dataKey"}` encrypted (format below)
//! - `private.bin`    `{"dictionary","snippets","corrections","wordFixes","dismissedWords"}` encrypted
//! - `history.bin`    JSON array of history entries, encrypted
//! - `audio/<id>.vca` recording: iv(12) | tag(16) | AES-256-GCM ciphertext
//!
//! Encrypted file = `"VCL" 0x01` | DPAPI blob (user scope, UI forbidden,
//! app-specific entropy) of the UTF-8 JSON.

use crate::dpapi;
use crate::memory;
use crate::types::*;

use aes_gcm::Aes256Gcm;
use aes_gcm::aead::{AeadInOut, KeyInit, Nonce, Tag};
use base64::Engine as _;
use rand::TryRng;
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::JoinHandle;

pub const ENGINES: &[&str] = &["hybrid", "audio", "live-raw"];
pub const OUTPUT_LANGUAGES: &[&str] = &[
    "as-spoken",
    "en",
    "bn",
    "banglish",
    "hinglish",
    "roman-urdu",
];
pub const BN_ADDRESS: &[&str] = &["apni", "tumi", "tui"];
pub const BN_FORMS: &[&str] = &["cholito", "sadhu"];
pub const ENGLISH_WORDS: &[&str] = &["native", "translate"];
pub const STYLES: &[&str] = &["auto", "formal", "casual", "code", "brief", "verbatim"];
pub const KEEP_AUDIO: &[&str] = &["all", "failed", "off"];
pub const INSERT_METHODS: &[&str] = &["type", "paste"];
/// A Mode can also answer what is said as a question, in a card ("ask").
pub const MODE_INSERT_METHODS: &[&str] = &["type", "paste", "ask"];
pub const PROVIDERS: &[&str] = &["gemini", "openai", "anthropic"];
/// "auto": Gemini first, this PC when Gemini fails or there is no key.
pub const SPEECH_ENGINES: &[&str] = &["gemini", "local", "auto"];
/// "neural": Silero VAD for hands-free pauses, when it is downloaded.
pub const PAUSE_DETECTIONS: &[&str] = &["level", "neural"];
/// The local models one can choose; "" is Automatic (see `local::route`).
pub const LOCAL_MODELS: &[&str] = &[
    "",
    "whisper-tiny",
    "whisper-base",
    "whisper-small",
    "moonshine-tiny-en",
    "vosk-bn",
    "whisper-turbo",
    "parakeet-v3",
    "omnilingual-300m",
];
/// Providers other than Gemini, each with one key of its own.
pub const OTHER_PROVIDERS: &[&str] = &["openai", "anthropic"];
pub const MAX_HISTORY: usize = 5000;

const SETTINGS_FILE: &str = "settings.json";
const STATS_FILE: &str = "stats.json";
const SECRETS_FILE: &str = "secrets.bin";
const PRIVATE_FILE: &str = "private.bin";
/// Voice macros, apart from the settings so only the macro editor sets them.
const MACROS_FILE: &str = "macros.bin";
const HISTORY_FILE: &str = "history.bin";
const AUDIO_DIR: &str = "audio";
/// Left by older versions that imported data from the Electron app; removed on open.
const OLD_MIGRATED_MARKER: &str = "legacy-migrated";

/// Header of every DPAPI-protected file: "VCL" + format version 1.
const MAGIC: &[u8; 4] = b"VCL\x01";
/// Extra DPAPI secret so other programs running as the same user cannot
/// decrypt our files with a plain CryptUnprotectData call.
const ENTROPY: &[u8] = b"app.vocalis.desktop/store/v1";

/// Settings that hold personal data live in the encrypted file, not settings.json.
/// Most Gemini keys kept for rotation.
pub const MAX_KEYS: usize = 10;
const PRIVATE_KEYS: [&str; 5] = [
    "dictionary",
    "snippets",
    "corrections",
    "wordFixes",
    "dismissedWords",
];

const DAY_MS: i64 = 86_400_000;

// ---------- defaults ----------

pub fn defaults() -> Settings {
    let combo = |keys: &[&str]| keys.iter().map(|k| k.to_string()).collect::<Vec<_>>();
    let rule = |m: &str, f: &str, s: &str| AppStyleRule {
        match_: m.into(),
        field: f.into(),
        style: s.into(),
    };
    let mut s = Settings {
        hotkeys: HotkeyCombos {
            dictate: combo(&["Ctrl", "Meta"]),
            hands_free: combo(&["Ctrl", "Meta", "Space"]),
            command: combo(&["Ctrl", "Meta", "Alt"]),
        },
        engine: "hybrid".into(),
        live_model: "gemini-3.5-transcribe-live".into(),
        text_model: "gemini-3.5-flash-lite".into(),
        provider: "gemini".into(),
        openai_base_url: "https://api.openai.com/v1".into(),
        openai_model: String::new(),
        openai_audio: false,
        anthropic_model: String::new(),
        languages: vec![],
        output_language: "as-spoken".into(),
        bn_address: String::new(),
        bn_form: String::new(),
        english_words: String::new(),
        cleanup: true,
        default_style: "auto".into(),
        app_styles: vec![
            rule("outlook.exe", "process", "formal"),
            rule("olk.exe", "process", "formal"),
            rule("thunderbird.exe", "process", "formal"),
            rule("winword.exe", "process", "formal"),
            rule("Gmail", "title", "formal"),
            rule("slack.exe", "process", "casual"),
            rule("discord.exe", "process", "casual"),
            rule("whatsapp", "process", "casual"),
            rule("telegram.exe", "process", "casual"),
            rule("ms-teams.exe", "process", "casual"),
            rule("Messenger", "title", "casual"),
            rule("code.exe", "process", "code"),
            rule("cursor.exe", "process", "code"),
            rule("windowsterminal.exe", "process", "code"),
            rule("idea64.exe", "process", "code"),
            rule("pycharm64.exe", "process", "code"),
        ],
        modes: vec![],
        dictionary: vec![],
        term_packs: vec![],
        snippets: vec![],
        bangla_dates: false,
        bn_numbers: crate::bn_itn::SETTINGS[0].into(),
        corrections: vec![],
        word_fixes: vec![],
        dismissed_words: vec![],
        learn_from_edits: true,
        history_enabled: true,
        history_retention_days: 30,
        keep_audio: "all".into(),
        audio_retention_days: 7,
        insert_method: "type".into(),
        restore_clipboard: true,
        typing_guard: true,
        field_context: false,
        inline_commands: false,
        voice_commands: true,
        history_lock: false,
        question_tone: false,
        local_api: false,
        speech_engine: "gemini".into(),
        pause_detection: "level".into(),
        local_model: String::new(),
        trailing_space: true,
        sounds: true,
        live_preview: true,
        stream_typing: true,
        mute_audio: false,
        mic_device_id: "default".into(),
        mic_priority: vec![],
        launch_at_login: false,
        ui_language: "en".into(),
        auto_update: true,
        max_record_seconds: 360,
        silence_stop_seconds: 0,
        toggle_mode: false,
        paused: false,
        pill: crate::pill::PillSettings::default(),
    };
    s.modes = modes_from_rules(&s.app_styles);
    s
}

pub const MAX_MODES: usize = 30;

/// The App styles rules of older versions as Modes: one Mode per style, in
/// the order the styles first appear, with that style's apps in order.
pub fn modes_from_rules(rules: &[AppStyleRule]) -> Vec<AppMode> {
    let mut modes: Vec<AppMode> = Vec::new();
    for r in rules {
        let i = match modes.iter().position(|m| m.style == r.style) {
            Some(i) => i,
            None => {
                let name = match r.style.as_str() {
                    "formal" => "Formal writing",
                    "casual" => "Chat",
                    "code" => "Code",
                    "brief" => "Agent brief",
                    "verbatim" => "Word for word",
                    _ => "Automatic",
                };
                modes.push(AppMode {
                    id: r.style.clone(),
                    name: name.into(),
                    on: true,
                    apps: vec![],
                    style: r.style.clone(),
                    instructions: String::new(),
                    output_language: String::new(),
                    text_model: String::new(),
                    insert_method: String::new(),
                    press_enter: false,
                    ask_first: false,
                    shortcut: vec![],
                    bn_address: String::new(),
                    bn_form: String::new(),
                    english_words: String::new(),
                    words: Vec::new(),
                });
                modes.len() - 1
            }
        };
        if modes[i].apps.len() < 50 {
            modes[i].apps.push(ModeMatch {
                match_: r.match_.clone(),
                field: r.field.clone(),
            });
        }
    }
    modes
}

/// `""` or one of `list`.
fn empty_or_one_of(v: Option<&Value>, list: &[&str]) -> Option<String> {
    match v {
        None | Some(Value::Null) => Some(String::new()),
        Some(Value::String(t)) if t.is_empty() => Some(String::new()),
        _ => one_of(v, list),
    }
}

/// One Mode from a page or a file; `None` if it is not one.
/// A Mode's own words: text, trimmed, each once, within the recipe limits.
fn mode_words(v: Option<&Value>) -> Vec<String> {
    let mut seen = HashSet::new();
    v.and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(|w| crate::prompts::fence(w).trim().to_string())
                .filter(|w| {
                    !w.is_empty()
                        && w.chars().count() <= crate::recipes::MAX_WORD
                        && !w.chars().any(char::is_control)
                        && seen.insert(w.to_lowercase())
                })
                .take(crate::recipes::MAX_WORDS)
                .collect()
        })
        .unwrap_or_default()
}

pub fn clean_mode(x: &Value) -> Option<AppMode> {
    let o = x.as_object()?;
    let id = js_str(o.get("id"), 40)?;
    if id.is_empty()
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return None;
    }
    let name = js_trim(js_str(o.get("name"), 60).unwrap_or("")).to_string();
    let apps = o
        .get("apps")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .take(100)
                .filter_map(|m| {
                    let m = m.as_object()?;
                    let text = js_trim(js_str(m.get("match"), 120)?);
                    let field = one_of(m.get("field"), &["process", "title"])?;
                    (!text.is_empty()).then(|| ModeMatch {
                        match_: text.to_string(),
                        field,
                    })
                })
                .take(50)
                .collect()
        })
        .unwrap_or_default();
    let text_model = match o.get("textModel").and_then(Value::as_str) {
        None | Some("") => String::new(),
        Some(m) if m.len() <= 100 && valid_model(m) => m.to_string(),
        Some(_) => return None,
    };
    let instructions: String = o
        .get("instructions")
        .and_then(Value::as_str)
        .unwrap_or("")
        .chars()
        .take(1000)
        .collect();
    Some(AppMode {
        id: id.to_string(),
        name: if name.is_empty() { "Mode".into() } else { name },
        on: o.get("on").and_then(Value::as_bool).unwrap_or(true),
        apps,
        style: empty_or_one_of(o.get("style"), STYLES)?,
        instructions: instructions.trim().to_string(),
        output_language: empty_or_one_of(o.get("outputLanguage"), OUTPUT_LANGUAGES)?,
        text_model,
        insert_method: empty_or_one_of(o.get("insertMethod"), MODE_INSERT_METHODS)?,
        press_enter: o
            .get("pressEnter")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        ask_first: o.get("askFirst").and_then(Value::as_bool).unwrap_or(false),
        // A bad shortcut is dropped, not the Mode.
        shortcut: o
            .get("shortcut")
            .map(|v| clean_combo(v, &[]))
            .unwrap_or_default(),
        // A bad value falls back to Settings, not a dropped Mode.
        bn_address: empty_or_one_of(o.get("bnAddress"), BN_ADDRESS).unwrap_or_default(),
        bn_form: empty_or_one_of(o.get("bnForm"), BN_FORMS).unwrap_or_default(),
        words: mode_words(o.get("words")),
        english_words: empty_or_one_of(o.get("englishWords"), ENGLISH_WORDS).unwrap_or_default(),
    })
}

// ---------- sanitize helpers (JS semantics) ----------

/// JS `typeof v === 'string' && v.length <= max` (length in UTF-16 units).
fn js_str(v: Option<&Value>, max: usize) -> Option<&str> {
    let s = v?.as_str()?;
    (s.len() <= max || s.encode_utf16().count() <= max).then_some(s)
}

/// JS `String.prototype.trim` (JS whitespace differs from Rust's in U+0085 and U+FEFF).
fn js_trim(s: &str) -> &str {
    s.trim_matches(|c: char| (c.is_whitespace() && c != '\u{85}') || c == '\u{FEFF}')
}

/// JS `Number.isInteger(v) ? Math.min(max, Math.max(min, v)) : dflt`.
fn clamp_int(v: &Value, min: i64, max: i64, dflt: i64) -> i64 {
    if let Some(n) = v.as_i64() {
        return n.clamp(min, max);
    }
    if v.as_u64().is_some() {
        return max; // larger than i64::MAX
    }
    match v.as_f64() {
        Some(f) if f.is_finite() && f.fract() == 0.0 => f.clamp(min as f64, max as f64) as i64,
        _ => dflt,
    }
}

fn clean_combo(v: &Value, dflt: &[String]) -> Vec<String> {
    let Some(arr) = v.as_array() else {
        return dflt.to_vec();
    };
    if arr.is_empty() || arr.len() > 4 {
        return dflt.to_vec();
    }
    let mut out: Vec<String> = Vec::new();
    for k in arr {
        match js_str(Some(k), 20) {
            Some(k) if !k.is_empty() && k.bytes().all(|b| b.is_ascii_alphanumeric()) => {
                if !out.iter().any(|o| o == k) {
                    out.push(k.to_string());
                }
            }
            _ => return dflt.to_vec(),
        }
    }
    out
}

/// `^[A-Za-z]{2,3}(-[A-Za-z0-9]{2,8})*$`
fn valid_lang_tag(c: &str) -> bool {
    let mut parts = c.split('-');
    let first = parts.next().unwrap_or("");
    (2..=3).contains(&first.len())
        && first.bytes().all(|b| b.is_ascii_alphabetic())
        && parts.all(|p| (2..=8).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_alphanumeric()))
}

/// `^[a-z0-9.\-]+$` (case-insensitive)
fn valid_model(m: &str) -> bool {
    !m.is_empty()
        && m.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
}

/// A model name another provider accepts: `gpt-4o-mini`, `openai/gpt-4o`,
/// `llama3.2:3b`, `claude-haiku-5-5@20261001`. Empty means "not set".
fn valid_provider_model(m: &str) -> bool {
    m.bytes().all(|b| {
        b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b':' | b'/' | b'@' | b'+')
    })
}

/// The base URL of an OpenAI-compatible server, without a trailing slash.
/// `https://` anywhere; plain `http://` only to this PC, so a key never
/// crosses a network in clear text. No user name or password in the URL.
pub fn clean_base_url(raw: &str) -> Option<String> {
    let u = raw.trim().trim_end_matches('/');
    if u.is_empty() || u.len() > 300 || u.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return None;
    }
    let (secure, rest) = if let Some(r) = u.strip_prefix("https://") {
        (true, r)
    } else {
        (false, u.strip_prefix("http://")?)
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') || rest.contains(['?', '#']) {
        return None;
    }
    let host = if let Some(v6) = authority.strip_prefix('[') {
        v6.split(']').next().unwrap_or("")
    } else {
        authority.split(':').next().unwrap_or("")
    };
    if host.is_empty() {
        return None;
    }
    let local = host.eq_ignore_ascii_case("localhost") || host == "127.0.0.1" || host == "::1";
    (secure || local).then(|| u.to_string())
}

fn one_of(v: Option<&Value>, list: &[&str]) -> Option<String> {
    let s = v?.as_str()?;
    list.contains(&s).then(|| s.to_string())
}

/// Validates an untrusted partial settings object from a page (exact port of sanitize()).
pub fn sanitize(input: &Value, current: &Settings) -> Settings {
    let mut s = current.clone();
    let Some(i) = input.as_object() else { return s };

    if let Some(h) = i.get("hotkeys").and_then(Value::as_object) {
        if let Some(v) = h.get("dictate") {
            s.hotkeys.dictate = clean_combo(v, &s.hotkeys.dictate);
        }
        if let Some(v) = h.get("handsFree") {
            s.hotkeys.hands_free = clean_combo(v, &s.hotkeys.hands_free);
        }
        if let Some(v) = h.get("command") {
            s.hotkeys.command = clean_combo(v, &s.hotkeys.command);
        }
    }
    if let Some(v) = one_of(i.get("engine"), ENGINES) {
        s.engine = v;
    }
    if let Some(v) = one_of(i.get("outputLanguage"), OUTPUT_LANGUAGES) {
        s.output_language = v;
    }
    for (k, list, field) in [
        ("bnAddress", BN_ADDRESS, &mut s.bn_address),
        ("bnForm", BN_FORMS, &mut s.bn_form),
        ("englishWords", ENGLISH_WORDS, &mut s.english_words),
    ] {
        if let Some(v) = i.get(k).and_then(|v| empty_or_one_of(Some(v), list)) {
            *field = v;
        }
    }
    if let Some(v) = one_of(i.get("defaultStyle"), STYLES) {
        s.default_style = v;
    }
    if let Some(m) = js_str(i.get("liveModel"), 100).filter(|m| valid_model(m)) {
        s.live_model = m.to_string();
    }
    if let Some(m) = js_str(i.get("textModel"), 100).filter(|m| valid_model(m)) {
        s.text_model = m.to_string();
    }
    if let Some(v) = one_of(i.get("provider"), PROVIDERS) {
        s.provider = v;
    }
    if let Some(v) = one_of(i.get("speechEngine"), SPEECH_ENGINES) {
        s.speech_engine = v;
    }
    if let Some(v) = one_of(i.get("pauseDetection"), PAUSE_DETECTIONS) {
        s.pause_detection = v;
    }
    if let Some(v) = one_of(i.get("localModel"), LOCAL_MODELS) {
        s.local_model = v;
    }
    if let Some(u) = js_str(i.get("openaiBaseUrl"), 300).and_then(clean_base_url) {
        s.openai_base_url = u;
    }
    if let Some(m) = js_str(i.get("openaiModel"), 200)
        .map(js_trim)
        .filter(|m| valid_provider_model(m))
    {
        s.openai_model = m.to_string();
    }
    if let Some(m) = js_str(i.get("anthropicModel"), 200)
        .map(js_trim)
        .filter(|m| valid_provider_model(m))
    {
        s.anthropic_model = m.to_string();
    }
    if let Some(arr) = i.get("languages").and_then(Value::as_array) {
        s.languages = arr
            .iter()
            .take(20)
            .filter_map(|c| js_str(Some(c), 20).filter(|c| valid_lang_tag(c)))
            .take(8)
            .map(str::to_string)
            .collect();
    }
    let bools: [(&str, &mut bool); 21] = [
        ("cleanup", &mut s.cleanup),
        ("openaiAudio", &mut s.openai_audio),
        ("restoreClipboard", &mut s.restore_clipboard),
        ("typingGuard", &mut s.typing_guard),
        ("fieldContext", &mut s.field_context),
        ("inlineCommands", &mut s.inline_commands),
        ("voiceCommands", &mut s.voice_commands),
        ("historyLock", &mut s.history_lock),
        ("questionTone", &mut s.question_tone),
        ("localApi", &mut s.local_api),
        ("trailingSpace", &mut s.trailing_space),
        ("sounds", &mut s.sounds),
        ("livePreview", &mut s.live_preview),
        ("streamTyping", &mut s.stream_typing),
        ("muteAudio", &mut s.mute_audio),
        ("launchAtLogin", &mut s.launch_at_login),
        ("autoUpdate", &mut s.auto_update),
        ("historyEnabled", &mut s.history_enabled),
        ("paused", &mut s.paused),
        ("learnFromEdits", &mut s.learn_from_edits),
        ("banglaDates", &mut s.bangla_dates),
    ];
    for (k, field) in bools {
        if let Some(b) = i.get(k).and_then(Value::as_bool) {
            *field = b;
        }
    }
    if let Some(m) = js_str(i.get("micDeviceId"), 300) {
        s.mic_device_id = m.to_string();
    }
    if let Some(arr) = i.get("micPriority").and_then(Value::as_array) {
        let mut out: Vec<String> = Vec::new();
        for n in arr.iter().filter_map(|n| js_str(Some(n), 300)) {
            if out.len() < 8
                && !js_trim(n).is_empty()
                && n != "default"
                && !out.iter().any(|o| o == n)
            {
                out.push(n.to_string());
            }
        }
        s.mic_priority = out;
    }
    if let Some(v) = one_of(i.get("keepAudio"), KEEP_AUDIO) {
        s.keep_audio = v;
    }
    if let Some(v) = one_of(i.get("insertMethod"), INSERT_METHODS) {
        s.insert_method = v;
    }
    if let Some(v) = one_of(i.get("uiLanguage"), &crate::i18n::codes()) {
        s.ui_language = v;
    }
    if let Some(v) = i.get("audioRetentionDays") {
        s.audio_retention_days = clamp_int(v, 1, 90, s.audio_retention_days);
    }
    if let Some(v) = i.get("historyRetentionDays") {
        s.history_retention_days = clamp_int(v, 0, 3650, s.history_retention_days);
    }
    if let Some(v) = i.get("maxRecordSeconds") {
        s.max_record_seconds = clamp_int(v, 10, 360, s.max_record_seconds);
    }
    if let Some(v) = i.get("silenceStopSeconds") {
        s.silence_stop_seconds = clamp_int(v, 0, 60, s.silence_stop_seconds);
    }
    if let Some(v) = i
        .get("bnNumbers")
        .and_then(Value::as_str)
        .filter(|v| crate::bn_itn::SETTINGS.contains(v))
    {
        s.bn_numbers = v.to_string();
    }
    if let Some(b) = i.get("toggleMode").and_then(Value::as_bool) {
        s.toggle_mode = b;
    }
    if let Some(p) = i.get("pill") {
        s.pill = crate::pill::sanitize(p, &s.pill);
    }

    if let Some(arr) = i.get("dictionary").and_then(Value::as_array) {
        let mut out: Vec<String> = Vec::new();
        let mut seen = HashSet::new();
        for w in arr.iter().take(1000) {
            let Some(w) = js_str(Some(w), 80) else {
                continue;
            };
            let w = js_trim(w);
            // One spelling per word: "Zentrix" and "zentrix" are the same entry.
            if !w.is_empty() && seen.insert(w.to_lowercase()) {
                out.push(w.to_string());
            }
        }
        out.truncate(500);
        s.dictionary = out;
    }
    if let Some(arr) = i.get("termPacks").and_then(Value::as_array) {
        let mut out: Vec<String> = Vec::new();
        for id in arr.iter().filter_map(Value::as_str) {
            if crate::terms::is_pack(id) && !out.iter().any(|o| o == id) {
                out.push(id.to_string());
            }
        }
        s.term_packs = out;
    }
    if let Some(arr) = i.get("snippets").and_then(Value::as_array) {
        s.snippets = arr
            .iter()
            .take(600)
            .filter_map(|x| {
                let o = x.as_object()?;
                let trigger = js_str(o.get("trigger"), 80)?;
                let text = js_str(o.get("text"), 5000)?;
                let trigger = js_trim(trigger);
                (!trigger.is_empty() && !text.is_empty()).then(|| Snippet {
                    trigger: trigger.to_string(),
                    text: text.to_string(),
                })
            })
            .take(300)
            .collect();
    }
    if let Some(arr) = i.get("wordFixes").and_then(Value::as_array) {
        let mut seen = HashSet::new();
        s.word_fixes = arr
            .iter()
            .take(400)
            .filter_map(|x| {
                let o = x.as_object()?;
                let word = js_trim(js_str(o.get("word"), 80)?).to_string();
                let from = js_trim(js_str(o.get("from"), 80).unwrap_or("")).to_string();
                let n = o.get("seen").and_then(Value::as_u64)?.clamp(1, 1000) as u32;
                (!word.is_empty() && seen.insert(word.clone())).then_some(WordFix {
                    word,
                    from,
                    seen: n,
                })
            })
            .take(memory::MAX_WORD_FIXES)
            .collect();
    }
    if let Some(arr) = i.get("dismissedWords").and_then(Value::as_array) {
        let mut seen = HashSet::new();
        s.dismissed_words = arr
            .iter()
            .take(600)
            .filter_map(|w| js_str(Some(w), 80).map(js_trim))
            .filter(|w| !w.is_empty() && seen.insert(w.to_lowercase()))
            .map(str::to_string)
            .take(300)
            .collect();
    }
    if let Some(arr) = i.get("corrections").and_then(Value::as_array) {
        let mut seen = HashSet::new();
        s.corrections = Vec::new();
        for x in arr.iter().take(600) {
            let Some(o) = x.as_object() else { continue };
            let (Some(from), Some(to)) = (js_str(o.get("from"), 80), js_str(o.get("to"), 200))
            else {
                continue;
            };
            let (from, to) = (js_trim(from), js_trim(to));
            if from.is_empty() || to.is_empty() || from == to || seen.contains(&from.to_lowercase())
            {
                continue;
            }
            seen.insert(from.to_lowercase());
            s.corrections.push(Correction {
                from: from.to_string(),
                to: to.to_string(),
            });
            if s.corrections.len() >= 300 {
                break;
            }
        }
    }
    if let Some(arr) = i.get("appStyles").and_then(Value::as_array) {
        s.app_styles = arr
            .iter()
            .take(400)
            .filter_map(|x| {
                let o = x.as_object()?;
                let m = js_trim(js_str(o.get("match"), 120)?);
                let field = one_of(o.get("field"), &["process", "title"])?;
                let style = one_of(o.get("style"), STYLES)?;
                (!m.is_empty()).then(|| AppStyleRule {
                    match_: m.to_string(),
                    field,
                    style,
                })
            })
            .take(200)
            .collect();
    }
    if let Some(arr) = i.get("modes").and_then(Value::as_array) {
        let mut seen = HashSet::new();
        s.modes = arr
            .iter()
            .take(100)
            .filter_map(clean_mode)
            .filter(|m| seen.insert(m.id.clone()))
            .take(MAX_MODES)
            .collect();
    } else if i.contains_key("appStyles") {
        // Settings from a version before Modes.
        s.modes = modes_from_rules(&s.app_styles);
    }
    s
}

// ---------- file helpers ----------

pub(crate) fn write_atomic(target: &Path, data: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut tmp = target.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    fs::write(&tmp, data)?;
    fs::rename(&tmp, target).inspect_err(|_| {
        let _ = fs::remove_file(&tmp);
    })
}

fn read_json(path: &Path) -> Value {
    fs::read(path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or(Value::Null)
}

fn seal(json: &[u8]) -> Option<Vec<u8>> {
    let blob = dpapi::protect(json, ENTROPY)?;
    let mut out = Vec::with_capacity(MAGIC.len() + blob.len());
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&blob);
    Some(out)
}

fn unseal(file: &[u8]) -> Option<Vec<u8>> {
    dpapi::unprotect(file.strip_prefix(MAGIC.as_slice())?, ENTROPY)
}

fn encryption_available() -> bool {
    dpapi::protect(b"probe", ENTROPY)
        .and_then(|b| dpapi::unprotect(&b, ENTROPY))
        .as_deref()
        == Some(b"probe")
}

enum Loaded {
    Ok(Value),
    Missing,
    Failed,
}

/// Reads an encrypted JSON file. A file that exists but cannot be decrypted
/// (Windows password reset by an admin, profile copied to another PC) is
/// moved aside, never overwritten, so it can still be recovered.
fn read_encrypted(path: &Path) -> Loaded {
    let buf = match fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == ErrorKind::NotFound => return Loaded::Missing,
        Err(_) => return Loaded::Failed,
    };
    if let Some(v) = unseal(&buf).and_then(|p| serde_json::from_slice::<Value>(&p).ok()) {
        return Loaded::Ok(v);
    }
    let mut aside = path.as_os_str().to_owned();
    aside.push(format!(".unreadable-{}", now_ms()));
    let _ = fs::rename(path, PathBuf::from(aside));
    Loaded::Failed
}

/// `^[a-z0-9]{6,24}$`: checked before an id is ever used in a path.
fn valid_id(id: &str) -> bool {
    (6..=24).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

/// Same format as the JS newId(): base-36 milliseconds + 8 hex digits.
fn new_id() -> String {
    let mut ms = now_ms().max(0) as u64;
    let mut b36 = Vec::new();
    loop {
        b36.push(b"0123456789abcdefghijklmnopqrstuvwxyz"[(ms % 36) as usize]);
        ms /= 36;
        if ms == 0 {
            break;
        }
    }
    b36.reverse();
    let mut rnd = [0u8; 4];
    os_random(&mut rnd);
    let hex: String = rnd.iter().map(|b| format!("{b:02x}")).collect();
    format!("{}{hex}", String::from_utf8_lossy(&b36))
}

/// Fills `buf` from the operating system's secure random source. Keys and
/// nonces must never come from anything weaker, so a failure is fatal.
pub(crate) fn os_random(buf: &mut [u8]) {
    rand::rngs::SysRng
        .try_fill_bytes(buf)
        .expect("the operating system's random number generator failed");
}

fn random_key() -> [u8; 32] {
    let mut k = [0u8; 32];
    os_random(&mut k);
    k
}

/// AES-256-GCM, file = iv(12) | tag(16) | ciphertext.
fn encrypt_audio(key: &[u8; 32], pcm: &[u8]) -> Option<Vec<u8>> {
    let cipher = Aes256Gcm::new_from_slice(key).ok()?;
    let mut iv = [0u8; 12];
    os_random(&mut iv);
    let mut body = pcm.to_vec();
    let nonce = Nonce::<Aes256Gcm>::try_from(&iv[..]).ok()?;
    let tag = cipher
        .encrypt_inout_detached(&nonce, b"", body.as_mut_slice().into())
        .ok()?;
    let mut out = Vec::with_capacity(28 + body.len());
    out.extend_from_slice(&iv);
    out.extend_from_slice(&tag);
    out.extend_from_slice(&body);
    Some(out)
}

fn decrypt_audio(key: &[u8; 32], f: &[u8]) -> Option<Vec<u8>> {
    if f.len() < 28 {
        return None;
    }
    let cipher = Aes256Gcm::new_from_slice(key).ok()?;
    let nonce = Nonce::<Aes256Gcm>::try_from(&f[..12]).ok()?;
    let tag = Tag::<Aes256Gcm>::try_from(&f[12..28]).ok()?;
    let mut body = f[28..].to_vec();
    cipher
        .decrypt_inout_detached(&nonce, b"", body.as_mut_slice().into(), &tag)
        .ok()?;
    Some(body)
}

// ---------- tolerant loading of saved data ----------

fn num_u64(v: &Value) -> Option<u64> {
    v.as_u64().or_else(|| {
        v.as_f64()
            .filter(|f| f.is_finite() && *f >= 0.0)
            .map(|f| f.round() as u64)
    })
}

fn num_i64(v: &Value) -> Option<i64> {
    v.as_i64().or_else(|| {
        v.as_f64()
            .filter(|f| f.is_finite())
            .map(|f| f.round() as i64)
    })
}

fn load_stats(v: &Value) -> Stats {
    let mut s = Stats {
        words: 0,
        sessions: 0,
        speaking_ms: 0,
        since: now_ms(),
        languages: Map::new(),
        live_sessions: 0,
        live_drops: 0,
    };
    if let Some(o) = v.as_object() {
        if let Some(n) = o.get("words").and_then(num_u64) {
            s.words = n;
        }
        if let Some(n) = o.get("sessions").and_then(num_u64) {
            s.sessions = n;
        }
        if let Some(n) = o.get("speakingMs").and_then(num_u64) {
            s.speaking_ms = n;
        }
        if let Some(n) = o.get("since").and_then(num_i64) {
            s.since = n;
        }
        if let Some(l) = o.get("languages").and_then(Value::as_object) {
            s.languages = l.clone();
        }
        if let Some(n) = o.get("liveSessions").and_then(num_u64) {
            s.live_sessions = n;
        }
        if let Some(n) = o.get("liveDrops").and_then(num_u64) {
            s.live_drops = n.min(s.live_sessions);
        }
    }
    s
}

/// One saved history entry. Values of the wrong type (e.g. `null` from an
/// older version, a fractional number) are coerced instead of dropping the
/// whole history; an entry without a usable id is skipped.
fn entry_from_value(mut v: Value) -> Option<HistoryEntry> {
    let o = v.as_object_mut()?;
    if !o.get("id").is_some_and(Value::is_string) {
        return None;
    }
    let ts = o.get("ts").and_then(num_i64).unwrap_or(0);
    o.insert("ts".into(), ts.into());
    for k in ["status", "error", "mode", "app", "raw", "text", "engine"] {
        if o.get(k).is_some_and(|x| !x.is_string()) {
            o.remove(k);
        }
    }
    for k in ["words", "durationMs"] {
        match o.get(k).map(num_u64) {
            Some(Some(n)) => {
                o.insert(k.into(), n.into());
            }
            Some(None) => {
                o.remove(k);
            }
            None => {}
        }
    }
    for k in ["hasAudio", "edited"] {
        if o.get(k).is_some_and(|x| !x.is_boolean()) {
            o.remove(k);
        }
    }
    if o.get("style").is_some_and(|x| !x.is_string()) {
        o.remove("style");
    }
    match o.get("retriedAt").map(num_i64) {
        Some(Some(n)) => {
            o.insert("retriedAt".into(), n.into());
        }
        Some(None) => {
            o.remove("retriedAt");
        }
        None => {}
    }
    serde_json::from_value(v).ok()
}

/// JS `Number(v) || 0`, enough for the language counters.
fn js_number(v: Option<&Value>) -> f64 {
    let n = match v {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
        Some(Value::Bool(b)) => f64::from(u8::from(*b)),
        Some(Value::String(s)) if js_trim(s).is_empty() => 0.0,
        Some(Value::String(s)) => js_trim(s).parse::<f64>().unwrap_or(f64::NAN),
        _ => f64::NAN,
    };
    if n.is_nan() { 0.0 } else { n }
}

// ---------- background writer ----------

enum Payload {
    Plain(Vec<u8>),
    /// JSON to protect with DPAPI before writing.
    Sealed(Vec<u8>),
    Audio {
        key: [u8; 32],
        pcm: Arc<Vec<u8>>,
    },
}

enum Op {
    Write(PathBuf, Payload),
    Remove(PathBuf),
    RemoveDir(PathBuf),
    /// Delete every file in the folder whose id is not in `keep`.
    Sweep {
        dir: PathBuf,
        keep: HashSet<String>,
    },
    Flush(mpsc::Sender<()>),
}

struct Job {
    op: Op,
    /// Recordings whose pending state this job settles: (id, generation).
    settle: Vec<(String, u64)>,
}

/// Recordings queued but maybe not on disk yet: id -> (generation, Some(pcm)
/// for a queued write, None for a queued delete). Lets load_audio answer
/// right away without waiting for the writer.
type Pending = Arc<Mutex<HashMap<String, (u64, Option<Arc<Vec<u8>>>)>>>;

fn run_op(op: Op) {
    match op {
        Op::Write(path, payload) => {
            let data = match payload {
                Payload::Plain(d) => Some(d),
                Payload::Sealed(json) => seal(&json),
                Payload::Audio { key, pcm } => encrypt_audio(&key, &pcm),
            };
            match data {
                Some(d) => {
                    if write_atomic(&path, &d).is_err() {
                        eprintln!(
                            "vocalis store: could not write {}",
                            path.file_name().unwrap_or_default().to_string_lossy()
                        );
                    }
                }
                None => eprintln!("vocalis store: encryption failed, file not written"),
            }
        }
        Op::Remove(path) => {
            let _ = fs::remove_file(path);
        }
        Op::RemoveDir(path) => {
            let _ = fs::remove_dir_all(path);
        }
        Op::Sweep { dir, keep } => {
            if let Ok(rd) = fs::read_dir(&dir) {
                for e in rd.flatten() {
                    let name = e.file_name().to_string_lossy().into_owned();
                    let id = name.strip_suffix(".vca").unwrap_or(&name);
                    if !keep.contains(id) {
                        let _ = fs::remove_file(e.path());
                    }
                }
            }
        }
        Op::Flush(done) => {
            let _ = done.send(());
        }
    }
}

fn run_job(pending: &Pending, job: Job) {
    run_op(job.op);
    if !job.settle.is_empty() {
        let mut p = pending.lock().unwrap_or_else(|e| e.into_inner());
        for (id, generation) in job.settle {
            if p.get(&id).is_some_and(|(g, _)| *g == generation) {
                p.remove(&id);
            }
        }
    }
}

fn spawn_writer(pending: Pending) -> (mpsc::Sender<Job>, Option<JoinHandle<()>>) {
    let (tx, rx) = mpsc::channel::<Job>();
    let handle = std::thread::Builder::new()
        .name("vocalis-store-writer".into())
        .spawn(move || {
            for job in rx {
                run_job(&pending, job);
            }
        })
        .ok();
    (tx, handle)
}

// ---------- store ----------

pub struct Store {
    dir: PathBuf,
    settings: Settings,
    stats: Stats,
    encryption: bool,
    /// Gemini keys in the order the user added them; `key_index` is the one in use.
    api_keys: Vec<String>,
    key_index: usize,
    /// One key per other provider ("openai", "anthropic"), same protection.
    provider_keys: HashMap<String, String>,
    data_key: [u8; 32],
    history: Vec<HistoryEntry>,
    /// Orphan recordings are only swept when history really loaded.
    history_loaded: bool,
    /// Recordings kept in memory when there is no encryption.
    memory_audio: HashMap<String, Vec<u8>>,
    pending: Pending,
    generation: u64,
    tx: Option<mpsc::Sender<Job>>,
    writer: Option<JoinHandle<()>>,
    /// Incognito: nothing about a dictation is kept, for as long as Vocalis
    /// runs. Never written to disk, so it ends when Vocalis quits.
    incognito: bool,
    macros: Vec<crate::types::Macro>,
}

impl Store {
    /// Loads everything from `dir`, then prunes old history and audio.
    /// Nothing is ever imported from elsewhere: a new data folder starts
    /// empty, with no API key.
    pub fn open(dir: PathBuf) -> Store {
        let _ = fs::create_dir_all(&dir);
        let _ = fs::remove_file(dir.join(OLD_MIGRATED_MARKER));
        let encryption = encryption_available();
        let settings = sanitize(&read_json(&dir.join(SETTINGS_FILE)), &defaults());
        let stats = load_stats(&read_json(&dir.join(STATS_FILE)));
        let pending: Pending = Arc::default();
        let (tx, writer) = spawn_writer(pending.clone());
        let mut st = Store {
            dir,
            settings,
            stats,
            encryption,
            api_keys: Vec::new(),
            key_index: 0,
            provider_keys: HashMap::new(),
            data_key: random_key(),
            history: Vec::new(),
            history_loaded: false,
            incognito: false,
            macros: Vec::new(),
            memory_audio: HashMap::new(),
            pending,
            generation: 0,
            tx: Some(tx),
            writer,
        };
        if !encryption {
            // Nothing encrypted can be read, so nothing may be cleaned up either.
            return st;
        }

        let sec = read_encrypted(&st.file(SECRETS_FILE));
        let secrets = match &sec {
            Loaded::Ok(v) => v.clone(),
            _ => Value::Null,
        };
        st.api_keys = match secrets.get("apiKeys").and_then(Value::as_array) {
            Some(list) => list
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .filter(|k| !k.is_empty())
                .take(MAX_KEYS)
                .collect(),
            None => secrets
                .get("apiKey")
                .and_then(Value::as_str)
                .filter(|k| !k.is_empty())
                .map(|k| vec![k.to_string()])
                .unwrap_or_default(),
        };
        st.key_index = secrets
            .get("keyIndex")
            .and_then(Value::as_u64)
            .map(|i| i as usize)
            .filter(|&i| i < st.api_keys.len())
            .unwrap_or(0);
        if let Some(o) = secrets.get("providerKeys").and_then(Value::as_object) {
            for p in OTHER_PROVIDERS {
                if let Some(k) = o.get(*p).and_then(Value::as_str).filter(|k| !k.is_empty()) {
                    st.provider_keys.insert(p.to_string(), k.to_string());
                }
            }
        }
        // Random 256-bit key for recordings, itself protected by DPAPI.
        let stored_key = secrets
            .get("dataKey")
            .and_then(Value::as_str)
            .and_then(|k| base64::engine::general_purpose::STANDARD.decode(k).ok())
            .and_then(|k| <[u8; 32]>::try_from(k).ok());
        match stored_key {
            Some(k) => st.data_key = k,
            None => st.save_secrets(),
        }

        if let Loaded::Ok(v) = read_encrypted(&st.file(PRIVATE_FILE)) {
            st.settings = sanitize(&v, &st.settings);
        }
        if let Loaded::Ok(v) = read_encrypted(&st.file(MACROS_FILE)) {
            // Checked again: a file edited by hand gets no more than the editor.
            st.macros = crate::macros::clean(&v).unwrap_or_default();
        }
        st.persist_settings(); // also moves old plain-text values into private.bin

        let hist = read_encrypted(&st.file(HISTORY_FILE));
        // Only a real list counts as loaded: anything else must never let the
        // orphan sweep delete recordings.
        st.history_loaded = matches!(hist, Loaded::Ok(Value::Array(_)))
            || (matches!(hist, Loaded::Missing) && matches!(sec, Loaded::Ok(_)));
        if let Loaded::Ok(Value::Array(items)) = hist {
            st.history = items.into_iter().filter_map(entry_from_value).collect();
        }
        st.prune_history();
        st.prune_audio();
        st
    }

    fn file(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    fn queue(&self, op: Op, settle: Vec<(String, u64)>) {
        let job = Job { op, settle };
        let job = match &self.tx {
            Some(tx) => match tx.send(job) {
                Ok(()) => return,
                Err(mpsc::SendError(job)) => job,
            },
            None => job,
        };
        // No writer thread: do it inline rather than lose data.
        run_job(&self.pending, job);
    }

    /// Blocks until every queued write is on disk.
    pub fn flush(&self) {
        let (done_tx, done_rx) = mpsc::channel();
        if let Some(tx) = &self.tx
            && tx
                .send(Job {
                    op: Op::Flush(done_tx),
                    settle: vec![],
                })
                .is_ok()
        {
            let _ = done_rx.recv();
        }
    }

    pub fn encryption(&self) -> bool {
        self.encryption
    }

    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    fn persist_settings(&self) {
        let mut public = serde_json::to_value(&self.settings).unwrap_or(Value::Null);
        if self.encryption {
            let mut private = Map::new();
            if let Some(o) = public.as_object_mut() {
                for k in PRIVATE_KEYS {
                    private.insert(k.into(), o.remove(k).unwrap_or(Value::Null));
                }
            }
            self.write_sealed(PRIVATE_FILE, &Value::Object(private));
        }
        self.write_plain(
            SETTINGS_FILE,
            serde_json::to_vec_pretty(&public).unwrap_or_default(),
        );
    }

    fn write_plain(&self, name: &str, data: Vec<u8>) {
        self.queue(Op::Write(self.file(name), Payload::Plain(data)), vec![]);
    }

    fn write_sealed(&self, name: &str, value: &Value) {
        let json = serde_json::to_vec(value).unwrap_or_default();
        self.queue(Op::Write(self.file(name), Payload::Sealed(json)), vec![]);
    }

    /// Deletes a file after any write already queued for it, so it cannot come back.
    fn remove_queued(&self, name: &str) {
        self.queue(Op::Remove(self.file(name)), vec![]);
    }

    pub fn update_settings(&mut self, partial: &Value) -> Settings {
        let old_base_url = self.settings.openai_base_url.clone();
        self.settings = sanitize(partial, &self.settings);
        self.persist_settings();
        // A key belongs to one server: never send it to a new address.
        if self.settings.openai_base_url != old_base_url
            && self.provider_keys.remove("openai").is_some()
        {
            self.save_secrets();
        }
        if !self.settings.history_enabled && self.history.iter().any(|h| h.status == "ok") {
            let ids: Vec<String> = self
                .history
                .iter()
                .filter(|h| h.status == "ok")
                .map(|h| h.id.clone())
                .collect();
            for id in &ids {
                self.delete_audio(id);
            }
            self.history.retain(|h| h.status != "ok");
            self.save_history();
        }
        self.prune_history();
        self.prune_audio();
        self.settings.clone()
    }

    // ---------- secrets ----------

    fn save_secrets(&self) {
        if !self.encryption {
            return;
        }
        let data_key = base64::engine::general_purpose::STANDARD.encode(self.data_key);
        // "apiKey" keeps older builds working with the first key.
        let first = self.api_keys.first().cloned().unwrap_or_default();
        self.write_sealed(SECRETS_FILE, &json!({ "apiKey": first, "apiKeys": self.api_keys, "keyIndex": self.key_index, "providerKeys": self.provider_keys, "dataKey": data_key }));
    }

    /// The saved key for another provider, or "". Never sent to a page.
    pub fn provider_key(&self, provider: &str) -> &str {
        self.provider_keys
            .get(provider)
            .map(String::as_str)
            .unwrap_or("")
    }

    /// Saves (or with "" removes) the key for "openai" or "anthropic".
    /// False for any other name. Without OS encryption it stays in memory.
    pub fn set_provider_key(&mut self, provider: &str, key: String) -> bool {
        if !OTHER_PROVIDERS.contains(&provider) {
            return false;
        }
        if key.is_empty() {
            self.provider_keys.remove(provider);
        } else {
            self.provider_keys.insert(provider.to_string(), key);
        }
        self.save_secrets();
        true
    }

    /// `{"openai": "••••abcd", ...}` for the providers that have a key.
    pub fn provider_key_hints(&self) -> Map<String, Value> {
        OTHER_PROVIDERS
            .iter()
            .filter_map(|p| {
                self.provider_keys
                    .get(*p)
                    .map(|k| (p.to_string(), Value::String(Self::hint(k))))
            })
            .collect()
    }

    /// The key in use. Kept in memory only, never sent to a page.
    pub fn api_key(&self) -> &str {
        self.api_keys
            .get(self.key_index)
            .map(String::as_str)
            .unwrap_or("")
    }

    /// Every saved Gemini key, the one in use first. Reading them changes
    /// nothing: the key dictation uses stays as it is.
    pub fn api_keys_in_turn(&self) -> Vec<String> {
        let n = self.api_keys.len();
        (0..n)
            .map(|i| self.api_keys[(self.key_index + i) % n].clone())
            .collect()
    }

    pub fn key_count(&self) -> usize {
        self.api_keys.len()
    }

    fn hint(key: &str) -> String {
        let chars: Vec<char> = key.chars().collect();
        let tail: String = chars[chars.len().saturating_sub(4)..].iter().collect();
        format!("••••{tail}")
    }

    pub fn key_hint(&self) -> String {
        if self.api_keys.is_empty() {
            String::new()
        } else {
            Self::hint(self.api_key())
        }
    }

    /// Every key as a hint, in order, with the one in use marked.
    pub fn key_hints(&self) -> Vec<(String, bool)> {
        self.api_keys
            .iter()
            .enumerate()
            .map(|(i, k)| (Self::hint(k), i == self.key_index))
            .collect()
    }

    /// Adds a key (or finds it if already there) and makes it the one in use.
    /// Without OS encryption the keys stay in memory for this session only.
    pub fn set_api_key(&mut self, key: String) {
        match self.api_keys.iter().position(|k| *k == key) {
            Some(i) => self.key_index = i,
            None => {
                if self.api_keys.len() >= MAX_KEYS {
                    self.api_keys.remove(0);
                }
                self.api_keys.push(key);
                self.key_index = self.api_keys.len() - 1;
            }
        }
        self.save_secrets();
    }

    /// Adds a key as a fallback, keeping the one in use. False if full or a duplicate.
    pub fn add_api_key(&mut self, key: String) -> bool {
        if self.api_keys.len() >= MAX_KEYS || self.api_keys.contains(&key) {
            return false;
        }
        self.api_keys.push(key);
        self.save_secrets();
        true
    }

    pub fn remove_api_key(&mut self, index: usize) -> bool {
        if index >= self.api_keys.len() {
            return false;
        }
        self.api_keys.remove(index);
        if self.key_index > index || self.key_index >= self.api_keys.len() {
            self.key_index = self
                .key_index
                .saturating_sub(1)
                .min(self.api_keys.len().saturating_sub(1));
        }
        self.save_secrets();
        true
    }

    /// Round robin: when `failed` (the key a request used) ran out of quota or
    /// stopped working, moves on to the next key and returns it. Returns None
    /// with a single key. If another request already moved on, returns the
    /// current key without moving again.
    pub fn next_api_key(&mut self, failed: &str) -> Option<String> {
        if self.api_keys.len() < 2 {
            return None;
        }
        if self.api_key() == failed {
            self.key_index = (self.key_index + 1) % self.api_keys.len();
            self.save_secrets();
        }
        Some(self.api_key().to_string())
    }

    pub fn clear_api_key(&mut self) {
        self.api_keys.clear();
        self.key_index = 0;
        self.save_secrets();
    }

    // ---------- recordings ----------

    fn audio_path(&self, id: &str) -> Option<PathBuf> {
        valid_id(id).then(|| self.dir.join(AUDIO_DIR).join(format!("{id}.vca")))
    }

    fn next_generation(&mut self) -> u64 {
        self.generation += 1;
        self.generation
    }

    fn set_pending(&self, id: &str, generation: u64, pcm: Option<Arc<Vec<u8>>>) {
        self.pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id.to_string(), (generation, pcm));
    }

    fn save_audio(&mut self, id: &str, pcm: &[u8]) -> bool {
        if !self.encryption {
            self.memory_audio.insert(id.to_string(), pcm.to_vec());
            return true;
        }
        let Some(path) = self.audio_path(id) else {
            return false;
        };
        let generation = self.next_generation();
        let pcm = Arc::new(pcm.to_vec());
        self.set_pending(id, generation, Some(pcm.clone()));
        self.queue(
            Op::Write(
                path,
                Payload::Audio {
                    key: self.data_key,
                    pcm,
                },
            ),
            vec![(id.to_string(), generation)],
        );
        true
    }

    /// Decrypted PCM of a recording, or None if missing, tampered or truncated.
    pub fn load_audio(&self, id: &str) -> Option<Vec<u8>> {
        if let Some(pcm) = self.memory_audio.get(id) {
            return Some(pcm.clone());
        }
        if let Some((_, queued)) = self
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
        {
            return queued.as_ref().map(|p| p.as_ref().clone());
        }
        let f = fs::read(self.audio_path(id)?).ok()?;
        decrypt_audio(&self.data_key, &f)
    }

    fn delete_audio(&mut self, id: &str) {
        self.memory_audio.remove(id);
        let Some(path) = self.audio_path(id) else {
            return;
        };
        let generation = self.next_generation();
        self.set_pending(id, generation, None);
        self.queue(Op::Remove(path), vec![(id.to_string(), generation)]);
    }

    pub fn prune_audio(&mut self) {
        let cutoff = now_ms() - self.settings.audio_retention_days * DAY_MS;
        let keep = self.settings.keep_audio.clone();
        let expired: Vec<String> = self
            .history
            .iter()
            .filter(|h| {
                h.has_audio
                    && (h.ts < cutoff || keep == "off" || (keep == "failed" && h.status == "ok"))
            })
            .map(|h| h.id.clone())
            .collect();
        for id in &expired {
            self.delete_audio(id);
        }
        let changed = !expired.is_empty();
        if changed {
            let ids: HashSet<&String> = expired.iter().collect();
            for h in self.history.iter_mut().filter(|h| ids.contains(&h.id)) {
                h.has_audio = false;
            }
        }
        // Orphans (entry deleted or history disabled).
        if self.history_loaded {
            let keep: HashSet<String> = self
                .history
                .iter()
                .filter(|h| h.has_audio)
                .map(|h| h.id.clone())
                .collect();
            self.queue(
                Op::Sweep {
                    dir: self.dir.join(AUDIO_DIR),
                    keep,
                },
                vec![],
            );
        }
        if changed {
            self.save_history();
        }
    }

    // ---------- history ----------
    // Failed dictations are always recorded (even with history off) so they
    // can be retried; their audio is kept unless keepAudio is "off".

    /// Stores a dictation; the store fills `id`, `ts` and `has_audio`.
    /// Returns None when history is off and the dictation succeeded.
    pub fn macros(&self) -> &[crate::types::Macro] {
        &self.macros
    }

    /// Saves the macros the editor sent, once `macros::clean` accepts them.
    /// Only with encryption: macros are never written in plain text.
    pub fn set_macros(&mut self, macros: Vec<crate::types::Macro>) -> bool {
        if !self.encryption {
            return false;
        }
        self.macros = macros;
        let v = serde_json::to_value(&self.macros).unwrap_or(Value::Null);
        self.write_sealed(MACROS_FILE, &v);
        true
    }

    pub fn incognito(&self) -> bool {
        self.incognito
    }

    pub fn set_incognito(&mut self, on: bool) {
        self.incognito = on;
    }

    pub fn add_history(&mut self, entry: HistoryEntry, pcm: Option<&[u8]>) -> Option<HistoryEntry> {
        if self.incognito {
            return None;
        }
        let failed = entry.status != "ok";
        if !self.settings.history_enabled && !failed {
            return None;
        }
        let mut item = HistoryEntry {
            id: new_id(),
            ts: now_ms(),
            has_audio: false,
            ..entry
        };
        let keep = self.settings.keep_audio.as_str();
        if let Some(pcm) = pcm
            && !pcm.is_empty()
            && (keep == "all" || (keep == "failed" && failed))
        {
            item.has_audio = self.save_audio(&item.id.clone(), pcm);
        }
        self.history.insert(0, item.clone());
        while self.history.len() > MAX_HISTORY {
            if let Some(old) = self.history.pop()
                && old.has_audio
            {
                self.delete_audio(&old.id);
            }
        }
        self.save_history();
        Some(item)
    }

    /// Dictations from a backup that are not here yet: valid id, not seen
    /// before, text only (no recording, no unknown fields).
    fn importable(&self, items: &[Value]) -> Vec<HistoryEntry> {
        let mut seen: HashSet<String> = self.history.iter().map(|h| h.id.clone()).collect();
        items
            .iter()
            .take(MAX_HISTORY)
            .filter_map(|v| entry_from_value(v.clone()))
            .filter(|e| {
                valid_id(&e.id)
                    && e.text.len() <= 200_000
                    && e.raw.len() <= 200_000
                    && seen.insert(e.id.clone())
            })
            .map(|mut e| {
                e.has_audio = false;
                e.extra = Map::new();
                e
            })
            .collect()
    }

    /// How many dictations of a backup `import_history` would add.
    pub fn count_importable(&self, items: &[Value]) -> usize {
        self.importable(items).len()
    }

    /// Adds the dictations of a backup that are not here yet, in date order.
    /// Returns how many were added.
    pub fn import_history(&mut self, items: &[Value]) -> usize {
        let new = self.importable(items);
        let added = new.len();
        if added == 0 {
            return 0;
        }
        self.history.extend(new);
        self.history.sort_by_key(|h| std::cmp::Reverse(h.ts));
        while self.history.len() > MAX_HISTORY {
            if let Some(old) = self.history.pop()
                && old.has_audio
            {
                self.delete_audio(&old.id);
            }
        }
        self.save_history();
        added
    }

    pub fn get_history(&self, id: &str) -> Option<&HistoryEntry> {
        self.history.iter().find(|h| h.id == id)
    }

    pub fn update_history(
        &mut self,
        id: &str,
        patch: impl FnOnce(&mut HistoryEntry),
    ) -> Option<HistoryEntry> {
        let keep_failed = self.settings.keep_audio == "failed";
        let h = self.history.iter_mut().find(|h| h.id == id)?;
        patch(h);
        let drop_audio = h.status == "ok" && h.has_audio && keep_failed;
        if drop_audio {
            h.has_audio = false;
        }
        let out = h.clone();
        if drop_audio {
            self.delete_audio(id);
        }
        self.save_history();
        Some(out)
    }

    fn save_history(&self) {
        if self.encryption {
            let json = serde_json::to_vec(&self.history).unwrap_or_default();
            self.queue(
                Op::Write(self.file(HISTORY_FILE), Payload::Sealed(json)),
                vec![],
            );
        }
    }

    pub fn prune_history(&mut self) {
        let days = self.settings.history_retention_days;
        if days == 0 {
            return;
        }
        let cutoff = now_ms() - days * DAY_MS;
        let before = self.history.len();
        let expired: Vec<String> = self
            .history
            .iter()
            .filter(|h| h.ts < cutoff && h.has_audio && !is_pinned(h))
            .map(|h| h.id.clone())
            .collect();
        for id in &expired {
            self.delete_audio(id);
        }
        // Pinned dictations stay, with their recordings.
        self.history.retain(|h| h.ts >= cutoff || is_pinned(h));
        if self.history.len() != before {
            self.save_history();
        }
    }

    /// Newest first; `q` matches text or raw, case-insensitive.
    /// Pins or unpins a dictation; false when there is no such dictation.
    pub fn set_pinned(&mut self, id: &str, on: bool) -> bool {
        let Some(h) = self.history.iter_mut().find(|h| h.id == id) else {
            return false;
        };
        if on {
            h.extra.insert("pinned".into(), Value::Bool(true));
        } else {
            h.extra.remove("pinned");
        }
        self.save_history();
        true
    }

    /// Like [`Store::query_history`], only pinned dictations when asked.
    pub fn query_history_pinned(
        &self,
        q: &str,
        limit: usize,
        pinned_only: bool,
    ) -> Vec<HistoryEntry> {
        if !pinned_only {
            return self.query_history(q, limit);
        }
        let mut all = self.query_history(q, usize::MAX);
        all.retain(is_pinned);
        all.truncate(limit);
        all
    }

    /// Words per day for the last 30 days and the top apps (History > Insights).
    pub fn insights(&self, now: i64, offset_minutes: i64) -> Value {
        history_insights(&self.history, now, offset_minutes)
    }

    pub fn history_export(&self, format: &str) -> String {
        let all = self.query_history("", usize::MAX);
        match format {
            "json" => history_json(&all),
            "srt" => history_srt(&all),
            _ => history_markdown(&all),
        }
    }

    pub fn query_history(&self, q: &str, limit: usize) -> Vec<HistoryEntry> {
        let needle = if q.len() <= 200 || q.encode_utf16().count() <= 200 {
            js_trim(q).to_lowercase()
        } else {
            String::new()
        };
        self.history
            .iter()
            .filter(|h| {
                needle.is_empty()
                    || h.text.to_lowercase().contains(&needle)
                    || h.raw.to_lowercase().contains(&needle)
            })
            .take(limit)
            .cloned()
            .collect()
    }

    pub fn delete_history(&mut self, id: &str) {
        self.delete_audio(id);
        self.history.retain(|h| h.id != id);
        self.save_history();
    }

    pub fn clear_history(&mut self) {
        // Every recording, queued or on disk, is gone once the folder is removed.
        let mut settle: Vec<(String, u64)> = Vec::new();
        let mut ids: Vec<String> = self
            .history
            .iter()
            .filter(|h| h.has_audio)
            .map(|h| h.id.clone())
            .collect();
        ids.extend(
            self.pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .keys()
                .cloned(),
        );
        for id in ids {
            let generation = self.next_generation();
            self.set_pending(&id, generation, None);
            settle.push((id, generation));
        }
        self.history.clear();
        self.memory_audio.clear();
        self.remove_queued(HISTORY_FILE);
        self.queue(Op::RemoveDir(self.dir.join(AUDIO_DIR)), settle);
    }

    pub fn failed_count(&self) -> usize {
        self.history.iter().filter(|h| h.status == "failed").count()
    }

    // ---------- stats ----------

    pub fn stats(&self) -> &Stats {
        &self.stats
    }

    fn save_stats(&self) {
        self.write_plain(
            STATS_FILE,
            serde_json::to_vec(&self.stats).unwrap_or_default(),
        );
    }

    pub fn add_stats(&mut self, words: u64, speaking_ms: u64) {
        if self.incognito {
            return;
        }
        self.stats.words = self.stats.words.saturating_add(words);
        self.stats.sessions = self.stats.sessions.saturating_add(1);
        self.stats.speaking_ms = self.stats.speaking_ms.saturating_add(speaking_ms);
        self.save_stats();
    }

    /// Counts a dictation that streamed to the live model, and whether its
    /// connection broke before the end.
    pub fn note_live(&mut self, dropped: bool) {
        if self.incognito {
            return;
        }
        self.stats.live_sessions = self.stats.live_sessions.saturating_add(1);
        if dropped {
            self.stats.live_drops = self.stats.live_drops.saturating_add(1);
        }
        self.save_stats();
    }

    /// Counts the language of a finished dictation, to learn which ones this person speaks.
    pub fn note_language(&mut self, code: &str) {
        if self.incognito {
            return;
        }
        if !(2..=3).contains(&code.len()) || !code.bytes().all(|b| b.is_ascii_lowercase()) {
            return;
        }
        let langs = &mut self.stats.languages;
        let n = (js_number(langs.get(code)) + 1.0).min(1e6);
        let v = if n.fract() == 0.0 && n.abs() < 9e15 {
            json!(n as i64)
        } else {
            json!(n)
        };
        langs.insert(code.to_string(), v);
        if langs.len() > 60 {
            // Keep the list small: drop the rarest.
            let mut keys: Vec<(String, f64)> = langs
                .iter()
                .map(|(k, v)| (k.clone(), js_number(Some(v))))
                .collect();
            keys.sort_by(|a, b| a.1.total_cmp(&b.1));
            let excess = keys.len() - 60;
            for (k, _) in keys.into_iter().take(excess) {
                langs.remove(&k);
            }
        }
        self.save_stats();
    }

    // ---------- erase ----------

    /// Removes the key, history, recordings, personal settings and stats,
    /// and waits until that is on disk.
    pub fn erase_all(&mut self) {
        self.clear_history();
        self.data_key = random_key();
        self.provider_keys.clear();
        self.clear_api_key();
        self.stats = Stats {
            words: 0,
            sessions: 0,
            speaking_ms: 0,
            since: now_ms(),
            languages: Map::new(),
            live_sessions: 0,
            live_drops: 0,
        };
        self.settings = defaults();
        self.remove_queued(SETTINGS_FILE);
        self.remove_queued(STATS_FILE);
        self.remove_queued(PRIVATE_FILE);
        self.macros.clear();
        self.remove_queued(MACROS_FILE);
        self.flush();
        // Files set aside earlier because they could not be decrypted may
        // still hold old history or keys: "erase everything" includes them.
        if let Ok(rd) = std::fs::read_dir(&self.dir) {
            for e in rd.flatten() {
                if e.file_name().to_string_lossy().contains(".unreadable-") {
                    let _ = std::fs::remove_file(e.path());
                }
            }
        }
    }
}

impl Drop for Store {
    /// Finishes every queued write before the store goes away.
    fn drop(&mut self) {
        drop(self.tx.take());
        if let Some(w) = self.writer.take() {
            let _ = w.join();
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_known_term_packs_are_kept_once() {
        let d = defaults();
        assert!(d.term_packs.is_empty());
        let s = sanitize(
            &json!({ "termPacks": ["bd-money", "nope", "bd-money", 5, "bd-places"] }),
            &d,
        );
        assert_eq!(s.term_packs, ["bd-money", "bd-places"]);
        let mut old = serde_json::to_value(&d).unwrap();
        old.as_object_mut().unwrap().remove("termPacks");
        let back: Settings = serde_json::from_value(old).unwrap();
        assert!(back.term_packs.is_empty());
    }

    #[test]
    fn bangla_writing_choices_are_checked_and_a_mode_falls_back_on_a_bad_one() {
        let d = defaults();
        assert_eq!(
            (
                d.bn_address.as_str(),
                d.bn_form.as_str(),
                d.english_words.as_str()
            ),
            ("", "", "")
        );
        let s = sanitize(
            &json!({ "bnAddress": "apni", "bnForm": "sadhu", "englishWords": "native", "outputLanguage": "roman-urdu" }),
            &d,
        );
        assert_eq!(
            (
                s.bn_address.as_str(),
                s.bn_form.as_str(),
                s.english_words.as_str()
            ),
            ("apni", "sadhu", "native")
        );
        assert_eq!(s.output_language, "roman-urdu");
        let s2 = sanitize(&json!({ "bnAddress": "sir", "bnForm": "" }), &s);
        assert_eq!(
            (s2.bn_address.as_str(), s2.bn_form.as_str()),
            ("apni", ""),
            "a bad value is ignored, empty clears"
        );
        let m = sanitize(
            &json!({ "modes": [{ "id": "a", "name": "A", "apps": [], "bnAddress": "tui", "bnForm": "old", "englishWords": "translate" }] }),
            &d,
        );
        assert_eq!(m.modes.len(), 1, "the Mode is kept");
        assert_eq!(
            (
                m.modes[0].bn_address.as_str(),
                m.modes[0].bn_form.as_str(),
                m.modes[0].english_words.as_str()
            ),
            ("tui", "", "translate")
        );
    }

    #[test]
    fn bangla_numbers_default_to_bangla_digits_and_take_only_known_choices() {
        let d = defaults();
        assert_eq!(d.bn_numbers, "bn");
        assert_eq!(sanitize(&json!({ "bnNumbers": "en" }), &d).bn_numbers, "en");
        assert_eq!(
            sanitize(&json!({ "bnNumbers": "off" }), &d).bn_numbers,
            "off"
        );
        assert_eq!(
            sanitize(&json!({ "bnNumbers": "roman" }), &d).bn_numbers,
            "bn"
        );
        let mut old = serde_json::to_value(&d).unwrap();
        old.as_object_mut().unwrap().remove("bnNumbers");
        let back: Settings = serde_json::from_value(old).unwrap();
        assert_eq!(back.bn_numbers, "bn");
    }

    #[test]
    fn the_pill_look_is_saved_and_older_settings_keep_todays_look() {
        let d = defaults();
        assert_eq!(d.pill.preset, "classic");
        let s = sanitize(
            &json!({ "pill": { "preset": "custom", "custom": { "lamp": "#00AA00", "size": "large" } } }),
            &d,
        );
        assert_eq!(s.pill.preset, "custom");
        assert_eq!(s.pill.custom.lamp, "#00aa00");
        assert_eq!(s.pill.custom.size, "large");
        // A settings file from 1.9.1 has no "pill".
        let mut old = serde_json::to_value(&d).unwrap();
        old.as_object_mut().unwrap().remove("pill");
        let back: Settings = serde_json::from_value(old).unwrap();
        assert_eq!(back.pill, crate::pill::PillSettings::default());
    }

    #[test]
    fn modes_take_over_the_old_app_styles_grouped_by_style() {
        let d = defaults();
        let ids: Vec<_> = d.modes.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["formal", "casual", "code"]);
        assert_eq!(d.modes[0].name, "Formal writing");
        assert!(
            d.modes[0]
                .apps
                .iter()
                .any(|a| a.match_ == "Gmail" && a.field == "title")
        );
        // A settings file from 1.8: appStyles and no modes.
        let s = sanitize(
            &json!({ "appStyles": [
                { "match": "slack.exe", "field": "process", "style": "casual" },
                { "match": "Docs", "field": "title", "style": "formal" },
                { "match": "discord.exe", "field": "process", "style": "casual" }
            ] }),
            &d,
        );
        assert_eq!(s.modes.len(), 2);
        assert_eq!(s.modes[0].style, "casual");
        assert_eq!(s.modes[0].apps.len(), 2);
        assert_eq!(s.modes[1].apps[0].match_, "Docs");
        assert!(
            s.modes
                .iter()
                .all(|m| m.on && !m.press_enter && m.instructions.is_empty())
        );
        // Once there are modes, they win, even when empty.
        let s = sanitize(&json!({ "appStyles": [], "modes": [] }), &d);
        assert!(s.modes.is_empty());
    }

    #[test]
    fn modes_from_a_page_are_checked() {
        let d = defaults();
        let good = json!({ "id": "chat-1", "name": "  Chat  ", "apps": [{ "match": " slack.exe ", "field": "process" }, { "match": "", "field": "process" }, { "match": "x", "field": "other" }],
            "style": "casual", "instructions": "x".repeat(1500), "outputLanguage": "bn", "textModel": "", "insertMethod": "paste", "pressEnter": true, "askFirst": true });
        let s = sanitize(
            &json!({ "modes": [
            good.clone(),
            good.clone(),
            { "id": "bad id!", "name": "x", "apps": [] },
            { "id": "s", "name": "x", "apps": [], "style": "shouty" },
            { "id": "m", "name": "x", "apps": [], "textModel": "bad model!" },
            { "id": "l", "name": "", "apps": [], "outputLanguage": "fr" },
            { "id": "e", "apps": [] }
        ] }),
            &d,
        );
        let ids: Vec<_> = s.modes.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["chat-1", "e"], "duplicates and bad values dropped");
        let m = &s.modes[0];
        assert_eq!(m.name, "Chat");
        assert_eq!(m.apps.len(), 1);
        assert_eq!(m.apps[0].match_, "slack.exe");
        assert_eq!(m.instructions.chars().count(), 1000);
        assert_eq!(
            (m.output_language.as_str(), m.insert_method.as_str()),
            ("bn", "paste")
        );
        assert!(m.press_enter && m.on && m.ask_first);
        assert_eq!(s.modes[1].name, "Mode");
        assert!(!s.modes[1].ask_first, "off unless asked for");
        assert!(m.shortcut.is_empty());
        let s = sanitize(
            &json!({ "modes": [
            { "id": "a", "apps": [], "shortcut": ["Ctrl", "Alt", "T"] },
            { "id": "b", "apps": [], "shortcut": ["Ctrl", "bad key!"] },
            { "id": "c", "apps": [], "shortcut": ["A", "B", "C", "D", "E"] }
        ] }),
            &d,
        );
        assert_eq!(s.modes[0].shortcut, ["Ctrl", "Alt", "T"]);
        assert!(
            s.modes[1].shortcut.is_empty() && s.modes[2].shortcut.is_empty(),
            "the Mode stays, without the bad shortcut"
        );
        assert_eq!(s.modes[1].style, "");
        let many: Vec<Value> = (0..40)
            .map(|i| json!({ "id": format!("m{i}"), "apps": [] }))
            .collect();
        assert_eq!(
            sanitize(&json!({ "modes": many }), &d).modes.len(),
            MAX_MODES
        );
    }

    use super::*;

    /// Throwaway data folder under the system temp folder, removed on drop.
    struct TempDir(PathBuf);
    impl TempDir {
        fn new(tag: &str) -> TempDir {
            let mut r = [0u8; 6];
            os_random(&mut r);
            let hex: String = r.iter().map(|b| format!("{b:02x}")).collect();
            let p = std::env::temp_dir().join(format!("vocalis-store-{tag}-{hex}"));
            fs::create_dir_all(&p).unwrap();
            TempDir(p)
        }
        fn path(&self) -> PathBuf {
            self.0.clone()
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn fresh(dir: &TempDir) -> Store {
        Store::open(dir.path())
    }

    fn entry(status: &str, text: &str) -> HistoryEntry {
        HistoryEntry {
            status: status.into(),
            error: if status == "ok" {
                String::new()
            } else {
                "x".into()
            },
            mode: "dictate".into(),
            text: text.into(),
            words: 1,
            duration_ms: 1000,
            ..Default::default()
        }
    }

    /// Port of test/electron/store.e2e.js (its 19 checks, in order).

    #[test]
    fn silence_stop_and_toggle_settings_are_bounded() {
        let d = defaults();
        assert_eq!(d.silence_stop_seconds, 0);
        assert!(!d.toggle_mode);
        let s = sanitize(
            &json!({ "silenceStopSeconds": 500, "toggleMode": true }),
            &d,
        );
        assert_eq!((s.silence_stop_seconds, s.toggle_mode), (60, true));
        let s = sanitize(
            &json!({ "silenceStopSeconds": -4, "toggleMode": "yes" }),
            &d,
        );
        assert_eq!((s.silence_stop_seconds, s.toggle_mode), (0, false));
    }

    #[test]
    fn word_fixes_and_dismissed_words_are_cleaned() {
        let d = defaults();
        let long = "x".repeat(100);
        let s = sanitize(
            &json!({
                "wordFixes": [
                    { "word": "Zentrix", "from": "sent ricks", "seen": 2 },
                    { "word": "Zentrix", "from": "again", "seen": 5 },
                    { "word": " ", "from": "a", "seen": 1 },
                    { "word": long, "from": "a", "seen": 1 },
                    { "word": "Big", "from": "a", "seen": 99999 },
                    { "word": "NoCount", "from": "a" },
                    7
                ],
                "dismissedWords": ["Qorvane", "qorvane", "", "Other"]
            }),
            &d,
        );
        let words: Vec<_> = s
            .word_fixes
            .iter()
            .map(|f| (f.word.as_str(), f.seen))
            .collect();
        assert_eq!(words, [("Zentrix", 2), ("Big", 1000)]);
        assert_eq!(s.dismissed_words, ["Qorvane", "Other"]);
    }

    #[test]
    fn the_microphone_order_is_cleaned() {
        let d = defaults();
        let long = "x".repeat(400);
        let s = sanitize(
            &json!({ "micPriority": ["A", "A", "default", "B", " ", "\t\n", "", long, "C", 5] }),
            &d,
        );
        assert_eq!(s.mic_priority, ["A", "B", "C"]);
        // At most 8 are kept.
        let nine: Vec<String> = (0..9).map(|i| format!("Mic {i}")).collect();
        let s = sanitize(&json!({ "micPriority": nine }), &d);
        assert_eq!(s.mic_priority.len(), 8);
        // Not a list: left as it was.
        let s = sanitize(&json!({ "micPriority": "A" }), &d);
        assert!(s.mic_priority.is_empty());
    }

    #[test]
    fn the_app_language_is_one_vocalis_has() {
        let d = defaults();
        assert_eq!(d.ui_language, "en");
        assert_eq!(
            sanitize(&json!({ "uiLanguage": "bn" }), &d).ui_language,
            "bn"
        );
        // Unknown or not text: left as it was.
        assert_eq!(
            sanitize(&json!({ "uiLanguage": "xx" }), &d).ui_language,
            "en"
        );
        assert_eq!(sanitize(&json!({ "uiLanguage": 3 }), &d).ui_language, "en");
        // A settings file from before has no language and stays in English.
        let old: Settings = serde_json::from_value(
            serde_json::to_value(&d)
                .map(|mut v| {
                    v.as_object_mut().unwrap().remove("uiLanguage");
                    v
                })
                .unwrap(),
        )
        .unwrap();
        assert_eq!(old.ui_language, "en");
    }

    #[test]
    fn e2e_port() {
        let tmp = TempDir::new("e2e");
        let dir = tmp.path();

        // 1. Personal settings are encrypted, not in settings.json, and survive a restart.
        let mut st = fresh(&tmp);
        assert!(st.encryption(), "encryption available");
        st.update_settings(&json!({
            "dictionary": ["Mariana Lopez"],
            "snippets": [{ "trigger": "my phone", "text": "+8801700000000" }],
            "corrections": [{ "from": "Maria", "to": "Mariana" }],
            "wordFixes": [{ "word": "Zentrix", "from": "sent ricks", "seen": 2 }],
            "dismissedWords": ["Qorvane"],
            "languages": ["bn-BD", "en-US"],
        }));
        st.set_api_key("AIzaFAKEKEYFORTESTS000000000000000000".into());
        st.flush();
        let plain = fs::read_to_string(dir.join("settings.json")).unwrap();
        assert!(
            ![
                "Maria",
                "8801700",
                "my phone",
                "Zentrix",
                "sent ricks",
                "Qorvane"
            ]
            .iter()
            .any(|s| plain.contains(s)),
            "settings.json has no personal data"
        );
        assert!(
            plain.contains("bn-BD"),
            "settings.json keeps public settings"
        );
        let priv_raw = fs::read(dir.join("private.bin")).unwrap();
        assert!(
            !String::from_utf8_lossy(&priv_raw).contains("Maria"),
            "private.bin is not plain text"
        );
        drop(st);
        let st = fresh(&tmp);
        assert_eq!(
            st.settings().dictionary.first().map(String::as_str),
            Some("Mariana Lopez"),
            "dictionary restored after restart"
        );
        assert_eq!(
            st.settings().corrections.first().map(|c| c.to.as_str()),
            Some("Mariana"),
            "corrections restored after restart"
        );
        assert_eq!(
            st.api_key(),
            "AIzaFAKEKEYFORTESTS000000000000000000",
            "API key restored after restart"
        );
        drop(st);

        // 2. Old plain-text settings are moved into private.bin on start.
        fs::remove_file(dir.join("private.bin")).unwrap();
        fs::write(
            dir.join("settings.json"),
            r#"{"dictionary":["Legacy Word"],"languages":["hi-IN"]}"#,
        )
        .unwrap();
        let mut st = fresh(&tmp);
        st.flush();
        assert!(
            st.settings().dictionary.iter().any(|w| w == "Legacy Word"),
            "legacy dictionary migrated"
        );
        assert!(
            !fs::read_to_string(dir.join("settings.json"))
                .unwrap()
                .contains("Legacy Word"),
            "legacy plain text removed"
        );

        // 3. Recordings: round trip, tamper and truncation are rejected.
        let pcm = vec![7u8; 32000];
        let mut failed = entry("failed", "");
        failed.raw = String::new();
        failed.words = 0;
        let e = st.add_history(failed, Some(&pcm)).unwrap();
        st.flush();
        assert_eq!(
            st.load_audio(&e.id).as_deref(),
            Some(&pcm[..]),
            "recording round trip"
        );
        let vca = dir.join("audio").join(format!("{}.vca", e.id));
        let good = fs::read(&vca).unwrap();
        let mut bad = good.clone();
        bad[40] ^= 1;
        fs::write(&vca, &bad).unwrap();
        assert!(
            st.load_audio(&e.id).is_none(),
            "tampered recording rejected"
        );
        fs::write(&vca, &good[..20]).unwrap();
        assert!(
            st.load_audio(&e.id).is_none(),
            "truncated recording rejected"
        );
        fs::write(&vca, &good).unwrap();
        drop(st);

        // 4. An unreadable history file is kept aside and recordings are not swept.
        fs::write(dir.join("history.bin"), b"not encrypted data").unwrap();
        let mut st = fresh(&tmp);
        st.flush();
        let names: Vec<String> = fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert!(
            names
                .iter()
                .any(|f| f.starts_with("history.bin.unreadable-")),
            "unreadable history moved aside"
        );
        assert!(
            vca.exists(),
            "recordings kept when history could not be read"
        );
        assert!(
            !st.api_key().is_empty(),
            "API key survives an unreadable history"
        );

        // 5. Clear history right after a write: it must not come back.
        st.add_history(entry("ok", "secret words"), None);
        st.clear_history();
        st.flush();
        drop(st);
        let mut st = fresh(&tmp);
        assert_eq!(
            st.query_history("", 300).len(),
            0,
            "cleared history stays cleared"
        );

        // 6. Erase all removes everything personal.
        st.erase_all();
        drop(st);
        let st = fresh(&tmp);
        assert!(st.api_key().is_empty(), "erase all: key gone");
        assert!(
            st.settings().dictionary.is_empty(),
            "erase all: dictionary gone"
        );
        assert!(
            st.settings().corrections.is_empty() && st.settings().snippets.is_empty(),
            "erase all: corrections and snippets gone"
        );
    }

    #[test]
    fn defaults_and_sanitize() {
        let d = defaults();
        assert_eq!(sanitize(&Value::Null, &d), d);
        assert_eq!(sanitize(&json!([1, 2]), &d), d);
        assert_eq!(sanitize(&json!("x"), &d), d);
        // Settings round-trip through the same JSON shape as the JS version.
        let v = serde_json::to_value(&d).unwrap();
        assert_eq!(v["hotkeys"]["handsFree"], json!(["Ctrl", "Meta", "Space"]));
        assert_eq!(
            v["appStyles"][0],
            json!({ "match": "outlook.exe", "field": "process", "style": "formal" })
        );
        assert_eq!(sanitize(&v, &d), d);

        let s = sanitize(
            &json!({
                "hotkeys": { "dictate": ["Ctrl", "Ctrl", "A"], "handsFree": ["Bad Key"], "command": [] },
                "engine": "audio", "outputLanguage": "nope", "defaultStyle": "code",
                "liveModel": "model-1.2", "textModel": "bad model!",
                "languages": ["en", "bn-BD", "x", 5, "zh-Hant-TW", "toolongcode"],
                "cleanup": false, "sounds": "yes", "paused": true,
                "micDeviceId": "Mic (USB)", "keepAudio": "failed", "insertMethod": "paste",
                "audioRetentionDays": 500, "historyRetentionDays": 2.5, "maxRecordSeconds": 1.0,
                "dictionary": ["  a ", "a", "A", "", 3, "b\u{feff}", "x".repeat(81)],
                "snippets": [{ "trigger": " hi ", "text": "hello" }, { "trigger": "  ", "text": "t" }, { "trigger": "t", "text": "" }, "s"],
                "corrections": [{ "from": "Foo", "to": "Bar" }, { "from": "foo", "to": "Baz" }, { "from": "same", "to": "same" }, null],
                "appStyles": [{ "match": " slack.exe ", "field": "process", "style": "casual" }, { "match": "x", "field": "other", "style": "casual" }],
            }),
            &d,
        );
        assert_eq!(s.hotkeys.dictate, vec!["Ctrl", "A"]);
        assert_eq!(s.hotkeys.hands_free, d.hotkeys.hands_free);
        assert_eq!(s.hotkeys.command, d.hotkeys.command);
        assert_eq!(
            (
                s.engine.as_str(),
                s.output_language.as_str(),
                s.default_style.as_str()
            ),
            ("audio", "as-spoken", "code")
        );
        assert_eq!(
            (s.live_model.as_str(), s.text_model.as_str()),
            ("model-1.2", d.text_model.as_str())
        );
        assert_eq!(s.languages, vec!["en", "bn-BD", "zh-Hant-TW"]);
        assert!(!s.cleanup && s.sounds && s.paused);
        assert_eq!(
            (
                s.mic_device_id.as_str(),
                s.keep_audio.as_str(),
                s.insert_method.as_str()
            ),
            ("Mic (USB)", "failed", "paste")
        );
        assert_eq!(
            (
                s.audio_retention_days,
                s.history_retention_days,
                s.max_record_seconds
            ),
            (90, 30, 10)
        );
        assert_eq!(s.dictionary, vec!["a", "b"]);
        assert_eq!(
            s.snippets,
            vec![Snippet {
                trigger: "hi".into(),
                text: "hello".into()
            }]
        );
        assert_eq!(
            s.corrections,
            vec![Correction {
                from: "Foo".into(),
                to: "Bar".into()
            }]
        );
        assert_eq!(
            s.app_styles,
            vec![AppStyleRule {
                match_: "slack.exe".into(),
                field: "process".into(),
                style: "casual".into()
            }]
        );
        // Limits.
        let many: Vec<String> = (0..30)
            .map(|i| format!("l{}", char::from(b'a' + (i % 26) as u8)))
            .collect();
        assert_eq!(
            sanitize(&json!({ "languages": many }), &d).languages.len(),
            8
        );
        assert_eq!(
            sanitize(
                &json!({ "hotkeys": { "dictate": ["A", "B", "C", "D", "E"] } }),
                &d
            )
            .hotkeys
            .dictate,
            d.hotkeys.dictate
        );
        assert_eq!(
            sanitize(&json!({ "historyRetentionDays": 1e300 }), &d).history_retention_days,
            3650
        );
        assert_eq!(
            sanitize(&json!({ "historyRetentionDays": -4 }), &d).history_retention_days,
            0
        );
        // Length limits count UTF-16 units like JS: 40 emoji = 80 units fits, 41 does not.
        let w40 = "😀".repeat(40);
        assert_eq!(
            sanitize(&json!({ "dictionary": [w40.clone(), "😀".repeat(41)] }), &d).dictionary,
            vec![w40]
        );
    }

    #[test]
    fn ids_and_paths() {
        let id = new_id();
        assert!(valid_id(&id) && (16..=17).contains(&id.len()), "{id}");
        for bad in [
            "",
            "abc",
            "../../etc",
            "ABCDEFGH",
            "abcdef.vca",
            &"a".repeat(25),
        ] {
            assert!(!valid_id(bad), "{bad}");
        }
        let tmp = TempDir::new("ids");
        let st = fresh(&tmp);
        assert!(st.audio_path("..\\..\\x").is_none());
        assert!(st.load_audio("../secrets").is_none());
    }

    #[test]
    fn incognito_keeps_nothing_and_is_never_saved() {
        let tmp = TempDir::new("incog");
        let mut st = fresh(&tmp);
        let pcm = vec![1u8; 100];
        st.set_incognito(true);
        assert!(st.add_history(entry("ok", "secret"), Some(&pcm)).is_none());
        assert!(st.add_history(entry("failed", ""), Some(&pcm)).is_none());
        st.add_stats(5, 1000);
        st.note_language("bn");
        assert!(st.query_history("", 10).is_empty());
        assert_eq!(st.stats.words, 0);
        assert!(st.stats.languages.is_empty());
        st.flush();
        // Not a setting: a new start is never incognito.
        let mut again = fresh(&tmp);
        assert!(!again.incognito());
        assert!(again.add_history(entry("ok", "a"), None).is_some());
    }

    #[test]
    fn history_rules() {
        let tmp = TempDir::new("hist");
        let mut st = fresh(&tmp);
        let pcm = vec![1u8; 100];
        // Failed dictations are kept with history off; successful ones are not.
        st.update_settings(&json!({ "historyEnabled": false }));
        assert!(st.add_history(entry("ok", "a"), Some(&pcm)).is_none());
        let f = st.add_history(entry("failed", ""), Some(&pcm)).unwrap();
        assert!(f.has_audio && valid_id(&f.id) && f.ts > 0);
        assert_eq!(st.failed_count(), 1);
        // A partial result counts as not ok for the store but not as failed.
        st.add_history(entry("partial", "p"), None).unwrap();
        assert_eq!(st.failed_count(), 1);

        // keepAudio "failed": a retried (now ok) entry loses its recording.
        st.update_settings(&json!({ "historyEnabled": true, "keepAudio": "failed" }));
        let ok = st.add_history(entry("ok", "b"), Some(&pcm)).unwrap();
        assert!(!ok.has_audio);
        let after = st
            .update_history(&f.id, |h| h.status = "ok".into())
            .unwrap();
        assert!(!after.has_audio && st.load_audio(&f.id).is_none());
        st.flush();
        assert!(
            !tmp.path()
                .join("audio")
                .join(format!("{}.vca", f.id))
                .exists()
        );

        // keepAudio "off": nothing recorded; switching to off drops existing audio.
        st.update_settings(&json!({ "keepAudio": "all" }));
        let a = st.add_history(entry("failed", ""), Some(&pcm)).unwrap();
        assert!(a.has_audio);
        // Readable at once, before the writer got to it.
        assert_eq!(st.load_audio(&a.id).as_deref(), Some(&pcm[..]));
        st.update_settings(&json!({ "keepAudio": "off" }));
        assert!(!st.get_history(&a.id).unwrap().has_audio);
        assert!(st.load_audio(&a.id).is_none());
        assert!(
            !st.add_history(entry("failed", ""), Some(&pcm))
                .unwrap()
                .has_audio
        );

        // Turning history off drops successful entries only.
        st.update_settings(&json!({ "historyEnabled": false }));
        assert!(st.query_history("", 300).iter().all(|h| h.status != "ok"));
        st.update_settings(&json!({ "historyEnabled": true }));

        // Query: newest first, case-insensitive over text and raw, limit.
        st.add_history(entry("ok", "Hello World"), None);
        let mut r = entry("ok", "x");
        r.raw = "hello raw".into();
        st.add_history(r, None);
        let q = st.query_history("  HELLO ", 300);
        assert_eq!(q.len(), 2);
        assert_eq!(q[0].raw, "hello raw");
        assert_eq!(st.query_history("hello", 1).len(), 1);
        assert_eq!(
            st.query_history(&"h".repeat(201), 300).len(),
            st.query_history("", 300).len()
        );

        // Delete one entry.
        let id = q[0].id.clone();
        st.delete_history(&id);
        assert!(st.get_history(&id).is_none());

        // Retention: old entries are pruned on open.
        st.flush();
        let mut old = entry("ok", "old");
        old.id = "aaaaaaaaaaaa".into();
        old.ts = now_ms() - 31 * DAY_MS;
        st.history.push(old);
        st.save_history();
        drop(st);
        let st = fresh(&tmp);
        assert!(st.get_history("aaaaaaaaaaaa").is_none());
        assert!(st.get_history(&id).is_none());
        assert!(st.query_history("hello", 300).len() == 1);
    }

    #[test]
    fn a_pinned_dictation_outlives_keep_history_for() {
        let tmp = TempDir::new("pin");
        let mut st = fresh(&tmp);
        for (id, text) in [("pinnedpinned", "keep me"), ("unpinnedxxxx", "drop me")] {
            let mut e = entry("ok", text);
            e.id = id.into();
            e.ts = now_ms() - 40 * DAY_MS;
            st.history.push(e);
        }
        assert!(st.set_pinned("pinnedpinned", true));
        assert!(!st.set_pinned("nosuchentry1", true));
        assert_eq!(st.query_history_pinned("", 300, true).len(), 1);
        assert_eq!(st.query_history_pinned("drop", 300, true).len(), 0);
        assert_eq!(st.query_history_pinned("", 300, false).len(), 2);
        st.flush();
        drop(st);
        let mut st = fresh(&tmp);
        assert!(st.get_history("unpinnedxxxx").is_none());
        let kept = st.get_history("pinnedpinned").expect("pinned stays");
        assert!(is_pinned(kept));
        // Unpinned, it goes at the next clean-up.
        st.set_pinned("pinnedpinned", false);
        st.prune_history();
        assert!(st.get_history("pinnedpinned").is_none());
    }

    #[test]
    fn history_max_and_extra_fields() {
        let tmp = TempDir::new("max");
        let mut st = fresh(&tmp);
        let pcm = vec![2u8; 10];
        let first = st.add_history(entry("failed", ""), Some(&pcm)).unwrap();
        for i in 0..MAX_HISTORY {
            st.history.insert(
                0,
                HistoryEntry {
                    id: format!("zz{i:06}"),
                    ts: now_ms(),
                    status: "ok".into(),
                    ..Default::default()
                },
            );
        }
        st.add_history(entry("ok", "last"), None);
        assert_eq!(st.history.len(), MAX_HISTORY);
        assert!(st.get_history(&first.id).is_none());
        assert!(
            st.load_audio(&first.id).is_none(),
            "audio of the dropped entry is deleted"
        );

        // Unknown fields and loosely typed values survive a reload.
        st.clear_history();
        st.flush();
        let raw = json!([
            { "id": "abcdefgh1", "ts": 1.0e13, "status": "ok", "text": "t", "durationMs": 1234.6, "app": null, "future": { "x": 1 } },
            { "ts": 5 },
        ]);
        let sealed = seal(&serde_json::to_vec(&raw).unwrap()).unwrap();
        fs::write(tmp.path().join("history.bin"), sealed).unwrap();
        drop(st);
        let st = fresh(&tmp);
        let h = st.get_history("abcdefgh1").expect("entry kept");
        assert_eq!((h.duration_ms, h.app.as_str()), (1235, ""));
        assert_eq!(h.extra.get("future"), Some(&json!({ "x": 1 })));
        assert_eq!(st.query_history("", 300).len(), 1);
    }

    #[test]
    fn write_order_and_delete_wins() {
        let tmp = TempDir::new("order");
        let mut st = fresh(&tmp);
        for i in 0..50u64 {
            st.add_stats(i, 1);
        }
        st.flush();
        let stats = read_json(&tmp.path().join("stats.json"));
        assert_eq!(stats["sessions"], json!(50));
        assert_eq!(stats["words"], json!((0..50u64).sum::<u64>()));

        // Many history writes followed by a clear: the file must stay gone.
        for i in 0..20 {
            st.add_history(entry("ok", &format!("w{i}")), Some(&[1u8; 64]));
        }
        st.clear_history();
        st.flush();
        assert!(!tmp.path().join("history.bin").exists());
        assert!(!tmp.path().join("audio").exists());
        // A recording queued before a delete stays deleted.
        let e = st
            .add_history(entry("failed", ""), Some(&[3u8; 64]))
            .unwrap();
        st.delete_history(&e.id);
        assert!(st.load_audio(&e.id).is_none());
        st.flush();
        assert!(
            !tmp.path()
                .join("audio")
                .join(format!("{}.vca", e.id))
                .exists()
        );
        assert!(st.pending.lock().unwrap().is_empty());
    }

    #[test]
    fn orphans_swept_only_when_history_loaded() {
        let tmp = TempDir::new("orph");
        let mut st = fresh(&tmp);
        let keep = st
            .add_history(entry("failed", ""), Some(&[5u8; 64]))
            .unwrap();
        st.flush();
        drop(st);
        let audio = tmp.path().join("audio");
        fs::write(audio.join("orphan0001.vca"), b"x").unwrap();
        fs::write(audio.join("stray.tmp"), b"x").unwrap();
        let st = fresh(&tmp);
        st.flush();
        assert!(audio.join(format!("{}.vca", keep.id)).exists());
        assert!(!audio.join("orphan0001.vca").exists() && !audio.join("stray.tmp").exists());
        assert_eq!(st.load_audio(&keep.id).as_deref(), Some(&[5u8; 64][..]));
    }

    #[test]
    fn unreadable_secrets_never_overwritten() {
        let tmp = TempDir::new("sec");
        let st = fresh(&tmp);
        st.flush();
        drop(st);
        fs::write(tmp.path().join("secrets.bin"), b"VCL\x01garbage").unwrap();
        let st = fresh(&tmp);
        st.flush();
        let aside: Vec<_> = fs::read_dir(tmp.path())
            .unwrap()
            .flatten()
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with("secrets.bin.unreadable-")
            })
            .collect();
        assert_eq!(aside.len(), 1);
        assert_eq!(fs::read(aside[0].path()).unwrap(), b"VCL\x01garbage");
        assert!(st.api_key().is_empty());
        // A fresh secrets file with a new data key was written.
        assert!(matches!(
            read_encrypted(&tmp.path().join("secrets.bin")),
            Loaded::Ok(_)
        ));
    }

    #[test]
    fn provider_keys_are_sealed_kept_and_erased() {
        let dir = TempDir::new("pkeys");
        let mut st = fresh(&dir);
        assert_eq!(st.provider_key("openai"), "");
        assert!(st.provider_key_hints().is_empty());
        assert!(st.set_provider_key("openai", "sk-openai-secret-9876".into()));
        assert!(st.set_provider_key("anthropic", "sk-ant-secret-5432".into()));
        assert!(
            !st.set_provider_key("gemini", "x".into()),
            "Gemini keys live apart"
        );
        assert!(!st.set_provider_key("other", "x".into()));
        assert_eq!(
            Value::Object(st.provider_key_hints()),
            json!({ "openai": "••••9876", "anthropic": "••••5432" })
        );
        st.flush();
        drop(st);
        if encryption_available() {
            let raw = fs::read(dir.path().join(SECRETS_FILE)).unwrap();
            assert!(
                !String::from_utf8_lossy(&raw).contains("sk-openai-secret"),
                "never in clear text"
            );
            for f in [SETTINGS_FILE, STATS_FILE] {
                let txt = fs::read_to_string(dir.path().join(f)).unwrap_or_default();
                assert!(!txt.contains("secret"), "{f} holds no key");
            }
            let mut st = fresh(&dir);
            assert_eq!(st.provider_key("openai"), "sk-openai-secret-9876");
            assert_eq!(st.provider_key("anthropic"), "sk-ant-secret-5432");
            assert!(st.set_provider_key("anthropic", String::new()), "removed");
            assert_eq!(st.provider_key("anthropic"), "");
            st.update_settings(&json!({ "openaiBaseUrl": "https://api.openai.com/v1/" }));
            assert_eq!(
                st.provider_key("openai"),
                "sk-openai-secret-9876",
                "same address"
            );
            st.update_settings(&json!({ "openaiBaseUrl": "https://api.groq.com/openai/v1" }));
            assert_eq!(
                st.provider_key("openai"),
                "",
                "a new address forgets the key"
            );
            st.set_provider_key("openai", "sk-openai-secret-9876".into());
            st.erase_all();
            assert_eq!(
                st.provider_key("openai"),
                "",
                "erase all: provider keys gone"
            );
            drop(st);
            assert_eq!(fresh(&dir).provider_key("openai"), "");
        }
    }

    #[test]
    fn provider_settings_are_checked() {
        let d = defaults();
        assert_eq!(
            (
                d.provider.as_str(),
                d.openai_base_url.as_str(),
                d.openai_audio
            ),
            ("gemini", "https://api.openai.com/v1", false)
        );
        let s = sanitize(
            &json!({ "provider": "openai", "openaiBaseUrl": " https://openrouter.ai/api/v1/ ", "openaiModel": "openai/gpt-4o-mini", "anthropicModel": "claude-haiku-5-5", "openaiAudio": true }),
            &d,
        );
        assert_eq!(s.provider, "openai");
        assert_eq!(s.openai_base_url, "https://openrouter.ai/api/v1");
        assert_eq!(s.openai_model, "openai/gpt-4o-mini");
        assert_eq!(s.anthropic_model, "claude-haiku-5-5");
        assert!(s.openai_audio);
        let kept = sanitize(
            &json!({ "provider": "mistral", "openaiModel": "bad model", "anthropicModel": "a\nb" }),
            &s,
        );
        assert_eq!(
            (
                kept.provider.as_str(),
                kept.openai_model.as_str(),
                kept.anthropic_model.as_str()
            ),
            ("openai", "openai/gpt-4o-mini", "claude-haiku-5-5"),
            "invalid values change nothing"
        );
        assert_eq!(
            sanitize(&json!({ "openaiModel": "" }), &s).openai_model,
            "",
            "cleared"
        );
        assert_eq!(
            sanitize(&json!({ "openaiModel": "llama3.2:3b" }), &s).openai_model,
            "llama3.2:3b"
        );

        for ok in [
            "https://api.groq.com/openai/v1",
            "http://localhost:11434/v1",
            "http://127.0.0.1:1234/v1",
            "http://[::1]:8080/v1",
        ] {
            assert!(clean_base_url(ok).is_some(), "{ok}");
        }
        for bad in [
            "",
            "api.openai.com/v1",
            "http://api.openai.com/v1",
            "http://192.168.1.5:11434/v1",
            "http://localhost.evil.com/v1",
            "https://user:pass@api.openai.com/v1",
            "https://api.openai.com/v1?key=1",
            "ftp://example.com",
            "https://",
            "https://exa mple.com",
        ] {
            assert!(clean_base_url(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn several_keys_rotate_round_robin_and_persist() {
        let dir = TempDir::new("keys");
        let mut st = fresh(&dir);
        st.set_api_key("key-one-0001".into());
        assert!(st.add_api_key("key-two-0002".into()));
        assert!(st.add_api_key("key-three-0003".into()));
        assert!(!st.add_api_key("key-two-0002".into()), "no duplicates");
        assert_eq!(st.api_key(), "key-one-0001");
        assert_eq!(
            st.next_api_key("key-one-0001").as_deref(),
            Some("key-two-0002")
        );
        // A second request that failed on the old key does not skip ahead.
        assert_eq!(
            st.next_api_key("key-one-0001").as_deref(),
            Some("key-two-0002")
        );
        assert_eq!(
            st.next_api_key("key-two-0002").as_deref(),
            Some("key-three-0003")
        );
        assert_eq!(
            st.next_api_key("key-three-0003").as_deref(),
            Some("key-one-0001"),
            "wraps around"
        );
        st.next_api_key("key-one-0001");
        assert_eq!(
            st.key_hints(),
            vec![
                ("••••0001".to_string(), false),
                ("••••0002".to_string(), true),
                ("••••0003".to_string(), false)
            ]
        );
        st.flush();
        drop(st);
        let mut st = fresh(&dir);
        assert_eq!(
            st.api_key(),
            "key-two-0002",
            "keys and the one in use survive a restart"
        );
        assert!(st.remove_api_key(0));
        assert_eq!(st.api_key(), "key-two-0002");
        assert!(st.remove_api_key(0));
        assert_eq!(st.api_key(), "key-three-0003");
        assert_eq!(
            st.next_api_key("key-three-0003"),
            None,
            "one key: nothing to rotate to"
        );
    }

    #[test]
    fn api_key_and_languages() {
        let tmp = TempDir::new("lang");
        let mut st = fresh(&tmp);
        assert_eq!(st.key_hint(), "");
        st.set_api_key("abcdef1234".into());
        assert_eq!(st.key_hint(), "••••1234");
        st.clear_api_key();
        assert_eq!(st.api_key(), "");

        for bad in ["", "e", "EN", "en-US", "abcd", "e1"] {
            st.note_language(bad);
        }
        assert!(st.stats().languages.is_empty());
        st.note_language("en");
        st.note_language("en");
        assert_eq!(st.stats().languages["en"], json!(2));
        // Cap of 60: the rarest go first.
        let mut n = 0;
        'outer: for a in b'a'..=b'z' {
            for b in b'a'..=b'z' {
                let code = String::from_utf8(vec![a, b, b'x']).unwrap();
                st.note_language(&code);
                n += 1;
                if n == 80 {
                    break 'outer;
                }
            }
        }
        assert_eq!(st.stats().languages.len(), 60);
        assert_eq!(st.stats().languages["en"], json!(2));
        st.flush();
        drop(st);
        let st = fresh(&tmp);
        assert_eq!(st.stats().languages.len(), 60);
        assert_eq!(st.stats().sessions, 0);
    }

    #[test]
    fn live_counts_load_and_skip_incognito() {
        let tmp = TempDir::new("live-counts");
        let mut s = fresh(&tmp);
        s.note_live(false);
        s.note_live(true);
        assert_eq!((s.stats().live_sessions, s.stats().live_drops), (2, 1));
        s.set_incognito(true);
        s.note_live(true);
        assert_eq!((s.stats().live_sessions, s.stats().live_drops), (2, 1));
        // Saved counts come back; a drop count above the sessions is cut.
        let back = load_stats(&json!({ "liveSessions": 3, "liveDrops": 9 }));
        assert_eq!((back.live_sessions, back.live_drops), (3, 3));
        let old = load_stats(&json!({ "words": 5 }));
        assert_eq!((old.live_sessions, old.live_drops), (0, 0));
    }

    #[test]
    fn erase_all_clears_disk() {
        let tmp = TempDir::new("erase");
        let mut st = fresh(&tmp);
        st.set_api_key("k".into());
        st.update_settings(&json!({ "dictionary": ["w"], "engine": "audio" }));
        st.add_stats(3, 4);
        let e = st
            .add_history(entry("failed", ""), Some(&[1u8; 50]))
            .unwrap();
        st.erase_all();
        let d = tmp.path();
        assert!(!d.join("settings.json").exists() && !d.join("stats.json").exists());
        assert!(
            !d.join("private.bin").exists()
                && !d.join("history.bin").exists()
                && !d.join("audio").exists()
        );
        assert!(st.load_audio(&e.id).is_none());
        assert_eq!(st.settings(), &defaults());
        assert_eq!(st.stats().words, 0);
        drop(st);
        let st = fresh(&tmp);
        assert_eq!(st.settings().engine, "hybrid");
    }

    // ---------- nothing is imported ----------

    #[test]
    fn a_new_data_folder_starts_without_a_key() {
        let tmp = TempDir::new("newdata");
        // Data left next to it by the old Electron app is never read.
        let old = tmp.path().join("vocalis");
        fs::create_dir_all(&old).unwrap();
        fs::write(old.join("settings.json"), r#"{"engine":"audio"}"#).unwrap();
        fs::write(old.join("secrets.bin"), b"v10 not for us").unwrap();
        let dir = tmp.path().join("app.vocalis.desktop");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(OLD_MIGRATED_MARKER), b"").unwrap();
        let st = Store::open(dir.clone());
        assert!(st.api_key().is_empty());
        assert_eq!(st.key_count(), 0);
        assert_eq!(st.settings(), &defaults());
        assert!(
            !dir.join(OLD_MIGRATED_MARKER).exists(),
            "old marker removed"
        );
        // Opening saves a new recordings key in the background, so a
        // secrets.bin of its own appears: wait for it, then make sure it is
        // not the old app's file and holds no key.
        st.flush();
        drop(st);
        let own = fs::read(dir.join("secrets.bin")).unwrap_or_default();
        assert_ne!(own, b"v10 not for us");
        let st = Store::open(dir);
        assert_eq!(st.key_count(), 0);
    }
}

/// "2026-12-10 14:03 UTC" for a time in ms since 1970 (no time-zone database needed).
pub fn utc_minute(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Civil date from days (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02} UTC",
        rem / 3600,
        rem % 3600 / 60
    )
}

/// A pinned dictation is never removed by "Keep history for".
pub fn is_pinned(h: &HistoryEntry) -> bool {
    h.extra
        .get("pinned")
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

/// The last 30 local days, oldest first, and the five apps with the most
/// words in them. `offset_minutes` is local time minus UTC.
pub fn history_insights(entries: &[HistoryEntry], now: i64, offset_minutes: i64) -> Value {
    let day_of = |ts: i64| (ts + offset_minutes * 60_000).div_euclid(DAY_MS);
    let today = day_of(now);
    let mut words = [0u64; 30];
    let mut count = [0u64; 30];
    let mut apps: HashMap<String, u64> = HashMap::new();
    for e in entries
        .iter()
        .filter(|e| e.status != "failed" && !e.text.trim().is_empty())
    {
        let back = today - day_of(e.ts);
        if !(0..30).contains(&back) {
            continue;
        }
        let i = (29 - back) as usize;
        words[i] += e.words;
        count[i] += 1;
        if !e.app.is_empty() {
            *apps.entry(e.app.clone()).or_default() += e.words;
        }
    }
    let days: Vec<Value> = (0..30)
        .map(|i| {
            let day = today - 29 + i as i64;
            json!({ "date": &utc_minute(day * DAY_MS)[..10], "words": words[i], "count": count[i] })
        })
        .collect();
    let mut top: Vec<(String, u64)> = apps.into_iter().collect();
    top.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    top.truncate(5);
    json!({
        "days": days,
        "totalWords": words.iter().sum::<u64>(),
        "dictations": count.iter().sum::<u64>(),
        "apps": top.into_iter().map(|(app, words)| json!({ "app": app, "words": words })).collect::<Vec<_>>(),
    })
}

/// All dictations as JSON, newest first, for scripts (History > Export).
pub fn history_json(entries: &[HistoryEntry]) -> String {
    let list: Vec<Value> = entries
        .iter()
        .filter(|e| !e.text.trim().is_empty())
        .map(|e| {
            let at = utc_minute(e.ts).replace(" UTC", "Z").replacen(' ', "T", 1);
            json!({
                "time": at,
                "ts": e.ts,
                "app": e.app,
                "mode": e.mode,
                "style": e.style,
                "words": e.words,
                "durationMs": e.duration_ms,
                "pinned": is_pinned(e),
                "text": e.text.trim(),
            })
        })
        .collect();
    serde_json::to_string_pretty(&list).unwrap_or_else(|_| "[]".into())
}

/// All dictations as SRT subtitles, oldest first: each one a cue as long
/// as it was spoken (at least a second), one after another.
pub fn history_srt(entries: &[HistoryEntry]) -> String {
    let stamp = |ms: u64| {
        format!(
            "{:02}:{:02}:{:02},{:03}",
            ms / 3_600_000,
            ms / 60_000 % 60,
            ms / 1000 % 60,
            ms % 1000
        )
    };
    let mut out = String::new();
    let mut at = 0u64;
    for (n, e) in entries
        .iter()
        .rev()
        .filter(|e| !e.text.trim().is_empty())
        .enumerate()
    {
        let end = at + e.duration_ms.max(1000);
        out.push_str(&format!(
            "{}\r\n{} --> {}\r\n{}\r\n\r\n",
            n + 1,
            stamp(at),
            stamp(end),
            e.text.trim().replace("\r\n", "\n").replace('\n', "\r\n")
        ));
        at = end;
    }
    out
}

pub fn history_markdown(entries: &[HistoryEntry]) -> String {
    let mut out = String::from("# Vocalis history\n");
    for e in entries.iter().filter(|e| !e.text.trim().is_empty()) {
        let app = if e.app.is_empty() {
            String::new()
        } else {
            format!(" · {}", e.app)
        };
        out.push_str(&format!(
            "\n## {}{app}\n\n{}\n",
            utc_minute(e.ts),
            e.text.trim()
        ));
    }
    out
}

#[cfg(test)]
mod export_tests {
    use super::*;

    #[test]
    fn utc_minutes_are_right() {
        assert_eq!(utc_minute(0), "1970-01-01 00:00 UTC");
        assert_eq!(utc_minute(1_796_911_380_000), "2026-12-10 14:03 UTC");
        assert_eq!(utc_minute(951_782_400_000), "2000-02-29 00:00 UTC");
    }

    #[test]
    fn markdown_lists_dictations_and_skips_empty_ones() {
        let e = |ts, app: &str, text: &str| HistoryEntry {
            ts,
            app: app.into(),
            text: text.into(),
            ..Default::default()
        };
        let md = history_markdown(&[
            e(0, "Notepad", " Hello. "),
            e(60_000, "", ""),
            e(120_000, "", "আমি"),
        ]);
        assert_eq!(
            md,
            "# Vocalis history\n\n## 1970-01-01 00:00 UTC · Notepad\n\nHello.\n\n## 1970-01-01 00:02 UTC\n\nআমি\n"
        );
    }
    fn entry_at(ts: i64, app: &str, words: u64, text: &str) -> HistoryEntry {
        HistoryEntry {
            id: format!("h{ts}"),
            ts,
            status: "ok".into(),
            app: app.into(),
            words,
            text: text.into(),
            ..Default::default()
        }
    }

    #[test]
    fn insights_count_words_per_local_day_and_the_top_apps() {
        let now = 30 * DAY_MS + 10 * 3_600_000; // 10:00 UTC
        let mut failed = entry_at(now, "Word", 99, "x");
        failed.status = "failed".into();
        let list = vec![
            entry_at(now - 3_600_000, "Word", 10, "a"),
            entry_at(now - 2 * 3_600_000, "Slack", 5, "b"),
            entry_at(now - DAY_MS, "Word", 7, "c"),
            entry_at(now - 31 * DAY_MS, "Word", 100, "too old"),
            entry_at(now, "Word", 3, "  "),
            failed,
        ];
        let v = history_insights(&list, now, 0);
        let days = v["days"].as_array().unwrap();
        assert_eq!(days.len(), 30);
        assert_eq!(days[29]["words"], 15);
        assert_eq!(days[29]["count"], 2);
        assert_eq!(days[28]["words"], 7);
        assert_eq!(days[29]["date"], "1970-01-31");
        assert_eq!(v["totalWords"], 22);
        assert_eq!(v["dictations"], 3);
        assert_eq!(v["apps"][0]["app"], "Word");
        assert_eq!(v["apps"][0]["words"], 17);
        assert_eq!(v["apps"][1]["app"], "Slack");
        // At +14:00 it is already 00:00 on the next day: this morning's
        // dictations (08:00 and 09:00 UTC) and yesterday's at 10:00 UTC
        // (00:00 local) now all fall on the day before.
        let east = history_insights(&list, now, 14 * 60);
        assert_eq!(east["days"][29]["date"], "1970-02-01");
        assert_eq!(east["days"][29]["words"], 0);
        assert_eq!(east["days"][28]["words"], 22);
    }

    #[test]
    fn json_export_has_one_object_per_dictation() {
        let mut a = entry_at(1_796_911_380_000, "Notepad", 2, " Hi there ");
        a.extra.insert("pinned".into(), Value::Bool(true));
        let out = history_json(&[a, entry_at(0, "", 0, "")]);
        let v: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v.as_array().unwrap().len(), 1);
        assert_eq!(v[0]["time"], "2026-12-10T14:03Z");
        assert_eq!(v[0]["text"], "Hi there");
        assert_eq!(v[0]["pinned"], true);
        assert_eq!(v[0]["app"], "Notepad");
    }

    #[test]
    fn srt_export_plays_dictations_oldest_first() {
        let mut new = entry_at(2000, "", 2, "Second\nline");
        new.duration_ms = 61_500;
        let old = entry_at(1000, "", 1, "First"); // no duration: one second
        let out = history_srt(&[new, entry_at(1500, "", 0, " "), old]);
        assert_eq!(
            out,
            "1\r\n00:00:00,000 --> 00:00:01,000\r\nFirst\r\n\r\n2\r\n00:00:01,000 --> 00:01:02,500\r\nSecond\r\nline\r\n\r\n"
        );
    }
}
