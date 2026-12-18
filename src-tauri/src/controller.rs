//! Session orchestration: hotkey -> record -> live transcript -> Gemini
//! cleanup -> type at the cursor. A new dictation can start while the
//! previous one is still being processed; every dictation takes a place in
//! the insertion line when it stops, so text always lands in spoken order.

use crate::active_app::friendly_name;
use crate::compat;
use crate::diagnostics::{Timing, Timings};
use crate::gemini::{self, Cancel, Detail, GeminiError, GenOpts, Kind};
use crate::live::LiveTranscriber;
use crate::providers::{self, Provider};
use crate::store::Store;
use crate::types::*;
use crate::variables::{self, Clock, Vars};
use crate::{lang, memory, mics, prompts, voice, wav};
use base64::Engine;
use serde_json::{Value, json};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};
use tauri::async_runtime::{self as rt, JoinHandle};
use tokio::sync::oneshot;

pub const BYTES_PER_MS: usize = 32; // 16 kHz * 2 bytes
const MIN_SPEECH_MS: usize = 300;
/// Below this peak a dictation with no live text counts as silence. Kept low
/// so a voice from across the room is still written.
const SILENCE_PEAK: f32 = 0.005;
const MAX_BYTES: usize = 360 * 1000 * BYTES_PER_MS;

/// The text has words in a non-Latin script and the speaker may mix in English.
pub fn may_hold_english_in_native_script(text: &str, expected: &[String]) -> bool {
    let native = lang::script_counts(text)
        .iter()
        .any(|(n, k)| *n != "latin" && *k > 0);
    native
        && (expected.is_empty()
            || expected
                .iter()
                .any(|l| l.to_ascii_lowercase().starts_with("en")))
}

/// Speech this long that the live recognizer never marked as heard means
/// its transcript is missing words.
const UNHEARD_SPEECH_MS: u64 = 2500;

/// How much speech in the recording (ms) falls outside every stretch the
/// live recognizer marked as speech. The live service can stop listening for
/// a while during a long dictation; the recording still has those words, so
/// the dictation must then go by the recording.
///
/// pcm: 16 kHz mono 16-bit little-endian, cut into 50 ms frames. A frame is
/// speech when it is clearly above the recording's quiet floor (its 2nd
/// percentile). Speech frames up to 400 ms apart form one stretch; stretches
/// shorter than 300 ms (clicks, taps) are ignored; the rest are added up.
pub fn unheard_speech_ms(pcm: &[u8], activity: &[(f64, Option<f64>)]) -> u64 {
    // Without activity marks from the service there is nothing to compare.
    if activity.is_empty() {
        return 0;
    }
    let rms = frame_rms(pcm);
    let threshold = speech_threshold(&rms);
    let heard = |t: f64| {
        activity
            .iter()
            .any(|&(a, b)| t >= a - 0.3 && b.is_none_or(|b| t <= b + 0.3))
    };
    let unheard: Vec<bool> = rms
        .iter()
        .enumerate()
        .map(|(i, &r)| r >= threshold && !heard(i as f64 * 0.05))
        .collect();
    let mut total = 0u64;
    let mut i = 0;
    while i < unheard.len() {
        if !unheard[i] {
            i += 1;
            continue;
        }
        // One stretch: from here until a gap of more than 8 frames.
        let (start, mut last) = (i, i);
        let mut j = i + 1;
        while j < unheard.len() && j - last <= 8 {
            if unheard[j] {
                last = j;
            }
            j += 1;
        }
        let frames = (last - start + 1) as u64;
        if frames >= 6 {
            total += frames * 50;
        }
        i = last + 1;
    }
    total
}

/// Windows that come to the front while Win is held down.
const KEY_OVERLAYS: &[&str] = &[
    "powertoys.shortcutguide.exe",
    "startmenuexperiencehost.exe",
    "searchhost.exe",
    "shellexperiencehost.exe",
];

/// No audio for this long: the microphone is gone even if Windows said nothing.
const MIC_STALL_MS: i64 = if cfg!(test) { 600_000 } else { 2500 };

fn mic_stalled(last_chunk: i64, now: i64) -> bool {
    stalled(last_chunk, now, MIC_STALL_MS)
}

fn stalled(last_chunk: i64, now: i64, limit: i64) -> bool {
    now - last_chunk > limit
}

/// A sentence not written after this long is asked for a second time.
const HEDGE_MS: u64 = if cfg!(test) { 400 } else { 5000 };

/// 50 ms of 16 kHz mono 16-bit audio.
pub const FRAME_BYTES: usize = 1600;

/// Loudness of each whole 50 ms frame, without the hum below 120 Hz.
pub fn frame_rms(pcm: &[u8]) -> Vec<f64> {
    voice::levels(pcm)
}

/// A frame is speech when it is clearly above the recording's quiet floor
/// (its 2nd percentile).
pub fn speech_threshold(frames: &[f64]) -> f64 {
    let mut sorted = frames.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let floor = sorted.get(sorted.len() / 50).copied().unwrap_or(0.0);
    (floor * 2.0).max(60.0)
}

/// Hands-free recording has been quiet long enough to stop. `seconds` of
/// quiet after the last speech; a recording where nothing was said gets
/// twice that (at least 8 s) so there is time to begin.
#[cfg(test)]
pub fn silence_stop_due(frames: &[f64], seconds: i64) -> bool {
    quiet_too_long(&loud_frames(frames), seconds)
}

/// Frames louder than the recording's quiet floor ([`speech_threshold`]).
pub fn loud_frames(frames: &[f64]) -> Vec<bool> {
    let threshold = speech_threshold(frames);
    frames.iter().map(|&f| f >= threshold).collect()
}

/// [`silence_stop_due`] on frames already marked as speech or not.
pub fn quiet_too_long(speech: &[bool], seconds: i64) -> bool {
    if seconds <= 0 || speech.is_empty() {
        return false;
    }
    let quiet = speech.iter().rev().take_while(|&&v| !v).count();
    let heard = quiet < speech.len();
    let secs = if heard { seconds } else { (seconds * 2).max(8) };
    quiet as i64 >= secs * 20
}

/// A pause this long ends a sentence (frames).
const PHRASE_PAUSE: usize = 14;
/// Speech shorter than this is a click or a breath, not a sentence.
const PHRASE_MIN_SPEECH: usize = 10;
/// A sentence with no pause is cut after this long, at its quietest moment.
const PHRASE_MAX: usize = 400;

/// Where the sentence that starts at frame `from` ends: the frame to cut at,
/// once a pause has followed enough speech, or None while it goes on. The
/// cut keeps 200 ms after the last word.
#[cfg(test)]
pub fn phrase_end(frames: &[f64], from: usize, threshold: f64) -> Option<usize> {
    let speech: Vec<bool> = frames.iter().map(|&f| f >= threshold).collect();
    phrase_end_in(&speech, frames, from)
}

/// [`phrase_end`] on frames already marked as speech or not; `frames` (the
/// loudness) picks the cut in a sentence that has no pause.
pub fn phrase_end_in(speech: &[bool], frames: &[f64], from: usize) -> Option<usize> {
    let mut first = None;
    let mut voiced = 0;
    let mut quiet = 0;
    let n = speech.len().min(frames.len());
    for (i, &is_speech) in speech.iter().enumerate().take(n).skip(from) {
        if is_speech {
            first.get_or_insert(i);
            voiced += 1;
            quiet = 0;
        } else if first.is_some() {
            quiet += 1;
            if quiet >= PHRASE_PAUSE {
                if voiced >= PHRASE_MIN_SPEECH {
                    return Some(i + 1 - quiet + 4);
                }
                // Only a click before the pause: keep looking.
                first = None;
                voiced = 0;
            }
        }
        if let Some(f) = first
            && i - f >= PHRASE_MAX
        {
            let lo = f + PHRASE_MAX / 2;
            let q = (lo..=i).min_by(|&a, &b| frames[a].total_cmp(&frames[b]))?;
            return Some(q + 1);
        }
    }
    None
}

fn native_letters(t: &str) -> usize {
    lang::script_counts(t)
        .iter()
        .filter(|(n, _)| *n != "latin")
        .map(|(_, k)| k)
        .sum()
}

fn similar_length(before: &str, after: &str) -> bool {
    let (b, a) = (
        before.chars().count().max(1) as f64,
        after.chars().count() as f64,
    );
    !after.trim().is_empty() && a / b > 0.6 && a / b < 1.5
}

/// The rewrite must keep the text: same native script mostly, similar length.
fn english_rewrite_is_sane(before: &str, after: &str) -> bool {
    similar_length(before, after) && native_letters(after) * 2 >= native_letters(before)
}

/// The rewrite put most of the transcript into English letters with about
/// the same number of words: the person spoke English and the recognizer
/// spelled it out in Bengali (or Hindi, Urdu...) letters, as in
/// "আই উইল কল ইউ টুমরো".
pub fn english_spelled_in_native_script(before: &str, after: &str) -> bool {
    let words = |t: &str| t.split_whitespace().count().max(1) as f64;
    let ratio = words(after) / words(before);
    let latin = lang::script_counts(after)
        .iter()
        .filter(|(n, _)| *n == "latin")
        .map(|(_, k)| *k)
        .sum::<usize>();
    let native_before = native_letters(before);
    similar_length(before, after)
        && native_before >= 4
        && native_letters(after) * 2 < native_before
        && latin * 4 >= (latin + native_letters(after)) * 3
        && (0.75..=1.35).contains(&ratio)
}

/// Bengali digits stay Bengali when the transcript had no Latin digits.
pub fn keep_native_digits(before: &str, after: &str) -> String {
    let bengali = before
        .chars()
        .any(|c| ('\u{09E6}'..='\u{09EF}').contains(&c));
    if !bengali || before.chars().any(|c| c.is_ascii_digit()) {
        return after.to_string();
    }
    after
        .chars()
        .map(|c| {
            if c.is_ascii_digit() {
                char::from_u32(0x09E6 + c as u32 - '0' as u32).unwrap()
            } else {
                c
            }
        })
        .collect()
}

/// Apps that garble typed keys (see `compat/apps.json`): text is pasted there.
fn paste_only(app: Option<&AppInfo>) -> bool {
    app.is_some_and(|a| compat::paste_only(&a.process))
}

/// Whether `text` typed right after `before` needs a space between them:
/// "thanks for" + "the dinner", but not "(" + "see" or "word " + "next".
fn needs_space(before: &str, text: &str) -> bool {
    let (Some(b), Some(t)) = (before.chars().last(), text.chars().next()) else {
        return false;
    };
    !b.is_whitespace()
        && !"([{\"'“‘«¿¡/-".contains(b)
        && (t.is_alphanumeric() || "([{\"'“‘«".contains(t))
}

/// The Mode with this id, if it is on.
fn find_mode(settings: &Settings, id: &str) -> Option<AppMode> {
    settings.modes.iter().find(|m| m.id == id && m.on).cloned()
}

/// A Mode's choices over the main settings; an empty value keeps the main one.
fn apply_mode(st: &mut Settings, m: &AppMode) {
    if !m.style.is_empty() {
        st.default_style = m.style.clone();
    }
    if !m.output_language.is_empty() {
        st.output_language = m.output_language.clone();
    }
    for (from, to) in [
        (&m.bn_address, &mut st.bn_address),
        (&m.bn_form, &mut st.bn_form),
        (&m.english_words, &mut st.english_words),
    ] {
        if !from.is_empty() {
            *to = from.clone();
        }
    }
    if !m.text_model.is_empty() {
        st.text_model = m.text_model.clone();
    }
    if !m.insert_method.is_empty() && m.insert_method != "ask" {
        st.insert_method = m.insert_method.clone();
    }
    if m.press_enter {
        // "hello " would be sent with its space.
        st.trailing_space = false;
    }
    // First, so a long Dictionary does not push them out of the prompt.
    let fresh: Vec<String> = m
        .words
        .iter()
        .filter(|w| !st.dictionary.iter().any(|d| d.eq_ignore_ascii_case(w)))
        .cloned()
        .collect();
    st.dictionary.splice(0..0, fresh);
}

/// Whether the dictation's Mode is an Ask Mode: what is said is a question,
/// answered in the card instead of typed.
fn asks_card(s: &Session) -> bool {
    s.mode() == "dictate"
        && s.app_mode
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|m| m.insert_method == "ask")
}

/// How History names the dictations scripts and agents asked for.
pub const CAPTURE_APP: &str = "Command line";

/// The longest dictation a script or agent may ask for.
pub const MAX_LISTEN_SECONDS: u64 = 600;

/// What a script or agent asked for ([`Controller::listen`]).
#[derive(Clone, Debug, Default)]
pub struct Listen {
    pub max_seconds: u64,
    pub until_silence: bool,
    /// "" for the main style, else one of the styles.
    pub style: String,
}

struct Capture {
    tx: oneshot::Sender<Result<String, String>>,
    max_seconds: u64,
    silence_seconds: i64,
    style: String,
}

/// A Mode that only sets the writing style.
fn style_only(style: &str) -> AppMode {
    AppMode {
        id: String::new(),
        name: String::new(),
        on: true,
        apps: vec![],
        style: style.into(),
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
    }
}

/// Whether the dictation is written as an Agent brief, which reorders the
/// whole of it, so it cannot be typed phrase by phrase.
fn writes_brief(settings: &Settings) -> bool {
    settings.cleanup && style_of(settings) == "brief"
}

/// With commands inside dictation on, "Vocalis" joins the vocabulary so the
/// transcript spells the name the way the command check looks for it.
fn with_wake_word(mut st: Settings) -> Settings {
    if st.inline_commands
        && !st
            .dictionary
            .iter()
            .any(|w| w.eq_ignore_ascii_case("vocalis"))
    {
        st.dictionary.insert(0, "Vocalis".into());
    }
    st
}

/// Whether "Vocalis, …" may turn this dictation into a command: the setting
/// is on and it is a plain dictation, not an Ask Mode's question.
fn inline_allowed(s: &Session, settings: &Settings) -> bool {
    settings.inline_commands && s.mode() == "dictate" && !asks_card(s) && !s.captured()
}

/// Whether the dictation's Mode shows the text before it goes in.
fn asks_first(s: &Session) -> bool {
    s.mode() == "dictate"
        && s.app_mode
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|m| m.ask_first)
}

/// A Mode's own instructions to the writing model, if any.
fn mode_instructions(s: &Session) -> String {
    s.app_mode
        .lock()
        .unwrap()
        .as_ref()
        .map(|m| m.instructions.clone())
        .unwrap_or_default()
}

/// The writing style for a dictation whose settings have its Mode applied.
fn style_of(settings: &Settings) -> String {
    if settings.default_style.is_empty() {
        "auto".into()
    } else {
        settings.default_style.clone()
    }
}

/// The text around the cursor, when there is some, goes first in the user turn.
fn with_near(near: &Option<NearCursor>, mut parts: Vec<Value>) -> Vec<Value> {
    if let Some(n) = near {
        parts.insert(
            0,
            json!({ "text": prompts::near_cursor_text(&n.before, &n.after) }),
        );
    }
    parts
}

/// Whether the text around the cursor may be read in this app.
fn near_cursor_allowed(app: Option<&AppInfo>) -> bool {
    // Not in terminals or password managers (see `compat/apps.json`).
    app.is_none_or(|a| compat::may_read_near_cursor(&a.process))
}

/// How long the prompt waits for the text around the cursor.
const NEAR_CURSOR_WAIT: Duration = Duration::from_millis(300);

const AUDIO_INSTRUCTION: &str = "Transcribe this dictation in the language(s) actually spoken, then apply every rule above. Remove fillers and keep only the corrected version of anything the speaker corrected.";

pub type BoxFut<T> = Pin<Box<dyn Future<Output = T> + Send + 'static>>;

// ---------- the outside world, behind traits so tests can fake it ----------

#[derive(Clone)]
pub struct AiRequest {
    pub system: String,
    pub parts: Vec<Value>,
    pub thinking: &'static str,
    pub timeout: Duration,
    pub temperature: f64,
    pub detail: bool,
}

