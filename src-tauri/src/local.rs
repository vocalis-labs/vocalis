//! The local engine's files and lifecycle: which runtime and models exist,
//! downloading them, checking them, choosing a model for this PC, and keeping
//! one loaded only while it is used.
//!
//! Every file is pinned to one version and checked against a SHA-256 written
//! here before it is used, so a file that was changed on the server, cut
//! short, or tampered with on disk is never loaded. Files live in the
//! per-user local data folder, which other users cannot write to.

use crate::sherpa::{self, Sherpa};
use crate::whisper::{self, Whisper};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

/// The whisper.cpp tag the runtime is built from (scripts/whisper-runtime).
/// The "-2" build adds language detection to the exports.
/// Changing it means rebuilding the runtime and updating the hashes below
/// and the structs in whisper.rs.
pub const WHISPER_TAG: &str = "b5907";

const RUNTIME_URL: &str =
    "https://github.com/vocalis-labs/vocalis/releases/download/whisper-runtime-b5907-2/";
const MODEL_URL: &str = "https://huggingface.co/ggerganov/whisper.cpp/resolve/5359861c739e955e79d9a303bcbc70fb988958b1/";
/// The specialists and their runtime: sherpa-onnx 2.0.4 (static C runtime
/// build) with onnxruntime 1.28.2, Moonshine tiny English, and Vosk's small
/// Bangla model with its encoder's matrix weights quantized to 8 bits
/// (scripts/local-models/quantize.py). Mirrored on one release, with their
/// licences, so every file comes from one place Vocalis controls.
const SPECIALIST_URL: &str =
    "https://github.com/vocalis-labs/vocalis/releases/download/local-models-1/";
/// Larger models for strong PCs and for languages Whisper does not know:
/// Parakeet TDT 0.6B v3 (int8, CC-BY-4.0, NVIDIA) and Omnilingual ASR 300M
/// CTC v2 (int8, Apache-2.0, Meta), as sherpa-onnx exported them.
const LARGE_URL: &str = "https://github.com/vocalis-labs/vocalis/releases/download/local-models-2/";

/// Silero VAD v4 (MIT), as sherpa-onnx exported it: tells speech from noise
/// for hands-free pauses. Needs the sherpa-onnx runtime.
const VAD_URL: &str = "https://github.com/vocalis-labs/vocalis/releases/download/local-models-3/";

/// What Settings and the download command call the pause detector.
pub const VAD_ID: &str = "silero-vad";

/// A file to download: where from, how big, and its SHA-256.
#[derive(Debug, PartialEq)]
pub struct Asset {
    pub id: &'static str,
    pub file: &'static str,
    base: &'static str,
    pub size: u64,
    sha256: &'static str,
}

impl Asset {
    fn url(&self) -> String {
        format!("{}{}", self.base, self.file)
    }
}

/// One runtime per CPU level; [`cpu_level`] picks the fastest this CPU runs.
const RUNTIMES: [Asset; 3] = [
    Asset {
        id: "avx2",
        file: "whisper-avx2.dll",
        base: RUNTIME_URL,
        size: 2_122_752,
        sha256: "cb9471e521d3aef2688cb41b70faee4beb3341aef59b6d28f050c6cf849eae63",
    },
    Asset {
        id: "avx",
        file: "whisper-avx.dll",
        base: RUNTIME_URL,
        size: 2_142_208,
        sha256: "0481fdd054356dedf56d6660b39fd746fc1b96ccdd8d6af4b2f7993b38708a0d",
    },
    Asset {
        id: "sse42",
        file: "whisper-sse42.dll",
        base: RUNTIME_URL,
        size: 1_978_880,
        sha256: "e68688adb4a6c82c0280a9e82a9a21082ca20d48bac439aaae967897d8a84c75",
    },
];

/// The sherpa-onnx runtime, for the specialists. onnxruntime first: it is
/// loaded before the library that imports it.
const SHERPA_RUNTIME: [Asset; 2] = [
    Asset {
        id: "onnxruntime",
        file: "onnxruntime.dll",
        base: SPECIALIST_URL,
        size: 14_782_464,
        sha256: "6d1f09122e4337740564c01dcb342491e768c27c9bd19d32bc56f41d0d9671c8",
    },
    Asset {
        id: "sherpa-onnx",
        file: "sherpa-onnx-c-api.dll",
        base: SPECIALIST_URL,
        size: 4_547_072,
        sha256: "78e437a937b9d9b56c7002dc201762e4a8a41cb172f594392af18c60d1ddac1f",
    },
];

const SILERO: Asset = Asset {
    id: VAD_ID,
    file: "silero_vad.onnx",
    base: VAD_URL,
    size: 643_854,
    sha256: "9e2449e1087496d8d4caba907f23e0bd3f78d91fa552479bb9c23ac09cbb1fd6",
};

/// The pause detector's files, runtime first, or None on a processor too
/// old for the runtime.
pub fn vad_files() -> Option<Vec<&'static Asset>> {
    let mut v = runtime_for(Kind::Moonshine)?;
    v.push(&SILERO);
    Some(v)
}

/// The pause detector and its runtime are on disk (checked again on load).
pub fn vad_installed() -> bool {
    vad_files().is_some_and(|f| f.into_iter().all(present))
}

/// Loads Silero for one recording. Blocking: call it off the async threads.
pub fn load_vad() -> Result<sherpa::Vad, String> {
    let f = vad_files().ok_or("This computer's processor is too old for the local engine")?;
    if !f.iter().copied().all(verified) {
        return Err("The pause detector is not downloaded yet".into());
    }
    sherpa::Vad::load(&path(f[0])?, &path(f[1])?, &path(f[2])?)
}

/// How a model writes, which decides the runtime it needs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Whisper,
    Moonshine,
    Transducer,
    NemoTransducer,
    Omnilingual,
}

/// Where Settings lists a model.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Group {
    /// Whisper: every language, sized for any PC.
    Every,
    /// Small models made for one language.
    One,
    /// Large models, for strong PCs.
    Strong,
    /// Languages Whisper does not know.
    More,
}

/// A model: its files and the languages it writes.
pub struct Model {
    pub id: &'static str,
    pub kind: Kind,
    pub group: Group,
    pub files: &'static [Asset],
    /// Language codes it writes; empty for every language Whisper knows.
    pub languages: &'static [&'static str],
}

impl Model {
    pub fn size(&self) -> u64 {
        self.files.iter().map(|f| f.size).sum()
    }
}

/// The 25 languages Parakeet v3 writes.
const PARAKEET_LANGUAGES: &[&str] = &[
    "en", "bg", "hr", "cs", "da", "nl", "et", "fi", "fr", "de", "el", "hu", "it", "lv", "lt", "mt",
    "pl", "pt", "ro", "sk", "sl", "es", "sv", "ru", "uk",
];

