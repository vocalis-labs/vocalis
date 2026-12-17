//! Local speech-to-text with sherpa-onnx: the language specialists
//! (Moonshine for English, a streaming Zipformer for Bangla), and Silero
//! VAD, which tells speech from noise for hands-free pauses.
//!
//! The library is the official sherpa-onnx 2.0.4 build that links the C
//! runtime statically (`shared-MT-MinSizeRel-no-tts-lib`):
//! `sherpa-onnx-c-api.dll` and the `onnxruntime.dll` (1.28.2) it imports.
//! Both are pinned by SHA-256 in `local.rs` and checked before every load.
//!
//! Only a few fields of sherpa-onnx's large configuration structures are
//! used. Rather than mirror every nested structure, a zeroed block of the
//! structure's exact size gets those fields written at their offsets: every
//! field is a pointer, an `int32_t` or a `float`, and zero (NULL) means "the
//! default" for each one sherpa-onnx reads. The sizes and offsets below were
//! measured with MSVC (x64) from `c-api.h` at tag v2.0.4, and the library
//! must report that version before it is used.

use libloading::{Library, os::windows::Library as WinLibrary};
use std::ffi::{CStr, CString, c_char, c_void};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

/// The sherpa-onnx version these offsets belong to.
pub const VERSION: &str = "2.0.4";

const ONLINE_CONFIG_SIZE: usize = 280;
mod online {
    pub const SAMPLE_RATE: usize = 0;
    pub const FEATURE_DIM: usize = 4;
    pub const ENCODER: usize = 8;
    pub const DECODER: usize = 16;
    pub const JOINER: usize = 24;
    pub const TOKENS: usize = 56;
    pub const NUM_THREADS: usize = 64;
    pub const PROVIDER: usize = 72;
    pub const DECODING_METHOD: usize = 152;
    pub const MAX_ACTIVE_PATHS: usize = 160;
}

const OFFLINE_CONFIG_SIZE: usize = 640;
mod offline {
    pub const SAMPLE_RATE: usize = 0;
    pub const FEATURE_DIM: usize = 4;
    pub const TRANSDUCER_ENCODER: usize = 8;
    pub const TRANSDUCER_DECODER: usize = 16;
    pub const TRANSDUCER_JOINER: usize = 24;
    pub const MODEL_TYPE: usize = 128;
    pub const OMNILINGUAL_MODEL: usize = 304;
    pub const MOONSHINE_ENCODER: usize = 192;
    pub const MOONSHINE_MERGED_DECODER: usize = 216;
    pub const TOKENS: usize = 104;
    pub const NUM_THREADS: usize = 112;
    pub const PROVIDER: usize = 120;
    pub const DECODING_METHOD: usize = 544;
    pub const MAX_ACTIVE_PATHS: usize = 552;
}

const VAD_CONFIG_SIZE: usize = 88;
mod vad {
    pub const MODEL: usize = 0;
    pub const THRESHOLD: usize = 8;
    pub const MIN_SILENCE: usize = 12;
    pub const MIN_SPEECH: usize = 16;
    pub const WINDOW: usize = 20;
    pub const MAX_SPEECH: usize = 24;
    pub const SAMPLE_RATE: usize = 32;
    pub const NUM_THREADS: usize = 36;
    pub const PROVIDER: usize = 40;
}

const RATE: i32 = 16000;
/// Silence after the speech, so a streaming model hears the last word out.
const TAIL_PADDING_SECS: f32 = 0.66;
/// Models that write whole recordings do less well on long ones (Moonshine
/// and Omnilingual were trained on short clips), so recordings are cut at a
/// quiet moment into parts of at most this many seconds.
const OFFLINE_PART_SECS: usize = 20;

/// A zeroed configuration block, aligned for the pointers written into it.
#[repr(C, align(8))]
struct Block<const N: usize>([u8; N]);

