//! Transcribe a file: an audio or video file goes to Gemini's Files API,
//! comes back as timestamped lines, and is turned into text or SRT
//! subtitles. Nothing is decoded on the PC: Gemini reads the file itself.

use crate::gemini::{self, Cancel, GeminiError, Kind};
use serde_json::{Value, json};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::Duration;

/// The Files API takes files up to 2 GB.
pub const MAX_BYTES: u64 = 2 * 1024 * 1024 * 1024;

/// Extension → MIME type, as the Gemini API names them.
const TYPES: [(&str, &str); 19] = [
    ("mp3", "audio/mp3"),
    ("m4a", "audio/m4a"),
    ("wav", "audio/wav"),
    ("aac", "audio/aac"),
    ("ogg", "audio/ogg"),
    ("oga", "audio/ogg"),
    ("opus", "audio/opus"),
    ("flac", "audio/flac"),
    ("aif", "audio/aiff"),
    ("aiff", "audio/aiff"),
    ("mp4", "video/mp4"),
    ("m4v", "video/mp4"),
    ("mov", "video/mov"),
    ("webm", "video/webm"),
    ("mpeg", "video/mpeg"),
    ("mpg", "video/mpg"),
    ("avi", "video/avi"),
    ("wmv", "video/wmv"),
    ("3gp", "video/3gpp"),
];

/// The Open dialog's filter.
pub const FILTER: [(&str, &str); 1] = [(
    "Audio and video",
    "*.mp3;*.m4a;*.wav;*.aac;*.ogg;*.oga;*.opus;*.flac;*.aif;*.aiff;*.mp4;*.m4v;*.mov;*.webm;*.mpeg;*.mpg;*.avi;*.wmv;*.3gp",
)];

pub fn mime_for(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    TYPES.iter().find(|(e, _)| *e == ext).map(|(_, m)| *m)
}

/// A file someone dropped or chose, checked: known type, not too big.
#[derive(Clone, Debug)]
pub struct Picked {
    pub path: PathBuf,
    pub name: String,
    pub size: u64,
    pub mime: &'static str,
}

pub fn check(path: &Path) -> Result<Picked, String> {
    let mime = mime_for(path).ok_or("Vocalis can't transcribe this kind of file.")?;
    let meta = std::fs::metadata(path).map_err(|_| "The file could not be read.")?;
    if !meta.is_file() {
        return Err("The file could not be read.".into());
    }
    if meta.len() == 0 {
        return Err("The file is empty.".into());
    }
    if meta.len() > MAX_BYTES {
        return Err("The file is larger than 2 GB.".into());
    }
    Ok(Picked {
        path: path.to_path_buf(),
        name: path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default(),
        size: meta.len(),
        mime,
    })
}

impl Picked {
    pub fn view(&self) -> Value {
        json!({ "name": self.name, "size": self.size, "video": self.mime.starts_with("video/") })
    }
}

/// The instructions for Gemini.
pub fn system_prompt(language_names: &[String], words: &[String], speakers: bool) -> String {
    let mut s = String::from(
        "You transcribe recordings. Write down what is said, in the language and script it is \
         spoken in. Never translate. Keep every word; leave out only stutters and filler sounds \
         such as um and uh. Add punctuation.\n\
         Answer in plain text only: no Markdown, no headings, no notes. Start every line with the \
         time it begins in the recording as [MM:SS] (minutes can go past 59, for example \
         [75:20]), then the words. Start a new line at the \
         end of each sentence or at a pause, and keep each line under about 15 seconds of speech.\n\
         If nothing is said in the recording, answer only: [00:00] (no speech)",
    );
    if speakers {
        s.push_str(
            "\nWhen the speaker changes, write a label after the time: Speaker 1:, Speaker 2: and \
             so on, or the person's name once it is said. Write the label only when the speaker \
             changes.",
        );
    }
    if !language_names.is_empty() {
        s.push_str(&format!(
            "\nThe speakers use these languages: {}.",
            language_names.join(", ")
        ));
    }
    if !words.is_empty() {
        let list: Vec<String> = words
            .iter()
            .take(300)
            .map(|w| serde_json::to_string(w).unwrap_or_default())
            .collect();
        s.push_str(&format!(
            "\nWhen these names and terms are said, spell them exactly like this: {}.",
            list.join(", ")
        ));
    }
    s
}