/// A recording for the local engine.
pub struct LocalJob {
    pub model: String,
    pub pcm: Arc<Vec<u8>>,
    pub languages: Vec<String>,
    pub words: Vec<String>,
}

/// Tells speech from noise, one 50 ms frame of 16-bit PCM at a time.
pub trait PauseDetector: Send {
    fn push(&mut self, frame: &[u8]) -> bool;
}

impl PauseDetector for crate::sherpa::Vad {
    fn push(&mut self, frame: &[u8]) -> bool {
        let samples: Vec<i16> = frame
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&b| i16::from_le_bytes(b))
            .collect();
        crate::sherpa::Vad::push(self, &samples)
    }
}

pub trait Ai: Send + Sync {
    /// Opens the connection to Gemini while the person talks, for a
    /// dictation that sends nothing until it ends.
    fn warm(&self) {}
    /// Silero for one recording, when it is downloaded. Blocking.
    fn pause_detector(&self) -> Option<Box<dyn PauseDetector>> {
        None
    }
    /// Writes a recording on this PC with the local engine.
    fn local_transcribe(&self, job: LocalJob, cancel: Cancel) -> BoxFut<Result<String, String>> {
        let _ = (job, cancel);
        Box::pin(async { Err("The local engine is not available".to_string()) })
    }
    /// Loads the local models while the person talks, so writing starts at
    /// once: `model` and, with several `languages`, those that hear and
    /// write each of them.
    fn local_prepare(&self, model: String, languages: Vec<String>) {
        let _ = (model, languages);
    }
    /// True when a local model and its runtime are downloaded.
    fn local_ready(&self, model: &str) -> bool {
        crate::local::ready(model)
    }
    fn generate(
        &self,
        key: String,
        model: String,
        req: AiRequest,
        cancel: Cancel,
    ) -> BoxFut<Result<Detail, GeminiError>>;
    /// The same request sent to another provider the person chose.
    fn generate_with(
        &self,
        provider: Provider,
        req: AiRequest,
        cancel: Cancel,
    ) -> BoxFut<Result<Detail, GeminiError>>;
    fn live(
        &self,
        key: &str,
        model: &str,
        languages: &[String],
        vocabulary: &[String],
        on_text: Box<dyn Fn(String) + Send + Sync>,
    ) -> LiveTranscriber;
    /// Answers a spoken question (an Ask Mode), with Google Search when `search`.
    fn answer(
        &self,
        key: String,
        model: String,
        question: String,
        search: bool,
        cancel: Cancel,
    ) -> BoxFut<Result<gemini::Answer, GeminiError>> {
        let _ = (key, model, question, search, cancel);
        Box::pin(async {
            Err(GeminiError::new(
                "Gemini returned no result",
                gemini::Kind::Api,
            ))
        })
    }
}

pub struct GeminiAi;

impl Ai for GeminiAi {
    fn pause_detector(&self) -> Option<Box<dyn PauseDetector>> {
        crate::local::load_vad()
            .ok()
            .map(|v| Box::new(v) as Box<dyn PauseDetector>)
    }

    fn local_transcribe(&self, job: LocalJob, cancel: Cancel) -> BoxFut<Result<String, String>> {
        Box::pin(async move {
            let text = rt::spawn_blocking(move || {
                crate::local::transcribe(&crate::local::Job {
                    model: &job.model,
                    pcm: &job.pcm,
                    languages: &job.languages,
                    words: &job.words,
                    cancel: cancel.flag(),
                })
                .map(|o| o.text)
            })
            .await
            .map_err(|_| "The local engine stopped".to_string())?;
            // The model is freed once it has not been used for a while.
            rt::spawn(async {
                tokio::time::sleep(crate::local::IDLE_UNLOAD + Duration::from_secs(1)).await;
                let _ = rt::spawn_blocking(crate::local::unload_if_idle).await;
            });
            text
        })
    }

    fn local_prepare(&self, model: String, languages: Vec<String>) {
        rt::spawn_blocking(move || crate::local::prepare(&model, &languages));
    }

    fn warm(&self) {
        rt::spawn(gemini::warm());
    }

    fn generate(
        &self,
        key: String,
        model: String,
        req: AiRequest,
        cancel: Cancel,
    ) -> BoxFut<Result<Detail, GeminiError>> {
        Box::pin(async move {
            let o = GenOpts {
                system: &req.system,
                parts: req.parts,
                thinking: req.thinking,
                timeout: req.timeout,
                cancel: Some(&cancel),
                temperature: req.temperature,
            };
            if req.detail {
                gemini::generate_detail(&key, &model, o).await
            } else {
                gemini::generate(&key, &model, o).await.map(|text| Detail {
                    text,
                    ..Default::default()
                })
            }
        })
    }
    fn generate_with(
        &self,
        provider: Provider,
        req: AiRequest,
        cancel: Cancel,
    ) -> BoxFut<Result<Detail, GeminiError>> {
        Box::pin(async move {
            let o = GenOpts {
                system: &req.system,
                parts: req.parts,
                thinking: req.thinking,
                timeout: req.timeout,
                cancel: Some(&cancel),
                temperature: req.temperature,
            };
            providers::generate(&provider, o, req.detail).await
        })
    }
    fn live(
        &self,
        key: &str,
        model: &str,
        languages: &[String],
        vocabulary: &[String],
        on_text: Box<dyn Fn(String) + Send + Sync>,
    ) -> LiveTranscriber {
        LiveTranscriber::connect(key, model, languages, vocabulary, on_text)
    }
    fn answer(
        &self,
        key: String,
        model: String,
        question: String,
        search: bool,
        cancel: Cancel,
    ) -> BoxFut<Result<gemini::Answer, GeminiError>> {
        Box::pin(
            async move { gemini::answer_question(&key, &model, &question, search, &cancel).await },
        )
    }
}

pub trait Mic: Send {
    /// Stops recording after the last samples were delivered; returns the peak level.
    fn stop(self: Box<Self>) -> f32;
}

/// What the field in front can take, for the typing safety guard.
/// Text already in the field, just before and just after the cursor.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NearCursor {
    pub before: String,
    pub after: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FieldCheck {
    /// A text box, or UI Automation cannot tell: type as usual.
    #[default]
    Ok,
    /// A window or control that takes no text (the desktop, a list, a
    /// read-only page): copy the text instead.
    NoTextBox,
    /// A password field: never type a dictation into it.
    Password,
}

const COPIED: &str = "Copied: nothing here takes text. Paste it with Ctrl+V";
const NOT_IN_PASSWORD: &str = "Not typed: this is a password field";

pub trait Native: Send + Sync {
    fn active_app(&self) -> Option<AppInfo>;
    /// Blocking, a fraction of a second at most. What the focused field takes.
    fn field_check(&self) -> FieldCheck;
    /// Blocking. Puts `text` on the clipboard; false if that failed.
    fn copy_text(&self, text: &str) -> bool;
    /// Blocking, a fraction of a second at most. The text around the cursor
    /// in the focused field; never from a password field or a terminal.
    fn text_near_cursor(&self) -> Option<NearCursor>;
    /// Blocking. Presses Enter (a Mode's "Press Enter after").
    fn press_enter(&self) -> bool;
    /// Blocking. Presses a key with modifiers (virtual-key codes), for a
    /// voice macro's keys step. False if Windows blocked it.
    fn press_keys(&self, vk: u16, modifiers: &[u16]) -> bool;
    fn focus_app(&self, app: &AppInfo) -> bool;
    /// Blocking. Returns "typed" | "pasted" | "failed".
    fn insert_text(&self, text: &str, restore_clipboard: bool, method: &str) -> &'static str;
    /// Blocking.
    fn capture_selection(&self) -> String;
    /// Blocking. The text on the clipboard ("" if none), for `{clipboard}`.
    fn clipboard_text(&self) -> String;
    fn undo(&self);
    /// Blocking. Presses Backspace `n` times in the app in front.
    fn erase(&self, n: usize) -> bool;
    /// Blocking. Types a few words while the person speaks; with `paste`
    /// they are pasted (and the clipboard restored). False if it failed.
    fn type_live(&self, text: &str, paste: bool) -> bool;
    /// Mutes the speakers; true if they were playing and the caller must unmute.
    fn mute_speakers(&self) -> bool;
    fn unmute_speakers(&self);
    fn holding_keys(&self) -> bool;
    fn last_user_key_at(&self) -> i64;
    fn reset_hotkeys(&self);
    /// Blocking. Names of the microphones connected now.
    fn input_names(&self) -> Vec<String>;
    /// `on_lost` is called, once, if the device goes away while recording.
    fn start_mic(
        &self,
        device: &str,
        on_chunk: Box<dyn FnMut(Vec<u8>) + Send>,
        on_level: Box<dyn FnMut(f32) + Send>,
        on_lost: Box<dyn Fn() + Send + Sync>,
    ) -> Result<Box<dyn Mic>, String>;
}

#[derive(Clone, Debug)]
#[allow(clippy::large_enum_variant)] // rare, short-lived events
pub enum UiEvent {
    History,
    Status(&'static str),
    Failed {
        entry: Option<HistoryEntry>,
        message: String,
        partial: bool,
        can_retry: bool,
    },
    NeedKey,
}

pub trait Ui: Send + Sync {
    fn show(&self);
    fn hide(&self);
    fn send(&self, event: &str, payload: Value);
    fn flash(&self, kind: &str, message: &str);
    fn event(&self, e: UiEvent);
    /// Opens the "ask first" window with this text; `None` closes it.
    fn review(&self, view: Option<Value>);
}

// ---------- sessions ----------

struct Session {
    /// When the recording started (ms since the epoch).
    started_ms: i64,
    id: u64,
    mode: Mutex<String>,
    hands_free: AtomicBool,
    app: Option<AppInfo>,
    focus_first: Option<AppInfo>,
    chunks: Mutex<Vec<u8>>,
    audio_done: AtomicBool,
    cancel: Cancel,
    live: Option<LiveTranscriber>,
    /// Brings quiet speech up before it goes to the live service.
    agc: Mutex<voice::Agc>,
    mic: Mutex<Option<Box<dyn Mic>>>,
    peak: Mutex<f32>,
    live_text: Mutex<String>,
    turn: Mutex<Option<oneshot::Receiver<()>>>,
    release: Mutex<Option<oneshot::Sender<()>>>,
    reserved: AtomicBool,
    timer: Mutex<Option<JoinHandle<()>>>,
    /// Sentence-by-sentence typing while recording.
    stream: Mutex<Stream>,
    streamer: Mutex<Option<JoinHandle<()>>>,
    /// Vocalis muted the speakers for this recording.
    muted: AtomicBool,
    /// When audio last arrived, and a microphone change is under way.
    last_chunk: AtomicI64,
    switching: AtomicBool,
    switches: AtomicU32,
    /// Reading the text around the cursor (Settings: field context), and
    /// what it found once a prompt asked for it.
    near_read: Mutex<Option<JoinHandle<Option<NearCursor>>>>,
    near: Mutex<Option<NearCursor>>,
    /// The space in front of the first text typed was given out.
    lead_taken: AtomicBool,
    /// The Mode for the window the dictation started in.
    /// Chosen by the window it started in or by the Mode's own shortcut.
    app_mode: Mutex<Option<AppMode>>,
    /// Asked for by a script or agent: the text goes back to it, not to the
    /// cursor ([`Controller::listen`]).
    capture: Mutex<Option<oneshot::Sender<Result<String, String>>>>,
    /// Automatic: this dictation is written on this PC, because there is no
    /// key or because Gemini failed ([`Controller::fall_back`]).
    local: AtomicBool,
    /// Gemini could not be reached: the text is typed as heard, without
    /// waiting for a writing model.
    offline: AtomicBool,
    /// Why Gemini failed when the raw transcript went in instead.
    fault: Mutex<Option<GeminiError>>,
}

#[derive(Default)]
struct Stream {
    /// Silero, once loaded (Settings: pause detection), and its verdict for
    /// each frame so far.
    vad: Option<Box<dyn PauseDetector>>,
    voiced: Vec<bool>,
    /// Bytes of the recording already written as phrases.
    cursor: usize,
    /// Frame to look for the next pause from (past `cursor` when a stretch
    /// came back empty and is kept for the next sentence).
    scan: usize,
    /// Loudness of each 50 ms frame of the recording so far.
    frames: Vec<f64>,
    levels: voice::Levels,
    /// Phrases on screen, in order.
    typed: Vec<String>,
    /// A space typed in front of the first sentence (see `take_lead`).
    lead: usize,
    /// Phrases written but not typed: focus moved away or typing was blocked.
    pending: Vec<String>,
    /// A first sentence that is a voice command ("Scratch that."), kept
    /// back: if nothing follows, the end of the dictation carries it out.
    held: Option<String>,
    /// Leave the screen alone from here on.
    frozen: bool,
    /// The typing safety guard has looked at the field for this dictation.
    checked: bool,
    /// Something typed that Backspace could not take back exactly: a paste,
    /// a line break or a cursor mark.
    unsure: bool,
    /// Phrases that went in as a paste, and whether one had a cursor mark:
    /// a single paste, and nothing else, is one Ctrl+Z.
    pastes: usize,
    marked: bool,
}

/// Adds the loudness of the whole frames of `chunks` that `st` has not seen.
fn add_frames(chunks: &[u8], st: &mut Stream) {
    let have = st.frames.len() * FRAME_BYTES;
    let full = chunks.len() / FRAME_BYTES * FRAME_BYTES;
    if full > have {
        let more = st.levels.push(&chunks[have..full]);
        st.frames.extend(more);
    }
    // A detector that arrived late catches up on the frames before it.
    if let Some(v) = st.vad.as_mut() {
        for i in st.voiced.len()..st.frames.len() {
            st.voiced
                .push(v.push(&chunks[i * FRAME_BYTES..(i + 1) * FRAME_BYTES]));
        }
    }
}

/// Which frames so far are speech: Silero's verdict once it has heard
/// speech in this recording, else loudness. A voice that reaches the
/// microphone below the room's noise can go unheard by Silero (seen in a
/// real room), and taking its silence for the speaker's would stop them
/// early; loudness keeps such a recording going as it always has.
fn speech_frames(st: &Stream) -> Vec<bool> {
    if st.vad.is_some() && st.voiced.len() == st.frames.len() && st.voiced.contains(&true) {
        st.voiced.clone()
    } else {
        loud_frames(&st.frames)
    }
}

impl Session {
    fn new(
        id: u64,
        mode: &str,
        app: Option<AppInfo>,
        focus_first: Option<AppInfo>,
        live: Option<LiveTranscriber>,
        peak: f32,
    ) -> Session {
        Session {
            id,
            mode: Mutex::new(mode.to_string()),
            hands_free: AtomicBool::new(false),
            app,
            focus_first,
            chunks: Mutex::new(Vec::new()),
            audio_done: AtomicBool::new(false),
            cancel: Cancel::default(),
            live,
            agc: Mutex::new(voice::Agc::new()),
            mic: Mutex::new(None),
            peak: Mutex::new(peak),
            live_text: Mutex::new(String::new()),
            stream: Mutex::new(Stream::default()),
            streamer: Mutex::new(None),
            muted: AtomicBool::new(false),
            last_chunk: AtomicI64::new(now_ms()),
            switching: AtomicBool::new(false),
            switches: AtomicU32::new(0),
            near_read: Mutex::new(None),
            near: Mutex::new(None),
            lead_taken: AtomicBool::new(false),
            app_mode: Mutex::new(None),
            capture: Mutex::new(None),
            local: AtomicBool::new(false),
            offline: AtomicBool::new(false),
            fault: Mutex::new(None),
            turn: Mutex::new(None),
            release: Mutex::new(None),
            reserved: AtomicBool::new(false),
            timer: Mutex::new(None),
            started_ms: now_ms(),
        }
    }
    /// The space the first text typed in this dictation needs in front of
    /// it: one when the field has a word right before the cursor. Only known
    /// with the text around the cursor; given out once.
    fn take_lead(&self, text: &str) -> &'static str {
        if self.lead_taken.swap(true, Ordering::SeqCst) {
            return "";
        }
        match self.near.lock().unwrap().as_ref() {
            Some(n) if needs_space(&n.before, text) => " ",
            _ => "",
        }
    }
    fn mode(&self) -> String {
        self.mode.lock().unwrap().clone()
    }
    fn captured(&self) -> bool {
        self.capture.lock().unwrap().is_some()
    }
    /// A script still waiting for this dictation hears why it got no text.
    fn end_capture(&self, why: &str) {
        if let Some(tx) = self.capture.lock().unwrap().take() {
            let _ = tx.send(Err(why.into()));
        }
    }
    fn cancelled(&self) -> bool {
        self.cancel.is_cancelled()
    }
    fn on_chunk(&self, data: Vec<u8>) {
        // Chunks keep arriving for a moment after the key is released (the
        // recorder flushes its last buffer), so a stopped session still takes
        // audio until the recorder says it has ended.
        if self.audio_done.load(Ordering::SeqCst)
            || self.cancelled()
            || data.is_empty()
            || data.len() > 64000
        {
            return;
        }
        self.last_chunk.store(now_ms(), Ordering::SeqCst);
        let mut c = self.chunks.lock().unwrap();
        if c.len() > MAX_BYTES {
            return;
        }
        c.extend_from_slice(&data);
        drop(c);
        if let Some(l) = &self.live {
            l.push(&self.agc.lock().unwrap().process(&data));
        }
    }
    fn release(&self) {
        if let Some(tx) = self.release.lock().unwrap().take() {
            let _ = tx.send(());
        }
    }
    fn close_live(&self) {
        if let Some(l) = &self.live {
            l.close();
        }
    }
}

