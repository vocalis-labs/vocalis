//! The local engine's files and lifecycle: which runtime and models exist,
//! downloading them, checking them, choosing a model for this PC, and keeping
//! one loaded only while it is used.
//!
//! Every file is pinned to one version and checked against a SHA-256 written
//! here before it is used, so a file that was changed on the server, cut
//! short, or tampered with on disk is never loaded. Files live in the
//! per-user local data folder, which other users cannot write to.

use crate::whisper::{self, Whisper};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

/// The whisper.cpp tag the runtime is built from (scripts/whisper-runtime).
/// Changing it means rebuilding the runtime and updating the hashes below
/// and the structs in whisper.rs.
pub const WHISPER_TAG: &str = "b5907";

const RUNTIME_URL: &str =
    "https://github.com/vocalis-labs/vocalis/releases/download/whisper-runtime-b5907/";
const MODEL_URL: &str = "https://huggingface.co/ggerganov/whisper.cpp/resolve/5359861c739e955e79d9a303bcbc70fb988958b1/";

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
        sha256: "2ce0a9b83517196847e734a62ad9fe409ac9a2b19c8acf21c847686bafd37070",
    },
    Asset {
        id: "avx",
        file: "whisper-avx.dll",
        base: RUNTIME_URL,
        size: 2_142_208,
        sha256: "c5c1876eb285491fd2662ff006320ef73a6c484c9baad75e4cbfe936744f4c14",
    },
    Asset {
        id: "sse42",
        file: "whisper-sse42.dll",
        base: RUNTIME_URL,
        size: 1_978_880,
        sha256: "5b37eec2f2fdf3fa39d44e43f97bc2cf2f3e17862a3b407bc72c163915267cfe",
    },
];

/// Whisper models, quantized (q5_1). All write the same 99 languages.
pub const MODELS: [Asset; 3] = [
    Asset {
        id: "whisper-tiny",
        file: "ggml-tiny-q5_1.bin",
        base: MODEL_URL,
        size: 32_152_673,
        sha256: "818710568da3ca15689e31a743197b520007872ff9576237bda97bd1b469c3d7",
    },
    Asset {
        id: "whisper-base",
        file: "ggml-base-q5_1.bin",
        base: MODEL_URL,
        size: 59_707_625,
        sha256: "422f1ae452ade6f30a004d7e5c6a43195e4433bc370bf23fac9cc591f01a8898",
    },
    Asset {
        id: "whisper-small",
        file: "ggml-small-q5_1.bin",
        base: MODEL_URL,
        size: 190_085_487,
        sha256: "ae85e4a935d7a567bd102fe55afc16bb595bdb618e11b2fc7591bc08120411bb",
    },
];

pub fn model(id: &str) -> Option<&'static Asset> {
    MODELS.iter().find(|m| m.id == id)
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

pub fn runtime() -> Option<&'static Asset> {
    let level = cpu_level()?;
    RUNTIMES.iter().find(|r| r.id == level)
}

/// Installed memory in GB, or 0 when Windows does not say.
fn memory_gb() -> f64 {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut m: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    m.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
    if unsafe { GlobalMemoryStatusEx(&mut m) } == 0 {
        return 0.0;
    }
    m.ullTotalPhys as f64 / (1024.0 * 1024.0 * 1024.0)
}

