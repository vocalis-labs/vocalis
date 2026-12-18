//! Data shapes shared by every module. JSON field names match the Electron
//! version exactly, so the existing UI and saved files keep working.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Correction {
    pub from: String,
    pub to: String,
}

/// A word a dictation was corrected to (see [`crate::memory::note_word_fixes`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WordFix {
    pub word: String,
    /// What Vocalis wrote instead, the last time.
    pub from: String,
    pub seen: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snippet {
    pub trigger: String,
    pub text: String,
}

/// A voice macro (`macros.rs`): said by its name alone, it runs its steps.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Macro {
    pub name: String,
    pub steps: Vec<MacroStep>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum MacroStep {
    /// Press a key from `macros::vk_of`, with modifiers.
    Keys {
        key: String,
        #[serde(default)]
        ctrl: bool,
        #[serde(default)]
        alt: bool,
        #[serde(default)]
        shift: bool,
    },
    /// Type a text the person wrote in the editor.
    Text { text: String },
    /// Wait, so the app can open a box or a menu.
    Wait { ms: u32 },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppStyleRule {
    #[serde(rename = "match")]
    pub match_: String,
    /// "process" or "title"
    pub field: String,
    /// "auto" | "formal" | "casual" | "code" | "verbatim"
    pub style: String,
}

/// An app or website a Mode is for: part of the app's file name
/// (`slack.exe`) or of the window title (`Gmail`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModeMatch {
    #[serde(rename = "match")]
    pub match_: String,
    /// "process" or "title"
    pub field: String,
}

/// A Mode: how Vocalis writes in the apps and websites it is for. An empty
/// value keeps the main setting.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppMode {
    pub id: String,
    pub name: String,
    pub on: bool,
    pub apps: Vec<ModeMatch>,
    /// "" or one of the styles.
    pub style: String,
    /// The person's own words to the writing model, for this Mode.
    pub instructions: String,
    pub output_language: String,
    pub text_model: String,
    /// "" | "type" | "paste"
    pub insert_method: String,
    /// Press Enter after the text, for example to send a chat message.
    pub press_enter: bool,
    /// Show the text first, to send, change, copy or drop it.
    #[serde(default)]
    pub ask_first: bool,
    /// Its own shortcut, key names as in [`HotkeyCombos`]; empty for none.
    #[serde(default)]
    pub shortcut: Vec<String>,
    /// Overrides of the Bangla writing settings; "" uses Settings.
    #[serde(default)]
    pub bn_address: String,
    #[serde(default)]
    pub bn_form: String,
    #[serde(default)]
    pub english_words: String,
    /// Words to spell right in this Mode, added to the Dictionary while it
    /// applies (from a recipe, or typed in).
    #[serde(default)]
    pub words: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HotkeyCombos {
    /// Key names as uiohook-napi spells them: "Ctrl", "Meta", "Alt", "Shift",
    /// "Space", "A", "F5", "CtrlRight", ...
    pub dictate: Vec<String>,
    #[serde(rename = "handsFree")]
    pub hands_free: Vec<String>,
    pub command: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    pub hotkeys: HotkeyCombos,
    pub engine: String,
    pub live_model: String,
    pub text_model: String,
    /// Who gets the writing requests: "gemini", "openai" (any server with the
    /// OpenAI chat/completions API) or "anthropic". Live is always Gemini.
    pub provider: String,
    /// OpenAI-compatible server, without the trailing "/chat/completions".
    pub openai_base_url: String,
    pub openai_model: String,
    /// Send recordings to the OpenAI-compatible model too (it must take audio).
    pub openai_audio: bool,
    pub anthropic_model: String,
    pub languages: Vec<String>,
    pub output_language: String,
    /// Bangla address form to keep: "" as said, "apni", "tumi", "tui".
    #[serde(default)]
    pub bn_address: String,
    /// Bangla form: "" as said, "cholito", "sadhu".
    #[serde(default)]
    pub bn_form: String,
    /// English words inside other languages: "" English letters (as
    /// today), "native" in that language's script, "translate".
    #[serde(default)]
    pub english_words: String,
    pub cleanup: bool,
    pub default_style: String,
    /// Kept as it was for older versions; Modes replaced it.
    pub app_styles: Vec<AppStyleRule>,
    /// The first Mode that is on and matches the window in front is used.
    pub modes: Vec<AppMode>,
    pub dictionary: Vec<String>,
    /// Term packs that are on (`terms::packs`).
    #[serde(default)]
    pub term_packs: Vec<String>,
    pub snippets: Vec<Snippet>,
    /// Write `{date}` and `{time}` in snippets in Bangla.
    pub bangla_dates: bool,
    /// Spoken numbers in Bangla text: "bn" Bangla digits, "en" English
    /// digits, "off" as said (`bn_itn::SETTINGS`).
    #[serde(default = "default_bn_numbers")]
    pub bn_numbers: String,
    pub corrections: Vec<Correction>,
    /// Words the person corrected dictations to, and how often: seen twice,
    /// one is suggested for the dictionary. Private, like the dictionary.
    #[serde(default)]
    pub word_fixes: Vec<WordFix>,
    /// Suggested words the person said no to; never suggested again.
    #[serde(default)]
    pub dismissed_words: Vec<String>,
    pub learn_from_edits: bool,
    pub history_enabled: bool,
    pub history_retention_days: i64,
    pub keep_audio: String,
    pub audio_retention_days: i64,
    pub insert_method: String,
    pub restore_clipboard: bool,
    /// Copy instead of typing where nothing takes text; never type into a
    /// password field.
    pub typing_guard: bool,
    /// Send the text around the cursor with a dictation (off by default).
    pub field_context: bool,
    /// A dictation that starts with "Vocalis," is a command (off by default).
    #[serde(default)]
    pub inline_commands: bool,
    /// Windows Hello before History opens (off by default; see `hello`).
    #[serde(default)]
    pub history_lock: bool,
    /// A whole dictation of "scratch that" takes the last one back (on by
    /// default; see `voice_commands`).
    #[serde(default = "yes")]
    pub voice_commands: bool,
    /// A voice rising at the end may make a question mark (off by default).
    #[serde(default)]
    pub question_tone: bool,
    /// Scripts and AI agents may ask for a dictation or a transcript on
    /// 127.0.0.1 (off by default, see `local_api`).
    #[serde(default)]
    pub local_api: bool,
    /// Who turns speech into text: "gemini" (default) or "local", whisper.cpp
    /// on this PC, where the recording never leaves it (see `local`).
    #[serde(default = "default_speech_engine")]
    pub speech_engine: String,
    /// How a hands-free pause is told apart: "level" (loudness, default) or
    /// "neural" (Silero VAD, downloaded on request; see `local`).
    #[serde(default = "default_pause_detection")]
    pub pause_detection: String,
    /// The local model ("whisper-base"), or "" for the one suggested for this PC.
    #[serde(default)]
    pub local_model: String,
    pub trailing_space: bool,
    pub sounds: bool,
    pub live_preview: bool,
    /// Hands-free: type each finished phrase while the person keeps talking.
    pub stream_typing: bool,
    /// Mute the speakers while recording.
    pub mute_audio: bool,
    /// Microphone name as Windows reports it, or "default".
    pub mic_device_id: String,
    /// Microphones in order of preference; the first one connected is used.
    pub mic_priority: Vec<String>,
    pub launch_at_login: bool,
    /// The interface language (`i18n::LANGUAGES`), not the dictation language.
    #[serde(default = "default_ui_language")]
    pub ui_language: String,
    /// Download and install new releases on their own.
    pub auto_update: bool,
    pub max_record_seconds: i64,
    /// Hands-free stops after this many seconds without speech (0: never).
    pub silence_stop_seconds: i64,
    /// Press the Dictate shortcut once to start and again to stop.
    pub toggle_mode: bool,
    pub paused: bool,
    /// How the recording pill looks.
    #[serde(default)]
    pub pill: crate::pill::PillSettings,
}