#[derive(Clone)]
struct LastAudio {
    pcm: Arc<Vec<u8>>,
    mode: String,
    app: Option<AppInfo>,
}

#[derive(Clone, Debug)]
struct LastInsert {
    id: String,
    pid: u32,
    how: &'static str,
    at: i64,
    /// How Vocalis can take this text back out again.
    undo: Undo,
}

/// A way to remove what was just inserted, only when it is certain to remove
/// exactly that.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Undo {
    /// Not possible (or not safe).
    None,
    /// Typed with the keyboard: this many Backspaces.
    Keys(usize),
    /// Pasted in one go: Ctrl+Z.
    CtrlZ,
}

/// What the text `inserted` (as typed, with its trailing space) allows.
fn undo_for(how: Option<&str>, inserted: &str, pure_paste: bool) -> Undo {
    let n = inserted.chars().count();
    match how {
        Some("typed")
            if n > 0 && !inserted.contains(variables::CURSOR_MARK) && !inserted.contains('\n') =>
        {
            Undo::Keys(n)
        }
        Some("pasted") if pure_paste && n > 0 => Undo::CtrlZ,
        _ => Undo::None,
    }
}

/// The text exactly as `deliver` puts it in.
fn as_inserted(mode: &str, settings: &Settings, text: &str) -> String {
    if mode == "dictate" && settings.trailing_space && !text.contains('\n') {
        format!("{text} ")
    } else {
        text.to_string()
    }
}

/// Insertion that is a single paste, which Ctrl+Z takes back whole.
fn is_pure_paste(app: Option<&AppInfo>, settings: &Settings) -> bool {
    paste_only(app) || settings.insert_method == "paste"
}

#[derive(Default)]
struct State {
    current: Option<Arc<Session>>,
    processing: Vec<Arc<Session>>,
    queue_tail: Option<oneshot::Receiver<()>>,
    last_audio: Option<LastAudio>,
    last_text: String,
    last_target: Option<AppInfo>,
    last_insert: Option<LastInsert>,
    /// What the Fix-last window was opened for.
    fix: Option<fix::Snapshot>,
    /// The dictation whose text waits in the "ask first" window.
    review: Option<(u64, oneshot::Sender<Review>)>,
    /// How long the last dictations took, for the Diagnostics page.
    timings: Timings,
}

/// The answer in the "ask first" window.
#[derive(Debug, Clone, PartialEq)]
pub enum Review {
    /// Put this text in, perhaps changed.
    Insert(String),
    /// Put this text on the clipboard instead.
    Copy(String),
    Discard,
}

impl Review {
    pub fn from_action(action: &str, text: &str) -> Option<Review> {
        match action {
            "insert" => Some(Review::Insert(text.to_string())),
            "copy" => Some(Review::Copy(text.to_string())),
            "discard" => Some(Review::Discard),
            _ => None,
        }
    }
}

/// How long the "ask first" window waits for an answer before it closes.
/// The text stays in History.
const REVIEW_WAIT: Duration = Duration::from_secs(10 * 60);

struct Outcome {
    text: String,
    language: String,
    engine: &'static str,
    warning: Option<String>,
    style: String,
}

pub struct Controller {
    store: Arc<Mutex<Store>>,
    native: Arc<dyn Native>,
    ai: Arc<dyn Ai>,
    ui: Arc<dyn Ui>,
    state: Mutex<State>,
    seq: AtomicU64,
    /// Requests sent to the AI so far, for the Quality Lab's counts.
    ai_calls: AtomicUsize,
    /// The latest AI error, so the Quality Lab can tell a quota or key
    /// problem from one bad answer.
    last_ai_error: Mutex<Option<GeminiError>>,
    lab_running: AtomicBool,
    lab_stop: AtomicBool,
    me: Weak<Controller>,
}

fn sleep(ms: u64) -> tokio::time::Sleep {
    tokio::time::sleep(Duration::from_millis(ms))
}

/// Automatic: how long Gemini has, after the recording stops, before the
/// local model writes it instead.
#[cfg(not(test))]
const AUTO_PATIENCE: Duration = Duration::from_secs(10);
#[cfg(test)]
const AUTO_PATIENCE: Duration = Duration::from_millis(400);

/// Automatic: Gemini failures the local model can stand in for. Not a
/// blocked or empty answer: the local model would only repeat the attempt.
fn falls_back(e: &GeminiError) -> bool {
    matches!(
        e.kind,
        Kind::Network | Kind::Timeout | Kind::Quota | Kind::Auth
    ) || (e.kind == Kind::Api && e.status >= 500)
}

/// Audio for the text model, with quiet or distant speech brought up.
/// True when speech is written on this PC: the recording is never sent.
fn is_local(settings: &Settings) -> bool {
    settings.speech_engine == "local"
}

fn wav_part(pcm: &[u8]) -> Value {
    let wav = wav::pcm16_to_wav(&voice::enhance(pcm));
    json!({ "inlineData": { "mimeType": "audio/wav", "data": base64::engine::general_purpose::STANDARD.encode(wav) } })
}

impl Controller {
    pub fn new(
        store: Arc<Mutex<Store>>,
        native: Arc<dyn Native>,
        ai: Arc<dyn Ai>,
        ui: Arc<dyn Ui>,
    ) -> Arc<Controller> {
        Arc::new_cyclic(|me| Controller {
            store,
            native,
            ai,
            ui,
            state: Mutex::new(State::default()),
            seq: AtomicU64::new(0),
            ai_calls: AtomicUsize::new(0),
            last_ai_error: Mutex::new(None),
            lab_running: AtomicBool::new(false),
            lab_stop: AtomicBool::new(false),
            me: me.clone(),
        })
    }

    fn arc(&self) -> Arc<Controller> {
        self.me.upgrade().expect("controller alive")
    }

    fn settings(&self) -> Settings {
        self.store.lock().unwrap().settings().clone()
    }

    /// The settings for a dictation: the main ones with its Mode applied.
    fn settings_in(&self, s: &Session) -> Settings {
        let mut st = self.settings();
        if let Some(m) = s.app_mode.lock().unwrap().as_ref() {
            apply_mode(&mut st, m);
        }
        if s.local.load(Ordering::SeqCst) {
            st.speech_engine = "local".into();
        }
        if s.offline.load(Ordering::SeqCst) {
            st.cleanup = false;
            st.output_language = "as-spoken".into();
        }
        with_wake_word(st)
    }

    /// Automatic: written on this PC from the start, when there is no key
    /// and a local model is downloaded.
    fn starts_local(&self, settings: &Settings, key: &str) -> bool {
        is_local(settings)
            || (settings.speech_engine == "auto"
                && key.is_empty()
                && self.ai.local_ready(crate::local::chosen(
                    &settings.local_model,
                    &settings.languages,
                )))
    }

    /// A Mode's "Press Enter after", once the text went into the app.
    /// `space_typed`: the text ends with the space typed after a sentence,
    /// which goes first so the message is not sent with it.
    async fn press_enter_after(&self, s: &Session, how: Option<&str>, space_typed: bool) -> bool {
        let wanted = s.mode() == "dictate"
            && s.app_mode
                .lock()
                .unwrap()
                .as_ref()
                .is_some_and(|m| m.press_enter)
            && matches!(how, Some("typed" | "pasted"))
            && !s.cancelled();
        if !wanted {
            return false;
        }
        // Let the app take the text in before Enter sends it.
        sleep(120).await;
        let n = self.native.clone();
        rt::spawn_blocking(move || (!space_typed || n.erase(1)) && n.press_enter())
            .await
            .unwrap_or(false)
    }

    fn api_key(&self) -> String {
        self.store.lock().unwrap().api_key().to_string()
    }

    /// Asks Gemini, or the provider the person chose for writing requests
    /// (see [`providers::route`]). When a Gemini key is out of quota or
    /// rejected and other keys are saved, the same request goes to the next
    /// key, round robin, and that key stays in use for the following
    /// dictations. Another provider's errors come back as they are: the
    /// request never moves to Gemini on its own.
    async fn ask_ai(
        &self,
        key: String,
        model: String,
        req: AiRequest,
        cancel: Cancel,
    ) -> Result<Detail, GeminiError> {
        self.ai_calls.fetch_add(1, Ordering::SeqCst);
        let r = self.ask_ai_once(key, model, req, cancel).await;
        if let Err(e) = &r {
            *self.last_ai_error.lock().unwrap() = Some(e.clone());
        }
        r
    }

    async fn ask_ai_once(
        &self,
        key: String,
        model: String,
        req: AiRequest,
        cancel: Cancel,
    ) -> Result<Detail, GeminiError> {
        let other = {
            let st = self.store.lock().unwrap();
            providers::route(
                st.settings(),
                |p| st.provider_key(p).to_string(),
                providers::has_audio(&req.parts),
            )
        };
        if let Some(p) = other {
            return self.ai.generate_with(p, req, cancel).await;
        }
        let tries = self.store.lock().unwrap().key_count().max(1);
        let mut key = key;
        let mut attempt = 1;
        loop {
            match self
                .ai
                .generate(key.clone(), model.clone(), req.clone(), cancel.clone())
                .await
            {
                Err(e)
                    if attempt < tries
                        && matches!(e.kind, Kind::Auth | Kind::Quota)
                        && !cancel.is_cancelled() =>
                {
                    let next = self.store.lock().unwrap().next_api_key(&key);
                    match next {
                        Some(k) if k != key => {
                            key = k;
                            attempt += 1;
                        }
                        _ => return Err(e),
                    }
                }
                r => return r,
            }
        }
    }