pub const MODELS: [Model; 8] = [
    Model {
        id: "whisper-tiny",
        kind: Kind::Whisper,
        group: Group::Every,
        languages: &[],
        files: &[Asset {
            id: "whisper-tiny",
            file: "ggml-tiny-q5_1.bin",
            base: MODEL_URL,
            size: 32_152_673,
            sha256: "818710568da3ca15689e31a743197b520007872ff9576237bda97bd1b469c3d7",
        }],
    },
    Model {
        id: "whisper-base",
        kind: Kind::Whisper,
        group: Group::Every,
        languages: &[],
        files: &[Asset {
            id: "whisper-base",
            file: "ggml-base-q5_1.bin",
            base: MODEL_URL,
            size: 59_707_625,
            sha256: "422f1ae452ade6f30a004d7e5c6a43195e4433bc370bf23fac9cc591f01a8898",
        }],
    },
    Model {
        id: "whisper-small",
        kind: Kind::Whisper,
        group: Group::Every,
        languages: &[],
        files: &[Asset {
            id: "whisper-small",
            file: "ggml-small-q5_1.bin",
            base: MODEL_URL,
            size: 190_085_487,
            sha256: "ae85e4a935d7a567bd102fe55afc16bb595bdb618e11b2fc7591bc08120411bb",
        }],
    },
    Model {
        id: "whisper-turbo",
        kind: Kind::Whisper,
        group: Group::Strong,
        languages: &[],
        files: &[Asset {
            id: "whisper-turbo",
            file: "ggml-large-v3-turbo-q5_0.bin",
            base: MODEL_URL,
            size: 574_041_195,
            sha256: "394221709cd5ad1f40c46e6031ca61bce88931e6e088c188294c6d5a55ffa7e2",
        }],
    },
    Model {
        id: "parakeet-v3",
        kind: Kind::NemoTransducer,
        group: Group::Strong,
        languages: PARAKEET_LANGUAGES,
        files: &[
            Asset {
                id: "parakeet-v3-encoder",
                file: "parakeet-v3-encoder.int8.onnx",
                base: LARGE_URL,
                size: 653_312_901,
                sha256: "269c3819b33395c9a85b68afa6378d76cb52ccb2f38cb9e657285c23e0a1ebe8",
            },
            Asset {
                id: "parakeet-v3-decoder",
                file: "parakeet-v3-decoder.int8.onnx",
                base: LARGE_URL,
                size: 11_845_274,
                sha256: "0222a86147299d4dee90edf95b6d13827edb42ad8b7c9cf0b2582f030937c0b5",
            },
            Asset {
                id: "parakeet-v3-joiner",
                file: "parakeet-v3-joiner.int8.onnx",
                base: LARGE_URL,
                size: 6_355_277,
                sha256: "cbd02f3696e9944970111fb439d9c3fd365a80374565f13f2b9c7007d253fc98",
            },
            Asset {
                id: "parakeet-v3-tokens",
                file: "parakeet-v3-tokens.txt",
                base: LARGE_URL,
                size: 93_939,
                sha256: "d58544679ea4bc6ac563d1f545eb7d474bd6cfa467f0a6e2c1dc1c7d37e3c35d",
            },
        ],
    },
    Model {
        id: "moonshine-tiny-en",
        kind: Kind::Moonshine,
        group: Group::One,
        languages: &["en"],
        files: &[
            Asset {
                id: "moonshine-encoder",
                file: "moonshine-tiny-en-encoder.ort",
                base: SPECIALIST_URL,
                size: 13_281_600,
                sha256: "94e90a4654fc45cdfedb77c4c08e1739f48862998e58fada384b25118134f221",
            },
            Asset {
                id: "moonshine-decoder",
                file: "moonshine-tiny-en-decoder.ort",
                base: SPECIALIST_URL,
                size: 30_412_256,
                sha256: "cf524c4862d36e9e5ab032eddc73637efd822d70e868ac575cf1a46e1e4708a0",
            },
            Asset {
                id: "moonshine-tokens",
                file: "moonshine-tiny-en-tokens.txt",
                base: SPECIALIST_URL,
                size: 549_350,
                sha256: "2870d843e14c1e187bf1913a521562a63b53933814bd7f2145120468f494a049",
            },
        ],
    },
    Model {
        id: "vosk-bn",
        kind: Kind::Transducer,
        group: Group::One,
        languages: &["bn"],
        files: &[
            Asset {
                id: "vosk-bn-encoder",
                file: "bn-vosk-encoder.int8.onnx",
                base: SPECIALIST_URL,
                size: 26_214_060,
                sha256: "8457d3a60b2baf0cf98079f3480ef7f192f62b0f7c6312dd181f9cf36869449a",
            },
            Asset {
                id: "vosk-bn-decoder",
                file: "bn-vosk-decoder.onnx",
                base: SPECIALIST_URL,
                size: 2_093_080,
                sha256: "fc03e8ca154593b95748198a56de115d4e6048d97c41692f93dfefb05f3693b4",
            },
            Asset {
                id: "vosk-bn-joiner",
                file: "bn-vosk-joiner.onnx",
                base: SPECIALIST_URL,
                size: 1_026_462,
                sha256: "1df7319f4f9c36d7130cacaf629e1d52e904070e7a14bca9d4f209edeb162da6",
            },
            Asset {
                id: "vosk-bn-tokens",
                file: "bn-vosk-tokens.txt",
                base: SPECIALIST_URL,
                size: 6_252,
                sha256: "6f3a4d64d7da07e7dd7f3fd679e07607be3ec149d1b807726dbb8bbcc80a9fe1",
            },
        ],
    },
    Model {
        id: "omnilingual-300m",
        kind: Kind::Omnilingual,
        group: Group::More,
        languages: &[],
        files: &[
            Asset {
                id: "omnilingual-300m",
                file: "omnilingual-300m.int8.onnx",
                base: LARGE_URL,
                size: 365_841_453,
                sha256: "e3042b2f3b3ef0af2211bf99d2b4bf94a21f5ac0e9898827e7dd6d003a860e91",
            },
            Asset {
                id: "omnilingual-300m-tokens",
                file: "omnilingual-300m-tokens.txt",
                base: LARGE_URL,
                size: 90_630,
                sha256: "7d99997ef207ff14c2cfe825f2aa037528ea250113cc3c6392bfe49326884ba6",
            },
        ],
    },
];

pub fn model(id: &str) -> Option<&'static Model> {
    MODELS.iter().find(|m| m.id == id)
}

/// The languages Whisper writes (whisper.cpp's list, as Vocalis spells them
/// after [`whisper::code_for`]).
const WHISPER_LANGUAGES: [&str; 100] = [
    "en", "zh", "de", "es", "ru", "ko", "fr", "ja", "pt", "tr", "pl", "ca", "nl", "ar", "sv", "it",
    "id", "hi", "fi", "vi", "he", "uk", "el", "ms", "cs", "ro", "da", "hu", "ta", "no", "th", "ur",
    "hr", "bg", "lt", "la", "mi", "ml", "cy", "sk", "te", "fa", "lv", "bn", "sr", "az", "sl", "kn",
    "et", "mk", "br", "eu", "is", "hy", "ne", "mn", "bs", "kk", "sq", "sw", "gl", "mr", "pa", "si",
    "km", "sn", "yo", "so", "af", "oc", "ka", "be", "tg", "sd", "gu", "am", "yi", "lo", "uz", "fo",
    "ht", "ps", "tk", "nn", "mt", "sa", "lb", "my", "bo", "tl", "mg", "as", "tt", "haw", "ln",
    "ha", "ba", "jw", "su", "yue",
];

/// Word error (character error for Chinese and Japanese) measured on real
/// FLEURS recordings, 8 per language, each person on their own microphone
/// (docs/LOCAL-ENGINE.md, "Real voices"). Bangla and English were checked
/// again on 40 each.
const MEASURED: &[(&str, &str, u16)] = &[
    ("whisper-small", "ar", 27),
    ("whisper-small", "bn", 113),
    ("whisper-small", "zh", 14),
    ("whisper-small", "de", 6),
    ("whisper-small", "en", 12),
    ("whisper-small", "es", 3),
    ("whisper-small", "fr", 11),
    ("whisper-small", "hi", 56),
    ("whisper-small", "id", 20),
    ("whisper-small", "ja", 9),
    ("whisper-small", "pt", 8),
    ("whisper-small", "ru", 21),
    ("whisper-small", "tr", 18),
    ("whisper-small", "ur", 41),
    ("whisper-base", "ar", 53),
    ("whisper-base", "bn", 115),
    ("whisper-base", "zh", 27),
    ("whisper-base", "de", 16),
    ("whisper-base", "en", 11),
    ("whisper-base", "es", 9),
    ("whisper-base", "fr", 31),
    ("whisper-base", "hi", 102),
    ("whisper-base", "id", 37),
    ("whisper-base", "ja", 19),
    ("whisper-base", "pt", 14),
    ("whisper-base", "ru", 25),
    ("whisper-base", "tr", 37),
    ("whisper-base", "ur", 60),
    ("whisper-tiny", "en", 15),
    ("whisper-tiny", "bn", 110),
    ("whisper-turbo", "en", 10),
    ("whisper-turbo", "bn", 110),
    ("omnilingual-300m", "ar", 18),
    ("omnilingual-300m", "bn", 39),
    ("omnilingual-300m", "zh", 20),
    ("omnilingual-300m", "de", 22),
    ("omnilingual-300m", "en", 18),
    ("omnilingual-300m", "es", 5),
    ("omnilingual-300m", "fr", 23),
    ("omnilingual-300m", "hi", 34),
    ("omnilingual-300m", "id", 17),
    ("omnilingual-300m", "ja", 26),
    ("omnilingual-300m", "pt", 18),
    ("omnilingual-300m", "ru", 30),
    ("omnilingual-300m", "tr", 27),
    ("omnilingual-300m", "ur", 87),
    ("parakeet-v3", "de", 4),
    ("parakeet-v3", "en", 8),
    ("parakeet-v3", "es", 16),
    ("parakeet-v3", "fr", 6),
    ("parakeet-v3", "pt", 8),
    ("parakeet-v3", "ru", 12),
    ("moonshine-tiny-en", "en", 12),
    ("vosk-bn", "bn", 19),
];