/// One dictation in History. Unknown fields from older or newer versions are
/// kept in `extra` so a round trip never drops data.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct HistoryEntry {
    pub id: String,
    pub ts: i64,
    #[serde(default)]
    pub has_audio: bool,
    /// "ok" | "partial" | "failed"
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub error: String,
    #[serde(default)]
    pub mode: String,
    #[serde(default)]
    pub app: String,
    #[serde(default)]
    pub raw: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub words: u64,
    #[serde(default)]
    pub duration_ms: u64,
    #[serde(default)]
    pub engine: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retried_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edited: Option<bool>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Stats {
    #[serde(default)]
    pub words: u64,
    #[serde(default)]
    pub sessions: u64,
    #[serde(default)]
    pub speaking_ms: u64,
    #[serde(default)]
    pub since: i64,
    /// language code -> number of finished dictations in it
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub languages: Map<String, Value>,
    /// Dictations that streamed to the live model, and how many of those
    /// lost the connection before the end. Counts only, to tell whether
    /// reconnecting mid-dictation is worth building.
    #[serde(default)]
    pub live_sessions: u64,
    #[serde(default)]
    pub live_drops: u64,
}

/// The window that had focus when a dictation started.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct AppInfo {
    /// lower-case executable name, e.g. "code.exe"
    pub process: String,
    pub title: String,
    pub pid: u32,
    /// HWND as an integer; never sent to a page.
    #[serde(skip)]
    pub hwnd: isize,
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// `dwExtraInfo` stamped on every key event Vocalis injects with SendInput.
/// The keyboard hook ignores events carrying it, so our own typing can never
/// trigger or end a dictation.
pub const INJECTED_TAG: usize = 0x564F_4341; // "VOCA"

fn default_speech_engine() -> String {
    "gemini".into()
}

fn default_pause_detection() -> String {
    "level".into()
}

fn default_ui_language() -> String {
    "en".into()
}

fn yes() -> bool {
    true
}

fn default_bn_numbers() -> String {
    crate::bn_itn::SETTINGS[0].into()
}