impl<const N: usize> Block<N> {
    fn new() -> Self {
        Block([0; N])
    }
    fn ptr(&mut self, at: usize, p: *const c_char) {
        assert!(at.is_multiple_of(8) && at + 8 <= N);
        self.0[at..at + 8].copy_from_slice(&(p as usize).to_ne_bytes());
    }
    fn int(&mut self, at: usize, v: i32) {
        assert!(at.is_multiple_of(4) && at + 4 <= N);
        self.0[at..at + 4].copy_from_slice(&v.to_ne_bytes());
    }
    fn float(&mut self, at: usize, v: f32) {
        assert!(at.is_multiple_of(4) && at + 4 <= N);
        self.0[at..at + 4].copy_from_slice(&v.to_ne_bytes());
    }
}

type P = *const c_void;

struct Api {
    version: unsafe extern "C" fn() -> *const c_char,
    online_create: unsafe extern "C" fn(*const c_void) -> P,
    online_destroy: unsafe extern "C" fn(P),
    online_stream: unsafe extern "C" fn(P) -> P,
    online_stream_destroy: unsafe extern "C" fn(P),
    online_accept: unsafe extern "C" fn(P, i32, *const f32, i32),
    online_finished: unsafe extern "C" fn(P),
    online_ready: unsafe extern "C" fn(P, P) -> i32,
    online_decode: unsafe extern "C" fn(P, P),
    online_result: unsafe extern "C" fn(P, P) -> *const *const c_char,
    online_result_destroy: unsafe extern "C" fn(*const *const c_char),
    offline_create: unsafe extern "C" fn(*const c_void) -> P,
    offline_destroy: unsafe extern "C" fn(P),
    offline_stream: unsafe extern "C" fn(P) -> P,
    offline_stream_destroy: unsafe extern "C" fn(P),
    offline_accept: unsafe extern "C" fn(P, i32, *const f32, i32),
    offline_decode: unsafe extern "C" fn(P, P),
    offline_result: unsafe extern "C" fn(P) -> *const *const c_char,
    offline_result_destroy: unsafe extern "C" fn(*const *const c_char),
}

struct VadApi {
    version: unsafe extern "C" fn() -> *const c_char,
    create: unsafe extern "C" fn(*const c_void, f32) -> P,
    destroy: unsafe extern "C" fn(P),
    accept: unsafe extern "C" fn(P, *const f32, i32),
    empty: unsafe extern "C" fn(P) -> i32,
    detected: unsafe extern "C" fn(P) -> i32,
    pop: unsafe extern "C" fn(P),
}

/// Silero VAD: is someone speaking, frame by frame.
pub struct Vad {
    vad: P,
    api: VadApi,
    // Dropped last: the detector is freed before the libraries.
    _lib: Library,
    _ort: Library,
}

// SAFETY: one detector per recording, used under that recording's lock; a
// sherpa-onnx detector may move between threads.
unsafe impl Send for Vad {}

impl Vad {
    /// Loads the runtime (as [`Sherpa::load`] does) and the Silero model.
    pub fn load(ort: &Path, api_dll: &Path, model: &Path) -> Result<Self, String> {
        let ort = load_lib(ort)?;
        let lib = load_lib(api_dll)?;
        // SAFETY: the signatures are the ones c-api.h declares at v2.0.4.
        let api = unsafe { resolve_vad(&lib) }
            .map_err(|_| "The local engine is not the version Vocalis expects".to_string())?;
        let v = unsafe { (api.version)() };
        if v.is_null() || unsafe { CStr::from_ptr(v) }.to_bytes() != VERSION.as_bytes() {
            return Err("The local engine is not the version Vocalis expects".into());
        }
        let m = c_path(model)?;
        let cpu = CString::new("cpu").unwrap_or_default();
        let mut b = Block::<VAD_CONFIG_SIZE>::new();
        b.ptr(vad::MODEL, m.as_ptr());
        b.float(vad::THRESHOLD, 0.5);
        // Short, so the flag follows the speech closely: the pauses that
        // matter (700 ms and more) are timed by the caller.
        b.float(vad::MIN_SILENCE, 0.1);
        b.float(vad::MIN_SPEECH, 0.1);
        b.int(vad::WINDOW, 512);
        b.float(vad::MAX_SPEECH, 30.0);
        b.int(vad::SAMPLE_RATE, RATE);
        b.int(vad::NUM_THREADS, 1);
        b.ptr(vad::PROVIDER, cpu.as_ptr());
        // SAFETY: a zeroed config with the fields above, laid out as c-api.h
        // 2.0.4 declares (checked by the layout test); the strings are copied.
        let vad = unsafe { (api.create)(b.0.as_ptr() as *const c_void, 60.0) };
        if vad.is_null() {
            return Err("The pause detector could not be loaded".into());
        }
        Ok(Vad {
            vad,
            api,
            _lib: lib,
            _ort: ort,
        })
    }