/// How well `model` writes one of the person's languages: good up to 20%
/// measured error, fair below 35%, poor from there. What was not measured
/// is "untested"; a language the model cannot write is "other" or "none".
pub fn quality(language: &str, model_id: &str) -> &'static str {
    let code = whisper::code_for(language);
    let c = code.as_str();
    let Some(m) = model(model_id) else {
        return "none";
    };
    if let Some(&(_, _, err)) = MEASURED.iter().find(|(id, l, _)| *id == m.id && *l == c) {
        return match err {
            0..=20 => "good",
            21..=34 => "fair",
            _ => "poor",
        };
    }
    match m.kind {
        Kind::Omnilingual => "untested",
        Kind::Whisper if WHISPER_LANGUAGES.contains(&c) => "untested",
        Kind::Whisper => "none",
        _ if !m.languages.contains(&c) => "other",
        _ => "untested",
    }
}

/// Where the local engine keeps its files.
pub fn dir() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA")
        .map(|a| PathBuf::from(a).join("app.vocalis.desktop").join("local"))
}

// ---------- this PC ----------

/// The CPU features the runtimes need, newest first.
fn cpu_level() -> Option<&'static str> {
    #[cfg(target_arch = "x86_64")]
    {
        if is_x86_feature_detected!("avx2")
            && is_x86_feature_detected!("fma")
            && is_x86_feature_detected!("f16c")
        {
            return Some("avx2");
        }
        if is_x86_feature_detected!("avx") {
            return Some("avx");
        }
        if is_x86_feature_detected!("sse4.2") {
            return Some("sse42");
        }
    }
    None
}

/// The whisper.cpp runtime for this processor.
pub fn runtime() -> Option<&'static Asset> {
    let level = cpu_level()?;
    RUNTIMES.iter().find(|r| r.id == level)
}

/// The runtime files a kind of model needs on this PC, or None when the
/// processor is too old for any of them.
pub fn runtime_for(kind: Kind) -> Option<Vec<&'static Asset>> {
    cpu_level()?;
    Some(match kind {
        Kind::Whisper => vec![runtime()?],
        Kind::Moonshine | Kind::Transducer | Kind::NemoTransducer | Kind::Omnilingual => {
            SHERPA_RUNTIME.iter().collect()
        }
    })
}

/// Every file a model needs, runtime first.
pub fn files_for(m: &Model) -> Option<Vec<&'static Asset>> {
    let mut v = runtime_for(m.kind)?;
    v.extend(m.files.iter());
    Some(v)
}

/// Installed and free memory in bytes, or None when Windows does not say.
fn memory() -> Option<(u64, u64)> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut m: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    m.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
    if unsafe { GlobalMemoryStatusEx(&mut m) } == 0 {
        return None;
    }
    Some((m.ullTotalPhys, m.ullAvailPhys))
}

/// Installed memory in GB, or 0 when Windows does not say.
pub(crate) fn memory_gb() -> f64 {
    memory().map_or(0.0, |(total, _)| total as f64 / (1024.0 * 1024.0 * 1024.0))
}

/// A model needs about its size again in working memory on top of its
/// files; one that would not fit in the free memory is not loaded, so a
/// weak PC is not pushed into swapping.
fn fits_in_memory(model_bytes: u64, free: u64) -> bool {
    free >= model_bytes.saturating_mul(3) / 2 + 256 * 1024 * 1024
}

/// Logical processors this process may run on: the processor mask when
/// Windows gives one (a PC with up to 64), else what Rust reports.
pub(crate) fn logical_cores() -> usize {
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessAffinityMask};
    let (mut mine, mut system) = (0usize, 0usize);
    let ok = unsafe { GetProcessAffinityMask(GetCurrentProcess(), &mut mine, &mut system) };
    if ok != 0 && mine != 0 {
        return mine.count_ones() as usize;
    }
    std::thread::available_parallelism().map_or(2, |n| n.get())
}

/// Threads for a dictation: half the logical processors, 1 to 4.
///
/// Measured: whisper.cpp's threads wait for each other by spinning, so when
/// they fill every processor the process may use, any other work there stalls
/// them all; 2 threads on 2 processors took 60x longer than 1 thread. With
/// half the processors left free they speed up as expected. Half also keeps
/// the PC responsive: a PC with 2 cores and 4 threads uses 2, one with 2
/// processors uses 1.
pub fn threads() -> usize {
    threads_for(logical_cores())
}

/// Half the processors, at most 6. Measured on an i5-14400 (16 threads),
/// Whisper small on 16 s of English: 4 threads 2.8 s, 6 threads 2.1 s, 8
/// threads 2.1 s.
fn threads_for(logical: usize) -> usize {
    (logical / 2).clamp(1, 6)
}

/// The model to suggest: small on a PC that writes it in a few seconds
/// (AVX2, 8+ threads, 8 GB+), base everywhere else. Measured on an i5-14400:
/// 12 s of speech takes base 0.8 s and small 2.9 s on 4 threads.
pub fn recommended(level: Option<&str>, cores: usize, memory_gb: f64) -> &'static str {
    if level == Some("avx2") && cores >= 8 && memory_gb >= 7.5 {
        "whisper-small"
    } else {
        "whisper-base"
    }
}

fn suggested() -> &'static str {
    recommended(cpu_level(), logical_cores(), memory_gb())
}

/// The model Automatic would pick for `languages` on this PC if any could
/// be downloaded: the single download the simple view offers.
pub fn best(languages: &[String]) -> &'static str {
    route(languages, suggested(), |_| false)
}

/// Every download Automatic needs for `languages` on this PC: [`best`], and
/// when that is not Whisper and several languages are chosen, Whisper too.
/// It hears which language is spoken and writes those the first cannot.
pub fn needs(languages: &[String]) -> Vec<&'static str> {
    needs_for(languages, suggested())
}

fn needs_for(languages: &[String], suggested: &'static str) -> Vec<&'static str> {
    let first = route(languages, suggested, |_| false);
    let mut codes: Vec<String> = languages.iter().map(|l| whisper::code_for(l)).collect();
    codes.sort();
    codes.dedup();
    let mut out = vec![first];
    if codes.len() >= 2 && model(first).is_some_and(|m| m.kind != Kind::Whisper) {
        out.push(suggested);
    }
    out
}

/// The model a setting names, or with "" (Automatic) the one for the
/// person's languages among those downloaded (see [`route`]).
pub fn chosen(setting: &str, languages: &[String]) -> &'static str {
    match model(setting) {
        Some(m) => m.id,
        None => route(languages, suggested(), |id| {
            model(id).is_some_and(installed)
        }),
    }
}

/// Automatic, among the downloaded models, first match wins:
/// - Bangla among the languages: the Bangla model, else Omnilingual (Whisper
///   writes Bangla in other scripts, measured).
/// - English alone: Parakeet (the most accurate, measured), else Moonshine
///   (as accurate as Whisper base, several times faster) unless this PC runs
///   Whisper small and has it.
/// - Only Parakeet's 25 European languages: Parakeet.
/// - A language Whisper does not know: Omnilingual.
/// - Otherwise Whisper: turbo for languages other than English when it is
///   downloaded, else the suggestion for this PC, else the best downloaded.
///
/// With nothing that fits downloaded, the model to download.
pub fn route(
    languages: &[String],
    suggested: &'static str,
    has: impl Fn(&str) -> bool,
) -> &'static str {
    let codes: Vec<String> = languages.iter().map(|l| whisper::code_for(l)).collect();
    let bangla = codes.iter().any(|c| c == "bn");
    let english_only = !codes.is_empty() && codes.iter().all(|c| c == "en");
    let european = !codes.is_empty()
        && codes
            .iter()
            .all(|c| PARAKEET_LANGUAGES.contains(&c.as_str()));
    let unknown = codes
        .iter()
        .any(|c| !WHISPER_LANGUAGES.contains(&c.as_str()));
    let strong_whisper = suggested == "whisper-small" && has("whisper-small");
    if bangla {
        if has("vosk-bn") {
            return "vosk-bn";
        }
        if has("omnilingual-300m") {
            return "omnilingual-300m";
        }
    }
    if english_only {
        if has("parakeet-v3") {
            return "parakeet-v3";
        }
        if has("moonshine-tiny-en") && !strong_whisper {
            return "moonshine-tiny-en";
        }
    }
    if european && !bangla && has("parakeet-v3") {
        return "parakeet-v3";
    }
    let omni_better = !codes.is_empty() && codes.iter().all(|c| OMNI_BETTER.contains(&c.as_str()));
    if (unknown || omni_better) && has("omnilingual-300m") {
        return "omnilingual-300m";
    }
    // Turbo writes English no better than small and is slower on a
    // processor (measured), so it is chosen for other languages only.
    if !english_only && !codes.is_empty() && has("whisper-turbo") {
        return "whisper-turbo";
    }
    if has(suggested) {
        return suggested;
    }
    if let Some(id) = [
        "whisper-small",
        "whisper-base",
        "whisper-tiny",
        "whisper-turbo",
    ]
    .into_iter()
    .find(|id| has(id))
    {
        return id;
    }
    if bangla {
        "vosk-bn"
    } else if english_only && suggested != "whisper-small" {
        "moonshine-tiny-en"
    } else if unknown || omni_better {
        "omnilingual-300m"
    } else {
        suggested
    }
}