pub const FIRST_ASK: &str = "Transcribe this recording.";
pub const GO_ON: &str =
    "Continue the transcript exactly where you stopped, in the same form. Do not repeat anything.";
/// At most this many answers for one file (the first and its continuations).
pub const MAX_PARTS: usize = 12;

/// Joins a continuation to the text so far: a line Gemini repeats at the
/// seam is kept once, and a line cut off in the middle is finished.
pub fn join_parts(so_far: &str, next: &str) -> String {
    let so_far = so_far.trim_end();
    let next = next.trim_start();
    if so_far.is_empty() {
        return next.to_string();
    }
    let last = so_far.lines().last().unwrap_or("").trim();
    let first = next.lines().next().unwrap_or("").trim();
    if !first.is_empty() && first == last {
        let rest = next.split_once('\n').map(|(_, r)| r).unwrap_or("");
        return format!("{so_far}\n{rest}").trim_end().to_string();
    }
    if !first.is_empty() && !TIME.is_match(first) {
        // The answer stopped inside a line: the next part finishes it.
        return format!("{so_far} {next}");
    }
    format!("{so_far}\n{next}")
}

static TIME: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r"^\s*\[(\d{1,2}):(\d{1,2})(?::(\d{1,2}))?(?:[.,]\d+)?\]\s*(.*)$").unwrap()
});

#[derive(Clone, Debug, PartialEq)]
pub struct Segment {
    pub start_ms: u64,
    pub text: String,
}

/// Reads Gemini's "[MM:SS] words" lines. A line without a time joins the
/// one before; times never go backwards. Three-part times are hours,
/// minutes and seconds, unless every one of them ends in ":00": Gemini
/// sometimes writes 6 seconds as [00:06:00], minutes:seconds:frames.
pub fn parse(raw: &str) -> Vec<Segment> {
    let three: Vec<u64> = raw
        .lines()
        .filter_map(|l| TIME.captures(l.trim()))
        .filter_map(|c| c.get(3).map(|m| m.as_str().parse::<u64>().unwrap_or(0)))
        .collect();
    let frames = three.len() > 1 && three.iter().all(|&x| x == 0);
    let mut out: Vec<Segment> = Vec::new();
    for line in raw.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with("```") {
            continue;
        }
        if let Some(c) = TIME.captures(line) {
            let n = |i: usize| c.get(i).map(|m| m.as_str().parse::<u64>().unwrap_or(0));
            let (a, b, third) = (n(1).unwrap_or(0), n(2).unwrap_or(0), n(3));
            let secs = match third {
                Some(sec) if !frames => a * 3600 + b * 60 + sec,
                _ => a * 60 + b,
            };
            let prev = out.last().map(|s| s.start_ms).unwrap_or(0);
            let text = c.get(4).map(|m| m.as_str().trim()).unwrap_or("");
            if text.is_empty() || text == "(no speech)" {
                continue;
            }
            out.push(Segment {
                start_ms: (secs * 1000).max(prev),
                text: text.to_string(),
            });
        } else if let Some(last) = out.last_mut() {
            last.text.push(' ');
            last.text.push_str(line);
        } else {
            out.push(Segment {
                start_ms: 0,
                text: line.to_string(),
            });
        }
    }
    out
}

fn stamp(ms: u64) -> String {
    format!(
        "{:02}:{:02}:{:02}",
        ms / 3_600_000,
        ms / 60_000 % 60,
        ms / 1000 % 60
    )
}

static LABEL: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"^([^\s:][^:]{0,30}):\s").unwrap());

