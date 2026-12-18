//! Gemini REST client (generateContent + models.list). The key travels in the
//! x-goog-api-key header, never in a URL. Timeouts, one retry on transient
//! errors, and short human messages for every failure.

use serde_json::{Value, json};
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;
use tokio::sync::Notify;

const BASE: &str = "https://generativelanguage.googleapis.com/v1beta";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Auth,
    Quota,
    Network,
    Timeout,
    Model,
    Blocked,
    Api,
    Cancelled,
    Empty,
}

#[derive(Clone, Debug)]
pub struct GeminiError {
    pub message: String,
    pub status: u16,
    pub retry_after: u64,
    pub kind: Kind,
}

impl GeminiError {
    pub fn new(message: impl Into<String>, kind: Kind) -> Self {
        GeminiError {
            message: message.into(),
            status: 0,
            retry_after: 0,
            kind,
        }
    }
    pub fn cancelled() -> Self {
        Self::new("Cancelled", Kind::Cancelled)
    }
}

impl std::fmt::Display for GeminiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

/// A cancel switch shared by everything one dictation starts.
#[derive(Clone, Default)]
pub struct Cancel(Arc<(AtomicBool, Notify)>);

impl Cancel {
    pub fn cancel(&self) {
        self.0.0.store(true, Ordering::SeqCst);
        self.0.1.notify_waiters();
    }
    pub fn is_cancelled(&self) -> bool {
        self.0.0.load(Ordering::SeqCst)
    }
    /// The switch itself, for code that polls it from another thread.
    pub fn flag(&self) -> &AtomicBool {
        &self.0.0
    }
    pub async fn cancelled(&self) {
        loop {
            let n = self.0.1.notified();
            if self.is_cancelled() {
                return;
            }
            n.await;
        }
    }
}

/// Opens a connection to Gemini that the next request reuses. Sends no key
/// and nothing of the person's; the answer is ignored.
pub async fn warm() {
    let _ = CLIENT.head(BASE).send().await;
}

pub(crate) static CLIENT: LazyLock<reqwest::Client> = LazyLock::new(|| {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(8))
        .user_agent(concat!("Vocalis/", env!("CARGO_PKG_VERSION")))
        .build()
        .expect("http client")
});

// Models that rejected our thinking config: retried without and remembered.
static NO_THINKING: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(|| Mutex::new(HashSet::new()));

fn thinking_config(model: &str, level: &str) -> Option<Value> {
    if NO_THINKING.lock().unwrap().contains(model) {
        return None;
    }
    if model.contains("gemini-2.5") {
        return Some(json!({ "thinkingBudget": if level == "minimal" { 0 } else { 1024 } }));
    }
    Some(json!({ "thinkingLevel": level }))
}

fn parse_retry(err: &Value) -> u64 {
    if let Some(details) = err.get("details").and_then(Value::as_array) {
        for d in details {
            if let Some(r) = d.get("retryDelay") {
                let s = match r {
                    Value::String(s) => s.clone(),
                    other => other.to_string(),
                };
                let num: String = s
                    .chars()
                    .take_while(|c| c.is_ascii_digit() || *c == '.')
                    .collect();
                if let Ok(v) = num.parse::<f64>()
                    && v > 0.0
                {
                    return v.ceil() as u64;
                }
            }
        }
    }
    0
}