    /// Takes the next 16 kHz mono samples; true while speech is heard.
    pub fn push(&mut self, samples: &[i16]) -> bool {
        if samples.is_empty() {
            return false;
        }
        let pcm: Vec<f32> = samples.iter().map(|&s| s as f32 / 32768.0).collect();
        unsafe {
            (self.api.accept)(self.vad, pcm.as_ptr(), pcm.len() as i32);
            // Finished speech segments are not needed: dropped so they do
            // not pile up over a long recording.
            while (self.api.empty)(self.vad) == 0 {
                (self.api.pop)(self.vad);
            }
            (self.api.detected)(self.vad) == 1
        }
    }
}

impl Drop for Vad {
    fn drop(&mut self) {
        if !self.vad.is_null() {
            unsafe { (self.api.destroy)(self.vad) };
        }
    }
}

/// Which kind of specialist, and its files.
pub enum Model<'a> {
    /// Moonshine v2: encoder, merged decoder, tokens.
    Moonshine {
        encoder: &'a Path,
        decoder: &'a Path,
        tokens: &'a Path,
    },
    /// A streaming transducer: encoder, decoder, joiner, tokens.
    Transducer {
        encoder: &'a Path,
        decoder: &'a Path,
        joiner: &'a Path,
        tokens: &'a Path,
    },
    /// A NeMo transducer that writes whole recordings (Parakeet).
    NemoTransducer {
        encoder: &'a Path,
        decoder: &'a Path,
        joiner: &'a Path,
        tokens: &'a Path,
    },
    /// Omnilingual ASR CTC: one model, tokens.
    Omnilingual { model: &'a Path, tokens: &'a Path },
}

pub struct Sherpa {
    recognizer: P,
    online: bool,
    api: Api,
    // Dropped last: the recognizer is freed before the libraries.
    _lib: Library,
    _ort: Library,
}

// SAFETY: the recognizer is used by one thread at a time (local.rs keeps it
// behind a Mutex); sherpa-onnx recognizers may move between threads.
unsafe impl Send for Sherpa {}

fn c_path(p: &Path) -> Result<CString, String> {
    CString::new(p.to_string_lossy().as_bytes())
        .map_err(|_| "A local file path is not usable".to_string())
}

fn load_lib(path: &Path) -> Result<Library, String> {
    use libloading::os::windows::{LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32};
    // SAFETY: a library Vocalis verified by hash, loaded by its full path;
    // its dependencies are looked for only in its own folder and System32.
    unsafe {
        WinLibrary::load_with_flags(
            path,
            LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
        )
    }
    .map(Library::from)
    .map_err(|_| "The local engine could not be loaded".to_string())
}

