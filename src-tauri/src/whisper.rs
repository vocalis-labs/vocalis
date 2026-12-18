//! Local speech-to-text with whisper.cpp.
//!
//! The library is one self-contained `whisper.dll` that Vocalis builds for
//! three CPU levels (scripts/whisper-runtime) and downloads only when someone
//! chooses the local engine. It is loaded here at run time, by full path and
//! never through the DLL search path, so Vocalis ships nothing extra and
//! starts without it.
//!
//! The structs below copy `whisper.h` at the tag pinned in [`crate::local`].
//! A layout that does not match would corrupt memory, so [`Whisper::load`]
//! reads the library's own defaults back through these structs and refuses
//! a library whose values are not the ones that tag sets.

use libloading::os::windows::{
    LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32, Library,
};
use std::ffi::{CStr, CString, c_char, c_float, c_int, c_void};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

#[repr(C)]
#[derive(Clone, Copy)]
struct Ahead {
    n_text_layer: c_int,
    n_head: c_int,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Aheads {
    n_heads: usize,
    heads: *const Ahead,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct ContextParams {
    use_gpu: bool,
    flash_attn: bool,
    gpu_device: c_int,
    dtw_token_timestamps: bool,
    dtw_aheads_preset: c_int,
    dtw_n_top: c_int,
    dtw_aheads: Aheads,
    dtw_mem_size: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct VadParams {
    threshold: c_float,
    min_speech_duration_ms: c_int,
    min_silence_duration_ms: c_int,
    max_speech_duration_s: c_float,
    speech_pad_ms: c_int,
    samples_overlap: c_float,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Greedy {
    best_of: c_int,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct BeamSearch {
    beam_size: c_int,
    patience: c_float,
}

type AbortCallback = Option<unsafe extern "C" fn(user_data: *mut c_void) -> bool>;
type LogCallback =
    Option<unsafe extern "C" fn(level: c_int, text: *const c_char, user: *mut c_void)>;

#[repr(C)]
#[derive(Clone, Copy)]
struct FullParams {
    strategy: c_int,
    n_threads: c_int,
    n_max_text_ctx: c_int,
    offset_ms: c_int,
    duration_ms: c_int,

    translate: bool,
    no_context: bool,
    no_timestamps: bool,
    single_segment: bool,
    print_special: bool,
    print_progress: bool,
    print_realtime: bool,
    print_timestamps: bool,

    token_timestamps: bool,
    thold_pt: c_float,
    thold_ptsum: c_float,
    max_len: c_int,
    split_on_word: bool,
    max_tokens: c_int,

    debug_mode: bool,
    audio_ctx: c_int,

    tdrz_enable: bool,

    suppress_regex: *const c_char,

    initial_prompt: *const c_char,
    carry_initial_prompt: bool,
    prompt_tokens: *const c_int,
    prompt_n_tokens: c_int,

    language: *const c_char,
    detect_language: bool,

    suppress_blank: bool,
    suppress_nst: bool,

    temperature: c_float,
    max_initial_ts: c_float,
    length_penalty: c_float,

    temperature_inc: c_float,
    entropy_thold: c_float,
    logprob_thold: c_float,
    no_speech_thold: c_float,

    greedy: Greedy,
    beam_search: BeamSearch,

    new_segment_callback: *mut c_void,
    new_segment_callback_user_data: *mut c_void,
    progress_callback: *mut c_void,
    progress_callback_user_data: *mut c_void,
    encoder_begin_callback: *mut c_void,
    encoder_begin_callback_user_data: *mut c_void,
    abort_callback: AbortCallback,
    abort_callback_user_data: *mut c_void,
    logits_filter_callback: *mut c_void,
    logits_filter_callback_user_data: *mut c_void,

    grammar_rules: *const c_void,
    n_grammar_rules: usize,
    i_start_rule: usize,
    grammar_penalty: c_float,

    vad: bool,
    vad_model_path: *const c_char,
    vad_params: VadParams,
}

const SAMPLING_GREEDY: c_int = 0;

/// The values `whisper_full_default_params(GREEDY)` sets at the pinned tag.
/// A library built from another version of `whisper.h` reads differently
/// through [`FullParams`], and is refused before it can be called.
fn layout_matches(p: &FullParams) -> bool {
    let near = |a: f32, b: f32| (a - b).abs() < 1e-6;
    p.strategy == SAMPLING_GREEDY
        && p.n_threads >= 1
        && p.n_max_text_ctx == 16384
        && near(p.thold_pt, 0.01)
        && near(p.thold_ptsum, 0.01)
        && near(p.max_initial_ts, 1.0)
        && near(p.length_penalty, -1.0)
        && near(p.temperature_inc, 0.2)
        && near(p.entropy_thold, 2.4)
        && near(p.logprob_thold, -1.0)
        && near(p.no_speech_thold, 0.6)
        && p.greedy.best_of == 5
        && p.beam_search.beam_size == -1
        && near(p.grammar_penalty, 100.0)
        && near(p.vad_params.threshold, 0.5)
        && p.vad_params.min_speech_duration_ms == 250
        && p.vad_params.min_silence_duration_ms == 100
        && p.vad_params.speech_pad_ms == 30
        && p.abort_callback.is_none()
        && p.initial_prompt.is_null()
}

/// The library's functions, copied out of it while it is loaded.
#[derive(Clone, Copy)]
struct Api {
    log_set: unsafe extern "C" fn(LogCallback, *mut c_void),
    context_default_params_by_ref: unsafe extern "C" fn() -> *mut ContextParams,
    free_context_params: unsafe extern "C" fn(*mut ContextParams),
    init_from_file_with_params: unsafe extern "C" fn(*const c_char, ContextParams) -> *mut c_void,
    free: unsafe extern "C" fn(*mut c_void),
    full_default_params_by_ref: unsafe extern "C" fn(c_int) -> *mut FullParams,
    free_params: unsafe extern "C" fn(*mut FullParams),
    full: unsafe extern "C" fn(*mut c_void, FullParams, *const c_float, c_int) -> c_int,
    full_n_segments: unsafe extern "C" fn(*mut c_void) -> c_int,
    full_get_segment_text: unsafe extern "C" fn(*mut c_void, c_int) -> *const c_char,
    full_get_segment_no_speech_prob: unsafe extern "C" fn(*mut c_void, c_int) -> c_float,
    full_lang_id: unsafe extern "C" fn(*mut c_void) -> c_int,
    lang_id: unsafe extern "C" fn(*const c_char) -> c_int,
    lang_str: unsafe extern "C" fn(c_int) -> *const c_char,
    pcm_to_mel: unsafe extern "C" fn(*mut c_void, *const c_float, c_int, c_int) -> c_int,
    lang_auto_detect: unsafe extern "C" fn(*mut c_void, c_int, c_int, *mut c_float) -> c_int,
    lang_max_id: unsafe extern "C" fn() -> c_int,
}

unsafe extern "C" fn quiet(_level: c_int, _text: *const c_char, _user: *mut c_void) {}

unsafe extern "C" fn should_abort(user_data: *mut c_void) -> bool {
    // SAFETY: `transcribe` passes a pointer to an AtomicBool that outlives the call.
    unsafe { &*(user_data as *const AtomicBool) }.load(Ordering::Relaxed)
}

/// One dictation to write.
pub struct Request<'a> {
    /// 16 kHz mono samples.
    pub samples: &'a [i16],
    /// Whisper's code for the spoken language ("en", "bn"), or None to detect it.
    pub language: Option<&'a str>,
    /// Words to spell the way the person does (names, terms), or "".
    pub prompt: &'a str,
    pub threads: usize,
    /// Size the encoder's window to the recording instead of a full 30
    /// seconds: several times faster for short dictations.
    pub fit_window: bool,
    /// Set from another thread to stop early.
    pub cancel: &'a AtomicBool,
}

#[derive(Debug, PartialEq)]
pub struct Output {
    pub text: String,
    /// Whisper's code for the language it heard.
    pub language: String,
}

/// A segment Whisper itself thinks is not speech is dropped: on noise and
/// silence it otherwise invents words ("Thank you.").
const NO_SPEECH_DROP: f32 = 0.8;

/// A loaded library and model. Not `Sync`: one dictation at a time.
pub struct Whisper {
    api: Api,
    ctx: *mut c_void,
    // Dropped last, after the context it made is freed.
    _lib: Library,
}

// SAFETY: the context is only used through `&mut self` (one thread at a
// time), which whisper.cpp allows; it has no thread-affine state.
unsafe impl Send for Whisper {}

impl Whisper {
    /// Loads `dll` (already checked against its hash) and `model`.
    pub fn load(dll: &Path, model: &Path) -> Result<Whisper, String> {
        // SAFETY: loading by full path; the DLL and the files it needs come
        // from its own folder and System32 only, never the search path.
        let lib = unsafe {
            Library::load_with_flags(
                dll,
                LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
            )
        }
        .map_err(|e| format!("The local engine could not be loaded ({e})"))?;
        let api = unsafe { resolve(&lib) }
            .map_err(|e| format!("The local engine is incomplete ({e})"))?;
        unsafe { (api.log_set)(Some(quiet), std::ptr::null_mut()) };

        let p = unsafe { (api.full_default_params_by_ref)(SAMPLING_GREEDY) };
        if p.is_null() {
            return Err("The local engine did not start".into());
        }
        let ok = layout_matches(unsafe { &*p });
        unsafe { (api.free_params)(p) };
        if !ok {
            return Err("This local engine is not the version Vocalis expects".into());
        }

        let cp = unsafe { (api.context_default_params_by_ref)() };
        if cp.is_null() {
            return Err("The local engine did not start".into());
        }
        let mut cparams = unsafe { *cp };
        unsafe { (api.free_context_params)(cp) };
        cparams.use_gpu = false;
        let path = CString::new(model.to_string_lossy().as_bytes())
            .map_err(|_| "The model's folder has an unusual name".to_string())?;
        let ctx = unsafe { (api.init_from_file_with_params)(path.as_ptr(), cparams) };
        if ctx.is_null() {
            return Err("The speech model could not be read. Download it again".into());
        }
        Ok(Whisper {
            api,
            ctx,
            _lib: lib,
        })
    }

    /// True when whisper.cpp knows `code` ("en", "yue").
    pub fn knows(&self, code: &str) -> bool {
        CString::new(code).is_ok_and(|c| unsafe { (self.api.lang_id)(c.as_ptr()) } >= 0)
    }

    pub fn transcribe(&mut self, r: &Request) -> Result<Output, String> {
        self.transcribe_with_floor(r, WINDOW_FLOOR)
    }

    /// Which of `among` (Whisper's codes) is spoken in the first
    /// [`DETECT_SECONDS`], with its share of their probabilities. Whisper
    /// alone picks from 99 languages and hears Bangla as Hindi or Assamese;
    /// asked to choose only among the person's languages, it does not
    /// (measured, docs/LOCAL-ENGINE.md).
    pub fn detect(
        &mut self,
        samples: &[i16],
        among: &[&str],
        threads: usize,
    ) -> Result<Option<(String, f32)>, String> {
        let ids: Vec<(usize, &str)> = among
            .iter()
            .filter_map(|c| {
                let cs = CString::new(*c).ok()?;
                let id = unsafe { (self.api.lang_id)(cs.as_ptr()) };
                usize::try_from(id).ok().map(|id| (id, *c))
            })
            .collect();
        if ids.is_empty() || samples.is_empty() {
            return Ok(None);
        }
        let take = samples.len().min(16000 * DETECT_SECONDS);
        let pcm: Vec<f32> = samples[..take]
            .iter()
            .map(|&s| s as f32 / 32768.0)
            .collect();
        let threads = threads.clamp(1, 16) as c_int;
        if unsafe { (self.api.pcm_to_mel)(self.ctx, pcm.as_ptr(), pcm.len() as c_int, threads) }
            != 0
        {
            return Err("The local engine could not hear the language".into());
        }
        let max = unsafe { (self.api.lang_max_id)() };
        let Ok(len) = usize::try_from(max + 1) else {
            return Ok(None);
        };
        let mut probs = vec![0f32; len];
        if unsafe { (self.api.lang_auto_detect)(self.ctx, 0, threads, probs.as_mut_ptr()) } < 0 {
            return Err("The local engine could not hear the language".into());
        }
        Ok(pick_language(&probs, &ids))
    }

    /// [`Whisper::transcribe`] with another smallest window (for measuring).
    fn transcribe_with_floor(&mut self, r: &Request, floor: c_int) -> Result<Output, String> {
        if r.samples.is_empty() {
            return Ok(Output {
                text: String::new(),
                language: String::new(),
            });
        }
        let window = if r.fit_window {
            window_for(r.samples.len(), floor)
        } else {
            0
        };
        let out = self.run(r, window)?;
        // A shortened window can send Whisper into a loop that repeats the
        // same words; the full window does not, so the dictation is written
        // again with it.
        if window > 0 && repeats(&out.text) {
            return self.run(r, 0);
        }
        Ok(out)
    }

    fn run(&mut self, r: &Request, audio_ctx: c_int) -> Result<Output, String> {
        let pcm: Vec<f32> = r.samples.iter().map(|&s| s as f32 / 32768.0).collect();
        let n = c_int::try_from(pcm.len()).map_err(|_| "The recording is too long".to_string())?;

        let lang = r.language.filter(|c| self.knows(c)).unwrap_or("auto");
        let lang = CString::new(lang).unwrap_or_default();
        let prompt = CString::new(r.prompt.replace('\0', "")).unwrap_or_default();

        let p = unsafe { (self.api.full_default_params_by_ref)(SAMPLING_GREEDY) };
        if p.is_null() {
            return Err("The local engine did not start".into());
        }
        let mut params = unsafe { *p };
        unsafe { (self.api.free_params)(p) };
        params.n_threads = r.threads.clamp(1, 16) as c_int;
        params.translate = false;
        params.no_context = true;
        params.no_timestamps = true;
        params.single_segment = false;
        params.print_special = false;
        params.print_progress = false;
        params.print_realtime = false;
        params.print_timestamps = false;
        params.suppress_blank = true;
        params.suppress_nst = true;
        params.language = lang.as_ptr();
        params.detect_language = false;
        params.initial_prompt = if r.prompt.is_empty() {
            std::ptr::null()
        } else {
            prompt.as_ptr()
        };
        params.audio_ctx = audio_ctx;
        params.abort_callback = Some(should_abort);
        params.abort_callback_user_data = r.cancel as *const AtomicBool as *mut c_void;

        let rc = unsafe { (self.api.full)(self.ctx, params, pcm.as_ptr(), n) };
        if r.cancel.load(Ordering::Relaxed) {
            return Err("Cancelled".into());
        }
        if rc != 0 {
            return Err(format!("The local engine could not write this ({rc})"));
        }
        let mut text = String::new();
        let count = unsafe { (self.api.full_n_segments)(self.ctx) };
        for i in 0..count {
            if unsafe { (self.api.full_get_segment_no_speech_prob)(self.ctx, i) } > NO_SPEECH_DROP {
                continue;
            }
            let t = unsafe { (self.api.full_get_segment_text)(self.ctx, i) };
            if !t.is_null() {
                text.push_str(&unsafe { CStr::from_ptr(t) }.to_string_lossy());
            }
        }
        let id = unsafe { (self.api.full_lang_id)(self.ctx) };
        let code = unsafe { (self.api.lang_str)(id) };
        let language = if code.is_null() {
            String::new()
        } else {
            unsafe { CStr::from_ptr(code) }
                .to_string_lossy()
                .into_owned()
        };
        Ok(Output {
            text: tidy(&text),
            language,
        })
    }
}

impl Drop for Whisper {
    fn drop(&mut self) {
        if !self.ctx.is_null() {
            unsafe { (self.api.free)(self.ctx) };
        }
    }
}

unsafe fn resolve(lib: &Library) -> Result<Api, libloading::Error> {
    macro_rules! f {
        ($name:literal) => {
            // SAFETY: the signature is the one whisper.h declares at the pinned tag.
            *unsafe { lib.get(concat!($name, "\0").as_bytes())? }
        };
    }
    Ok(Api {
        log_set: f!("whisper_log_set"),
        context_default_params_by_ref: f!("whisper_context_default_params_by_ref"),
        free_context_params: f!("whisper_free_context_params"),
        init_from_file_with_params: f!("whisper_init_from_file_with_params"),
        free: f!("whisper_free"),
        full_default_params_by_ref: f!("whisper_full_default_params_by_ref"),
        free_params: f!("whisper_free_params"),
        full: f!("whisper_full"),
        full_n_segments: f!("whisper_full_n_segments"),
        full_get_segment_text: f!("whisper_full_get_segment_text"),
        full_get_segment_no_speech_prob: f!("whisper_full_get_segment_no_speech_prob"),
        full_lang_id: f!("whisper_full_lang_id"),
        lang_id: f!("whisper_lang_id"),
        lang_str: f!("whisper_lang_str"),
        pcm_to_mel: f!("whisper_pcm_to_mel"),
        lang_auto_detect: f!("whisper_lang_auto_detect"),
        lang_max_id: f!("whisper_lang_max_id"),
    })
}

/// How much of a dictation the language is heard from.
const DETECT_SECONDS: usize = 10;

/// English is picked only when Whisper is this sure of it. It leans to
/// English, its largest training language: on 40 real recordings each,
/// English always scored 0.99 or more, while Bangla under background talk
/// was taken for English 12 times in 40, mostly below this (5 above it).
const ENGLISH_SURE: f32 = 0.97;

/// The most probable of `ids` (index into `probs`, code) and its share of
/// their total, English only when [`ENGLISH_SURE`].
fn pick_language(probs: &[f32], ids: &[(usize, &str)]) -> Option<(String, f32)> {
    let ids: Vec<(usize, &str)> = ids
        .iter()
        .copied()
        .filter(|(i, _)| *i < probs.len())
        .collect();
    let total: f32 = ids.iter().map(|(i, _)| probs[*i]).sum();
    let share = |i: usize| if total > 0.0 { probs[i] / total } else { 0.0 };
    let top = |skip_english: bool| {
        ids.iter()
            .filter(|(_, c)| !(skip_english && *c == "en"))
            .max_by(|a, b| probs[a.0].total_cmp(&probs[b.0]))
            .copied()
    };
    let (mut i, mut code) = top(false)?;
    if code == "en"
        && share(i) < ENGLISH_SURE
        && let Some((j, other)) = top(true)
    {
        (i, code) = (j, other);
    }
    Some((code.to_string(), share(i)))
}

/// The smallest encoder window used (in frames, 50 a second). Measured on 80
/// clips: base and small keep their accuracy at 512 and run 3x faster than
/// with the full window; tiny loops below the full window (see `repeats`),
/// so it is never shortened.
const WINDOW_FLOOR: c_int = 512;

/// Encoder frames for `n` samples: 50 a second plus a second of margin,
/// rounded up to 64, at least `floor` and at most the model's 1500. 0 keeps
/// the full window.
fn window_for(n: usize, floor: c_int) -> c_int {
    let secs = n as f64 / 16000.0;
    if secs >= 29.0 {
        return 0;
    }
    let frames = ((secs + 1.0) * 50.0).ceil() as c_int;
    let w = (((frames + 63) / 64) * 64).clamp(floor, 1500);
    if w >= 1500 { 0 } else { w }
}

/// True when the text ends by repeating itself: the same sentence twice in a
/// row, or the last 3 or more words being the 3 or more words before them.
/// A person rarely says a whole phrase twice; a looping model always does.
fn repeats(text: &str) -> bool {
    let words: Vec<String> = text
        .split_whitespace()
        .map(|w| {
            w.trim_matches(|c: char| !c.is_alphanumeric())
                .to_lowercase()
        })
        .filter(|w| !w.is_empty())
        .collect();
    let n = words.len();
    if (3..=n / 2).any(|p| words[n - 2 * p..n - p] == words[n - p..]) {
        return true;
    }
    let sentences: Vec<String> = text
        .split(['.', '?', '!', '।'])
        .map(|s| {
            s.split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .to_lowercase()
        })
        .filter(|s| s.split(' ').count() >= 3)
        .collect();
    sentences.windows(2).any(|w| w[0] == w[1])
}

/// Joins segments into one line: Whisper starts each with a space and may
/// leave runs of spaces.
fn tidy(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Whisper's code for a language Vocalis names in BCP-47 ("bn-BD" → "bn").
/// Where the two disagree, Whisper's code wins.
pub fn code_for(bcp47: &str) -> String {
    let base = bcp47
        .split(['-', '_'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    match base.as_str() {
        "fil" => "tl".into(),
        "jv" => "jw".into(),
        "iw" => "he".into(),
        "nb" | "nn" => "no".into(),
        _ => base,
    }
}

/// Samples from little-endian 16-bit PCM bytes.
pub fn samples(pcm: &[u8]) -> Vec<i16> {
    pcm.as_chunks::<2>()
        .0
        .iter()
        .map(|b| i16::from_le_bytes(*b))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn languages_are_named_the_way_whisper_names_them() {
        assert_eq!(code_for("bn-BD"), "bn");
        assert_eq!(code_for("en-US"), "en");
        assert_eq!(code_for("yue-HK"), "yue");
        assert_eq!(code_for("zh-TW"), "zh");
        assert_eq!(code_for("fil-PH"), "tl");
        assert_eq!(code_for("jv-ID"), "jw");
        assert_eq!(code_for("nb-NO"), "no");
        assert_eq!(code_for(""), "");
    }

    #[test]
    fn the_window_fits_the_recording() {
        assert_eq!(window_for(16000 * 2, 384), 384);
        assert_eq!(window_for(16000 * 2, 768), 768);
        assert_eq!(window_for(16000 * 12, 384), 704);
        assert_eq!(window_for(16000 * 20, 768), 1088);
        assert_eq!(window_for(16000 * 28, 768), 1472);
        assert_eq!(window_for(16000 * 29, 768), 0);
        assert_eq!(window_for(16000 * 60, 768), 0);
    }

    #[test]
    fn a_looping_model_is_caught_and_a_person_is_not() {
        assert!(repeats(
            "She already sent the report. She already sent the report."
        ));
        assert!(repeats("you want the bigger one you want the bigger one"));
        assert!(repeats("Sam is driving to night Sam is driving to night"));
        assert!(repeats("আমি বাড়ি যাব। আমি বাড়ি যাব।"));
        assert!(!repeats("He fixed the printer."));
        assert!(!repeats("Very very good. Thank you, thank you."));
        assert!(!repeats("Call me, call me tomorrow at ten."));
        assert!(!repeats(""));
    }

    #[test]
    fn segments_become_one_line() {
        assert_eq!(
            tidy(" Hello there.  How are you? "),
            "Hello there. How are you?"
        );
        assert_eq!(tidy("   "), "");
    }

    #[test]
    fn pcm_bytes_become_samples() {
        assert_eq!(
            samples(&[0x01, 0x00, 0xff, 0x7f, 0x00, 0x80, 0x07]),
            vec![1, 32767, -32768]
        );
    }

    #[test]
    fn the_params_struct_has_the_size_of_the_pinned_header() {
        // Measured with MSVC x64 (sizeof/offsetof) on whisper.h at the pinned tag.
        assert_eq!(std::mem::size_of::<VadParams>(), 24);
        assert_eq!(std::mem::size_of::<ContextParams>(), 48);
        assert_eq!(std::mem::size_of::<FullParams>(), 304);
        assert_eq!(std::mem::offset_of!(FullParams, language), 104);
        assert_eq!(std::mem::offset_of!(FullParams, abort_callback), 208);
        assert_eq!(std::mem::offset_of!(FullParams, vad_params), 280);
    }

    /// Runs the real library on a recording when VOCALIS_WHISPER_DLL,
    /// VOCALIS_WHISPER_MODEL and VOCALIS_WHISPER_WAV (16 kHz mono) are set.
    #[test]
    fn the_language_is_picked_among_the_persons_own() {
        // Whisper's own pick would be index 2 (Hindi); only 0 and 1 count.
        let probs = [0.2, 0.05, 0.7, 0.05];
        let got = pick_language(&probs, &[(0, "bn"), (1, "en")]).unwrap();
        assert_eq!(got.0, "bn");
        assert!((got.1 - 0.8).abs() < 1e-6);
        assert_eq!(pick_language(&probs, &[(9, "xx")]), None);
        assert_eq!(
            pick_language(&[0.0, 0.0], &[(0, "bn"), (1, "en")])
                .unwrap()
                .1,
            0.0
        );
        // English needs to be nearly certain; Whisper leans to it.
        let unsure = [0.1, 0.9];
        assert_eq!(
            pick_language(&unsure, &[(0, "bn"), (1, "en")]).unwrap().0,
            "bn"
        );
        let sure = [0.01, 0.99];
        assert_eq!(
            pick_language(&sure, &[(0, "bn"), (1, "en")]).unwrap().0,
            "en"
        );
        assert_eq!(pick_language(&unsure, &[(1, "en")]).unwrap().0, "en");
    }

    #[test]
    #[ignore]
    fn writes_a_real_recording() {
        let (Ok(dll), Ok(model), Ok(wav)) = (
            std::env::var("VOCALIS_WHISPER_DLL"),
            std::env::var("VOCALIS_WHISPER_MODEL"),
            std::env::var("VOCALIS_WHISPER_WAV"),
        ) else {
            return;
        };
        // A folder: every .wav in it, one line each.
        let files: Vec<std::path::PathBuf> = if Path::new(&wav).is_dir() {
            let mut v: Vec<_> = std::fs::read_dir(&wav)
                .unwrap()
                .filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| p.extension().is_some_and(|x| x == "wav"))
                .collect();
            v.sort();
            v
        } else {
            vec![wav.into()]
        };
        let t = std::time::Instant::now();
        let mut w = Whisper::load(Path::new(&dll), Path::new(&model)).unwrap();
        let loaded = t.elapsed();
        let cancel = AtomicBool::new(false);
        let lang = std::env::var("VOCALIS_WHISPER_LANG").ok();
        let among = std::env::var("VOCALIS_WHISPER_DETECT").ok();
        for f in files {
            let bytes = std::fs::read(&f).unwrap();
            let pcm = samples(&bytes[44..]);
            let t = std::time::Instant::now();
            if let Some(among) = &among {
                let codes: Vec<&str> = among.split(',').collect();
                let got = w.detect(&pcm, &codes, 4).unwrap();
                eprintln!(
                    "detect {:?}\t{}\t{:?}",
                    t.elapsed(),
                    f.file_name().unwrap().to_string_lossy(),
                    got
                );
                continue;
            }
            let req = Request {
                samples: &pcm,
                language: lang.as_deref(),
                prompt: "",
                threads: std::env::var("VOCALIS_WHISPER_THREADS")
                    .ok()
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(2),
                fit_window: std::env::var("VOCALIS_WHISPER_FIT").is_ok(),
                cancel: &cancel,
            };
            let floor = std::env::var("VOCALIS_WHISPER_FLOOR")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(WINDOW_FLOOR);
            let out = w.transcribe_with_floor(&req, floor).unwrap();
            eprintln!(
                "load {:?}, write {:?} for {:.1} s\t{}\t[{}] {}",
                loaded,
                t.elapsed(),
                pcm.len() as f32 / 16000.0,
                f.file_name().unwrap().to_string_lossy(),
                out.language,
                out.text
            );
        }
    }
}