pub fn map_error(status: u16, body: &Value, model: &str) -> GeminiError {
    let err = body.get("error").cloned().unwrap_or(Value::Null);
    let msg = err
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let reasons: Vec<&str> = err
        .get("details")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|d| d.get("reason").and_then(Value::as_str))
                .collect()
        })
        .unwrap_or_default();
    let e = |message: String, kind: Kind| GeminiError {
        message,
        status,
        retry_after: 0,
        kind,
    };
    if status == 400
        && (reasons.contains(&"API_KEY_INVALID") || msg.to_lowercase().contains("api key"))
    {
        return e("Invalid Gemini API key".into(), Kind::Auth);
    }
    if status == 401 || status == 403 {
        return e(
            "This API key is not allowed to use Gemini. Check the key in Google AI Studio.".into(),
            Kind::Auth,
        );
    }
    if status == 404 {
        return e(
            format!("Model \"{model}\" is not available for this key"),
            Kind::Model,
        );
    }
    if status == 429 {
        let ra = parse_retry(&err);
        let mut g = e(
            format!(
                "Free-tier limit reached{}",
                if ra > 0 {
                    format!(", try again in {ra}s")
                } else {
                    String::new()
                }
            ),
            Kind::Quota,
        );
        g.retry_after = ra;
        return g;
    }
    if !msg.is_empty() {
        let short = String::from_utf16_lossy(&msg.encode_utf16().take(160).collect::<Vec<u16>>());
        return e(format!("Gemini error: {short}"), Kind::Api);
    }
    e(format!("Gemini error {status}"), Kind::Api)
}

async fn request(
    api_key: &str,
    url: &str,
    body: Option<&Value>,
    timeout: Duration,
    cancel: Option<&Cancel>,
    model: &str,
) -> Result<Value, GeminiError> {
    if api_key.is_empty() {
        return Err(GeminiError::new(
            "Add your Gemini API key in Settings",
            Kind::Auth,
        ));
    }
    let mut req = match body {
        Some(b) => CLIENT.post(url).json(b),
        None => CLIENT.get(url),
    };
    req = req.header("x-goog-api-key", api_key).timeout(timeout);
    let send = async {
        let res = req.send().await.map_err(|e| {
            if e.is_timeout() {
                GeminiError::new("Gemini took too long to respond", Kind::Timeout)
            } else {
                GeminiError::new("No internet connection", Kind::Network)
            }
        })?;
        let status = res.status().as_u16();
        let text = res.text().await.map_err(|e| {
            if e.is_timeout() {
                GeminiError::new("Gemini took too long to respond", Kind::Timeout)
            } else {
                GeminiError::new("No internet connection", Kind::Network)
            }
        })?;
        let json: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        if !(200..300).contains(&status) {
            return Err(map_error(status, &json, model));
        }
        Ok(json)
    };
    match cancel {
        Some(c) => {
            if c.is_cancelled() {
                return Err(GeminiError::cancelled());
            }
            tokio::select! {
                r = send => r,
                _ = c.cancelled() => Err(GeminiError::cancelled()),
            }
        }
        None => send.await,
    }
}

pub fn extract_text(json: &Value) -> Result<String, GeminiError> {
    if json
        .pointer("/promptFeedback/blockReason")
        .is_some_and(|v| !v.is_null())
    {
        return Err(GeminiError::new(
            "Gemini blocked this request",
            Kind::Blocked,
        ));
    }
    let Some(cand) = json.pointer("/candidates/0") else {
        return Err(GeminiError::new("Gemini returned no result", Kind::Api));
    };
    if let Some(fr) = cand.get("finishReason").and_then(Value::as_str)
        && ["SAFETY", "PROHIBITED_CONTENT", "BLOCKLIST", "RECITATION"].contains(&fr)
    {
        return Err(GeminiError::new(
            "Gemini blocked this response",
            Kind::Blocked,
        ));
    }
    let mut out = String::new();
    if let Some(parts) = cand.pointer("/content/parts").and_then(Value::as_array) {
        for p in parts {
            if p.get("thought").and_then(Value::as_bool) == Some(true) {
                continue;
            }
            if let Some(t) = p.get("text").and_then(Value::as_str) {
                out.push_str(t);
            }
        }
    }
    Ok(out)
}

fn strip_fences(raw: &str) -> String {
    let mut s = raw.trim();
    if s.len() >= 3 && s.starts_with("```") {
        s = &s[3..];
        if s.len() >= 4 && s[..4].eq_ignore_ascii_case("json") {
            s = &s[4..];
        }
        s = s.trim_start();
    }
    let s = s.trim_end();
    let s = s.strip_suffix("```").map(str::trim_end).unwrap_or(s);
    s.to_string()
}