impl Sherpa {
    /// Loads `onnxruntime.dll` and then `sherpa-onnx-c-api.dll` from the
    /// runtime folder (onnxruntime first, so the API binds to this copy and
    /// not to one Windows may carry), checks the version and creates the
    /// recognizer.
    pub fn load(ort: &Path, api_dll: &Path, model: &Model, threads: usize) -> Result<Self, String> {
        let ort = load_lib(ort)?;
        let lib = load_lib(api_dll)?;
        // SAFETY: the signatures are the ones c-api.h declares at v2.0.4.
        let api = unsafe { resolve(&lib) }
            .map_err(|_| "The local engine is not the version Vocalis expects".to_string())?;
        let v = unsafe { (api.version)() };
        if v.is_null() || unsafe { CStr::from_ptr(v) }.to_bytes() != VERSION.as_bytes() {
            return Err("The local engine is not the version Vocalis expects".into());
        }
        let threads = threads.clamp(1, 16) as i32;
        let cpu = CString::new("cpu").unwrap_or_default();
        let greedy = CString::new("greedy_search").unwrap_or_default();
        let (recognizer, online) = match model {
            Model::Moonshine {
                encoder,
                decoder,
                tokens,
            } => {
                let (e, d) = (c_path(encoder)?, c_path(decoder)?);
                let r = offline_recognizer(&api, tokens, threads, |b| {
                    b.ptr(offline::MOONSHINE_ENCODER, e.as_ptr());
                    b.ptr(offline::MOONSHINE_MERGED_DECODER, d.as_ptr());
                })?;
                (r, false)
            }
            Model::NemoTransducer {
                encoder,
                decoder,
                joiner,
                tokens,
            } => {
                let (e, d, j) = (c_path(encoder)?, c_path(decoder)?, c_path(joiner)?);
                let kind = CString::new("nemo_transducer").unwrap_or_default();
                let r = offline_recognizer(&api, tokens, threads, |b| {
                    b.ptr(offline::TRANSDUCER_ENCODER, e.as_ptr());
                    b.ptr(offline::TRANSDUCER_DECODER, d.as_ptr());
                    b.ptr(offline::TRANSDUCER_JOINER, j.as_ptr());
                    b.ptr(offline::MODEL_TYPE, kind.as_ptr());
                })?;
                (r, false)
            }
            Model::Omnilingual { model, tokens } => {
                let m = c_path(model)?;
                let r = offline_recognizer(&api, tokens, threads, |b| {
                    b.ptr(offline::OMNILINGUAL_MODEL, m.as_ptr());
                })?;
                (r, false)
            }
            Model::Transducer {
                encoder,
                decoder,
                joiner,
                tokens,
            } => {
                let (e, d, j, t) = (
                    c_path(encoder)?,
                    c_path(decoder)?,
                    c_path(joiner)?,
                    c_path(tokens)?,
                );
                let mut b = Block::<ONLINE_CONFIG_SIZE>::new();
                b.int(online::SAMPLE_RATE, RATE);
                b.int(online::FEATURE_DIM, 80);
                b.ptr(online::ENCODER, e.as_ptr());
                b.ptr(online::DECODER, d.as_ptr());
                b.ptr(online::JOINER, j.as_ptr());
                b.ptr(online::TOKENS, t.as_ptr());
                b.int(online::NUM_THREADS, threads);
                b.ptr(online::PROVIDER, cpu.as_ptr());
                b.ptr(online::DECODING_METHOD, greedy.as_ptr());
                b.int(online::MAX_ACTIVE_PATHS, 4);
                (
                    unsafe { (api.online_create)(b.0.as_ptr() as *const c_void) },
                    true,
                )
            }
        };
        if recognizer.is_null() {
            return Err("The local model could not be loaded".into());
        }
        Ok(Sherpa {
            recognizer,
            online,
            api,
            _lib: lib,
            _ort: ort,
        })
    }

    /// Writes 16 kHz mono samples. Stops early when `cancel` is set.
    pub fn transcribe(&mut self, samples: &[i16], cancel: &AtomicBool) -> Result<String, String> {
        if samples.is_empty() {
            return Ok(String::new());
        }
        let pcm: Vec<f32> = samples.iter().map(|&s| s as f32 / 32768.0).collect();
        let text = if self.online {
            self.stream(&pcm, cancel)?
        } else {
            let mut parts = Vec::new();
            for range in parts_of(samples, OFFLINE_PART_SECS * RATE as usize) {
                if cancel.load(Ordering::Relaxed) {
                    return Err("Cancelled".into());
                }
                parts.push(self.offline(&pcm[range])?);
            }
            parts.join(" ")
        };
        if cancel.load(Ordering::Relaxed) {
            return Err("Cancelled".into());
        }
        Ok(text.split_whitespace().collect::<Vec<_>>().join(" "))
    }