/// The transcript as paragraphs: a new one when the speaker changes, after
/// 20 seconds or more between two lines, or when a paragraph gets long. With
/// `times`, one line per segment with its time instead.
pub fn text(segs: &[Segment], times: bool) -> String {
    if times {
        return segs
            .iter()
            .map(|s| format!("[{}] {}", stamp(s.start_ms), s.text))
            .collect::<Vec<_>>()
            .join("\n");
    }
    let mut out = String::new();
    let mut para_len = 0;
    for (i, s) in segs.iter().enumerate() {
        let new_speaker = LABEL.is_match(&s.text);
        let gap = i > 0 && s.start_ms.saturating_sub(segs[i - 1].start_ms) >= 20_000;
        if i > 0 && (new_speaker || gap || para_len > 600) {
            out.push_str("\n\n");
            para_len = 0;
        } else if i > 0 {
            out.push(' ');
        }
        out.push_str(&s.text);
        para_len += s.text.len();
    }
    out
}

/// SRT subtitles: each segment until the next one starts, at most 15 s.
pub fn srt(segs: &[Segment]) -> String {
    let t = |ms: u64| {
        format!(
            "{:02}:{:02}:{:02},{:03}",
            ms / 3_600_000,
            ms / 60_000 % 60,
            ms / 1000 % 60,
            ms % 1000
        )
    };
    let mut out = String::new();
    for (i, s) in segs.iter().enumerate() {
        let words = s.text.split_whitespace().count() as u64;
        let guess = (words * 450).clamp(1500, 10_000);
        let end = match segs.get(i + 1) {
            Some(n) if n.start_ms > s.start_ms => n.start_ms.min(s.start_ms + 15_000),
            _ => s.start_ms + guess,
        };
        out.push_str(&format!(
            "{}\r\n{} --> {}\r\n{}\r\n\r\n",
            i + 1,
            t(s.start_ms),
            t(end),
            s.text
        ));
    }
    out
}

/// Where a running transcription is.
pub enum Step {
    Upload { done: u64, total: u64 },
    Prepare,
    Write { part: usize },
}

/// Uploads the file, waits until Gemini can read it, asks for the
/// transcript (continuing when an answer hits the output limit) and
/// deletes the file from Gemini at the end, whatever happened.
pub async fn run(
    api_key: &str,
    model: &str,
    file: &Picked,
    system: &str,
    cancel: &Cancel,
    progress: impl Fn(Step),
) -> Result<String, GeminiError> {
    let (url, chunk) =
        gemini::upload_start(api_key, file.size, file.mime, &file.name, cancel).await?;
    let mut offset = 0u64;
    let mut info = Value::Null;
    progress(Step::Upload {
        done: 0,
        total: file.size,
    });
    while offset < file.size {
        let take = chunk.min((file.size - offset) as usize);
        let path = file.path.clone();
        let at = offset;
        let bytes = tokio::task::spawn_blocking(move || read_at(&path, at, take))
            .await
            .map_err(|_| GeminiError::new("The file could not be read.", Kind::Api))?
            .map_err(|_| GeminiError::new("The file could not be read.", Kind::Api))?;
        let last = offset + take as u64 >= file.size;
        if let Some(f) = gemini::upload_chunk(api_key, &url, bytes, offset, last, cancel).await? {
            info = f;
        }
        offset += take as u64;
        progress(Step::Upload {
            done: offset,
            total: file.size,
        });
    }
    let name = info
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    if name.is_empty() {
        return Err(GeminiError::new(
            "Gemini did not accept the upload",
            Kind::Api,
        ));
    }
    let result = transcribe_uploaded(
        api_key, model, &name, info, file.mime, system, cancel, &progress,
    )
    .await;
    gemini::delete_file(api_key, &name).await;
    result
}

fn read_at(path: &Path, offset: u64, len: usize) -> std::io::Result<Vec<u8>> {
    let mut f = std::fs::File::open(path)?;
    f.seek(SeekFrom::Start(offset))?;
    let mut buf = vec![0u8; len];
    f.read_exact(&mut buf)?;
    Ok(buf)
}