// ---------- files on disk ----------

fn path_of(a: &Asset) -> Option<PathBuf> {
    let sub = if a.file.ends_with(".dll") {
        "runtime"
    } else {
        "models"
    };
    dir().map(|d| d.join(sub).join(a.file))
}

fn sha256_file(path: &Path) -> std::io::Result<String> {
    let mut f = std::fs::File::open(path)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(hex(&h.finalize()))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The size and time a file had when its hash was checked, stored next to
/// it: unchanged, it need not be hashed again before each load.
fn stamp(path: &Path) -> Option<String> {
    let m = std::fs::metadata(path).ok()?;
    let t = m
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?;
    Some(format!("{} {}", m.len(), t.as_nanos()))
}

fn stamp_path(path: &Path) -> PathBuf {
    let mut p = path.as_os_str().to_owned();
    p.push(".ok");
    PathBuf::from(p)
}

/// True when the file is there and is the pinned one. Small files (the
/// runtime) are hashed every time; models are hashed again only after they
/// changed on disk.
fn verified(a: &Asset) -> bool {
    let Some(path) = path_of(a) else {
        return false;
    };
    if std::fs::metadata(&path).map(|m| m.len()).ok() != Some(a.size) {
        return false;
    }
    if a.size > 8 * 1024 * 1024
        && let (Some(now), Ok(was)) = (stamp(&path), std::fs::read_to_string(stamp_path(&path)))
        && now == was.trim()
    {
        return true;
    }
    let ok = sha256_file(&path).is_ok_and(|h| h == a.sha256);
    if ok && let Some(s) = stamp(&path) {
        let _ = std::fs::write(stamp_path(&path), s);
    }
    ok
}

fn present(a: &Asset) -> bool {
    path_of(a).is_some_and(|p| p.exists())
}

/// True when every file of the model is on disk (checked again on load).
pub fn installed(m: &Model) -> bool {
    m.files.iter().all(present)
}

/// True when a model and its runtime are on disk.
pub fn ready(id: &str) -> bool {
    model(id).is_some_and(|m| installed(m) && runtime_installed(m.kind))
}

fn runtime_installed(kind: Kind) -> bool {
    runtime_for(kind).is_some_and(|r| r.into_iter().all(present))
}

/// Downloads again any runtime of a downloaded model that is on disk but
/// not the pinned one (an update changed it), quietly and one at a time.
pub async fn refresh_runtimes() {
    let mut done: Vec<&str> = Vec::new();
    for m in MODELS.iter().filter(|m| installed(m)) {
        for a in runtime_for(m.kind).unwrap_or_default() {
            if done.contains(&a.file) {
                continue;
            }
            done.push(a.file);
            let stale = present(a) && !verified(a);
            if stale {
                let cancel = AtomicBool::new(false);
                if let Err(e) = download(a, &|_, _| {}, &cancel).await {
                    eprintln!("vocalis local: could not refresh {}: {e}", a.file);
                }
            }
        }
    }
}

/// Removes a model, or everything when `id` is None (runtime included).
pub fn delete(id: Option<&str>) -> Result<(), String> {
    unload();
    let d = dir().ok_or("No local data folder")?;
    let targets: Vec<PathBuf> = match id {
        Some(id) => {
            // The pause detector shares the specialists' runtime.
            let sherpa_kept = |except: &str| {
                MODELS
                    .iter()
                    .any(|o| o.id != except && o.kind != Kind::Whisper && installed(o))
            };
            let mut files: Vec<&Asset> = Vec::new();
            if id == VAD_ID {
                files.push(&SILERO);
                if !sherpa_kept("") {
                    files.extend(runtime_for(Kind::Moonshine).unwrap_or_default());
                }
            } else {
                let m = model(id).ok_or("Unknown model")?;
                files.extend(m.files.iter());
                // Its runtime goes too when nothing else downloaded needs it.
                let shared = if m.kind == Kind::Whisper {
                    MODELS
                        .iter()
                        .any(|o| o.id != m.id && o.kind == Kind::Whisper && installed(o))
                } else {
                    sherpa_kept(m.id) || present(&SILERO)
                };
                if !shared {
                    files.extend(runtime_for(m.kind).unwrap_or_default());
                }
            }
            let mut v = Vec::new();
            for f in files {
                let p = path_of(f).ok_or("No local data folder")?;
                v.extend([stamp_path(&p), part_path(&p), p]);
            }
            v
        }
        None => vec![d],
    };
    for t in targets {
        let r = if t.is_dir() {
            std::fs::remove_dir_all(&t)
        } else {
            std::fs::remove_file(&t)
        };
        if let Err(e) = r
            && e.kind() != std::io::ErrorKind::NotFound
        {
            return Err(format!("Could not delete the local files ({e})"));
        }
    }
    Ok(())
}

// ---------- downloads ----------

fn part_path(path: &Path) -> PathBuf {
    let mut p = path.as_os_str().to_owned();
    p.push(".part");
    PathBuf::from(p)
}

/// Free space on the drive that holds `path`, or None when unknown.
fn free_space(path: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let mut p = path;
    while !p.exists() {
        p = p.parent()?;
    }
    let wide: Vec<u16> = p.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut free = 0u64;
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &mut free,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    (ok != 0).then_some(free)
}

static DOWNLOAD_CLIENT: LazyLock<reqwest::Client> = LazyLock::new(|| {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(20))
        .read_timeout(Duration::from_secs(60))
        .user_agent(concat!("Vocalis/", env!("CARGO_PKG_VERSION")))
        .https_only(true)
        .build()
        .expect("http client")
});

/// Bytes done and the total, at most a few times a second.
pub type Progress<'a> = &'a (dyn Fn(u64, u64) + Send + Sync);

/// Downloads `a` (continuing a cut-off download), checks its size and hash,
/// and only then moves it into place.
pub async fn download(
    a: &Asset,
    progress: Progress<'_>,
    cancel: &AtomicBool,
) -> Result<(), String> {
    let path = path_of(a).ok_or("No local data folder")?;
    if verified(a) {
        progress(a.size, a.size);
        return Ok(());
    }
    let folder = path.parent().ok_or("No local data folder")?;
    std::fs::create_dir_all(folder).map_err(|e| format!("Could not create the folder ({e})"))?;
    let part = part_path(&path);
    let mut have = std::fs::metadata(&part).map_or(0, |m| m.len());
    if have > a.size {
        let _ = std::fs::remove_file(&part);
        have = 0;
    }
    if let Some(free) = free_space(folder)
        && free < (a.size - have) + 64 * 1024 * 1024
    {
        let n = (a.size - have) / (1024 * 1024) + 64;
        return Err(format!("Not enough free disk space: {n} MB needed"));
    }

    let mut req = DOWNLOAD_CLIENT.get(a.url());
    if have > 0 {
        req = req.header("range", format!("bytes={have}-"));
    }
    let mut resp = req
        .send()
        .await
        .map_err(|_| "Could not connect. Check the internet connection".to_string())?;
    let status = resp.status();
    if status.as_u16() == 200 {
        have = 0;
    } else if status.as_u16() != 206 {
        return Err(format!("The download server answered {status}"));
    }

    let mut hasher = Sha256::new();
    let mut file = if have > 0 {
        // The part already on disk counts toward the hash.
        let mut f = std::fs::File::open(&part).map_err(|e| e.to_string())?;
        let mut buf = vec![0u8; 1 << 20];
        loop {
            let n = f.read(&mut buf).map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
        }
        std::fs::OpenOptions::new().append(true).open(&part)
    } else {
        std::fs::File::create(&part)
    }
    .map_err(|e| format!("Could not write the download ({e})"))?;

    let mut done = have;
    let mut shown = Instant::now() - Duration::from_secs(1);
    progress(done, a.size);
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err("Download cancelled".into());
        }
        let chunk = resp
            .chunk()
            .await
            .map_err(|_| "The download was interrupted. Try again to continue it".to_string())?;
        let Some(chunk) = chunk else { break };
        done += chunk.len() as u64;
        if done > a.size {
            drop(file);
            let _ = std::fs::remove_file(&part);
            return Err("The download is larger than expected and was discarded".into());
        }
        hasher.update(&chunk);
        file.write_all(&chunk)
            .map_err(|e| format!("Could not write the download ({e})"))?;
        if shown.elapsed() >= Duration::from_millis(250) {
            progress(done, a.size);
            shown = Instant::now();
        }
    }
    file.flush().map_err(|e| e.to_string())?;
    drop(file);
    if done != a.size {
        return Err("The download was interrupted. Try again to continue it".into());
    }
    if hex(&hasher.finalize()) != a.sha256 {
        let _ = std::fs::remove_file(&part);
        return Err("The downloaded file was not the expected one and was discarded".into());
    }
    std::fs::rename(&part, &path).map_err(|e| format!("Could not save the download ({e})"))?;
    if let Some(s) = stamp(&path) {
        let _ = std::fs::write(stamp_path(&path), s);
    }
    progress(a.size, a.size);
    Ok(())
}