    fn stream(&mut self, pcm: &[f32], cancel: &AtomicBool) -> Result<String, String> {
        let a = &self.api;
        let s = unsafe { (a.online_stream)(self.recognizer) };
        if s.is_null() {
            return Err("The local engine did not start".into());
        }
        let n = i32::try_from(pcm.len()).map_err(|_| "The recording is too long".to_string())?;
        let tail = vec![0f32; (TAIL_PADDING_SECS * RATE as f32) as usize];
        unsafe {
            (a.online_accept)(s, RATE, pcm.as_ptr(), n);
            (a.online_accept)(s, RATE, tail.as_ptr(), tail.len() as i32);
            (a.online_finished)(s);
            while (a.online_ready)(self.recognizer, s) == 1 {
                if cancel.load(Ordering::Relaxed) {
                    break;
                }
                (a.online_decode)(self.recognizer, s);
            }
        }
        let r = unsafe { (a.online_result)(self.recognizer, s) };
        let text = result_text(r);
        unsafe {
            if !r.is_null() {
                (a.online_result_destroy)(r);
            }
            (a.online_stream_destroy)(s);
        }
        Ok(text)
    }

    fn offline(&mut self, pcm: &[f32]) -> Result<String, String> {
        let a = &self.api;
        let s = unsafe { (a.offline_stream)(self.recognizer) };
        if s.is_null() {
            return Err("The local engine did not start".into());
        }
        let n = i32::try_from(pcm.len()).map_err(|_| "The recording is too long".to_string())?;
        unsafe {
            (a.offline_accept)(s, RATE, pcm.as_ptr(), n);
            (a.offline_decode)(self.recognizer, s);
        }
        let r = unsafe { (a.offline_result)(s) };
        let text = result_text(r);
        unsafe {
            if !r.is_null() {
                (a.offline_result_destroy)(r);
            }
            (a.offline_stream_destroy)(s);
        }
        Ok(text)
    }
}

/// Creates an offline recognizer: the settings every model shares, then the
/// model's own fields. The strings only need to live until it is created,
/// which copies them.
fn offline_recognizer(
    api: &Api,
    tokens: &Path,
    threads: i32,
    model: impl FnOnce(&mut Block<OFFLINE_CONFIG_SIZE>),
) -> Result<P, String> {
    let t = c_path(tokens)?;
    let cpu = CString::new("cpu").unwrap_or_default();
    let greedy = CString::new("greedy_search").unwrap_or_default();
    let mut b = Block::<OFFLINE_CONFIG_SIZE>::new();
    b.int(offline::SAMPLE_RATE, RATE);
    b.int(offline::FEATURE_DIM, 80);
    b.ptr(offline::TOKENS, t.as_ptr());
    b.int(offline::NUM_THREADS, threads);
    b.ptr(offline::PROVIDER, cpu.as_ptr());
    b.ptr(offline::DECODING_METHOD, greedy.as_ptr());
    b.int(offline::MAX_ACTIVE_PATHS, 4);
    model(&mut b);
    // SAFETY: a zeroed config with the fields above, laid out as c-api.h
    // 2.0.4 declares (checked by the layout test).
    Ok(unsafe { (api.offline_create)(b.0.as_ptr() as *const c_void) })
}

/// The text of a recognizer result: its first field, `const char *text`.
fn result_text(r: *const *const c_char) -> String {
    if r.is_null() {
        return String::new();
    }
    let t = unsafe { *r };
    if t.is_null() {
        return String::new();
    }
    unsafe { CStr::from_ptr(t) }.to_string_lossy().into_owned()
}

impl Drop for Sherpa {
    fn drop(&mut self) {
        if !self.recognizer.is_null() {
            unsafe {
                if self.online {
                    (self.api.online_destroy)(self.recognizer);
                } else {
                    (self.api.offline_destroy)(self.recognizer);
                }
            }
        }
    }
}