/// Logical processors this process may run on: the processor mask when
/// Windows gives one (a PC with up to 64), else what Rust reports.
fn logical_cores() -> usize {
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

fn threads_for(logical: usize) -> usize {
    (logical / 2).clamp(1, 4)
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

/// The model a setting names, or the one suggested for this PC when it is
/// empty or unknown.
pub fn chosen(setting: &str) -> &'static str {
    model(setting)
        .map(|m| m.id)
        .unwrap_or_else(|| recommended(cpu_level(), logical_cores(), memory_gb()))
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

pub fn installed(a: &Asset) -> bool {
    path_of(a).is_some_and(|p| p.exists())
}

/// Removes a model, or everything when `id` is None (runtime included).
pub fn delete(id: Option<&str>) -> Result<(), String> {
    unload();
    let d = dir().ok_or("No local data folder")?;
    let targets: Vec<PathBuf> = match id {
        Some(id) => {
            let m = model(id).ok_or("Unknown model")?;
            let p = path_of(m).ok_or("No local data folder")?;
            vec![stamp_path(&p), part_path(&p), p]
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

struct Loaded {
    engine: Whisper,
    model: &'static str,
    used: Instant,
}

static ENGINE: LazyLock<Mutex<Option<Loaded>>> = LazyLock::new(|| Mutex::new(None));

/// How long a loaded model stays in memory after its last dictation.
pub const IDLE_UNLOAD: Duration = Duration::from_secs(5 * 60);

/// The engine for `model_id`, loading it first (runtime and model checked).
fn with_engine<T>(model_id: &str, f: impl FnOnce(&mut Whisper) -> T) -> Result<T, String> {
    let m = model(model_id).ok_or("Choose a local model in Settings")?;
    let mut slot = ENGINE.lock().unwrap_or_else(|e| e.into_inner());
    if slot.as_ref().is_none_or(|l| l.model != m.id) {
        *slot = None;
        let rt = runtime().ok_or("This computer's processor is too old for the local engine")?;
        if !verified(rt) || !verified(m) {
            return Err("The local engine is not downloaded yet. Download it in Settings".into());
        }
        let engine = Whisper::load(
            &path_of(rt).ok_or("No local data folder")?,
            &path_of(m).ok_or("No local data folder")?,
        )?;
        *slot = Some(Loaded {
            engine,
            model: m.id,
            used: Instant::now(),
        });
    }
    let l = slot.as_mut().expect("loaded above");
    l.used = Instant::now();
    Ok(f(&mut l.engine))
}

/// Loads the model ahead of a dictation, so writing starts at once.
pub fn prepare(model_id: &str) {
    let _ = with_engine(model_id, |_| ());
}

/// Frees the model if it has not been used for [`IDLE_UNLOAD`].
pub fn unload_if_idle() {
    if let Ok(mut slot) = ENGINE.try_lock()
        && slot
            .as_ref()
            .is_some_and(|l| l.used.elapsed() >= IDLE_UNLOAD)
    {
        *slot = None;
    }
}

pub fn unload() {
    *ENGINE.lock().unwrap_or_else(|e| e.into_inner()) = None;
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
    let samples = whisper::samples(job.pcm);
    let language = match job.languages {
        [one] => Some(whisper::code_for(one)),
        _ => None,
    };
    let prompt = prompt_for(job.words);
    let fit = job.model != "whisper-tiny";
    with_engine(job.model, |w| {
        w.transcribe(&whisper::Request {
            samples: &samples,
            language: language.as_deref(),
            prompt: &prompt,
            threads: threads(),
            fit_window: fit,
            cancel: job.cancel,
        })
    })?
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
    prepare(model_id);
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

pub fn status(chosen: &str) -> Value {
    let level = cpu_level();
    let cores = logical_cores();
    let memory = memory_gb();
    let rt = runtime();
    json!({
        "supported": rt.is_some(),
        "engine": format!("whisper.cpp {WHISPER_TAG}"),
        "cpu": level,
        "cores": cores,
        "memoryGb": (memory * 10.0).round() / 10.0,
        "threads": threads(),
        "recommended": recommended(level, cores, memory),
        "runtime": rt.map(|r| json!({ "size": r.size, "installed": installed(r) })),
        "models": MODELS.iter().map(|m| json!({
            "id": m.id,
            "size": m.size,
            "installed": installed(m),
        })).collect::<Vec<_>>(),
        "chosen": chosen,
        "loaded": ENGINE.try_lock().ok().and_then(|s| s.as_ref().map(|l| l.model)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_file_is_pinned_with_a_hash_and_a_size() {
        for a in RUNTIMES.iter().chain(MODELS.iter()) {
            assert_eq!(a.sha256.len(), 64, "{}", a.id);
            assert!(
                a.sha256
                    .chars()
                    .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
            );
            assert!(a.size > 1_000_000, "{}", a.id);
            assert!(a.url().starts_with("https://"), "{}", a.id);
            assert!(
                !a.url().contains("/main/"),
                "{} must name a fixed revision",
                a.id
            );
        }
        assert!(RUNTIMES.iter().all(|r| r.url().contains(WHISPER_TAG)));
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
    fn threads_never_fill_the_processors() {
        assert_eq!(threads_for(1), 1);
        assert_eq!(threads_for(2), 1);
        assert_eq!(threads_for(3), 1);
        assert_eq!(threads_for(4), 2);
        assert_eq!(threads_for(8), 4);
        assert_eq!(threads_for(64), 4);
        for n in 2..=64 {
            assert!(threads_for(n) * 2 <= n);
        }
    }

    #[test]
    fn this_pc_has_a_runtime_and_threads_leave_room() {
        assert!(runtime().is_some());
        let t = threads();
        assert!((1..=4).contains(&t));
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
            model("whisper-base").map(|m| m.file),
            Some("ggml-base-q5_1.bin")
        );
        assert!(model("whisper-huge").is_none());
    }
}