/// Parses {"text": "..."} (tolerates code fences); falls back to the raw string.
pub fn parse_json_text(raw: &str) -> String {
    let s = strip_fences(raw);
    if let Ok(v) = serde_json::from_str::<Value>(&s)
        && let Some(t) = v.get("text").and_then(Value::as_str)
    {
        return t.to_string();
    }
    s
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Detail {
    pub text: String,
    pub language: String,
    pub wrong_language: bool,
}

/// Parses {"text","language","wrongLanguage"}; missing fields become safe defaults.
pub fn parse_detail(raw: &str) -> Detail {
    let s = strip_fences(raw);
    if let Ok(v) = serde_json::from_str::<Value>(&s)
        && let Some(t) = v.get("text").and_then(Value::as_str)
    {
        let language = v
            .get("language")
            .and_then(Value::as_str)
            .map(|l| String::from_utf16_lossy(&l.encode_utf16().take(20).collect::<Vec<_>>()))
            .unwrap_or_default();
        return Detail {
            text: t.trim().to_string(),
            language,
            wrong_language: v.get("wrongLanguage") == Some(&Value::Bool(true)),
        };
    }
    Detail {
        text: s,
        language: String::new(),
        wrong_language: false,
    }
}

pub struct GenOpts<'a> {
    pub system: &'a str,
    pub parts: Vec<Value>,
    pub thinking: &'a str,
    pub timeout: Duration,
    pub cancel: Option<&'a Cancel>,
    pub temperature: f64,
}

fn body(model: &str, o: &GenOpts, detail: bool) -> Value {
    let schema = if detail {
        json!({
            "type": "OBJECT",
            "properties": { "text": { "type": "STRING" }, "language": { "type": "STRING" }, "wrongLanguage": { "type": "BOOLEAN" } },
            "required": ["text", "language", "wrongLanguage"],
            "propertyOrdering": ["language", "wrongLanguage", "text"]
        })
    } else {
        json!({ "type": "OBJECT", "properties": { "text": { "type": "STRING" } }, "required": ["text"] })
    };
    let mut gc = json!({ "responseMimeType": "application/json", "responseSchema": schema, "temperature": o.temperature });
    if let Some(tc) = thinking_config(model, o.thinking) {
        gc["thinkingConfig"] = tc;
    }
    json!({
        "systemInstruction": { "parts": [{ "text": o.system }] },
        "contents": [{ "role": "user", "parts": o.parts }],
        "generationConfig": gc
    })
}

async fn generate_raw(
    api_key: &str,
    model: &str,
    o: &GenOpts<'_>,
    detail: bool,
) -> Result<String, GeminiError> {
    let url = format!("{BASE}/models/{}:generateContent", urlencode(model));
    let mut attempt = 0;
    loop {
        let r = request(
            api_key,
            &url,
            Some(&body(model, o, detail)),
            o.timeout,
            o.cancel,
            model,
        )
        .await
        .and_then(|j| extract_text(&j));
        match r {
            Ok(t) => return Ok(t),
            Err(e) => {
                attempt += 1;
                if e.status == 400
                    && e.message.to_lowercase().contains("think")
                    && NO_THINKING.lock().unwrap().insert(model.to_string())
                {
                    continue;
                }
                let transient = e.kind == Kind::Network || e.status >= 500;
                if transient && attempt < 2 {
                    tokio::time::sleep(Duration::from_millis(500)).await;
                    continue;
                }
                return Err(e);
            }
        }
    }
}

/// generateContent returning the "text" field of our JSON schema.
pub async fn generate(api_key: &str, model: &str, o: GenOpts<'_>) -> Result<String, GeminiError> {
    generate_raw(api_key, model, &o, false)
        .await
        .map(|r| parse_json_text(&r).trim().to_string())
}

/// generateContent returning { text, language, wrongLanguage }.
pub async fn generate_detail(
    api_key: &str,
    model: &str,
    o: GenOpts<'_>,
) -> Result<Detail, GeminiError> {
    generate_raw(api_key, model, &o, true)
        .await
        .map(|r| parse_detail(&r))
}