// ---------- the loaded engine ----------

enum Engine {
    Whisper(Whisper),
    Sherpa(Sherpa),
}

struct Loaded {
    engine: Engine,
    model: &'static str,
    used: Instant,
}

/// The loaded models: with several languages a dictation can need the
/// language detector and two writers (the Bangla model and Whisper), so up
/// to [`MAX_LOADED`] stay loaded, the least recently used leaving first.
static ENGINE: LazyLock<Mutex<Vec<Loaded>>> = LazyLock::new(|| Mutex::new(Vec::new()));
const MAX_LOADED: usize = 3;

/// How long a loaded model stays in memory after its last dictation.
pub const IDLE_UNLOAD: Duration = Duration::from_secs(5 * 60);

fn path(a: &Asset) -> Result<PathBuf, String> {
    path_of(a).ok_or_else(|| "No local data folder".to_string())
}

fn load(m: &Model) -> Result<Engine, String> {
    let rt =
        runtime_for(m.kind).ok_or("This computer's processor is too old for the local engine")?;
    if !rt.iter().copied().chain(m.files.iter()).all(verified) {
        return Err("The local engine is not downloaded yet. Download it in Settings".into());
    }
    if let Some((_, free)) = memory()
        && !fits_in_memory(m.size(), free)
    {
        return Err(
            "Not enough free memory for this model. Close some apps or choose a smaller model"
                .into(),
        );
    }
    let f: Vec<PathBuf> = m.files.iter().map(path).collect::<Result<_, _>>()?;
    Ok(match m.kind {
        Kind::Whisper => Engine::Whisper(Whisper::load(&path(rt[0])?, &f[0])?),
        Kind::Moonshine => Engine::Sherpa(Sherpa::load(
            &path(rt[0])?,
            &path(rt[1])?,
            &sherpa::Model::Moonshine {
                encoder: &f[0],
                decoder: &f[1],
                tokens: &f[2],
            },
            threads(),
        )?),
        Kind::Transducer => Engine::Sherpa(Sherpa::load(
            &path(rt[0])?,
            &path(rt[1])?,
            &sherpa::Model::Transducer {
                encoder: &f[0],
                decoder: &f[1],
                joiner: &f[2],
                tokens: &f[3],
            },
            threads(),
        )?),
        Kind::NemoTransducer => Engine::Sherpa(Sherpa::load(
            &path(rt[0])?,
            &path(rt[1])?,
            &sherpa::Model::NemoTransducer {
                encoder: &f[0],
                decoder: &f[1],
                joiner: &f[2],
                tokens: &f[3],
            },
            threads(),
        )?),
        Kind::Omnilingual => Engine::Sherpa(Sherpa::load(
            &path(rt[0])?,
            &path(rt[1])?,
            &sherpa::Model::Omnilingual {
                model: &f[0],
                tokens: &f[1],
            },
            threads(),
        )?),
    })
}

/// The engine for `model_id`, loading it first (runtime and model checked).
fn with_engine<T>(model_id: &str, f: impl FnOnce(&mut Engine) -> T) -> Result<T, String> {
    let m = model(model_id).ok_or("Choose a local model in Settings")?;
    let mut slots = ENGINE.lock().unwrap_or_else(|e| e.into_inner());
    let i = match slots.iter().position(|l| l.model == m.id) {
        Some(i) => i,
        None => {
            // The least recently used model leaves memory before a new one
            // loads.
            if slots.len() >= MAX_LOADED
                && let Some(old) = (0..slots.len()).min_by_key(|&i| slots[i].used)
            {
                slots.remove(old);
            }
            slots.push(Loaded {
                engine: load(m)?,
                model: m.id,
                used: Instant::now(),
            });
            slots.len() - 1
        }
    };
    let l = &mut slots[i];
    l.used = Instant::now();
    Ok(f(&mut l.engine))
}

/// Loads the models a dictation will use while the person talks, so
/// writing starts at once. Measured: the first dictation after the models
/// left memory took 2.5 s instead of 0.6 s when the language detector and
/// the Bangla model loaded only after the recording stopped.
pub fn prepare(model_id: &str, languages: &[String]) {
    let has = |id: &str| model(id).is_some_and(installed);
    for id in to_prepare(model_id, languages, &has) {
        let _ = with_engine(id, |_| ());
    }
}

/// [`prepare`]'s models, in the order a dictation uses them: with several
/// languages the detector first, then the writer of each language; else
/// `given`. No more than stay loaded at once.
fn to_prepare<'a>(
    given: &'a str,
    languages: &[String],
    has: &impl Fn(&str) -> bool,
) -> Vec<&'a str> {
    let mut codes: Vec<String> = languages.iter().map(|l| whisper::code_for(l)).collect();
    codes.sort();
    codes.dedup();
    let mut ids: Vec<&'a str> = match detector(has) {
        Some(d) if codes.len() >= 2 => std::iter::once(d)
            .chain(codes.iter().map(|c| writer_for(c, given, has)))
            .collect(),
        _ => vec![given],
    };
    let mut seen = Vec::new();
    ids.retain(|id| {
        let first = !seen.contains(id);
        seen.push(*id);
        first
    });
    ids.truncate(MAX_LOADED);
    ids
}

/// Frees the model if it has not been used for [`IDLE_UNLOAD`].
pub fn unload_if_idle() {
    if let Ok(mut slots) = ENGINE.try_lock() {
        slots.retain(|l| l.used.elapsed() < IDLE_UNLOAD);
    }
}

pub fn unload() {
    ENGINE.lock().unwrap_or_else(|e| e.into_inner()).clear();
}

/// What a local dictation needs to know.
pub struct Job<'a> {
    pub model: &'a str,
    pub pcm: &'a [u8],
    /// The languages the person chose (BCP-47); one is forced, several or
    /// none are detected.
    pub languages: &'a [String],
    /// Dictionary words, to spell names the person's way.
    pub words: &'a [String],
    pub cancel: &'a AtomicBool,
}