#[allow(clippy::too_many_arguments)]
async fn transcribe_uploaded(
    api_key: &str,
    model: &str,
    name: &str,
    mut info: Value,
    mime: &str,
    system: &str,
    cancel: &Cancel,
    progress: &impl Fn(Step),
) -> Result<String, GeminiError> {
    // Videos (and sometimes audio) are prepared before they can be read.
    let started = std::time::Instant::now();
    loop {
        match info
            .get("state")
            .and_then(Value::as_str)
            .unwrap_or("ACTIVE")
        {
            "ACTIVE" => break,
            "FAILED" => {
                return Err(GeminiError::new(
                    "Gemini could not read this file.",
                    Kind::Api,
                ));
            }
            _ => {}
        }
        if started.elapsed() > Duration::from_secs(20 * 60) {
            return Err(GeminiError::new(
                "Gemini took too long to respond",
                Kind::Timeout,
            ));
        }
        progress(Step::Prepare);
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_secs(3)) => {}
            _ = cancel.cancelled() => return Err(GeminiError::cancelled()),
        }
        info = gemini::file_info(api_key, name, cancel).await?;
    }
    let uri = info.get("uri").and_then(Value::as_str).unwrap_or("");
    let mut contents = vec![json!({
        "role": "user",
        "parts": [
            { "fileData": { "mimeType": mime, "fileUri": uri } },
            { "text": FIRST_ASK }
        ]
    })];
    let mut text = String::new();
    for part in 1..=MAX_PARTS {
        progress(Step::Write { part });
        let (answer, finish) = gemini::generate_turns(
            api_key,
            model,
            system,
            &contents,
            Duration::from_secs(20 * 60),
            cancel,
        )
        .await?;
        text = join_parts(&text, &answer);
        if finish != "MAX_TOKENS" || answer.trim().is_empty() {
            break;
        }
        contents.push(json!({ "role": "model", "parts": [{ "text": answer }] }));
        contents.push(json!({ "role": "user", "parts": [{ "text": GO_ON }] }));
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_audio_and_video_types_only() {
        assert_eq!(mime_for(Path::new("a/Talk.MP3")), Some("audio/mp3"));
        assert_eq!(mime_for(Path::new("x.m4a")), Some("audio/m4a"));
        assert_eq!(mime_for(Path::new("x.mov")), Some("video/mov"));
        assert_eq!(mime_for(Path::new("x.3gp")), Some("video/3gpp"));
        assert_eq!(mime_for(Path::new("x.mkv")), None);
        assert_eq!(mime_for(Path::new("notes.txt")), None);
        assert_eq!(mime_for(Path::new("noext")), None);
        // The dialog filter lists every type.
        for (ext, _) in TYPES {
            assert!(
                FILTER[0].1.contains(&format!("*.{ext};"))
                    || FILTER[0].1.ends_with(&format!("*.{ext}"))
            );
        }
    }

    #[test]
    fn checking_a_file_needs_a_known_type_and_some_bytes() {
        let dir = std::env::temp_dir().join(format!("vocalis-tr-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let empty = dir.join("e.mp3");
        std::fs::write(&empty, b"").unwrap();
        let ok = dir.join("Voice note.wav");
        std::fs::write(&ok, b"RIFF....").unwrap();
        let txt = dir.join("n.txt");
        std::fs::write(&txt, b"hi").unwrap();
        assert_eq!(check(&empty).unwrap_err(), "The file is empty.");
        assert_eq!(
            check(&txt).unwrap_err(),
            "Vocalis can't transcribe this kind of file."
        );
        assert_eq!(
            check(&dir.join("gone.mp3")).unwrap_err(),
            "The file could not be read."
        );
        let p = check(&ok).unwrap();
        assert_eq!(
            (p.name.as_str(), p.size, p.mime),
            ("Voice note.wav", 8, "audio/wav")
        );
        assert_eq!(p.view()["video"], false);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn timestamped_lines_become_segments() {
        let raw = "```\n[00:00:01] Hello there.\n[00:00:04.5] Second line\ngoes on.\n[01:02] Short form.\n[00:00:30] Backwards.\n[00:01:10] (no speech)\n```";
        let s = parse(raw);
        assert_eq!(
            s,
            vec![
                Segment {
                    start_ms: 1000,
                    text: "Hello there.".into()
                },
                Segment {
                    start_ms: 4000,
                    text: "Second line goes on.".into()
                },
                Segment {
                    start_ms: 62_000,
                    text: "Short form.".into()
                },
                Segment {
                    start_ms: 62_000,
                    text: "Backwards.".into()
                },
            ]
        );
        assert!(parse("[00:00:00] (no speech)").is_empty());
        assert!(parse("[00:00] (no speech)").is_empty());
        // Minutes past 59.
        assert_eq!(parse("[75:20] Late.")[0].start_ms, 4_520_000);
        // [00:06:00] written for 6 seconds: every time ends in :00.
        let f = parse("[00:00:00] A.\n[00:01:00] B.\n[00:06:00] C.");
        assert_eq!(
            f.iter().map(|s| s.start_ms).collect::<Vec<_>>(),
            vec![0, 1000, 6000]
        );
        // Real hours, minutes and seconds stay as they are.
        let h = parse("[00:00:00] A.\n[00:01:00] B.\n[01:02:03] C.");
        assert_eq!(
            h.iter().map(|s| s.start_ms).collect::<Vec<_>>(),
            vec![0, 60_000, 3_723_000]
        );
        assert_eq!(parse("No times at all.")[0].text, "No times at all.");
    }

    #[test]
    fn text_makes_paragraphs_and_srt_makes_cues() {
        let s = parse(
            "[00:00:00] Speaker 1: Hi.\n[00:00:02] How are you?\n[00:00:05] Speaker 2: Fine.\n[00:00:40] Later on.",
        );
        assert_eq!(
            text(&s, false),
            "Speaker 1: Hi. How are you?\n\nSpeaker 2: Fine.\n\nLater on."
        );
        assert_eq!(
            text(&s[..2], true),
            "[00:00:00] Speaker 1: Hi.\n[00:00:02] How are you?"
        );
        let out = srt(&s);
        assert!(out.starts_with("1\r\n00:00:00,000 --> 00:00:02,000\r\nSpeaker 1: Hi.\r\n\r\n"));
        // A long pause: the cue ends after 15 s, not when the next one starts.
        assert!(out.contains("3\r\n00:00:05,000 --> 00:00:20,000\r\n"));
        // The last cue lasts by its words, at least 1.5 s.
        assert!(out.ends_with("4\r\n00:00:40,000 --> 00:00:41,500\r\nLater on.\r\n\r\n"));
    }

    #[test]
    fn continuations_join_without_repeats() {
        assert_eq!(join_parts("", "[00:00:01] A."), "[00:00:01] A.");
        assert_eq!(
            join_parts(
                "[00:00:01] A.\n[00:00:03] B.",
                "[00:00:03] B.\n[00:00:05] C."
            ),
            "[00:00:01] A.\n[00:00:03] B.\n[00:00:05] C."
        );
        assert_eq!(
            join_parts("[00:00:01] A long sen", "tence ends.\n[00:00:05] C."),
            "[00:00:01] A long sen tence ends.\n[00:00:05] C."
        );
        assert_eq!(
            join_parts("[00:00:01] A.", "[00:00:02] B."),
            "[00:00:01] A.\n[00:00:02] B."
        );
    }

    #[test]
    fn the_prompt_names_languages_words_and_speakers_only_when_given() {
        let plain = system_prompt(&[], &[], false);
        assert!(plain.contains("[MM:SS]"));
        assert!(!plain.contains("Speaker 1"));
        assert!(!plain.contains("languages"));
        assert!(!plain.contains("spell them"));
        let full = system_prompt(
            &["Bengali".into(), "English".into()],
            &["বিকাশ".into(), "Zentrix".into()],
            true,
        );
        assert!(full.contains("Speaker 1:"));
        assert!(full.contains("these languages: Bengali, English."));
        assert!(full.contains(r#""বিকাশ", "Zentrix""#));
    }
}