/// Lists models usable for text (generateContent) and live transcription (bidi).
pub async fn list_models(api_key: &str) -> Result<(Vec<String>, Vec<String>), GeminiError> {
    let json = request(
        api_key,
        &format!("{BASE}/models?pageSize=1000"),
        None,
        Duration::from_secs(15),
        None,
        "",
    )
    .await?;
    let mut text = vec![];
    let mut live = vec![];
    let excluded = [
        "tts",
        "image",
        "embedding",
        "robotics",
        "computer-use",
        "banana",
        "lyria",
        "veo",
        "imagen",
        "research",
    ];
    for m in json
        .get("models")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let name = m.get("name").and_then(Value::as_str).unwrap_or("");
        let id = name.strip_prefix("models/").unwrap_or(name).to_string();
        let methods: Vec<&str> = m
            .get("supportedGenerationMethods")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        if methods.contains(&"generateContent")
            && id.contains("gemini")
            && !excluded.iter().any(|x| id.contains(x))
        {
            text.push(id.clone());
        }
        if methods.contains(&"bidiGenerateContent")
            && (id.contains("transcribe") || id.contains("live"))
            && !id.contains("translate")
            && !id.contains("robotics")
        {
            live.push(id);
        }
    }
    Ok((text, live))
}

// ---------- Files API (Transcribe a file) ----------

const UPLOAD: &str = "https://generativelanguage.googleapis.com/upload/v1beta/files";

fn transport_error(e: reqwest::Error) -> GeminiError {
    if e.is_timeout() {
        GeminiError::new("Gemini took too long to respond", Kind::Timeout)
    } else {
        GeminiError::new("No internet connection", Kind::Network)
    }
}

/// Sends `req` (cancellable) and returns the response headers and JSON body.
async fn send_files(
    req: reqwest::RequestBuilder,
    cancel: &Cancel,
) -> Result<(reqwest::header::HeaderMap, Value), GeminiError> {
    let send = async {
        let res = req.send().await.map_err(transport_error)?;
        let status = res.status().as_u16();
        let headers = res.headers().clone();
        let text = res.text().await.map_err(transport_error)?;
        let json: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        if !(200..300).contains(&status) {
            return Err(map_error(status, &json, ""));
        }
        Ok((headers, json))
    };
    if cancel.is_cancelled() {
        return Err(GeminiError::cancelled());
    }
    tokio::select! {
        r = send => r,
        _ = cancel.cancelled() => Err(GeminiError::cancelled()),
    }
}

/// Starts a resumable upload of `size` bytes. Returns the upload address and
/// the chunk size the server wants (a multiple of its granularity).
pub async fn upload_start(
    api_key: &str,
    size: u64,
    mime: &str,
    display_name: &str,
    cancel: &Cancel,
) -> Result<(String, usize), GeminiError> {
    if api_key.is_empty() {
        return Err(GeminiError::new(
            "Add your Gemini API key in Settings",
            Kind::Auth,
        ));
    }
    let req = CLIENT
        .post(UPLOAD)
        .header("x-goog-api-key", api_key)
        .header("X-Goog-Upload-Protocol", "resumable")
        .header("X-Goog-Upload-Command", "start")
        .header("X-Goog-Upload-Header-Content-Length", size.to_string())
        .header("X-Goog-Upload-Header-Content-Type", mime)
        .timeout(Duration::from_secs(60))
        .json(&json!({ "file": { "display_name": display_name } }));
    let (headers, _) = send_files(req, cancel).await?;
    let url = headers
        .get("x-goog-upload-url")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
        .ok_or_else(|| GeminiError::new("Gemini did not accept the upload", Kind::Api))?;
    let granularity = headers
        .get("x-goog-upload-chunk-granularity")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<usize>().ok())
        .filter(|&g| g > 0)
        .unwrap_or(256 * 1024);
    Ok((url, chunk_size(granularity)))
}

/// About 8 MB, rounded down to a multiple of the server's granularity.
pub fn chunk_size(granularity: usize) -> usize {
    let want = 8 * 1024 * 1024;
    (want / granularity).max(1) * granularity
}