/// Writes a dictation on this PC. Blocking: call it off the async threads.
pub fn transcribe(job: &Job) -> Result<whisper::Output, String> {
    // Hum filtered out and quiet speech brought up, as for Gemini. Measured
    // on 40 real recordings each through a quiet phone-band microphone: the
    // Bangla model's word error fell from 80% to 59%, Moonshine's in
    // background talk from 43% to 36%; clean recordings were unchanged.
    let samples = whisper::samples(&crate::voice::enhance(job.pcm));
    let mut codes: Vec<String> = job.languages.iter().map(|l| whisper::code_for(l)).collect();
    codes.sort();
    codes.dedup();
    let has = |id: &str| model(id).is_some_and(installed);
    // With several languages, the one spoken picks the writer and is forced
    // on Whisper: left to itself, Whisper picks from 99 languages.
    let (writer, language) = match codes.as_slice() {
        [one] => (job.model, Some(one.clone())),
        [] => (job.model, None),
        _ => match detector(&has) {
            Some(d) => {
                let among: Vec<&str> = codes.iter().map(String::as_str).collect();
                let heard = with_engine(d, |e| match e {
                    Engine::Whisper(w) => w.detect(&samples, &among, threads()),
                    Engine::Sherpa(_) => Ok(None),
                })??;
                match heard {
                    Some((code, _)) => (writer_for(&code, job.model, &has), Some(code)),
                    None => (job.model, None),
                }
            }
            None => (job.model, None),
        },
    };
    let prompt = prompt_for(job.words);
    let fit = writer != "whisper-tiny";
    // A one-language model says its language; others the one heard.
    let spoken = model(writer)
        .filter(|m| m.languages.len() == 1)
        .map(|m| m.languages[0].to_string())
        .or_else(|| language.clone())
        .unwrap_or_default();
    with_engine(writer, |e| match e {
        Engine::Whisper(w) => w.transcribe(&whisper::Request {
            samples: &samples,
            language: language.as_deref(),
            prompt: &prompt,
            threads: threads(),
            fit_window: fit,
            cancel: job.cancel,
        }),
        Engine::Sherpa(s) => s
            .transcribe(&samples, job.cancel)
            .map(|text| whisper::Output {
                text: finish_bangla(&text),
                language: spoken,
            }),
    })?
}

/// The model that writes `language` for someone who chose `languages`,
/// with `given` as the dictation's model (see [`transcribe`]).
fn writer_of(language: &str, languages: &[String], given: &'static str) -> &'static str {
    let has = |id: &str| model(id).is_some_and(installed);
    let mut codes: Vec<String> = languages.iter().map(|l| whisper::code_for(l)).collect();
    codes.sort();
    codes.dedup();
    if codes.len() >= 2 && detector(&has).is_some() {
        writer_for(&whisper::code_for(language), given, &has)
    } else {
        given
    }
}

/// Languages Omnilingual writes better than Whisper small, clean and noisy
/// (Hindi 34% against 56%, Arabic 18% against 27%, measured).
const OMNI_BETTER: &[&str] = &["hi", "ar"];

/// The Whisper model that hears which language is spoken: the smallest
/// downloaded (tiny hears it as well as small, measured, at a fraction of
/// the time), or None without one.
fn detector(has: &impl Fn(&str) -> bool) -> Option<&'static str> {
    [
        "whisper-tiny",
        "whisper-base",
        "whisper-small",
        "whisper-turbo",
    ]
    .into_iter()
    .find(|id| has(id))
}

/// The downloaded model that writes `code` best, starting from the one the
/// dictation was given (`given`: the person's choice or Automatic's):
/// - Bangla: the Bangla model, else Omnilingual. Whisper writes Bangla in
///   other scripts (measured), so this holds even over a hand-picked one.
/// - Another language `given` writes: `given`.
/// - Else English: Moonshine; a Parakeet language: Parakeet; else Whisper,
///   the suggestion for this PC first.
fn writer_for<'a>(code: &str, given: &'a str, has: &impl Fn(&str) -> bool) -> &'a str {
    if code == "bn" {
        return ["vosk-bn", "omnilingual-300m"]
            .into_iter()
            .find(|id| has(id))
            .unwrap_or(given);
    }
    // Omnilingual writes these better than Whisper small (measured).
    if OMNI_BETTER.contains(&code) && has("omnilingual-300m") {
        return "omnilingual-300m";
    }
    let writes = |id: &str| {
        model(id).is_some_and(|m| match m.kind {
            Kind::Whisper => WHISPER_LANGUAGES.contains(&code),
            Kind::Omnilingual => true,
            _ => m.languages.contains(&code),
        })
    };
    if writes(given) {
        return given;
    }
    if code == "en" && has("moonshine-tiny-en") {
        return "moonshine-tiny-en";
    }
    if PARAKEET_LANGUAGES.contains(&code) && has("parakeet-v3") {
        return "parakeet-v3";
    }
    [
        suggested(),
        "whisper-small",
        "whisper-base",
        "whisper-turbo",
        "whisper-tiny",
    ]
    .into_iter()
    .find(|id| has(id) && writes(id))
    .unwrap_or(given)
}

/// The Bangla model and Omnilingual write no punctuation. Bangla text gets
/// its sentence end: a question mark after a question word (কি, কী, নাকি),
/// else the Bangla full stop. A language model was measured for this and did
/// no better (docs/LOCAL-ENGINE.md). Other text is left as written.
fn finish_bangla(text: &str) -> String {
    let t = text.trim_end();
    let bangla = t
        .chars()
        .filter(|c| ('\u{0980}'..='\u{09FF}').contains(c))
        .count();
    let letters = t.chars().filter(|c| c.is_alphabetic()).count();
    if t.is_empty() || bangla * 2 < letters || t.ends_with(|c: char| "।?!.,;:".contains(c)) {
        return t.to_string();
    }
    let last = t.rsplit(' ').next().unwrap_or("");
    let mark = if ["কি", "কী", "নাকি"].contains(&last) {
        '?'
    } else {
        '।'
    };
    format!("{t}{mark}")
}

/// Dictionary words as Whisper's prompt: up to about 200 characters, which
/// stays well inside the 224 tokens it reads.
fn prompt_for(words: &[String]) -> String {
    let mut out = String::new();
    for w in words.iter().map(|w| w.trim()).filter(|w| !w.is_empty()) {
        if out.chars().count() + w.chars().count() + 2 > 200 {
            break;
        }
        if !out.is_empty() {
            out.push_str(", ");
        }
        out.push_str(w);
    }
    out
}

/// How long this PC takes for a 10-second dictation, with the model loaded.
pub fn speed_test(model_id: &str) -> Result<f64, String> {
    // Quiet noise: the encoder, which costs the most, does the same work
    // for any 10 seconds of sound.
    let mut seed = 0x2545_f491_u32;
    let pcm: Vec<u8> = (0..16000 * 10)
        .flat_map(|_| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            (((seed % 200) as i16) - 100).to_le_bytes()
        })
        .collect();
    prepare(model_id, &[]);
    let cancel = AtomicBool::new(false);
    let t = Instant::now();
    transcribe(&Job {
        model: model_id,
        pcm: &pcm,
        languages: &["en".to_string()],
        words: &[],
        cancel: &cancel,
    })?;
    Ok(t.elapsed().as_secs_f64())
}

// ---------- status for Settings ----------