/// Splits a recording into parts of at most `max` samples, each cut at the
/// quietest 100 ms in the last third of the part, so words are not split.
fn parts_of(samples: &[i16], max: usize) -> Vec<std::ops::Range<usize>> {
    let frame = (RATE / 10) as usize;
    let mut out = Vec::new();
    let mut start = 0;
    while samples.len() - start > max {
        let lo = start + max * 2 / 3;
        let hi = start + max - frame;
        let cut = (lo..hi)
            .step_by(frame)
            .min_by_key(|&i| {
                samples[i..i + frame]
                    .iter()
                    .map(|&s| (s as i64).unsigned_abs())
                    .sum::<u64>()
            })
            .map_or(start + max, |i| i + frame / 2);
        out.push(start..cut);
        start = cut;
    }
    out.push(start..samples.len());
    out
}

unsafe fn resolve(lib: &Library) -> Result<Api, libloading::Error> {
    macro_rules! f {
        ($name:literal) => {
            // SAFETY: the signature is the one c-api.h declares at v2.0.4.
            *unsafe { lib.get(concat!($name, "\0").as_bytes())? }
        };
    }
    Ok(Api {
        version: f!("SherpaOnnxGetVersionStr"),
        online_create: f!("SherpaOnnxCreateOnlineRecognizer"),
        online_destroy: f!("SherpaOnnxDestroyOnlineRecognizer"),
        online_stream: f!("SherpaOnnxCreateOnlineStream"),
        online_stream_destroy: f!("SherpaOnnxDestroyOnlineStream"),
        online_accept: f!("SherpaOnnxOnlineStreamAcceptWaveform"),
        online_finished: f!("SherpaOnnxOnlineStreamInputFinished"),
        online_ready: f!("SherpaOnnxIsOnlineStreamReady"),
        online_decode: f!("SherpaOnnxDecodeOnlineStream"),
        online_result: f!("SherpaOnnxGetOnlineStreamResult"),
        online_result_destroy: f!("SherpaOnnxDestroyOnlineRecognizerResult"),
        offline_create: f!("SherpaOnnxCreateOfflineRecognizer"),
        offline_destroy: f!("SherpaOnnxDestroyOfflineRecognizer"),
        offline_stream: f!("SherpaOnnxCreateOfflineStream"),
        offline_stream_destroy: f!("SherpaOnnxDestroyOfflineStream"),
        offline_accept: f!("SherpaOnnxAcceptWaveformOffline"),
        offline_decode: f!("SherpaOnnxDecodeOfflineStream"),
        offline_result: f!("SherpaOnnxGetOfflineStreamResult"),
        offline_result_destroy: f!("SherpaOnnxDestroyOfflineRecognizerResult"),
    })
}