    pub fn status(&self) -> &'static str {
        let st = self.state.lock().unwrap();
        if st.current.is_some() {
            "recording"
        } else if !st.processing.is_empty() {
            "processing"
        } else {
            "idle"
        }
    }

    pub fn busy(&self) -> bool {
        let st = self.state.lock().unwrap();
        st.current.is_some() || !st.processing.is_empty()
    }

    pub fn is_recording(&self) -> bool {
        self.state.lock().unwrap().current.is_some()
    }

    pub fn has_last_audio(&self) -> bool {
        self.state.lock().unwrap().last_audio.is_some()
    }

    pub fn last_text(&self) -> String {
        self.state.lock().unwrap().last_text.clone()
    }

    /// The app the last dictation went to, by name, if any.
    pub fn last_app_name(&self) -> Option<String> {
        let st = self.state.lock().unwrap();
        st.last_target
            .as_ref()
            .map(|a| friendly_name(Some(a)))
            .filter(|n| !n.is_empty())
    }

    /// A new GitHub issue about the app the last dictation went to: its file
    /// name and versions only, nothing dictated.
    pub fn report_app_url(&self) -> Option<String> {
        let app = self.state.lock().unwrap().last_target.clone()?;
        if app.process.is_empty() {
            return None;
        }
        let method = if paste_only(Some(&app)) {
            "paste".to_string()
        } else {
            self.settings().insert_method
        };
        Some(compat::report_url(
            &app.process,
            &friendly_name(Some(&app)),
            &method,
        ))
    }

    /// Forgets everything kept in memory (used by "Erase all data").
    pub fn forget(&self) {
        let mut st = self.state.lock().unwrap();
        st.last_audio = None;
        st.last_text.clear();
        st.last_target = None;
        st.last_insert = None;
        st.fix = None;
        st.timings.clear();
    }

    /// The timing of the last dictations, newest first (numbers only).
    pub fn timings(&self) -> Vec<Timing> {
        self.state.lock().unwrap().timings.list()
    }

    fn note_timing(&self, recorded_ms: u64, started: Instant, engine: &str) {
        self.state.lock().unwrap().timings.push(Timing {
            at: now_ms(),
            recorded_ms,
            wait_ms: started.elapsed().as_millis() as u64,
            engine: engine.to_string(),
        });
    }

    fn notify(&self) {
        self.ui.event(UiEvent::Status(self.status()));
    }

    fn current_id(&self) -> Option<u64> {
        self.state.lock().unwrap().current.as_ref().map(|s| s.id)
    }

    // ---------- hotkey events ----------

    pub fn on_lock(&self) {
        let st = self.state.lock().unwrap();
        if let Some(s) = &st.current {
            s.hands_free.store(true, Ordering::SeqCst);
            self.ui.send(
                "ov:state",
                json!({ "state": "recording", "mode": s.mode(), "handsFree": true }),
            );
        }
    }

    pub fn on_mode(&self, mode: &str) {
        let st = self.state.lock().unwrap();
        if let Some(s) = &st.current {
            *s.mode.lock().unwrap() = mode.to_string();
            if mode == "command" {
                // Command is always hold-to-talk, also when a toggle press began it.
                s.hands_free.store(false, Ordering::SeqCst);
            }
            self.ui.send("ov:state", json!({ "state": "recording", "mode": mode, "handsFree": s.hands_free.load(Ordering::SeqCst) }));
        }
    }

    /// A dictation that began with "Vocalis," becomes a command: the overlay
    /// shows Command, and the rest is written by the command engine.
    fn to_inline_command(&self, s: &Session) {
        *s.mode.lock().unwrap() = "command".to_string();
        if self.current_id() == Some(s.id) && !s.audio_done.load(Ordering::SeqCst) {
            self.ui.send(
                "ov:state",
                json!({ "state": "recording", "mode": "command", "handsFree": s.hands_free.load(Ordering::SeqCst) }),
            );
        } else {
            self.ui.send(
                "ov:state",
                json!({ "state": "processing", "mode": "command" }),
            );
        }
    }

    pub fn on_escape(&self) {
        if self.is_recording() {
            self.cancel(false);
        }
    }

    // ---------- recording ----------

    pub fn start(&self, mode: &str, hands_free: bool) {
        self.start_in(mode, hands_free, None, None);
    }

    /// A Mode's own shortcut: dictate in that Mode, whatever window is in
    /// front. A Mode that is off or gone is not used.
    pub fn start_mode(&self, id: &str, hands_free: bool) {
        self.start_in("dictate", hands_free, Some(id), None);
    }

    /// The dictation that just started goes on in this Mode.
    pub fn use_mode(&self, id: &str) {
        let found = find_mode(&self.settings(), id);
        let st = self.state.lock().unwrap();
        if let (Some(s), Some(m)) = (st.current.as_ref(), found) {
            *s.app_mode.lock().unwrap() = Some(m);
        }
    }

    /// One dictation for a script or agent (the local API): recorded with
    /// the pill showing, written as usual, and handed back instead of typed.
    /// It ends on the stop shortcut, after `max_seconds`, or with
    /// `until_silence` when the speaker stops talking.
    pub async fn listen(&self, l: Listen) -> Result<String, String> {
        let settings = self.settings();
        if settings.paused {
            return Err("Vocalis is paused".into());
        }
        if !self.starts_local(&settings, &self.api_key()) && self.api_key().is_empty() {
            return Err("Add your Gemini API key in Vocalis first".into());
        }
        if !l.style.is_empty() && !crate::store::STYLES.contains(&l.style.as_str()) {
            return Err(format!("Unknown style: {}", l.style));
        }
        if self.is_recording() || self.busy() {
            return Err("Vocalis is busy with another dictation".into());
        }
        let (tx, rx) = oneshot::channel();
        let silence = if !l.until_silence {
            0
        } else if settings.silence_stop_seconds > 0 {
            settings.silence_stop_seconds
        } else {
            2
        };
        self.start_in(
            "dictate",
            true,
            None,
            Some(Capture {
                tx,
                max_seconds: l.max_seconds.clamp(1, MAX_LISTEN_SECONDS),
                silence_seconds: silence,
                style: l.style,
            }),
        );
        rx.await.unwrap_or_else(|_| {
            Err("No text: nothing was heard, or the dictation was cancelled".into())
        })
    }

    fn start_in(
        &self,
        mode: &str,
        hands_free: bool,
        forced: Option<&str>,
        capture: Option<Capture>,
    ) {
        let settings = with_wake_word(self.settings());
        if self.is_recording() || settings.paused {
            if !self.is_recording() {
                self.native.reset_hotkeys();
            }
            return;
        }
        let key = self.api_key();
        let local = self.starts_local(&settings, &key);
        if key.is_empty() && !local {
            self.native.reset_hotkeys();
            self.ui
                .flash("error", "Add your Gemini API key to start dictating");
            self.ui.event(UiEvent::NeedKey);
            return;
        }
        if local {
            self.ai.local_prepare(
                crate::local::chosen(&settings.local_model, &settings.languages).to_string(),
                settings.languages.clone(),
            );
            // Only the text goes out, once the recording ends: a connection
            // opened now saves its 0.2 s handshake (measured) then.
            if !key.is_empty() && settings.provider == "gemini" {
                self.ai.warm();
            }
        }
        let id = self.seq.fetch_add(1, Ordering::SeqCst) + 1;
        // The local engine writes after the recording: nothing is streamed.
        let live = (settings.engine != "audio" && !local).then(|| {
            let me = self.me.clone();
            let preview = settings.live_preview;
            let vocab: Vec<String> = settings
                .dictionary
                .iter()
                .cloned()
                .chain(settings.corrections.iter().map(|c| c.to.clone()))
                .collect();
            self.ai.live(
                &key,
                &settings.live_model,
                &settings.languages,
                &vocab,
                Box::new(move |t| {
                    if let Some(c) = me.upgrade()
                        && preview
                        && c.current_id() == Some(id)
                    {
                        c.ui.send("ov:live", json!(t));
                    }
                }),
            )
        });
        // A script's dictation is for no window: no Mode, no text around a
        // cursor, nothing typed while talking. Only the style it asked for.
        let app = if capture.is_some() {
            None
        } else {
            self.native.active_app()
        };
        let session = Session::new(id, mode, app, None, live, 0.0);
        if local && !is_local(&settings) {
            // Automatic without a Gemini key: written on this PC.
            session.local.store(true, Ordering::SeqCst);
        }
        *session.app_mode.lock().unwrap() = match (&capture, forced) {
            (Some(c), _) => (!c.style.is_empty()).then(|| style_only(&c.style)),
            (None, Some(id)) => find_mode(&settings, id),
            (None, None) => prompts::mode_for(session.app.as_ref(), &settings.modes).cloned(),
        };
        let (max_seconds, silence_seconds) = match &capture {
            Some(c) => (c.max_seconds, c.silence_seconds),
            None => (
                settings.max_record_seconds.max(1) as u64,
                settings.silence_stop_seconds,
            ),
        };
        if let Some(c) = capture {
            *session.capture.lock().unwrap() = Some(c.tx);
        }
        let s = Arc::new(session);
        s.hands_free.store(hands_free, Ordering::SeqCst);
        if mode == "dictate"
            && !s.captured()
            && settings.field_context
            && near_cursor_allowed(s.app.as_ref())
        {
            // Before anything is typed, while the field is as the person left it.
            let n = self.native.clone();
            *s.near_read.lock().unwrap() = Some(rt::spawn_blocking(move || n.text_near_cursor()));
        }
        {
            let mut st = self.state.lock().unwrap();
            if st.current.is_some() {
                return;
            }
            st.current = Some(s.clone());
        }
        self.ui.show();
        self.ui.send(
            "ov:start",
            json!({ "id": id, "sounds": settings.sounds, "mode": mode, "handsFree": hands_free, "livePreview": settings.live_preview && settings.engine != "audio" && !local, "incognito": self.store.lock().unwrap().incognito() }),
        );
        match self.open_mic(&s, &settings) {
            Ok(m) => *s.mic.lock().unwrap() = Some(m),
            Err(message) => return self.on_mic_error(&s, &message),
        }
        self.spawn_mic_watch(&s);
        // Text that is shown first cannot be typed while talking, an Ask
        // Mode's question is not typed at all, and a brief is written from
        // the whole dictation at once.
        if mode == "dictate"
            && settings.stream_typing
            && !s.captured()
            && !asks_first(&s)
            && !asks_card(&s)
            && !writes_brief(&self.settings_in(&s))
        {
            self.spawn_streamer(&s);
        }
        if settings.mute_audio {
            // After the start chime has played.
            let me = self.me.clone();
            let weak = Arc::downgrade(&s);
            rt::spawn(async move {
                sleep(400).await;
                let (Some(c), Some(s)) = (me.upgrade(), weak.upgrade()) else {
                    return;
                };
                if c.current_id() == Some(s.id) && !s.cancelled() {
                    let n = c.native.clone();
                    let muted = rt::spawn_blocking(move || n.mute_speakers())
                        .await
                        .unwrap_or(false);
                    s.muted.store(muted, Ordering::SeqCst);
                    // Stopped while muting: undo at once.
                    if muted && c.current_id() != Some(s.id) {
                        c.restore_speakers(&s);
                    }
                }
            });
        }
        let me = self.me.clone();
        let max = Duration::from_secs(max_seconds);
        *s.timer.lock().unwrap() = Some(rt::spawn(async move {
            tokio::time::sleep(max).await;
            if let Some(c) = me.upgrade()
                && c.current_id() == Some(id)
            {
                // Out of the session first: stop() aborts the session's
                // timer, and that is this task.
                let current = c.state.lock().unwrap().current.clone();
                if let Some(s) = current {
                    s.timer.lock().unwrap().take();
                }
                c.stop().await;
            }
        }));
        if settings.pause_detection == "neural" && (silence_seconds > 0 || settings.stream_typing) {
            self.load_pause_detector(&s);
        }
        if silence_seconds > 0 {
            self.spawn_silence_watch(&s, silence_seconds);
        }
        self.notify();
    }

    /// Ends a hands-free recording that has gone quiet. Measured in the
    /// audio itself, so a stalled microphone is not mistaken for silence.
    /// Loads Silero off the async threads; frames already recorded are
    /// caught up on as soon as it is there. Without it, loudness decides.
    fn load_pause_detector(&self, s: &Arc<Session>) {
        let ai = self.ai.clone();
        let weak = Arc::downgrade(s);
        rt::spawn(async move {
            let Ok(Some(d)) = rt::spawn_blocking(move || ai.pause_detector()).await else {
                return;
            };
            if let Some(s) = weak.upgrade()
                && !s.audio_done.load(Ordering::SeqCst)
            {
                s.stream.lock().unwrap().vad = Some(d);
            }
        });
    }

    fn spawn_silence_watch(&self, s: &Arc<Session>, seconds: i64) {
        let me = self.me.clone();
        let weak = Arc::downgrade(s);
        rt::spawn(async move {
            loop {
                sleep(250).await;
                let (Some(c), Some(s)) = (me.upgrade(), weak.upgrade()) else {
                    return;
                };
                if s.cancelled()
                    || s.audio_done.load(Ordering::SeqCst)
                    || c.current_id() != Some(s.id)
                {
                    return;
                }
                if !s.hands_free.load(Ordering::SeqCst) {
                    continue;
                }
                let due = {
                    let chunks = s.chunks.lock().unwrap();
                    let mut st = s.stream.lock().unwrap();
                    add_frames(&chunks, &mut st);
                    quiet_too_long(&speech_frames(&st), seconds)
                };
                if due {
                    c.stop().await;
                    return;
                }
            }
        });
    }

    /// Opens the microphone for `s`: the first of the person's preferred
    /// microphones that is connected, else the one chosen in Settings.
    fn open_mic(&self, s: &Arc<Session>, settings: &Settings) -> Result<Box<dyn Mic>, String> {
        let device = if settings.mic_priority.is_empty() && settings.mic_device_id == "default" {
            "default".to_string()
        } else {
            mics::pick(
                &settings.mic_priority,
                &settings.mic_device_id,
                &self.native.input_names(),
            )
        };
        let weak = Arc::downgrade(s);
        let ui = self.ui.clone();
        let (me, id) = (self.me.clone(), s.id);
        self.native.start_mic(
            &device,
            Box::new(move |data| {
                if let Some(s) = weak.upgrade() {
                    s.on_chunk(data);
                }
            }),
            Box::new(move |rms| ui.send("ov:level", json!(rms))),
            Box::new(move || {
                if let Some(c) = me.upgrade() {
                    c.spawn(move |c| async move { c.switch_mic(id).await });
                }
            }),
        )
    }

    /// The microphone vanished or went quiet for good (unplugged, a Bluetooth
    /// headset that dropped): carry on with the next one, keeping what was
    /// recorded so far. After three tries, or if none opens, the dictation
    /// ends and what was heard is written.
    async fn switch_mic(&self, id: u64) {
        let s = match self.state.lock().unwrap().current.clone() {
            Some(s) if s.id == id && !s.cancelled() => s,
            _ => return,
        };
        if s.switching.swap(true, Ordering::SeqCst) {
            return;
        }
        let tries = s.switches.fetch_add(1, Ordering::SeqCst);
        // Let Windows settle its device list.
        sleep(400).await;
        let reopened = if tries < 3 {
            let (c, s2) = (self.arc(), s.clone());
            let settings = self.settings();
            rt::spawn_blocking(move || c.open_mic(&s2, &settings))
                .await
                .unwrap_or_else(|_| Err("Microphone failed".into()))
        } else {
            Err("The microphone keeps dropping out".into())
        };
        match reopened {
            Ok(m) => {
                // The old one is dropped (released) here.
                *s.mic.lock().unwrap() = Some(m);
                s.last_chunk.store(now_ms(), Ordering::SeqCst);
                s.switching.store(false, Ordering::SeqCst);
            }
            Err(_) => {
                s.switching.store(false, Ordering::SeqCst);
                if self.current_id() == Some(id) {
                    self.stop().await;
                    self.ui
                        .flash("warning", "The microphone was lost. Typed what was heard");
                }
            }
        }
    }

    /// Notices a microphone that stopped sending audio without saying so.
    fn spawn_mic_watch(&self, s: &Arc<Session>) {
        let me = self.me.clone();
        let weak = Arc::downgrade(s);
        rt::spawn(async move {
            loop {
                sleep(500).await;
                let (Some(c), Some(s)) = (me.upgrade(), weak.upgrade()) else {
                    return;
                };
                if s.cancelled()
                    || s.audio_done.load(Ordering::SeqCst)
                    || c.current_id() != Some(s.id)
                {
                    return;
                }
                if mic_stalled(s.last_chunk.load(Ordering::SeqCst), now_ms())
                    && !s.switching.load(Ordering::SeqCst)
                {
                    let id = s.id;
                    c.spawn(move |c| async move { c.switch_mic(id).await });
                }
            }
        });
    }

    /// Unmutes the speakers if this recording muted them.
    fn restore_speakers(&self, s: &Session) {
        if s.muted.swap(false, Ordering::SeqCst) {
            let n = self.native.clone();
            rt::spawn_blocking(move || n.unmute_speakers());
        }
    }

    fn on_mic_error(&self, s: &Arc<Session>, message: &str) {
        s.end_capture(message);
        self.restore_speakers(s);
        s.cancel.cancel();
        s.close_live();
        {
            let mut st = self.state.lock().unwrap();
            if st.current.as_ref().is_some_and(|c| c.id == s.id) {
                st.current = None;
            }
        }
        self.native.reset_hotkeys();
        self.ui.flash("error", message);
        self.notify();
    }

    /// Takes the next place in the insertion line. A place is free once every
    /// earlier place is free and its own session released it (or ended).
    fn reserve_slot(&self, s: &Session) {
        let (tx_turn, rx_turn) = oneshot::channel::<()>();
        let (tx_rel, rx_rel) = oneshot::channel::<()>();
        let (tx_done, rx_done) = oneshot::channel::<()>();
        let prev = self.state.lock().unwrap().queue_tail.replace(rx_done);
        rt::spawn(async move {
            if let Some(p) = prev {
                let _ = p.await;
            }
            let _ = tx_turn.send(());
            let _ = rx_rel.await;
            let _ = tx_done.send(());
        });
        *s.turn.lock().unwrap() = Some(rx_turn);
        *s.release.lock().unwrap() = Some(tx_rel);
        s.reserved.store(true, Ordering::SeqCst);
    }

    async fn wait_turn(s: &Session) {
        let t = s.turn.lock().unwrap().take();
        if let Some(rx) = t {
            let _ = rx.await;
        }
    }

    /// Keeps the recording in memory for Retry, except in incognito.
    fn remember_audio(&self, audio: LastAudio) {
        if !self.store.lock().unwrap().incognito() {
            self.state.lock().unwrap().last_audio = Some(audio);
        }
    }

    /// Incognito on or off. Turning it on also forgets the recording kept
    /// for Retry.
    pub fn set_incognito(&self, on: bool) {
        self.store.lock().unwrap().set_incognito(on);
        if on {
            self.state.lock().unwrap().last_audio = None;
        }
    }

    fn finish_session(&self, s: &Arc<Session>) {
        s.end_capture("No text: nothing was heard");
        self.restore_speakers(s);
        s.close_live();
        s.release();
        self.state
            .lock()
            .unwrap()
            .processing
            .retain(|p| p.id != s.id);
        self.notify();
    }

    pub async fn stop(&self) {
        self.stop_inner(true).await
    }

    /// Stop that came from the shortcut. The hotkey machine has already
    /// ended this dictation and may hold the start of the next one by now,
    /// so it is not reset: a reset here could leave that next recording
    /// running with no shortcut able to end it.
    pub async fn stop_from_hotkey(&self) {
        self.stop_inner(false).await
    }

    async fn stop_inner(&self, reset_hotkeys: bool) {
        let s = match self.state.lock().unwrap().current.take() {
            Some(s) => s,
            None => return,
        };
        self.restore_speakers(&s);
        if let Some(t) = s.timer.lock().unwrap().take() {
            t.abort();
        }
        if reset_hotkeys {
            self.native.reset_hotkeys();
        }
        self.state.lock().unwrap().processing.push(s.clone());
        if !s.reserved.load(Ordering::SeqCst) {
            self.reserve_slot(&s);
        }
        self.ui.send("ov:stop", json!({ "id": s.id }));
        self.ui.send(
            "ov:state",
            json!({ "state": "processing", "mode": s.mode() }),
        );
        self.notify();

        let mic = s.mic.lock().unwrap().take();
        if let Some(m) = mic {
            let h = rt::spawn_blocking(move || m.stop());
            *s.peak.lock().unwrap() =
                match tokio::time::timeout(Duration::from_millis(1500), h).await {
                    Ok(Ok(p)) => p,
                    _ => 1.0,
                };
        }
        s.audio_done.store(true, Ordering::SeqCst);
        // A phrase being typed right now finishes first.
        let streamer = s.streamer.lock().unwrap().take();
        if let Some(mut h) = streamer
            && tokio::time::timeout(Duration::from_secs(20), &mut h)
                .await
                .is_err()
        {
            h.abort();
        }
        if !s.cancelled() {
            let pcm = std::mem::take(&mut *s.chunks.lock().unwrap());
            if let Err(e) = self.process(&s, &pcm, false).await
                && !s.cancelled()
                && e.kind != Kind::Cancelled
            {
                if let Some(tx) = s.capture.lock().unwrap().take() {
                    let _ = tx.send(Err(e.message.clone()));
                }
                self.record_failure(&s, Some(&pcm), &e);
            }
        }
        self.finish_session(&s);
    }

    /// The text of a script's dictation goes back to it; History keeps it as
    /// any other, with nothing typed.
    #[allow(clippy::too_many_arguments)]
    fn hand_back(
        &self,
        s: &Arc<Session>,
        tx: oneshot::Sender<Result<String, String>>,
        text: String,
        live_text: &str,
        result: &Outcome,
        pcm: &[u8],
        started: Instant,
    ) -> Result<(), GeminiError> {
        let text = variables::plain(text.trim());
        let duration_ms = (pcm.len() / BYTES_PER_MS) as u64;
        let answer = text.clone();
        self.show_result("hide", "");
        self.note_timing(duration_ms, started, result.engine);
        let words = prompts::count_words(&text);
        {
            let mut store = self.store.lock().unwrap();
            store.add_stats(words, duration_ms);
            store.add_history(
                HistoryEntry {
                    status: if result.warning.is_some() {
                        "partial"
                    } else {
                        "ok"
                    }
                    .into(),
                    error: result.warning.clone().unwrap_or_default(),
                    mode: s.mode(),
                    app: CAPTURE_APP.into(),
                    raw: live_text.to_string(),
                    text,
                    words,
                    duration_ms,
                    engine: result.engine.into(),
                    style: Some(result.style.clone()),
                    ..Default::default()
                },
                Some(pcm),
            );
        }
        self.ui.event(UiEvent::History);
        // Last: the script may look at History as soon as it has the text.
        let _ = tx.send(Ok(answer));
        Ok(())
    }

    /// Saves a failed dictation (with its encrypted recording) and offers a retry.
    fn record_failure(&self, s: &Session, pcm: Option<&[u8]>, err: &GeminiError) {
        let message = if err.message.is_empty() {
            "Something went wrong".to_string()
        } else {
            err.message.clone()
        };
        if std::env::var_os("VOCALIS_VERBOSE").is_some() {
            eprintln!(
                "[vocalis] failed kind={:?} status={} message={}",
                err.kind, err.status, message
            );
        }
        let entry = HistoryEntry {
            status: "failed".into(),
            error: message.clone(),
            mode: s.mode(),
            app: friendly_name(s.app.as_ref()),
            raw: s.live_text.lock().unwrap().clone(),
            duration_ms: pcm.map(|p| (p.len() / BYTES_PER_MS) as u64).unwrap_or(0),
            ..Default::default()
        };
        let entry = self.store.lock().unwrap().add_history(entry, pcm);
        self.ui.event(UiEvent::History);
        if !self.is_recording() {
            self.ui.hide();
        }
        let can_retry = entry.as_ref().is_some_and(|e| e.has_audio) || self.has_last_audio();
        self.ui.event(UiEvent::Failed {
            entry,
            message,
            partial: false,
            can_retry,
        });
    }

    /// Pastes the last dictation again at the cursor of the app in front (Alt+Shift+Z).
    pub async fn paste_last_here(&self) {
        if self.is_recording() {
            return;
        }
        let text = self.state.lock().unwrap().last_text.clone();
        if text.is_empty() {
            self.ui.flash("info", "Nothing dictated yet");
            return;
        }
        let settings = self.settings();
        let n = self.native.clone();
        let method = if paste_only(n.active_app().as_ref()) {
            "paste".to_string()
        } else {
            settings.insert_method.clone()
        };
        let restore = settings.restore_clipboard;
        let how = rt::spawn_blocking(move || n.insert_text(&text, restore, &method))
            .await
            .unwrap_or("failed");
        if how == "failed" {
            self.ui.flash("error", "Could not paste here");
        }
    }

    pub fn cancel(&self, silent: bool) {
        let s = {
            let mut st = self.state.lock().unwrap();
            match st.current.take() {
                Some(s) => Some(s),
                None => st.processing.last().cloned(),
            }
        };
        let Some(s) = s else { return };
        s.cancel.cancel();
        s.end_capture("The dictation was cancelled");
        self.restore_speakers(&s);
        if let Some(t) = s.timer.lock().unwrap().take() {
            t.abort();
        }
        s.close_live();
        // A recording that is cancelled stops the microphone without waiting.
        let mic = s.mic.lock().unwrap().take();
        if let Some(m) = mic {
            rt::spawn_blocking(move || m.stop());
        }
        self.native.reset_hotkeys();
        self.ui.send("ov:cancel", json!({ "id": s.id }));
        if silent {
            self.ui.hide();
        } else {
            self.ui.flash("info", "Cancelled");
        }
        self.notify();
    }

    // ---------- processing ----------

    async fn process(
        &self,
        s: &Arc<Session>,
        pcm: &[u8],
        force_audio: bool,
    ) -> Result<(), GeminiError> {
        let started = Instant::now();
        let duration_ms = pcm.len() / BYTES_PER_MS;
        if duration_ms < MIN_SPEECH_MS {
            s.close_live();
            self.show_result("hide", "");
            return Ok(());
        }
        let streamed = !force_audio && {
            let st = s.stream.lock().unwrap();
            !st.typed.is_empty() || !st.pending.is_empty() || st.held.is_some()
        };
        let live_text = match (&s.live, force_audio) {
            (Some(l), false) => {
                // Already missing speech, or typed sentence by sentence from
                // the recording: no point waiting for the rest of the live text.
                let missed = streamed
                    || l.error().is_some()
                    || unheard_speech_ms(pcm, &l.activity()) >= UNHEARD_SPEECH_MS;
                let wait = if missed { 0 } else { 2500 };
                let text = l.finish(Duration::from_millis(wait)).await;
                let dropped = l.error().is_some();
                self.store.lock().unwrap().note_live(dropped);
                text
            }
            _ => String::new(),
        };
        let settings_at_stop = self.settings_in(s);
        let heard_at = Instant::now();
        let live_text = if is_local(&settings_at_stop) && streamed {
            // Written sentence by sentence on this PC: only the end is left,
            // and finish_streamed writes it.
            s.live_text.lock().unwrap().clone()
        } else if is_local(&settings_at_stop) {
            let job = LocalJob {
                model: crate::local::chosen(
                    &settings_at_stop.local_model,
                    &settings_at_stop.languages,
                )
                .to_string(),
                pcm: Arc::new(pcm.to_vec()),
                languages: settings_at_stop.languages.clone(),
                words: settings_at_stop.dictionary.clone(),
            };
            match self.ai.local_transcribe(job, s.cancel.clone()).await {
                Ok(t) => t,
                Err(_) if s.cancelled() => return Ok(()),
                Err(e) => return Err(GeminiError::new(&e, Kind::Api)),
            }
        } else {
            live_text
        };
        *s.live_text.lock().unwrap() = live_text.clone();
        let local_ms = heard_at.elapsed().as_millis();
        if s.cancelled() {
            return Ok(());
        }
        if is_local(&settings_at_stop) && live_text.is_empty() {
            // Nothing for the local engine means nothing to send anywhere:
            // the recording itself never leaves this PC.
            self.show_result("info", "No speech detected");
            return Ok(());
        }
        if streamed {
            self.remember_audio(LastAudio {
                pcm: Arc::new(pcm.to_vec()),
                mode: s.mode(),
                app: s.app.clone(),
            });
            return self.finish_streamed(s, pcm, &live_text).await;
        }
        if live_text.is_empty() && *s.peak.lock().unwrap() < SILENCE_PEAK {
            self.show_result("info", "No speech detected");
            return Ok(());
        }
        self.remember_audio(LastAudio {
            pcm: Arc::new(pcm.to_vec()),
            mode: s.mode(),
            app: s.app.clone(),
        });

        // "Scratch that": decided on the words heard, before any writing.
        if self.voice_command(s, &live_text).await {
            return Ok(());
        }
        // "Vocalis, …": what follows the name is the command.
        let settings_now = self.settings_in(s);
        // Already a command: the live typer saw the name in the first words.
        let inline = if s.mode() == "command" && settings_now.inline_commands {
            prompts::inline_command(&live_text)
        } else {
            None
        };
        let live_text = match inline.or_else(|| {
            inline_allowed(s, &settings_now)
                .then(|| prompts::inline_command(&live_text))
                .flatten()
        }) {
            Some(rest) => {
                self.to_inline_command(s);
                rest
            }
            None => live_text,
        };
        let thought_at = Instant::now();
        let Some(mut result) = self
            .transform_or_fall_back(s, pcm, &live_text, force_audio)
            .await?
        else {
            return Ok(());
        };
        let think_ms = thought_at.elapsed().as_millis();
        if s.cancelled() {
            return Ok(());
        }
        // Without a live transcript the name shows only in the written text.
        if inline_allowed(s, &settings_now)
            && let Some(rest) = prompts::inline_command(result.text.trim())
        {
            self.to_inline_command(s);
            result = self.transform(s, pcm, &rest, false).await?;
            if s.cancelled() {
                return Ok(());
            }
        }
        let text = result.text.trim().to_string();
        if std::env::var_os("VOCALIS_VERBOSE").is_some() {
            // Development trace: engine and errors only, never the words.
            eprintln!(
                "[vocalis] live+local={}ms write={}ms since stop={}ms engine={} language={} warning={:?} live_error={:?}",
                local_ms,
                think_ms,
                started.elapsed().as_millis(),
                result.engine,
                result.language,
                result.warning,
                s.live.as_ref().and_then(|l| l.error())
            );
        }
        if text.is_empty() {
            self.show_result("info", "No speech detected");
            return Ok(());
        }
        // Without a live transcript the command shows only in the written text.
        if live_text.trim().is_empty() && self.voice_command(s, &text).await {
            return Ok(());
        }
        let settings = self.settings_in(s);
        if let Some(tx) = s.capture.lock().unwrap().take() {
            return self.hand_back(s, tx, text, &live_text, &result, pcm, started);
        }
        let review = if asks_card(s) {
            Some(self.ask_card(s, &text, &settings).await)
        } else if asks_first(s) {
            Some(self.ask_first(s, &text).await)
        } else {
            None
        };
        let (text, how) = if let Some(review) = review {
            match review {
                Review::Insert(t) if !t.trim().is_empty() => {
                    let t = format!("{}{}", s.take_lead(&t), t.trim());
                    let how = self.deliver(s, &t, &settings, None).await;
                    (t, how)
                }
                Review::Copy(t) if !t.trim().is_empty() => {
                    let plain = variables::plain(t.trim());
                    {
                        let mut st = self.state.lock().unwrap();
                        st.last_text = plain.clone();
                        st.last_target = s.app.clone();
                    }
                    let n = self.native.clone();
                    let copied = rt::spawn_blocking(move || n.copy_text(&plain))
                        .await
                        .unwrap_or(false);
                    (t, Some(if copied { "copied-asked" } else { "failed" }))
                }
                // Dropped: nothing goes in, and History keeps what was said.
                _ => (text, Some("dropped")),
            }
        } else {
            let text = format!("{}{text}", s.take_lead(&text));
            let how = self.deliver(s, &text, &settings, None).await;
            (text, how)
        };
        if s.cancelled() {
            return Ok(());
        }
        let entered = self.press_enter_after(s, how, false).await;
        self.note_timing(duration_ms as u64, started, result.engine);
        // After Enter (a sent message) there is nothing to take back.
        let undo = if entered {
            Undo::None
        } else {
            undo_for(
                how,
                &as_inserted(&s.mode(), &settings, &text),
                is_pure_paste(s.focus_first.as_ref().or(s.app.as_ref()), &settings),
            )
        };
        let text = variables::plain(text.trim_start());
        let words = prompts::count_words(&text);
        let entry = {
            let mut store = self.store.lock().unwrap();
            store.add_stats(words, duration_ms as u64);
            if result.warning.is_none() && !result.language.is_empty() {
                store.note_language(&lang::clean_code(&result.language));
            }
            store.add_history(
                HistoryEntry {
                    status: if result.warning.is_some() {
                        "partial"
                    } else {
                        "ok"
                    }
                    .into(),
                    error: result.warning.clone().unwrap_or_default(),
                    mode: s.mode(),
                    app: friendly_name(s.app.as_ref()),
                    raw: live_text,
                    text,
                    words,
                    duration_ms: duration_ms as u64,
                    engine: result.engine.into(),
                    style: Some(result.style.clone()),
                    ..Default::default()
                },
                Some(pcm),
            )
        };
        // Known also when History keeps nothing (off, or incognito), so
        // Fix last and "scratch that" still work.
        self.state.lock().unwrap().last_insert = Some(LastInsert {
            id: entry.as_ref().map(|e| e.id.clone()).unwrap_or_default(),
            pid: s.app.as_ref().map(|a| a.pid).unwrap_or(0),
            how: how.unwrap_or("failed"),
            at: now_ms(),
            undo,
        });
        self.ui.event(UiEvent::History);
        match result.warning {
            Some(message) => {
                self.show_result("hide", "");
                let can_retry = entry.as_ref().is_some_and(|e| e.has_audio);
                self.ui.event(UiEvent::Failed {
                    entry,
                    message,
                    partial: true,
                    can_retry,
                });
            }
            None => self.show_delivered(how),
        }
        Ok(())
    }

    // ---------- sentence-by-sentence typing ----------

    fn dictation_opts(
        &self,
        s: &Session,
        settings: &Settings,
    ) -> (prompts::DictationOpts, Vec<String>) {
        let usual = if settings.languages.is_empty() {
            lang::usual_languages(&self.store.lock().unwrap().stats().languages)
        } else {
            vec![]
        };
        let style = style_of(settings);
        let opts = prompts::DictationOpts {
            style: if settings.cleanup {
                style
            } else {
                "verbatim".into()
            },
            output_language: settings.output_language.clone(),
            dictionary: settings.dictionary.clone(),
            pack_words: crate::terms::pack_words(&settings.dictionary, &settings.term_packs),
            corrections: settings.corrections.clone(),
            languages: settings.languages.clone(),
            usual: usual.clone(),
            app_name: friendly_name(s.app.as_ref()),
            from_audio: false,
            with_hint: false,
            detail: true,
            near_cursor: false,
            instructions: mode_instructions(s),
            bn_address: settings.bn_address.clone(),
            bn_form: settings.bn_form.clone(),
            english_words: settings.english_words.clone(),
            rising_end: false,
        };
        let expected = if settings.languages.is_empty() {
            usual
        } else {
            settings.languages.clone()
        };
        (opts, expected)
    }

    /// English words the recognizer wrote in Bengali (or another script's)
    /// letters go back to English letters. Any failure keeps the text.
    async fn english_in_latin(
        &self,
        s: &Session,
        text: &str,
        settings: &Settings,
        expected: &[String],
    ) -> String {
        let on = settings.output_language == "as-spoken" && settings.engine == "hybrid";
        if !on || !may_hold_english_in_native_script(text, expected) {
            return text.to_string();
        }
        let req = AiRequest {
            system: prompts::ENGLISH_IN_LATIN.to_string(),
            parts: vec![json!({ "text": prompts::dictation_user_text(text) })],
            thinking: "minimal",
            timeout: Duration::from_millis(6000),
            temperature: 0.0,
            detail: false,
        };
        match self
            .ask_ai(
                self.api_key(),
                settings.text_model.clone(),
                req,
                s.cancel.clone(),
            )
            .await
        {
            Ok(d) if english_rewrite_is_sane(text, &d.text) => {
                keep_native_digits(text, d.text.trim())
            }
            // English the recognizer spelled in Bengali letters. Cleanup still
            // judges the language: if this was not English after all, it says
            // so and the recording is checked.
            Ok(d) if english_spelled_in_native_script(text, &d.text) => d.text.trim().to_string(),
            _ => text.to_string(),
        }
    }

    /// Typing at the cursor is only safe while the app the dictation started
    /// in is still in front (Backspace must hit our own words).
    fn same_window(&self, s: &Session) -> bool {
        match (&s.app, self.native.active_app()) {
            (Some(a), Some(b)) => a.pid == b.pid,
            (None, _) => true,
            _ => false,
        }
    }

    /// Like `same_window`, but while the shortcut is held a Windows or
    /// PowerToys overlay that holding Win brings up (Shortcut Guide, Start)
    /// is sent away by putting the dictation's app back in front.
    fn back_in_window(&self, s: &Session) -> bool {
        if self.same_window(s) {
            return true;
        }
        let (Some(app), Some(now)) = (&s.app, self.native.active_app()) else {
            return false;
        };
        self.native.holding_keys()
            && KEY_OVERLAYS.contains(&now.process.as_str())
            && self.native.focus_app(app)
            && self.same_window(s)
    }

    /// Asks once, and again in parallel if the first answer is slow: Gemini
    /// now and then sits on one request for 20 s or more while a copy sent a
    /// few seconds later comes back at once. The first good answer wins.
    async fn ask_hedged(
        &self,
        model: String,
        req: AiRequest,
        cancel: Cancel,
    ) -> Result<Detail, GeminiError> {
        let first = self.ask_ai(self.api_key(), model.clone(), req.clone(), cancel.clone());
        tokio::pin!(first);
        tokio::select! {
            r = &mut first => return r,
            _ = sleep(HEDGE_MS) => {}
        }
        let second = self.ask_ai(self.api_key(), model, req, cancel);
        tokio::pin!(second);
        tokio::select! {
            r = &mut first => match r {
                Err(e) if e.kind != Kind::Cancelled => second.await,
                r => r,
            },
            r = &mut second => match r {
                Err(e) if e.kind != Kind::Cancelled => first.await,
                r => r,
            },
        }
    }

    /// Writes one stretch of the recording (a sentence) as text, cleaned up
    /// like a whole dictation. `continues`: an earlier part was written.
    async fn write_phrase(
        &self,
        s: &Session,
        clip: &[u8],
        continues: bool,
        settings: &Settings,
    ) -> Result<String, GeminiError> {
        if is_local(settings) {
            return self.write_phrase_here(s, clip, settings).await;
        }
        let (opts, _) = self.dictation_opts(s, settings);
        // Later parts follow text Vocalis typed itself, not the field as it was.
        let near = if continues {
            None
        } else {
            self.near_cursor(s).await
        };
        let o = prompts::DictationOpts {
            from_audio: true,
            with_hint: false,
            near_cursor: near.is_some(),
            // Each phrase is heard on its own: its own end says question or not.
            rising_end: settings.question_tone && crate::prosody::rises_at_end(clip),
            ..opts
        };
        // Only a note, not the text before: given that text, the model
        // sometimes writes it out again in place of this recording.
        let mut ask = AUDIO_INSTRUCTION.to_string();
        if continues {
            ask.push_str(
                " This recording is one part of a longer dictation: write only what is said in it, every word of it.",
            );
        }
        let req = AiRequest {
            system: prompts::dictation_system(&o),
            parts: with_near(&near, vec![wav_part(clip), json!({ "text": ask })]),
            thinking: "minimal",
            timeout: Duration::from_millis(20000),
            temperature: 0.1,
            detail: true,
        };
        let d = self
            .ask_hedged(settings.text_model.clone(), req, s.cancel.clone())
            .await?;
        Ok(self.finish(d.text.trim(), settings).await)
    }

    /// One sentence written on this PC while the person goes on talking. Only
    /// its text goes to the writing model for clean-up, as for a whole local
    /// dictation; when that fails, the sentence goes in as this PC heard it.
    async fn write_phrase_here(
        &self,
        s: &Session,
        clip: &[u8],
        settings: &Settings,
    ) -> Result<String, GeminiError> {
        let job = LocalJob {
            model: crate::local::chosen(&settings.local_model, &settings.languages).to_string(),
            pcm: Arc::new(clip.to_vec()),
            languages: settings.languages.clone(),
            words: settings.dictionary.clone(),
        };
        let heard = match self.ai.local_transcribe(job, s.cancel.clone()).await {
            Ok(t) => t.trim().to_string(),
            Err(e) if s.cancelled() => return Err(GeminiError::new(&e, Kind::Cancelled)),
            Err(e) => return Err(GeminiError::new(&e, Kind::Api)),
        };
        if heard.is_empty() {
            return Ok(heard);
        }
        {
            let mut all = s.live_text.lock().unwrap();
            if !all.is_empty() {
                all.push(' ');
            }
            all.push_str(&heard);
        }
        let writer = {
            let st = self.store.lock().unwrap();
            !st.api_key().is_empty()
                || providers::route(st.settings(), |p| st.provider_key(p).to_string(), false)
                    .is_some()
        };
        let needs_ai = settings.cleanup || settings.output_language != "as-spoken";
        if !needs_ai || !writer {
            return Ok(self.finish(&heard, settings).await);
        }
        let (opts, _) = self.dictation_opts(s, settings);
        let req = AiRequest {
            system: prompts::dictation_system(&opts),
            parts: vec![json!({ "text": prompts::dictation_user_text(&heard) })],
            thinking: "minimal",
            timeout: Duration::from_millis(15000),
            temperature: 0.1,
            detail: true,
        };
        let text = match self
            .ask_hedged(settings.text_model.clone(), req, s.cancel.clone())
            .await
        {
            Ok(d) if !d.text.trim().is_empty() => d.text.trim().to_string(),
            Err(e) if e.kind == Kind::Cancelled || s.cancelled() => return Err(e),
            _ => heard,
        };
        Ok(self.finish(&text, settings).await)
    }

    /// The last steps for every dictation: the person's corrections, spoken
    /// Bangla numbers written as digits, then snippets.
    async fn finish(&self, text: &str, settings: &Settings) -> String {
        let text = memory::apply_corrections(text, &settings.corrections);
        let text = crate::bn_itn::apply(
            &text,
            crate::bn_itn::Digits::from_setting(&settings.bn_numbers),
        );
        self.snippets(&text, settings).await
    }

    /// Replaces snippet phrases with their text and fills in the variables
    /// of the snippets that were said. The clipboard is read only when one
    /// of them uses `{clipboard}`, and it never leaves this PC.
    async fn snippets(&self, text: &str, settings: &Settings) -> String {
        let clipboard = if variables::needs_clipboard(text, &settings.snippets) {
            let n = self.native.clone();
            rt::spawn_blocking(move || n.clipboard_text())
                .await
                .unwrap_or_default()
        } else {
            String::new()
        };
        let vars = Vars {
            clock: Clock::now(),
            bangla: settings.bangla_dates,
            clipboard,
        };
        variables::apply_snippets_with_vars(text, &settings.snippets, &vars)
    }

    /// Types a written sentence at the cursor, or keeps it for the end when
    /// the app the dictation started in is no longer in front.
    async fn type_phrase(&self, s: &Session, text: String) {
        // A first sentence that may be a voice command or a macro's name
        // waits: typed live, it would already be in the app.
        let dictate = s.mode() == "dictate";
        let command = dictate
            && ((self.settings().voice_commands && crate::voice_commands::parse(&text).is_some())
                || crate::macros::find(self.store.lock().unwrap().macros(), &text).is_some());
        let text = {
            let mut st = s.stream.lock().unwrap();
            if command && st.typed.is_empty() && st.pending.is_empty() && st.held.is_none() {
                st.held = Some(text);
                return;
            }
            // More followed: the held sentence was words after all.
            match st.held.take() {
                Some(h) => format!("{h} {text}"),
                None => text,
            }
        };
        if s.stream.lock().unwrap().frozen || !self.back_in_window(s) {
            let mut st = s.stream.lock().unwrap();
            st.frozen = true;
            st.pending.push(text);
            return;
        }
        // Before the first sentence, see whether the field takes text at all.
        // If not, keep everything for the end, where it is copied instead.
        let first = !std::mem::replace(&mut s.stream.lock().unwrap().checked, true);
        if first && self.settings().typing_guard && self.field_check().await != FieldCheck::Ok {
            let mut st = s.stream.lock().unwrap();
            st.frozen = true;
            st.pending.push(text);
            return;
        }
        if !s.reserved.load(Ordering::SeqCst) {
            self.reserve_slot(s);
        }
        Self::wait_turn(s).await;
        if s.cancelled() {
            return;
        }
        let n = self.native.clone();
        let paste = paste_only(s.app.as_ref());
        let lead = s.take_lead(&text);
        let t = format!("{lead}{text} ");
        let risky = paste || text.contains(variables::CURSOR_MARK) || text.contains('\n');
        let ok = rt::spawn_blocking(move || n.type_live(&t, paste))
            .await
            .unwrap_or(false);
        let mut st = s.stream.lock().unwrap();
        st.unsure |= risky;
        st.marked |= text.contains(variables::CURSOR_MARK);
        if ok {
            st.pastes += usize::from(paste);
            st.lead += lead.len();
            st.typed.push(variables::plain(&text));
        } else {
            st.frozen = true;
            st.pending.push(text);
        }
    }

    /// While a dictation runs (held keys or hands-free), each sentence is
    /// typed once the speaker pauses after it: Vocalis finds the pause in its
    /// own recording and writes that stretch of audio, so a live transcript
    /// that stalls or falls behind cannot hold the typing up or lose words.
    fn spawn_streamer(&self, s: &Arc<Session>) {
        let me = self.me.clone();
        let weak = Arc::downgrade(s);
        let h = rt::spawn(async move {
            let mut retry_at: Option<Instant> = None;
            loop {
                sleep(150).await;
                let (Some(c), Some(s)) = (me.upgrade(), weak.upgrade()) else {
                    return;
                };
                // Once the recording stops, the rest is written by `process`.
                if s.cancelled()
                    || s.audio_done.load(Ordering::SeqCst)
                    || c.current_id() != Some(s.id)
                {
                    return;
                }
                if s.mode() != "dictate" || retry_at.is_some_and(|t| Instant::now() < t) {
                    continue;
                }
                let found = {
                    let chunks = s.chunks.lock().unwrap();
                    let mut st = s.stream.lock().unwrap();
                    add_frames(&chunks, &mut st);
                    let from = st.scan.max(st.cursor / FRAME_BYTES);
                    phrase_end_in(&speech_frames(&st), &st.frames, from)
                        .map(|end| (end, chunks[st.cursor..end * FRAME_BYTES].to_vec()))
                };
                let Some((end, clip)) = found else { continue };
                let settings = c.settings_in(&s);
                let continues = s.stream.lock().unwrap().cursor > 0;
                let text = match c.write_phrase(&s, &clip, continues, &settings).await {
                    Ok(t) => t,
                    Err(e) if e.kind == Kind::Cancelled || s.cancelled() => return,
                    Err(_) => {
                        // Try again a little later; this stretch stays in the
                        // next sentence, or in the end of the dictation.
                        retry_at = Some(Instant::now() + Duration::from_secs(1));
                        continue;
                    }
                };
                retry_at = None;
                // "Vocalis, …" as the first words: a command, never typed.
                if !continues
                    && inline_allowed(&s, &settings)
                    && prompts::starts_with_wake_word(&text)
                {
                    c.to_inline_command(&s);
                    continue;
                }
                {
                    let mut st = s.stream.lock().unwrap();
                    st.scan = end;
                    // Nothing understood: the stretch goes with the next
                    // one, which gives it more to go on.
                    if !text.is_empty() {
                        st.cursor = end * FRAME_BYTES;
                    }
                }
                if !text.is_empty() {
                    c.type_phrase(&s, text).await;
                }
            }
        });
        *s.streamer.lock().unwrap() = Some(h);
    }

    /// End of a dictation typed sentence by sentence: the last stretch of
    /// the recording is written and typed, and the dictation is saved.
    async fn finish_streamed(
        &self,
        s: &Arc<Session>,
        pcm: &[u8],
        live_text: &str,
    ) -> Result<(), GeminiError> {
        let started = Instant::now();
        let settings = self.settings_in(s);
        let (cursor, typed, pending, frozen, lead) = {
            let st = s.stream.lock().unwrap();
            (
                st.cursor,
                st.typed.clone(),
                st.held
                    .iter()
                    .chain(&st.pending)
                    .cloned()
                    .collect::<Vec<_>>(),
                st.frozen,
                st.lead,
            )
        };
        let tail = pcm.get(cursor..).unwrap_or(&[]);
        let threshold = speech_threshold(&frame_rms(pcm));
        let speech = frame_rms(tail).iter().filter(|&&r| r >= threshold).count();
        let mut warning = None;
        let rest = if speech >= 6 {
            match self.write_phrase(s, tail, cursor > 0, &settings).await {
                Ok(t) => t,
                Err(e) if e.kind == Kind::Cancelled || s.cancelled() => return Ok(()),
                Err(e) => {
                    warning = Some(format!(
                        "{}. The end of the dictation was not typed",
                        e.message
                    ));
                    String::new()
                }
            }
        } else {
            String::new()
        };
        if s.cancelled() {
            return Ok(());
        }
        let end: Vec<String> = pending
            .into_iter()
            .chain((!rest.is_empty()).then_some(rest))
            .collect();
        let end_text = end.join(" ");
        // Nothing typed yet: the end is the first text, and may need a space.
        let end_text = if end_text.is_empty() {
            end_text
        } else {
            format!("{}{end_text}", s.take_lead(&end_text))
        };
        // The end of the dictation exactly as it goes in, and whether it is
        // a plain typed run that Backspace can take back.
        // Nothing left to type is nothing typed: not even the trailing space
        // (#129, or Fix last would erase one character too many).
        let mut end_inserted = if end_text.is_empty() {
            String::new()
        } else {
            as_inserted(&s.mode(), &settings, &end_text)
        };
        // Only a command, and nothing of it typed while talking.
        if typed.is_empty() && self.voice_command(s, &end_text).await {
            return Ok(());
        }
        let mut end_risky = false;
        let how = if end_text.is_empty() {
            s.release();
            Some("typed")
        } else if frozen {
            self.deliver(s, &end_text, &settings, None).await
        } else {
            Self::wait_turn(s).await;
            let t = if settings.trailing_space {
                format!("{end_text} ")
            } else {
                end_text.clone()
            };
            let n = self.native.clone();
            let paste = paste_only(s.app.as_ref());
            let shown = t.clone();
            let ok = self.same_window(s)
                && rt::spawn_blocking(move || n.type_live(&t, paste))
                    .await
                    .unwrap_or(false);
            if ok {
                end_inserted = shown;
                end_risky = paste;
                s.release();
                Some("typed")
            } else {
                self.deliver(s, &end_text, &settings, None).await
            }
        };
        if s.cancelled() {
            return Ok(());
        }
        let text = variables::plain(
            typed
                .iter()
                .map(String::as_str)
                .chain((!end_text.is_empty()).then_some(end_text.as_str()))
                .collect::<Vec<_>>()
                .join(" ")
                .trim_start(),
        );
        let engine = "stream";
        let something_in = !typed.is_empty() || !end_text.is_empty();
        // Sentences typed while talking each end with a space; the end of the
        // dictation, typed here, has none in a Mode that presses Enter.
        let space_typed = end_text.is_empty() && !typed.is_empty();
        let entered = something_in && self.press_enter_after(s, how, space_typed).await;
        let undo = if entered {
            Undo::None
        } else {
            let (stream_unsure, pastes, marked) = {
                let st = s.stream.lock().unwrap();
                (st.unsure, st.pastes, st.marked)
            };
            let unsure = stream_unsure
                || frozen
                || end_risky
                || end_inserted.contains(variables::CURSOR_MARK);
            let total = lead
                + typed.iter().map(|p| p.chars().count() + 1).sum::<usize>()
                + end_inserted.chars().count();
            // In an app that only takes pastes (Notepad) each paste is one
            // Ctrl+Z, so a dictation that went in as one paste, and nothing
            // else, can be taken back. Several pastes are not (#102).
            let inserts = typed.len() + usize::from(!end_text.is_empty());
            let one_paste = inserts == 1
                && pastes + usize::from(end_risky) == 1
                && !frozen
                && !marked
                && !end_inserted.contains(variables::CURSOR_MARK);
            if how != Some("typed") || total == 0 {
                Undo::None
            } else if one_paste {
                Undo::CtrlZ
            } else if unsure || end_inserted.contains('\n') {
                Undo::None
            } else {
                Undo::Keys(total)
            }
        };
        {
            let mut st = self.state.lock().unwrap();
            st.last_text = text.clone();
            st.last_target = s.focus_first.clone().or_else(|| s.app.clone());
        }
        let words = prompts::count_words(&text);
        let duration_ms = (pcm.len() / BYTES_PER_MS) as u64;
        self.note_timing(duration_ms, started, engine);
        let entry = {
            let mut store = self.store.lock().unwrap();
            store.add_stats(words, duration_ms);
            store.add_history(
                HistoryEntry {
                    status: if warning.is_some() { "partial" } else { "ok" }.into(),
                    error: warning.clone().unwrap_or_default(),
                    mode: s.mode(),
                    app: friendly_name(s.app.as_ref()),
                    raw: if is_local(&settings) {
                        s.live_text.lock().unwrap().clone()
                    } else {
                        live_text.to_string()
                    },
                    text,
                    words,
                    duration_ms,
                    engine: engine.into(),
                    style: Some(style_of(&settings)),
                    ..Default::default()
                },
                Some(pcm),
            )
        };
        // Known also when History keeps nothing (off, or incognito), so
        // Fix last and "scratch that" still work.
        self.state.lock().unwrap().last_insert = Some(LastInsert {
            id: entry.as_ref().map(|e| e.id.clone()).unwrap_or_default(),
            pid: s.app.as_ref().map(|a| a.pid).unwrap_or(0),
            how: how.unwrap_or("failed"),
            at: now_ms(),
            undo,
        });
        self.ui.event(UiEvent::History);
        match warning {
            Some(message) => {
                self.show_result("hide", "");
                let can_retry = entry.as_ref().is_some_and(|e| e.has_audio);
                self.ui.event(UiEvent::Failed {
                    entry,
                    message,
                    partial: true,
                    can_retry,
                });
            }
            None => self.show_delivered(how),
        }
        Ok(())
    }

    /// Speech -> final text (no side effects besides reading the selection in command mode).
    /// Automatic: Gemini first; when it cannot be reached, is out of quota,
    /// refuses the key, fails on its side or has not answered within
    /// [`AUTO_PATIENCE`], the same recording is written on this PC instead.
    /// Nothing is sent anywhere else. None: the local model heard nothing.
    async fn transform_or_fall_back(
        &self,
        s: &Arc<Session>,
        pcm: &[u8],
        live_text: &str,
        force_audio: bool,
    ) -> Result<Option<Outcome>, GeminiError> {
        let settings = self.settings_in(s);
        let model = crate::local::chosen(&settings.local_model, &settings.languages);
        let auto =
            settings.speech_engine == "auto" && s.mode() == "dictate" && self.ai.local_ready(model);
        if !auto {
            return self
                .transform(s, pcm, live_text, force_audio)
                .await
                .map(Some);
        }
        let gemini = self.transform(s, pcm, live_text, force_audio);
        let why = match tokio::time::timeout(AUTO_PATIENCE, gemini).await {
            // Only the clean-up failed and the raw live text came back: the
            // local model writes it as well, without the live stream's slips.
            Ok(Ok(r)) => match s.fault.lock().unwrap().take() {
                Some(e) if falls_back(&e) && !s.cancelled() => e.kind,
                _ => return Ok(Some(r)),
            },
            Ok(Err(e)) if s.cancelled() || !falls_back(&e) => return Err(e),
            Ok(Err(e)) => e.kind,
            // Dropping the request stops it.
            Err(_) => Kind::Timeout,
        };
        // Without Gemini there is no point waiting for it to tidy the text.
        if matches!(why, Kind::Network | Kind::Timeout) {
            s.offline.store(true, Ordering::SeqCst);
        }
        s.local.store(true, Ordering::SeqCst);
        let job = LocalJob {
            model: model.to_string(),
            pcm: Arc::new(pcm.to_vec()),
            languages: settings.languages.clone(),
            words: settings.dictionary.clone(),
        };
        let heard = match self.ai.local_transcribe(job, s.cancel.clone()).await {
            Ok(t) => t,
            Err(_) if s.cancelled() => return Ok(None),
            Err(e) => return Err(GeminiError::new(&e, Kind::Api)),
        };
        *s.live_text.lock().unwrap() = heard.clone();
        if heard.trim().is_empty() {
            self.show_result("info", "No speech detected");
            return Ok(None);
        }
        let mut r = self.transform(s, pcm, &heard, false).await?;
        r.engine = "local-fallback";
        Ok(Some(r))
    }

    async fn transform(
        &self,
        s: &Arc<Session>,
        pcm: &[u8],
        live_text: &str,
        force_audio: bool,
    ) -> Result<Outcome, GeminiError> {
        let settings = self.settings_in(s);
        let app_name = friendly_name(s.app.as_ref());
        if s.mode() == "command" {
            // Read the selection only when every earlier dictation has been
            // typed, so our Ctrl+C can never interleave with their typing.
            Self::wait_turn(s).await;
            let terminal = s
                .app
                .as_ref()
                .is_some_and(|a| compat::is_terminal(&a.process));
            let selection = if terminal {
                String::new()
            } else {
                let n = self.native.clone();
                rt::spawn_blocking(move || n.capture_selection())
                    .await
                    .unwrap_or_default()
            };
            if s.cancelled() {
                return Ok(Outcome {
                    text: String::new(),
                    language: String::new(),
                    engine: "",
                    warning: None,
                    style: "command".into(),
                });
            }
            let (text, engine) = self
                .run_command(s, pcm, live_text, &selection, &settings, &app_name)
                .await?;
            return Ok(Outcome {
                text,
                language: String::new(),
                engine,
                warning: None,
                style: "command".into(),
            });
        }
        let style = style_of(&settings);
        let mut r = self
            .run_dictation(s, pcm, live_text, &settings, &style, &app_name, force_audio)
            .await?;
        r.text = self.finish(&r.text, &settings).await;
        r.style = style;
        Ok(r)
    }

    /// Speech -> clean text. Hybrid (default):
    ///  1. If the live transcript is in a script that does not fit the
    ///     speaker's languages, Gemini listens to the recording (transcript as a hint).
    ///  2. Otherwise the transcript is cleaned up; the model also says which
    ///     language was spoken and whether the transcript looks like the wrong
    ///     language. If it does, Gemini listens to the recording.
    ///  3. If the live stream broke during recording, its transcript may be
    ///     missing the end, so the recording is used.
    ///
    /// Any AI failure falls back to the raw transcript, marked for retry.
    #[allow(clippy::too_many_arguments)]
    async fn run_dictation(
        &self,
        s: &Arc<Session>,
        pcm: &[u8],
        live_text: &str,
        settings: &Settings,
        style: &str,
        app_name: &str,
        force_audio: bool,
    ) -> Result<Outcome, GeminiError> {
        let key = self.api_key();
        let near = self.near_cursor(s).await;
        let usual = if settings.languages.is_empty() {
            lang::usual_languages(&self.store.lock().unwrap().stats().languages)
        } else {
            vec![]
        };
        let opts = prompts::DictationOpts {
            style: if settings.cleanup {
                style.to_string()
            } else {
                "verbatim".into()
            },
            output_language: settings.output_language.clone(),
            dictionary: settings.dictionary.clone(),
            pack_words: crate::terms::pack_words(&settings.dictionary, &settings.term_packs),
            corrections: settings.corrections.clone(),
            languages: settings.languages.clone(),
            usual: usual.clone(),
            app_name: app_name.to_string(),
            from_audio: false,
            with_hint: false,
            detail: true,
            near_cursor: near.is_some(),
            instructions: mode_instructions(s),
            bn_address: settings.bn_address.clone(),
            bn_form: settings.bn_form.clone(),
            english_words: settings.english_words.clone(),
            rising_end: settings.question_tone && crate::prosody::rises_at_end(pcm),
        };
        let ask = |o: prompts::DictationOpts, parts: Vec<Value>, timeout_ms: u64| {
            let req = AiRequest {
                system: prompts::dictation_system(&o),
                parts: with_near(&near, parts),
                thinking: "minimal",
                timeout: Duration::from_millis(timeout_ms),
                temperature: 0.1,
                detail: true,
            };
            self.ask_ai(
                key.clone(),
                settings.text_model.clone(),
                req,
                s.cancel.clone(),
            )
        };
        let listen = |hint: &str, timeout_ms: u64| {
            let o = prompts::DictationOpts {
                from_audio: true,
                with_hint: !hint.is_empty(),
                ..opts.clone()
            };
            let parts = if hint.is_empty() {
                vec![wav_part(pcm), json!({ "text": AUDIO_INSTRUCTION })]
            } else {
                vec![
                    wav_part(pcm),
                    json!({ "text": prompts::dictation_user_text(hint) }),
                    json!({ "text": AUDIO_INSTRUCTION }),
                ]
            };
            ask(o, parts, timeout_ms)
        };
        let mixed = std::sync::OnceLock::<String>::new();
        let cleanup = || {
            ask(
                opts.clone(),
                vec![
                    json!({ "text": prompts::dictation_user_text(mixed.get().map(String::as_str).unwrap_or(live_text)) }),
                ],
                15000,
            )
        };
        let out = |d: Detail, engine: &'static str| Outcome {
            text: d.text,
            language: d.language,
            engine,
            warning: None,
            style: String::new(),
        };
        let raw_with_warning = |e: &GeminiError| {
            *s.fault.lock().unwrap() = Some(e.clone());
            Outcome {
                text: live_text.to_string(),
                language: String::new(),
                engine: "live",
                warning: Some(format!("{}. Inserted the raw transcript", e.message)),
                style: String::new(),
            }
        };
        let rethrow = |e: GeminiError| -> Result<GeminiError, GeminiError> {
            if e.kind == Kind::Cancelled || s.cancelled() {
                Err(e)
            } else {
                Ok(e)
            }
        };

        let needs_ai = settings.cleanup || settings.output_language != "as-spoken";
        // A live stream that failed, or one that stopped listening for a
        // while (the recording has speech it never heard), is incomplete:
        // the recording decides.
        let live_broken = s.live.as_ref().is_some_and(|l| {
            l.error().is_some() || unheard_speech_ms(pcm, &l.activity()) >= UNHEARD_SPEECH_MS
        });

        if is_local(settings) {
            let writer = {
                let st = self.store.lock().unwrap();
                !st.api_key().is_empty()
                    || providers::route(st.settings(), |p| st.provider_key(p).to_string(), false)
                        .is_some()
            };
            let raw = Outcome {
                text: live_text.to_string(),
                language: String::new(),
                engine: "local",
                warning: None,
                style: String::new(),
            };
            if !needs_ai || !writer {
                return Ok(raw);
            }
            return match cleanup().await {
                Ok(d) => Ok(out(d, "local")),
                Err(e) => {
                    let e = rethrow(e)?;
                    Ok(Outcome {
                        warning: Some(format!("{}. Inserted the raw transcript", e.message)),
                        ..raw
                    })
                }
            };
        }
        if !force_audio
            && !live_text.is_empty()
            && !live_broken
            && (settings.engine == "live-raw" || !needs_ai)
        {
            return Ok(Outcome {
                text: live_text.to_string(),
                language: String::new(),
                engine: "live",
                warning: None,
                style: String::new(),
            });
        }
        if !force_audio && !live_text.is_empty() && !live_broken && settings.engine == "hybrid" {
            // Without a chosen list, the languages learned from past dictations
            // stand in, so a Bengali speaker is not rechecked every time.
            let expected = if settings.languages.is_empty() {
                &usual
            } else {
                &settings.languages
            };
            if !lang::needs_audio_check(live_text, expected) {
                let _ = mixed.set(
                    self.english_in_latin(s, live_text, settings, expected)
                        .await,
                );
            }
            if lang::needs_audio_check(live_text, expected) {
                match listen(live_text, 20000).await {
                    Ok(d) => return Ok(out(d, "audio-check")),
                    Err(e) => {
                        rethrow(e)?;
                    }
                }
                return match cleanup().await {
                    Ok(d) => Ok(out(d, "hybrid")),
                    Err(e) => Ok(raw_with_warning(&rethrow(e)?)),
                };
            }
            let r = match cleanup().await {
                Ok(d) => d,
                Err(e) => return Ok(raw_with_warning(&rethrow(e)?)),
            };
            if !r.wrong_language {
                return Ok(out(r, "hybrid"));
            }
            return match listen(live_text, 20000).await {
                Ok(d) => Ok(out(d, "audio-check")),
                Err(e) => {
                    rethrow(e)?;
                    Ok(out(r, "hybrid"))
                }
            };
        }
        // Audio path: engine "audio", a retry, an empty transcript, or a live
        // stream that broke or missed part of the speech.
        match listen(if live_broken { live_text } else { "" }, 45000).await {
            Ok(d) => Ok(out(d, "audio")),
            Err(e) => {
                let mut e = rethrow(e)?;
                if !live_text.is_empty() {
                    return Ok(raw_with_warning(&e));
                }
                if let Some(le) = s.live.as_ref().and_then(|l| l.error()) {
                    e.message = format!("{} (live: {le})", e.message);
                }
                Err(e)
            }
        }
    }

    async fn run_command(
        &self,
        s: &Arc<Session>,
        pcm: &[u8],
        live_text: &str,
        selection: &str,
        settings: &Settings,
        app_name: &str,
    ) -> Result<(String, &'static str), GeminiError> {
        let from_audio = live_text.is_empty();
        let parts = if from_audio {
            vec![
                wav_part(pcm),
                json!({ "text": prompts::command_user_text(None, selection) }),
            ]
        } else {
            vec![json!({ "text": prompts::command_user_text(Some(live_text), selection) })]
        };
        let req = AiRequest {
            system: prompts::command_system(app_name, &settings.dictionary, from_audio),
            parts,
            thinking: "low",
            timeout: Duration::from_millis(45000),
            temperature: 0.4,
            detail: false,
        };
        let d = self
            .ask_ai(
                self.api_key(),
                settings.text_model.clone(),
                req,
                s.cancel.clone(),
            )
            .await?;
        Ok((d.text, if from_audio { "audio" } else { "hybrid" }))
    }

    /// Types at the cursor once every earlier dictation has been typed.
    /// `undo_first` runs at the last moment; if it returns true, Ctrl+Z is
    /// sent first (inside the same turn, so it can only undo our own last paste).
    async fn deliver(
        &self,
        s: &Arc<Session>,
        text: &str,
        settings: &Settings,
        undo_first: Option<&(dyn Fn() -> bool + Send + Sync)>,
    ) -> Option<&'static str> {
        let insert = as_inserted(&s.mode(), settings, text);
        if !s.reserved.load(Ordering::SeqCst) {
            self.reserve_slot(s);
        }
        Self::wait_turn(s).await;
        // Never type while the person holds keys (for example the shortcut of
        // their next dictation): injected text would combine with them.
        let t0 = Instant::now();
        while self.native.holding_keys() && !s.cancelled() && t0.elapsed() < Duration::from_secs(30)
        {
            sleep(40).await;
        }
        if s.cancelled() {
            s.release();
            return None;
        }
        if let Some(f) = &s.focus_first
            && self.native.focus_app(f)
        {
            sleep(150).await;
        }
        // Typing safety guard: never type into nothing or into a password field.
        let check = if settings.typing_guard {
            self.field_check().await
        } else {
            FieldCheck::Ok
        };
        if check != FieldCheck::Ok {
            let plain = variables::plain(text);
            {
                let mut st = self.state.lock().unwrap();
                st.last_text = plain.clone();
                st.last_target = s.focus_first.clone().or_else(|| s.app.clone());
            }
            let how = if check == FieldCheck::NoTextBox {
                let n = self.native.clone();
                let copied = rt::spawn_blocking(move || n.copy_text(&plain))
                    .await
                    .unwrap_or(false);
                if copied { "copied" } else { "failed" }
            } else {
                "held"
            };
            s.release();
            return Some(how);
        }
        if let Some(u) = undo_first
            && u()
        {
            self.native.undo();
            sleep(80).await;
        }
        {
            let mut st = self.state.lock().unwrap();
            st.last_text = variables::plain(text);
            st.last_target = s.focus_first.clone().or_else(|| s.app.clone());
        }
        let n = self.native.clone();
        let target = s.focus_first.as_ref().or(s.app.as_ref());
        let method = if paste_only(target) {
            "paste".to_string()
        } else {
            settings.insert_method.clone()
        };
        let restore = settings.restore_clipboard;
        let how = rt::spawn_blocking(move || n.insert_text(&insert, restore, &method))
            .await
            .unwrap_or("failed");
        s.release();
        Some(how)
    }

    /// The text around the cursor read when the dictation started, if the
    /// setting is on and it came back in time. Read once per dictation.
    async fn near_cursor(&self, s: &Session) -> Option<NearCursor> {
        let pending = s.near_read.lock().unwrap().take();
        if let Some(h) = pending {
            let near = rt::spawn(async move {
                tokio::time::timeout(NEAR_CURSOR_WAIT, h)
                    .await
                    .ok()
                    .and_then(Result::ok)
                    .flatten()
            })
            .await
            .ok()
            .flatten()
            .filter(|n| !n.before.trim().is_empty() || !n.after.trim().is_empty());
            *s.near.lock().unwrap() = near;
        }
        s.near.lock().unwrap().clone()
    }

    async fn field_check(&self) -> FieldCheck {
        let n = self.native.clone();
        rt::spawn_blocking(move || n.field_check())
            .await
            .unwrap_or_default()
    }

    /// Shows the text in the "ask first" window and waits for the answer.
    /// The words wait their turn first, so an earlier dictation goes in
    /// before this one is shown.
    async fn ask_first(&self, s: &Arc<Session>, text: &str) -> Review {
        if !s.reserved.load(Ordering::SeqCst) {
            self.reserve_slot(s);
        }
        Self::wait_turn(s).await;
        if s.cancelled() {
            s.release();
            return Review::Discard;
        }
        let (tx, rx) = oneshot::channel();
        let replaced = self.state.lock().unwrap().review.replace((s.id, tx));
        if let Some((_, old)) = replaced {
            let _ = old.send(Review::Discard);
        }
        if !self.is_recording() {
            self.ui.hide();
        }
        let app = friendly_name(s.app.as_ref());
        let (mode, sends) = s
            .app_mode
            .lock()
            .unwrap()
            .as_ref()
            .map(|m| (m.name.clone(), m.press_enter))
            .unwrap_or_default();
        self.ui.review(Some(
            json!({ "id": s.id, "text": text, "app": app, "mode": mode, "sends": sends }),
        ));
        // `answered`: the person chose in the window, which had the keyboard.
        let (answer, answered) = tokio::select! {
            r = rx => match r {
                Ok(a) => (a, true),
                Err(_) => (Review::Discard, false),
            },
            _ = s.cancel.cancelled() => (Review::Discard, false),
            _ = tokio::time::sleep(REVIEW_WAIT) => (Review::Discard, false),
        };
        // Closed unless a newer dictation's text is in the window now.
        let close = {
            let mut st = self.state.lock().unwrap();
            match &st.review {
                Some((id, _)) if *id != s.id => false,
                _ => {
                    st.review = None;
                    true
                }
            }
        };
        if close {
            self.ui.review(None);
        }
        // Back in the app the person dictated in, before typing, and so the
        // keyboard is not left with a hidden window after Copy or Drop.
        if answered
            && let Some(app) = &s.app
            && self.native.focus_app(app)
        {
            sleep(150).await;
        }
        // `deliver` takes the turn, already given, and frees it.
        if !matches!(&answer, Review::Insert(t) if !t.trim().is_empty()) {
            s.release();
        }
        answer
    }

    /// An Ask Mode: shows the question in the card at once, asks Gemini with
    /// Google Search, shows the answer there and waits for the person: Type
    /// it, Copy, or Close. Nothing is typed unless they choose Type it.
    async fn ask_card(&self, s: &Arc<Session>, question: &str, settings: &Settings) -> Review {
        if !s.reserved.load(Ordering::SeqCst) {
            self.reserve_slot(s);
        }
        Self::wait_turn(s).await;
        if s.cancelled() {
            s.release();
            return Review::Discard;
        }
        let (tx, mut rx) = oneshot::channel();
        let replaced = self.state.lock().unwrap().review.replace((s.id, tx));
        if let Some((_, old)) = replaced {
            let _ = old.send(Review::Discard);
        }
        if !self.is_recording() {
            self.ui.hide();
        }
        let app = friendly_name(s.app.as_ref());
        let mode = s
            .app_mode
            .lock()
            .unwrap()
            .as_ref()
            .map(|m| m.name.clone())
            .unwrap_or_default();
        let base =
            json!({ "id": s.id, "kind": "ask", "question": question, "app": app, "mode": mode });
        let mut view = base.clone();
        view["loading"] = json!(true);
        self.ui.review(Some(view));
        let mut answer = std::pin::pin!(self.answer_question(
            settings.text_model.clone(),
            question.to_string(),
            s.cancel.clone(),
        ));
        let deadline = tokio::time::sleep(REVIEW_WAIT);
        tokio::pin!(deadline);
        let mut answered_ai = false;
        let (choice, answered) = loop {
            tokio::select! {
                r = &mut answer, if !answered_ai => {
                    answered_ai = true;
                    let mut v = base.clone();
                    match r {
                        Ok((a, searched)) => {
                            v["answer"] = json!(a.text);
                            v["searched"] = json!(searched);
                            v["sources"] = json!(a.sources.iter().map(|(t, u)| json!({ "title": t, "url": u })).collect::<Vec<_>>());
                        }
                        Err(e) => v["error"] = json!(e.message),
                    }
                    let ours = matches!(&self.state.lock().unwrap().review, Some((id, _)) if *id == s.id);
                    if ours {
                        self.ui.review(Some(v));
                    }
                }
                r = &mut rx => break match r {
                    Ok(a) => (a, true),
                    Err(_) => (Review::Discard, false),
                },
                _ = s.cancel.cancelled() => break (Review::Discard, false),
                _ = &mut deadline => break (Review::Discard, false),
            }
        };
        let close = {
            let mut st = self.state.lock().unwrap();
            match &st.review {
                Some((id, _)) if *id != s.id => false,
                _ => {
                    st.review = None;
                    true
                }
            }
        };
        if close {
            self.ui.review(None);
        }
        if answered
            && let Some(app) = &s.app
            && self.native.focus_app(app)
        {
            sleep(150).await;
        }
        if !matches!(&choice, Review::Insert(t) if !t.trim().is_empty()) {
            s.release();
        }
        choice
    }

    /// Asks with Google Search on each saved key in turn, the one in use
    /// first; Search has a daily limit of its own on free keys. When every key
    /// is out of it (or refused), asks once more without Search. The key
    /// dictation uses is not changed. Returns the answer and whether it used
    /// Search.
    async fn answer_question(
        &self,
        model: String,
        question: String,
        cancel: Cancel,
    ) -> Result<(gemini::Answer, bool), GeminiError> {
        let keys = self.store.lock().unwrap().api_keys_in_turn();
        let Some(first) = keys.first().cloned() else {
            return Err(GeminiError::new(
                "Add your Gemini API key in Settings",
                Kind::Auth,
            ));
        };
        let mut last = None;
        for key in keys {
            match self
                .ai
                .answer(key, model.clone(), question.clone(), true, cancel.clone())
                .await
            {
                Ok(a) => return Ok((a, true)),
                Err(e) if matches!(e.kind, Kind::Quota | Kind::Auth) && !cancel.is_cancelled() => {
                    last = Some(e)
                }
                Err(e) => return Err(e),
            }
        }
        match self
            .ai
            .answer(first, model, question, false, cancel.clone())
            .await
        {
            Ok(a) => Ok((a, false)),
            Err(e) => Err(if e.kind == Kind::Quota {
                last.unwrap_or(e)
            } else {
                e
            }),
        }
    }

    /// The answer from the "ask first" window for dictation `id`.
    pub fn answer_review(&self, id: u64, answer: Review) -> bool {
        let pending = {
            let mut st = self.state.lock().unwrap();
            match &st.review {
                Some((rid, _)) if *rid == id => st.review.take(),
                _ => None,
            }
        };
        match pending {
            Some((_, tx)) => tx.send(answer).is_ok(),
            None => false,
        }
    }

    /// The overlay after a dictation went in, or did not.
    fn show_delivered(&self, how: Option<&str>) {
        match how {
            Some("copied") => self.show_result("info", COPIED),
            Some("copied-asked") => self.show_result("info", "Copied. Paste it with Ctrl+V"),
            Some("dropped") => self.show_result("hide", ""),
            Some("held") => self.show_result("info", NOT_IN_PASSWORD),
            _ => self.show_result("done", ""),
        }
    }

    fn show_result(&self, kind: &str, message: &str) {
        // Never cover a newer recording with the result of an older one.
        if self.is_recording() {
            return;
        }
        if kind == "hide" {
            self.ui.hide();
        } else {
            self.ui.flash(kind, message);
        }
    }

    // ---------- tray actions ----------

    pub async fn toggle_hands_free(&self) {
        if self.is_recording() {
            self.stop().await;
        } else {
            self.start("dictate", true);
        }
    }

    pub async fn retry_last(&self) {
        let la = self.state.lock().unwrap().last_audio.clone();
        let Some(la) = la else { return };
        if self.busy() {
            return;
        }
        let id = self.seq.fetch_add(1, Ordering::SeqCst) + 1;
        let s = Arc::new(Session::new(
            id,
            &la.mode,
            la.app.clone(),
            la.app.clone(),
            None,
            1.0,
        ));
        self.state.lock().unwrap().processing.push(s.clone());
        self.reserve_slot(&s);
        self.ui.show();
        self.ui.send(
            "ov:state",
            json!({ "state": "processing", "mode": la.mode }),
        );
        self.notify();
        if let Err(e) = self.process(&s, &la.pcm, true).await
            && e.kind != Kind::Cancelled
        {
            self.record_failure(&s, Some(&la.pcm), &e);
        }
        self.finish_session(&s);
    }

    /// Re-runs a saved recording through the audio pipeline and types the
    /// result at the cursor of the focused app. If the raw transcript of this
    /// same dictation was the last thing inserted and that app still has
    /// focus, it is undone first so the cleaned text replaces it.
    pub async fn retry_entry(&self, id: &str) -> Value {
        let (entry, pcm) = {
            let store = self.store.lock().unwrap();
            let Some(e) = store.get_history(id).cloned() else {
                return json!({ "ok": false, "error": "This dictation no longer exists" });
            };
            let pcm = if e.has_audio {
                store.load_audio(id)
            } else {
                None
            };
            (e, pcm)
        };
        let Some(pcm) = pcm else {
            return json!({ "ok": false, "error": "The recording for this dictation was not kept" });
        };
        let target = self.native.active_app();
        let sid = self.seq.fetch_add(1, Ordering::SeqCst) + 1;
        let mode = if entry.mode.is_empty() {
            "dictate".to_string()
        } else {
            entry.mode.clone()
        };
        let s = Arc::new(Session::new(sid, &mode, target.clone(), None, None, 1.0));
        self.state.lock().unwrap().processing.push(s.clone());
        self.reserve_slot(&s);
        if !self.is_recording() {
            self.ui.show();
            self.ui
                .send("ov:state", json!({ "state": "processing", "mode": mode }));
        }
        self.notify();
        let result = async {
            let r = self.transform(&s, &pcm, "", true).await?;
            let text = r.text.trim().to_string();
            if text.is_empty() {
                return Err(GeminiError::new(
                    "No speech detected in the recording",
                    Kind::Empty,
                ));
            }
            let settings = self.settings();
            let replaced = AtomicBool::new(false);
            let now_pid = Mutex::new(None::<u32>);
            // Replace the raw transcript only if it was our last paste, the same
            // app still has focus and the person has not typed since.
            let check = || {
                let now = self.native.active_app();
                *now_pid.lock().unwrap() = now.as_ref().map(|a| a.pid);
                let li = self.state.lock().unwrap().last_insert.clone();
                let ok = entry.status == "partial"
                    && li.as_ref().is_some_and(|li| {
                        li.id == id
                            && li.how == "pasted"
                            && now.as_ref().is_some_and(|n| {
                                n.pid == li.pid && Some(n.pid) == target.as_ref().map(|t| t.pid)
                            })
                            && self.native.last_user_key_at() <= li.at
                    });
                replaced.store(ok, Ordering::SeqCst);
                ok
            };
            let how = self.deliver(&s, &text, &settings, Some(&check)).await;
            let undo = undo_for(
                how,
                &as_inserted(&s.mode(), &settings, &text),
                is_pure_paste(target.as_ref(), &settings),
            );
            let text = variables::plain(&text);
            let pid = now_pid
                .lock()
                .unwrap()
                .or(target.as_ref().map(|t| t.pid))
                .unwrap_or(0);
            self.state.lock().unwrap().last_insert = Some(LastInsert {
                id: id.to_string(),
                pid,
                how: how.unwrap_or("failed"),
                at: now_ms(),
                undo,
            });
            let words = prompts::count_words(&text);
            {
                let mut store = self.store.lock().unwrap();
                if entry.status == "failed" {
                    store.add_stats(words, entry.duration_ms);
                }
                let (t2, engine) = (text.clone(), r.engine.to_string());
                store.update_history(id, move |h| {
                    h.status = "ok".into();
                    h.error.clear();
                    h.text = t2;
                    h.words = words;
                    h.engine = engine;
                    h.retried_at = Some(now_ms());
                });
            }
            self.ui.event(UiEvent::History);
            self.show_delivered(how);
            Ok(json!({ "ok": true, "text": text, "replaced": replaced.load(Ordering::SeqCst) }))
        }
        .await;
        let out = match result {
            Ok(v) => v,
            Err(e) => {
                let msg = if e.message.is_empty() {
                    "Retry failed".to_string()
                } else {
                    e.message
                };
                let m2 = msg.clone();
                self.store
                    .lock()
                    .unwrap()
                    .update_history(id, move |h| h.error = m2);
                self.ui.event(UiEvent::History);
                if !self.is_recording() {
                    self.ui.hide();
                }
                json!({ "ok": false, "error": msg })
            }
        };
        self.finish_session(&s);
        out
    }

    pub async fn paste_last(&self) {
        let (text, target) = {
            let st = self.state.lock().unwrap();
            (st.last_text.clone(), st.last_target.clone())
        };
        if text.is_empty() {
            return;
        }
        let id = self.seq.fetch_add(1, Ordering::SeqCst) + 1;
        let s = Arc::new(Session::new(id, "paste", None, target, None, 1.0));
        let settings = self.settings();
        let how = self.deliver(&s, &text, &settings, None).await;
        if matches!(how, Some("copied" | "held")) {
            self.show_delivered(how);
        }
    }

    /// Runs `f` on the runtime with a strong reference (for callers that only hold &self).
    pub fn spawn<F, Fut>(&self, f: F)
    where
        F: FnOnce(Arc<Controller>) -> Fut + Send + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        let me = self.arc();
        rt::spawn(async move { f(me).await });
    }
}

mod fix;
mod spoken;
pub use fix::save_edit;
mod lab;

#[cfg(test)]
#[path = "controller_tests.rs"]
mod tests;