pub fn status(setting: &str, languages: &[String]) -> Value {
    let level = cpu_level();
    let cores = logical_cores();
    let memory = memory_gb();
    let total = self::memory().map(|(t, _)| t);
    let in_use = chosen(setting, languages);
    json!({
        "supported": level.is_some(),
        "engine": format!("whisper.cpp {WHISPER_TAG}, sherpa-onnx {}", sherpa::VERSION),
        "cpu": level,
        "cores": cores,
        "memoryGb": (memory * 10.0).round() / 10.0,
        "threads": threads(),
        "recommended": recommended(level, cores, memory),
        "models": MODELS.iter().map(|m| {
            // The runtime is downloaded with the first model that needs it.
            let runtime = if runtime_installed(m.kind) {
                0
            } else {
                runtime_for(m.kind).map_or(0, |r| r.iter().map(|a| a.size).sum())
            };
            json!({
                "id": m.id,
                "size": m.size(),
                "runtime": runtime,
                "installed": installed(m),
                "languages": m.languages,
                "group": m.group,
                "fits": total.is_none_or(|t| fits_in_memory(m.size(), t)),
            })
        }).collect::<Vec<_>>(),
        "setting": setting,
        "inUse": in_use,
        // What Automatic wants for these languages on this PC, downloaded
        // or not: the one model a person needs.
        "best": best(languages),
        "needs": needs(languages),
        // Each language with the model that writes it: with several
        // languages and a Whisper model to hear them, the one for each.
        "languages": languages.iter().map(|l| {
            let by = writer_of(l, languages, in_use);
            json!({ "code": l, "quality": quality(l, by), "model": by })
        }).collect::<Vec<_>>(),
        "loaded": ENGINE.try_lock().ok().and_then(|s| s.iter().max_by_key(|l| l.used).map(|l| l.model)),
        "vad": {
            "installed": vad_installed(),
            // What is still to download: the runtime may be here already.
            "size": vad_files().map_or(0, |f| {
                f.iter().filter(|a| !present(a)).map(|a| a.size).sum::<u64>()
            }),
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_file_is_pinned_with_a_hash_and_a_size() {
        let files = MODELS.iter().flat_map(|m| m.files.iter());
        for a in RUNTIMES
            .iter()
            .chain(SHERPA_RUNTIME.iter())
            .chain([&SILERO])
            .chain(files)
        {
            assert_eq!(a.sha256.len(), 64, "{}", a.id);
            assert!(
                a.sha256
                    .chars()
                    .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
            );
            assert!(a.size > 1_000, "{}", a.id);
            assert!(a.url().starts_with("https://"), "{}", a.id);
            assert!(
                !a.url().contains("/main/"),
                "{} must name a fixed revision",
                a.id
            );
        }
        assert!(RUNTIMES.iter().all(|r| r.url().contains(WHISPER_TAG)));
        // Files that share a folder need names of their own.
        let mut names: Vec<&str> = RUNTIMES
            .iter()
            .chain(SHERPA_RUNTIME.iter())
            .chain(MODELS.iter().flat_map(|m| m.files.iter()))
            .map(|a| a.file)
            .collect();
        let n = names.len();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), n);
        // The library imports onnxruntime.dll by that name.
        assert_eq!(SHERPA_RUNTIME[0].file, "onnxruntime.dll");
    }

    #[test]
    fn each_kind_has_the_files_its_engine_reads() {
        for m in &MODELS {
            let n = match m.kind {
                Kind::Whisper => 1,
                Kind::Moonshine => 3,
                Kind::Transducer | Kind::NemoTransducer => 4,
                Kind::Omnilingual => 2,
            };
            assert_eq!(m.files.len(), n, "{}", m.id);
            assert!(
                crate::store::LOCAL_MODELS.contains(&m.id),
                "{} can be chosen",
                m.id
            );
        }
    }

    #[test]
    fn the_one_download_fits_the_languages() {
        let langs = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let none = |_: &str| false;
        assert_eq!(
            route(&langs(&["bn-BD", "en-US"]), "whisper-small", none),
            "vosk-bn"
        );
        assert_eq!(
            route(&langs(&["en-US"]), "whisper-base", none),
            "moonshine-tiny-en"
        );
        assert_eq!(
            route(&langs(&["hi-IN"]), "whisper-base", none),
            "omnilingual-300m"
        );
        assert_eq!(
            route(&langs(&["ur-PK"]), "whisper-base", none),
            "whisper-base"
        );
        assert_eq!(route(&[], "whisper-small", none), "whisper-small");
    }

    /// The whole local path on real recordings, with the models in
    /// LOCALAPPDATA: VOCALIS_E2E_WAV (a folder of 16 kHz mono WAV),
    /// VOCALIS_E2E_LANGS ("bn-BD,en-US") and VOCALIS_E2E_MODEL (the
    /// setting; empty for Automatic).
    #[test]
    #[ignore]
    fn writes_real_recordings_end_to_end() {
        let wav = std::env::var("VOCALIS_E2E_WAV").unwrap();
        let langs: Vec<String> = std::env::var("VOCALIS_E2E_LANGS")
            .unwrap()
            .split(',')
            .map(String::from)
            .collect();
        let setting = std::env::var("VOCALIS_E2E_MODEL").unwrap_or_default();
        let mut files: Vec<_> = std::fs::read_dir(&wav)
            .unwrap()
            .filter_map(|e| e.ok().map(|e| e.path()))
            .collect();
        files.sort();
        let cancel = AtomicBool::new(false);
        for f in files {
            let bytes = std::fs::read(&f).unwrap();
            let t = Instant::now();
            let out = transcribe(&Job {
                model: chosen(&setting, &langs),
                pcm: &bytes[44..],
                languages: &langs,
                words: &[],
                cancel: &cancel,
            })
            .unwrap();
            eprintln!(
                "load 0ms, write {:?} for x s\t{}\t[{}] {}",
                t.elapsed(),
                f.file_name().unwrap().to_string_lossy(),
                out.language,
                out.text
            );
        }
    }

    #[test]
    fn every_model_a_dictation_uses_loads_while_the_person_talks() {
        let langs = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let has = |id: &str| ["vosk-bn", "whisper-small", "whisper-tiny"].contains(&id);
        assert_eq!(
            to_prepare("whisper-small", &langs(&["bn-BD", "en-US"]), &has),
            ["whisper-tiny", "vosk-bn", "whisper-small"]
        );
        assert_eq!(
            to_prepare("whisper-small", &langs(&["en-US"]), &has),
            ["whisper-small"]
        );
        assert_eq!(to_prepare("vosk-bn", &[], &has), ["vosk-bn"]);
        // Never more than stay loaded at once.
        assert!(
            to_prepare(
                "whisper-small",
                &langs(&["bn-BD", "en-US", "hi-IN", "fr-FR"]),
                &has
            )
            .len()
                <= MAX_LOADED
        );
    }

    #[test]
    fn bangla_with_another_language_needs_whisper_too() {
        let langs = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            needs_for(&langs(&["bn-BD", "en-US"]), "whisper-base"),
            ["vosk-bn", "whisper-base"]
        );
        assert_eq!(needs_for(&langs(&["bn-BD"]), "whisper-base"), ["vosk-bn"]);
        assert_eq!(
            needs_for(&langs(&["en-US", "en-GB"]), "whisper-base"),
            ["moonshine-tiny-en"]
        );
        assert_eq!(
            needs_for(&langs(&["hi-IN", "en-US"]), "whisper-small"),
            ["whisper-small"]
        );
    }

    #[test]
    fn each_dictation_goes_to_the_model_for_the_language_heard() {
        let only = |ids: &'static [&'static str]| move |id: &str| ids.contains(&id);
        let both = only(&["vosk-bn", "whisper-small", "whisper-tiny"]);
        // Bangla goes to the Bangla model even over a hand-picked Whisper.
        assert_eq!(writer_for("bn", "whisper-small", &both), "vosk-bn");
        assert_eq!(writer_for("en", "whisper-small", &both), "whisper-small");
        // Automatic gave the Bangla model; English goes to Whisper.
        assert_eq!(writer_for("en", "vosk-bn", &both), "whisper-small");
        let moon = only(&["vosk-bn", "moonshine-tiny-en", "whisper-tiny"]);
        assert_eq!(writer_for("en", "vosk-bn", &moon), "moonshine-tiny-en");
        // Without the Bangla model, the given one stays.
        assert_eq!(
            writer_for("bn", "whisper-small", &only(&["whisper-small"])),
            "whisper-small"
        );
        // The smallest Whisper hears the language.
        assert_eq!(detector(&both), Some("whisper-tiny"));
        assert_eq!(detector(&only(&["vosk-bn"])), None);
    }

    #[test]
    fn automatic_picks_by_language_among_the_downloaded_models() {
        let langs = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let only = |ids: &'static [&'static str]| move |id: &str| ids.contains(&id);
        // Bangla goes to the Bangla model, alone or with English.
        assert_eq!(
            route(
                &langs(&["bn-BD"]),
                "whisper-base",
                only(&["vosk-bn", "whisper-base"])
            ),
            "vosk-bn"
        );
        assert_eq!(
            route(&langs(&["bn", "en"]), "whisper-base", only(&["vosk-bn"])),
            "vosk-bn"
        );
        // English alone goes to Moonshine, unless this PC has Whisper small.
        assert_eq!(
            route(
                &langs(&["en-US"]),
                "whisper-base",
                only(&["moonshine-tiny-en", "whisper-base"])
            ),
            "moonshine-tiny-en"
        );
        assert_eq!(
            route(
                &langs(&["en"]),
                "whisper-small",
                only(&["moonshine-tiny-en", "whisper-small"])
            ),
            "whisper-small"
        );
        assert_eq!(
            route(
                &langs(&["en"]),
                "whisper-small",
                only(&["moonshine-tiny-en"])
            ),
            "moonshine-tiny-en"
        );
        // Other languages, or none chosen: Whisper, the suggestion first.
        assert_eq!(
            route(
                &langs(&["es"]),
                "whisper-base",
                only(&["whisper-base", "vosk-bn"])
            ),
            "whisper-base"
        );
        assert_eq!(
            route(
                &[],
                "whisper-small",
                only(&["whisper-tiny", "moonshine-tiny-en"])
            ),
            "whisper-tiny"
        );
        assert_eq!(
            route(
                &langs(&["en", "es"]),
                "whisper-base",
                only(&["moonshine-tiny-en", "whisper-small"])
            ),
            "whisper-small"
        );
        // Parakeet, when downloaded, writes English and its European languages.
        let big = only(&[
            "parakeet-v3",
            "moonshine-tiny-en",
            "whisper-small",
            "omnilingual-300m",
            "vosk-bn",
        ]);
        assert_eq!(route(&langs(&["en"]), "whisper-small", big), "parakeet-v3");
        assert_eq!(
            route(&langs(&["de", "fr"]), "whisper-base", big),
            "parakeet-v3"
        );
        assert_eq!(route(&langs(&["bn", "en"]), "whisper-base", big), "vosk-bn");
        // Hindi and Arabic: Omnilingual writes them better (measured).
        assert_eq!(
            route(&langs(&["hi"]), "whisper-base", big),
            "omnilingual-300m"
        );
        assert_eq!(route(&langs(&["ur"]), "whisper-base", big), "whisper-small");
        // Omnilingual for languages Whisper does not know, and Bangla without
        // the Bangla model.
        assert_eq!(
            route(&langs(&["zu"]), "whisper-base", big),
            "omnilingual-300m"
        );
        assert_eq!(
            route(
                &langs(&["bn"]),
                "whisper-base",
                only(&["omnilingual-300m", "whisper-base"])
            ),
            "omnilingual-300m"
        );
        // Whisper turbo: for other languages, never ahead of faster English models.
        let two = |a: &'static str, b: &'static str| move |id: &str| id == a || id == b;
        assert_eq!(
            route(
                &langs(&["en"]),
                "whisper-base",
                two("moonshine-tiny-en", "whisper-turbo")
            ),
            "moonshine-tiny-en"
        );
        assert_eq!(
            route(
                &langs(&["en"]),
                "whisper-small",
                two("whisper-small", "whisper-turbo")
            ),
            "whisper-small"
        );
        assert_eq!(
            route(
                &langs(&["es"]),
                "whisper-small",
                two("whisper-turbo", "whisper-small")
            ),
            "whisper-turbo"
        );
        assert_eq!(
            route(&[], "whisper-base", two("whisper-turbo", "whisper-base")),
            "whisper-base"
        );
        assert_eq!(
            route(&[], "whisper-base", two("whisper-turbo", "")),
            "whisper-turbo"
        );
        // Nothing downloaded: what to download.
        assert_eq!(
            route(&langs(&["zu"]), "whisper-base", only(&[])),
            "omnilingual-300m"
        );
        assert_eq!(route(&langs(&["bn"]), "whisper-base", only(&[])), "vosk-bn");
        assert_eq!(
            route(&langs(&["en"]), "whisper-base", only(&[])),
            "moonshine-tiny-en"
        );
        assert_eq!(
            route(&langs(&["fr"]), "whisper-small", only(&[])),
            "whisper-small"
        );
    }

    #[test]
    fn only_measured_languages_are_called_good_or_poor() {
        assert_eq!(quality("en-GB", "moonshine-tiny-en"), "good");
        assert_eq!(quality("en-GB", "whisper-base"), "good");
        assert_eq!(quality("bn-BD", "vosk-bn"), "good");
        assert_eq!(quality("bn-BD", "whisper-small"), "poor");
        assert_eq!(quality("es-ES", "whisper-base"), "good");
        assert_eq!(quality("ru", "whisper-base"), "fair");
        assert_eq!(quality("hi-IN", "whisper-small"), "poor");
        assert_eq!(quality("hi-IN", "omnilingual-300m"), "fair");
        assert_eq!(quality("sw", "whisper-base"), "untested");
        assert_eq!(quality("fil", "whisper-base"), "untested");
        assert_eq!(quality("zu", "whisper-base"), "none");
        // A one-language model writes the others in its own letters.
        assert_eq!(quality("en-US", "vosk-bn"), "other");
        assert_eq!(quality("bn", "moonshine-tiny-en"), "other");
        assert_eq!(quality("en", "nothing"), "none");
        assert_eq!(quality("en", "parakeet-v3"), "good");
        assert_eq!(quality("de", "parakeet-v3"), "good");
        assert_eq!(quality("it", "parakeet-v3"), "untested");
        assert_eq!(quality("bn", "parakeet-v3"), "other");
        assert_eq!(quality("bn", "omnilingual-300m"), "poor");
        assert_eq!(quality("zu", "omnilingual-300m"), "untested");
        assert_eq!(quality("en", "whisper-turbo"), "good");
    }

    #[test]
    fn a_strong_pc_gets_small_and_every_other_pc_base() {
        assert_eq!(recommended(Some("avx2"), 16, 16.0), "whisper-small");
        assert_eq!(recommended(Some("avx2"), 8, 8.0), "whisper-small");
        assert_eq!(recommended(Some("avx2"), 4, 16.0), "whisper-base");
        assert_eq!(recommended(Some("avx2"), 16, 4.0), "whisper-base");
        assert_eq!(recommended(Some("avx"), 16, 16.0), "whisper-base");
        assert_eq!(recommended(None, 2, 2.0), "whisper-base");
    }

    #[test]
    fn bangla_text_gets_its_sentence_end() {
        assert_eq!(finish_bangla("আমি বাড়ি যাচ্ছি"), "আমি বাড়ি যাচ্ছি।");
        assert_eq!(finish_bangla("তুমি কি আসবে কি "), "তুমি কি আসবে কি?");
        assert_eq!(finish_bangla("তুমি আসবে নাকি"), "তুমি আসবে নাকি?");
        assert_eq!(finish_bangla("আমি বাড়ি যাচ্ছি।"), "আমি বাড়ি যাচ্ছি।");
        assert_eq!(finish_bangla("আমি বাড়ি যাচ্ছি?"), "আমি বাড়ি যাচ্ছি?");
        // Not Bangla, or mostly not: left as it is.
        assert_eq!(finish_bangla("see you tomorrow"), "see you tomorrow");
        assert_eq!(
            finish_bangla("meeting at the office আজ"),
            "meeting at the office আজ"
        );
        assert_eq!(finish_bangla(""), "");
    }

    #[test]
    fn a_model_loads_only_with_room_to_spare() {
        const MB: u64 = 1024 * 1024;
        assert!(fits_in_memory(100 * MB, 1024 * MB));
        assert!(
            !fits_in_memory(670 * MB, 1024 * MB),
            "Parakeet on a PC with 1 GB free"
        );
        assert!(fits_in_memory(670 * MB, 2048 * MB));
        assert!(
            !fits_in_memory(4096 * MB, 4096 * MB),
            "never all the free memory"
        );
    }

    #[test]
    fn threads_never_fill_the_processors() {
        assert_eq!(threads_for(1), 1);
        assert_eq!(threads_for(2), 1);
        assert_eq!(threads_for(3), 1);
        assert_eq!(threads_for(4), 2);
        assert_eq!(threads_for(8), 4);
        assert_eq!(threads_for(12), 6);
        assert_eq!(threads_for(16), 6);
        assert_eq!(threads_for(64), 6);
        for n in 2..=64 {
            assert!(threads_for(n) * 2 <= n);
        }
    }

    #[test]
    fn this_pc_has_a_runtime_and_threads_leave_room() {
        assert!(runtime().is_some());
        let t = threads();
        assert!((1..=6).contains(&t));
        assert!(t <= logical_cores());
    }

    #[test]
    fn the_prompt_keeps_whole_words_within_the_limit() {
        let words: Vec<String> = (0..100).map(|i| format!("Name{i}")).collect();
        let p = prompt_for(&words);
        assert!(p.chars().count() <= 200);
        assert!(p.starts_with("Name0, Name1"));
        assert!(!p.ends_with(", "));
        assert_eq!(prompt_for(&["  ".into(), "Rahim".into()]), "Rahim");
        assert_eq!(prompt_for(&[]), "");
    }

    #[test]
    fn hashes_are_lowercase_hex() {
        assert_eq!(hex(&[0x00, 0xab, 0x10]), "00ab10");
        let dir = std::env::temp_dir().join(format!("vocalis-hash-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("x");
        std::fs::write(&f, b"abc").unwrap();
        assert_eq!(
            sha256_file(&f).unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_model_is_found_by_id() {
        assert_eq!(
            model("whisper-base").map(|m| m.files[0].file),
            Some("ggml-base-q5_1.bin")
        );
        assert_eq!(model("vosk-bn").map(|m| m.size()), Some(29_339_854));
        assert!(model("whisper-huge").is_none());
    }
}