/// Sends one piece of the file at `offset`; the last one finalizes the
/// upload and returns the file ({name, uri, mimeType, state}).
pub async fn upload_chunk(
    api_key: &str,
    url: &str,
    bytes: Vec<u8>,
    offset: u64,
    last: bool,
    cancel: &Cancel,
) -> Result<Option<Value>, GeminiError> {
    let req = CLIENT
        .post(url)
        .header("x-goog-api-key", api_key)
        .header("X-Goog-Upload-Offset", offset.to_string())
        .header(
            "X-Goog-Upload-Command",
            if last { "upload, finalize" } else { "upload" },
        )
        .timeout(Duration::from_secs(180))
        .body(bytes);
    let (_, json) = send_files(req, cancel).await?;
    Ok(if last {
        Some(json.get("file").cloned().unwrap_or(json))
    } else {
        None
    })
}

/// The file's current record ({name, uri, state, ...}).
pub async fn file_info(api_key: &str, name: &str, cancel: &Cancel) -> Result<Value, GeminiError> {
    let req = CLIENT
        .get(format!("{BASE}/{name}"))
        .header("x-goog-api-key", api_key)
        .timeout(Duration::from_secs(30));
    send_files(req, cancel).await.map(|(_, j)| j)
}

/// Removes an uploaded file. Errors are ignored: Gemini deletes files after
/// 48 hours anyway.
pub async fn delete_file(api_key: &str, name: &str) {
    let _ = CLIENT
        .delete(format!("{BASE}/{name}"))
        .header("x-goog-api-key", api_key)
        .timeout(Duration::from_secs(30))
        .send()
        .await;
}

/// generateContent with whole conversation turns and plain-text output.
/// Returns the text and the finish reason ("STOP", "MAX_TOKENS", ...).
pub async fn generate_turns(
    api_key: &str,
    model: &str,
    system: &str,
    contents: &[Value],
    timeout: Duration,
    cancel: &Cancel,
) -> Result<(String, String), GeminiError> {
    let url = format!("{BASE}/models/{}:generateContent", urlencode(model));
    let mut attempt = 0;
    loop {
        let mut gc = json!({ "temperature": 0.0 });
        if let Some(tc) = thinking_config(model, "minimal") {
            gc["thinkingConfig"] = tc;
        }
        let body = json!({
            "systemInstruction": { "parts": [{ "text": system }] },
            "contents": contents,
            "generationConfig": gc
        });
        let r = request(api_key, &url, Some(&body), timeout, Some(cancel), model).await;
        let r = r.and_then(|j| {
            let finish = j
                .pointer("/candidates/0/finishReason")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            extract_text(&j).map(|t| (t, finish))
        });
        match r {
            Ok(t) => return Ok(t),
            Err(e) => {
                attempt += 1;
                if e.status == 400
                    && e.message.to_lowercase().contains("think")
                    && NO_THINKING.lock().unwrap().insert(model.to_string())
                {
                    continue;
                }
                if (e.kind == Kind::Network || e.status >= 500) && attempt < 3 {
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    continue;
                }
                return Err(e);
            }
        }
    }
}

// ---------- Ask (answers with Google Search, read aloud) ----------

/// An answer to a spoken question and the pages it was based on.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Answer {
    pub text: String,
    /// (title, address), at most five.
    pub sources: Vec<(String, String)>,
}

pub const ANSWER_SYSTEM: &str = "You answer a question someone asked out loud. Answer in the \
language and script of the question. Be brief: one to four sentences, unless the question asks \
for a list or steps. Plain text only: no Markdown, no headings, no links. Search Google when the \
answer depends on facts, news, prices, times or anything else that changes.";