unsafe fn resolve_vad(lib: &Library) -> Result<VadApi, libloading::Error> {
    macro_rules! f {
        ($name:literal) => {
            // SAFETY: the signature is the one c-api.h declares at v2.0.4.
            *unsafe { lib.get(concat!($name, "\0").as_bytes())? }
        };
    }
    Ok(VadApi {
        version: f!("SherpaOnnxGetVersionStr"),
        create: f!("SherpaOnnxCreateVoiceActivityDetector"),
        destroy: f!("SherpaOnnxDestroyVoiceActivityDetector"),
        accept: f!("SherpaOnnxVoiceActivityDetectorAcceptWaveform"),
        empty: f!("SherpaOnnxVoiceActivityDetectorEmpty"),
        detected: f!("SherpaOnnxVoiceActivityDetectorDetected"),
        pop: f!("SherpaOnnxVoiceActivityDetectorPop"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vad_fields_fit_their_block() {
        for at in [vad::MODEL, vad::PROVIDER] {
            assert!(at.is_multiple_of(8) && at + 8 <= VAD_CONFIG_SIZE);
        }
        for at in [
            vad::THRESHOLD,
            vad::MIN_SILENCE,
            vad::MIN_SPEECH,
            vad::WINDOW,
            vad::MAX_SPEECH,
            vad::SAMPLE_RATE,
            vad::NUM_THREADS,
        ] {
            assert!(at.is_multiple_of(4) && at + 4 <= VAD_CONFIG_SIZE);
        }
    }

    /// Runs Silero over a recording when VOCALIS_SHERPA_DIR (the two DLLs),
    /// VOCALIS_VAD_MODEL and VOCALIS_SHERPA_WAV are set: one 0/1 per 50 ms.
    #[test]
    #[ignore]
    fn detects_speech_in_a_real_recording() {
        let dir = std::path::PathBuf::from(std::env::var("VOCALIS_SHERPA_DIR").unwrap());
        let model = std::env::var("VOCALIS_VAD_MODEL").unwrap();
        let wav = std::fs::read(std::env::var("VOCALIS_SHERPA_WAV").unwrap()).unwrap();
        let mut v = Vad::load(
            &dir.join("onnxruntime.dll"),
            &dir.join("sherpa-onnx-c-api.dll"),
            Path::new(&model),
        )
        .unwrap();
        let samples: Vec<i16> = wav[44..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&b| i16::from_le_bytes(b))
            .collect();
        let flags: String = samples
            .chunks(800)
            .map(|f| if v.push(f) { '1' } else { '0' })
            .collect();
        eprintln!("{flags}");
    }

    #[test]
    fn every_field_fits_its_block_and_keeps_its_alignment() {
        for at in [
            online::ENCODER,
            online::DECODER,
            online::JOINER,
            online::TOKENS,
            online::PROVIDER,
            online::DECODING_METHOD,
        ] {
            assert!(at.is_multiple_of(8) && at + 8 <= ONLINE_CONFIG_SIZE);
        }
        for at in [
            online::SAMPLE_RATE,
            online::FEATURE_DIM,
            online::NUM_THREADS,
            online::MAX_ACTIVE_PATHS,
        ] {
            assert!(at.is_multiple_of(4) && at + 4 <= ONLINE_CONFIG_SIZE);
        }
        for at in [
            offline::TRANSDUCER_ENCODER,
            offline::TRANSDUCER_DECODER,
            offline::TRANSDUCER_JOINER,
            offline::MODEL_TYPE,
            offline::OMNILINGUAL_MODEL,
            offline::MOONSHINE_ENCODER,
            offline::MOONSHINE_MERGED_DECODER,
            offline::TOKENS,
            offline::PROVIDER,
            offline::DECODING_METHOD,
        ] {
            assert!(at.is_multiple_of(8) && at + 8 <= OFFLINE_CONFIG_SIZE);
        }
        for at in [
            offline::SAMPLE_RATE,
            offline::FEATURE_DIM,
            offline::NUM_THREADS,
            offline::MAX_ACTIVE_PATHS,
        ] {
            assert!(at.is_multiple_of(4) && at + 4 <= OFFLINE_CONFIG_SIZE);
        }
        assert_eq!(std::mem::align_of::<Block<8>>(), 8);
    }

    #[test]
    fn a_block_writes_values_in_place() {
        let mut b = Block::<16>::new();
        b.int(4, 0x0102_0304);
        b.ptr(8, 0x1122_3344_5566_7788usize as *const c_char);
        assert_eq!(&b.0[..4], &[0; 4]);
        assert_eq!(&b.0[4..8], &0x0102_0304i32.to_ne_bytes());
        assert_eq!(&b.0[8..], &0x1122_3344_5566_7788usize.to_ne_bytes());
    }

    #[test]
    fn long_recordings_are_cut_at_quiet_moments() {
        let rate = RATE as usize;
        // 50 s of loud sound with a silent 0.5 s at 18 s and at 37 s.
        let mut s = vec![8000i16; rate * 50];
        for q in [18, 37] {
            s[q * rate..q * rate + rate / 2].fill(0);
        }
        let parts = parts_of(&s, 20 * rate);
        assert_eq!(parts.first().unwrap().start, 0);
        assert_eq!(parts.last().unwrap().end, s.len());
        for w in parts.windows(2) {
            assert_eq!(w[0].end, w[1].start);
        }
        for p in &parts {
            assert!(p.len() <= 20 * rate);
        }
        // Each cut lands inside a silence.
        for p in &parts[..parts.len() - 1] {
            assert_eq!(s[p.end], 0, "cut at {} s", p.end as f32 / rate as f32);
        }
        assert_eq!(parts_of(&s[..rate * 5], 20 * rate), vec![0..rate * 5]);
    }

    /// Writes recordings with the real library and a real model, given by
    /// VOCALIS_SHERPA_DIR (the two DLLs), VOCALIS_SHERPA_MODEL (moonshine, bn,
    /// parakeet or omnilingual), VOCALIS_SHERPA_FILES (the model folder) and VOCALIS_SHERPA_WAV.
    #[test]
    #[ignore]
    fn writes_a_real_recording_with_a_specialist() {
        let dir = std::path::PathBuf::from(std::env::var("VOCALIS_SHERPA_DIR").unwrap());
        let files = std::path::PathBuf::from(std::env::var("VOCALIS_SHERPA_FILES").unwrap());
        let kind = std::env::var("VOCALIS_SHERPA_MODEL").unwrap();
        let wav = std::env::var("VOCALIS_SHERPA_WAV").unwrap();
        let f = |n: &str| files.join(n);
        let (a, b, c, d) = match kind.as_str() {
            "moonshine" => (
                f("moonshine-tiny-en-encoder.ort"),
                f("moonshine-tiny-en-decoder.ort"),
                f(""),
                f("moonshine-tiny-en-tokens.txt"),
            ),
            "bn" => (
                f("bn-vosk-encoder.int8.onnx"),
                f("bn-vosk-decoder.onnx"),
                f("bn-vosk-joiner.onnx"),
                f("bn-vosk-tokens.txt"),
            ),
            "parakeet" => (
                f("parakeet-v3-encoder.int8.onnx"),
                f("parakeet-v3-decoder.int8.onnx"),
                f("parakeet-v3-joiner.int8.onnx"),
                f("parakeet-v3-tokens.txt"),
            ),
            _ => (
                f("omnilingual-300m.int8.onnx"),
                f(""),
                f(""),
                f("omnilingual-300m-tokens.txt"),
            ),
        };
        let model = match kind.as_str() {
            "moonshine" => Model::Moonshine {
                encoder: &a,
                decoder: &b,
                tokens: &d,
            },
            "bn" => Model::Transducer {
                encoder: &a,
                decoder: &b,
                joiner: &c,
                tokens: &d,
            },
            "parakeet" => Model::NemoTransducer {
                encoder: &a,
                decoder: &b,
                joiner: &c,
                tokens: &d,
            },
            _ => Model::Omnilingual {
                model: &a,
                tokens: &d,
            },
        };
        let t0 = std::time::Instant::now();
        let mut s = Sherpa::load(
            &dir.join("onnxruntime.dll"),
            &dir.join("sherpa-onnx-c-api.dll"),
            &model,
            2,
        )
        .unwrap();
        let loaded = t0.elapsed();
        let cancel = AtomicBool::new(false);
        let mut list: Vec<_> = if Path::new(&wav).is_dir() {
            std::fs::read_dir(&wav)
                .unwrap()
                .filter_map(|e| e.ok().map(|e| e.path()))
                .collect()
        } else {
            vec![wav.into()]
        };
        list.sort();
        for f in list {
            let bytes = std::fs::read(&f).unwrap();
            let pcm = crate::whisper::samples(&bytes[44..]);
            let t = std::time::Instant::now();
            let text = s.transcribe(&pcm, &cancel).unwrap();
            eprintln!(
                "load {:?}, write {:?} for {:.1} s\t{}\t[x] {}",
                loaded,
                t.elapsed(),
                pcm.len() as f32 / 16000.0,
                f.file_name().unwrap().to_string_lossy(),
                text
            );
        }
    }
}