/// "Thursday, 17 December 2026, 10:42 (UTC+06:00)" for the answer prompt.
pub fn now_line(t: (u16, u16, u16, u16, u16, u16), offset_minutes: i64) -> String {
    const DAYS: [&str; 7] = [
        "Sunday",
        "Monday",
        "Tuesday",
        "Wednesday",
        "Thursday",
        "Friday",
        "Saturday",
    ];
    const MONTHS: [&str; 12] = [
        "January",
        "February",
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
        "November",
        "December",
    ];
    let (y, mo, d, dow, h, mi) = t;
    let sign = if offset_minutes < 0 { '-' } else { '+' };
    let off = offset_minutes.abs();
    format!(
        "{}, {d} {} {y}, {h:02}:{mi:02} (UTC{sign}{:02}:{:02})",
        DAYS[dow as usize % 7],
        MONTHS[(mo.clamp(1, 12) - 1) as usize],
        off / 60,
        off % 60
    )
}

/// The answer text and its sources from a generateContent reply.
pub fn read_answer(json: &Value) -> Result<Answer, GeminiError> {
    let text = extract_text(json)?
        .replace("**", "")
        .lines()
        .map(|l| {
            l.strip_prefix("* ")
                .map(|r| format!("• {r}"))
                .unwrap_or_else(|| l.to_string())
        })
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string();
    if text.is_empty() {
        return Err(GeminiError::new("Gemini returned no result", Kind::Empty));
    }
    let mut sources: Vec<(String, String)> = Vec::new();
    for c in json
        .pointer("/candidates/0/groundingMetadata/groundingChunks")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let uri = c.pointer("/web/uri").and_then(Value::as_str).unwrap_or("");
        let title = c
            .pointer("/web/title")
            .and_then(Value::as_str)
            .unwrap_or("");
        if uri.starts_with("https://")
            && !sources
                .iter()
                .any(|(t, u)| u == uri || (!title.is_empty() && t == title))
        {
            sources.push((
                if title.is_empty() { uri } else { title }.to_string(),
                uri.to_string(),
            ));
        }
        if sources.len() == 5 {
            break;
        }
    }
    Ok(Answer { text, sources })
}

/// Answers `question`, with Google Search on when `search` is true.
pub async fn answer_question(
    api_key: &str,
    model: &str,
    question: &str,
    search: bool,
    cancel: &Cancel,
) -> Result<Answer, GeminiError> {
    let url = format!("{BASE}/models/{}:generateContent", urlencode(model));
    let mut attempt = 0;
    loop {
        let mut gc = json!({ "temperature": 0.3 });
        if let Some(tc) = thinking_config(model, "minimal") {
            gc["thinkingConfig"] = tc;
        }
        let (t, offset) = crate::win::local_now();
        let system = format!(
            "{ANSWER_SYSTEM}\nNow on the person's PC: {}.",
            now_line(t, offset)
        );
        let mut body = json!({
            "systemInstruction": { "parts": [{ "text": system }] },
            "contents": [{ "role": "user", "parts": [{ "text": question }] }],
            "generationConfig": gc
        });
        if search {
            body["tools"] = json!([{ "google_search": {} }]);
        }
        let r = request(
            api_key,
            &url,
            Some(&body),
            Duration::from_secs(60),
            Some(cancel),
            model,
        )
        .await
        .and_then(|j| read_answer(&j));
        match r {
            Err(e)
                if e.status == 400
                    && e.message.to_lowercase().contains("think")
                    && NO_THINKING.lock().unwrap().insert(model.to_string()) => {}
            Err(e) if (e.kind == Kind::Network || e.status >= 500) && attempt < 1 => {
                attempt += 1;
                tokio::time::sleep(Duration::from_millis(800)).await;
            }
            r => return r,
        }
    }
}

static TTS_MODEL: Mutex<Option<String>> = Mutex::new(None);

/// The speech model this key can use: a "tts" model, Flash first.
async fn tts_model(api_key: &str) -> Result<String, GeminiError> {
    if let Some(m) = TTS_MODEL.lock().unwrap().clone() {
        return Ok(m);
    }
    let json = request(
        api_key,
        &format!("{BASE}/models?pageSize=1000"),
        None,
        Duration::from_secs(15),
        None,
        "",
    )
    .await?;
    let ids: Vec<String> = json
        .get("models")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|m| m.get("name").and_then(Value::as_str))
        .map(|n| n.strip_prefix("models/").unwrap_or(n).to_string())
        .collect();
    let m = pick_tts(&ids).ok_or_else(|| {
        GeminiError::new("Reading aloud is not available with this key.", Kind::Model)
    })?;
    *TTS_MODEL.lock().unwrap() = Some(m.clone());
    Ok(m)
}

/// A Gemini speech model from a model list: Flash before Pro, a released one
/// before a preview, then the highest version.
pub fn pick_tts(ids: &[String]) -> Option<String> {
    let mut tts: Vec<&String> = ids
        .iter()
        .filter(|i| i.contains("gemini") && i.contains("tts"))
        .collect();
    tts.sort_by_key(|i| {
        (
            !i.contains("flash"),
            i.contains("preview"),
            std::cmp::Reverse((*i).clone()),
        )
    });
    tts.first().map(|s| s.to_string())
}

/// Speaks `text` with Gemini. Returns base64 16-bit mono PCM and its rate.
pub async fn speak(
    api_key: &str,
    text: &str,
    cancel: &Cancel,
) -> Result<(String, u32), GeminiError> {
    let model = tts_model(api_key).await?;
    let url = format!("{BASE}/models/{}:generateContent", urlencode(&model));
    let body = json!({
        "contents": [{ "role": "user", "parts": [{ "text": text }] }],
        "generationConfig": {
            "responseModalities": ["AUDIO"],
            "speechConfig": { "voiceConfig": { "prebuiltVoiceConfig": { "voiceName": "Kore" } } }
        }
    });
    let j = request(
        api_key,
        &url,
        Some(&body),
        Duration::from_secs(90),
        Some(cancel),
        &model,
    )
    .await?;
    let part = j
        .pointer("/candidates/0/content/parts/0/inlineData")
        .ok_or_else(|| GeminiError::new("Gemini returned no result", Kind::Empty))?;
    let data = part
        .get("data")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let rate = part
        .get("mimeType")
        .and_then(Value::as_str)
        .and_then(|m| m.split("rate=").nth(1))
        .and_then(|r| r.split(';').next())
        .and_then(|r| r.trim().parse().ok())
        .unwrap_or(24_000);
    if data.is_empty() {
        return Err(GeminiError::new("Gemini returned no result", Kind::Empty));
    }
    Ok((data, rate))
}

fn urlencode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_keep_text_and_up_to_five_distinct_sources() {
        let chunk = |t: &str, u: &str| json!({ "web": { "title": t, "uri": u } });
        let j = json!({ "candidates": [{
            "content": { "parts": [{ "text": "**Dhaka** is the capital.\n* One\n* Two" }] },
            "groundingMetadata": { "groundingChunks": [
                chunk("a.com", "https://x/1"), chunk("a.com", "https://x/2"), chunk("", "https://x/3"),
                chunk("b.org", "http://not-https"), chunk("c.net", "https://x/4"), chunk("d.io", "https://x/5"),
                chunk("e.dev", "https://x/6"), chunk("f.app", "https://x/7")
            ] }
        }] });
        let a = read_answer(&j).unwrap();
        assert_eq!(a.text, "Dhaka is the capital.\n• One\n• Two");
        let titles: Vec<&str> = a.sources.iter().map(|(t, _)| t.as_str()).collect();
        assert_eq!(
            titles,
            vec!["a.com", "https://x/3", "c.net", "d.io", "e.dev"]
        );
        let empty = json!({ "candidates": [{ "content": { "parts": [{ "text": " " }] } }] });
        assert_eq!(read_answer(&empty).unwrap_err().kind, Kind::Empty);
    }

    #[test]
    fn the_answer_prompt_names_the_local_time_and_its_offset() {
        assert_eq!(
            now_line((2026, 12, 17, 4, 10, 5), 360),
            "Thursday, 17 December 2026, 10:05 (UTC+06:00)"
        );
        assert_eq!(
            now_line((2026, 1, 3, 6, 23, 59), -210),
            "Saturday, 3 January 2026, 23:59 (UTC-03:30)"
        );
        let ((y, mo, d, dow, h, mi), off) = crate::win::local_now();
        assert!(
            y >= 2024
                && (1..=12).contains(&mo)
                && (1..=31).contains(&d)
                && dow < 7
                && h < 24
                && mi < 60
        );
        assert!((-14 * 60..=14 * 60).contains(&off), "{off}");
    }

    #[test]
    fn the_speech_model_is_a_gemini_tts_model_flash_first() {
        let ids = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            pick_tts(&ids(&[
                "gemini-2.5-pro-preview-tts",
                "gemini-2.5-flash-preview-tts",
                "gemini-2.5-flash"
            ])),
            Some("gemini-2.5-flash-preview-tts".into())
        );
        assert_eq!(
            pick_tts(&ids(&[
                "gemini-2.5-flash-preview-tts",
                "gemini-3-flash-tts"
            ])),
            Some("gemini-3-flash-tts".into())
        );
        assert_eq!(pick_tts(&ids(&["gemini-2.5-flash", "imagen-tts-x"])), None);
    }

    #[test]
    fn upload_chunks_are_whole_multiples_of_the_granularity() {
        assert_eq!(chunk_size(256 * 1024), 8 * 1024 * 1024);
        assert_eq!(chunk_size(3_000_000), 6_000_000);
        assert_eq!(chunk_size(20 * 1024 * 1024), 20 * 1024 * 1024);
    }

    #[test]
    fn parses_detail_and_fences() {
        let d = parse_detail(
            "```json\n{\"language\":\"bn\",\"wrongLanguage\":true,\"text\":\"  হ্যালো  \"}\n```",
        );
        assert_eq!(
            d,
            Detail {
                text: "হ্যালো".into(),
                language: "bn".into(),
                wrong_language: true
            }
        );
        let d = parse_detail("not json");
        assert_eq!(d.text, "not json");
        assert!(!d.wrong_language);
        let d = parse_detail("{\"text\":\"x\",\"wrongLanguage\":\"true\"}");
        assert!(!d.wrong_language, "only a real boolean counts");
        assert_eq!(parse_json_text("{\"text\":\"hi\"}"), "hi");
        assert_eq!(parse_json_text("```\nplain\n```"), "plain");
    }

    #[test]
    fn maps_errors() {
        let e = map_error(
            429,
            &json!({"error":{"details":[{"retryDelay":"22.4s"}]}}),
            "m",
        );
        assert_eq!(e.message, "Free-tier limit reached, try again in 23s");
        assert_eq!(e.kind, Kind::Quota);
        assert_eq!(
            map_error(400, &json!({"error":{"message":"API key not valid"}}), "m").kind,
            Kind::Auth
        );
        assert_eq!(
            map_error(404, &Value::Null, "x-1").message,
            "Model \"x-1\" is not available for this key"
        );
        assert_eq!(
            map_error(500, &Value::Null, "m").message,
            "Gemini error 500"
        );
        let long = "é".repeat(300);
        let e = map_error(500, &json!({"error":{"message": long}}), "m");
        assert_eq!(e.message.chars().count(), "Gemini error: ".len() + 160);
    }

    #[test]
    fn extracts_text_skipping_thoughts() {
        let j = json!({"candidates":[{"content":{"parts":[{"text":"hmm","thought":true},{"text":"a"},{"text":"b"}]}}]});
        assert_eq!(extract_text(&j).unwrap(), "ab");
        assert_eq!(
            extract_text(&json!({"candidates":[{"finishReason":"SAFETY"}]}))
                .unwrap_err()
                .kind,
            Kind::Blocked
        );
        assert_eq!(
            extract_text(&json!({"promptFeedback":{"blockReason":"OTHER"}}))
                .unwrap_err()
                .kind,
            Kind::Blocked
        );
        assert_eq!(extract_text(&json!({})).unwrap_err().kind, Kind::Api);
    }

    #[test]
    fn encodes_model_names() {
        assert_eq!(urlencode("gemini-3.5-flash"), "gemini-3.5-flash");
        assert_eq!(urlencode("a/b?c"), "a%2Fb%3Fc");
    }
}
