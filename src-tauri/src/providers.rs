//! Writing requests to providers other than Gemini: any server with the
//! OpenAI chat/completions API (OpenAI, Groq, OpenRouter, a local server) and
//! Anthropic's Messages API. Same contract as gemini.rs: the key travels in a
//! header, never in a URL; timeouts, one retry on transient errors, short
//! human messages, and nothing is logged.
//!
//! Requests arrive in Gemini's shape (`{"text"}` and `{"inlineData"}` parts)
//! and are translated here, so the prompts stay the same for every provider.
//! Real-time transcription has no equivalent elsewhere and stays on Gemini
//! Live; see [`route`] for which requests go where.

use crate::gemini::{
    CLIENT, Cancel, Detail, GeminiError, GenOpts, Kind, parse_detail, parse_json_text,
};
use crate::types::Settings;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

const ANTHROPIC_URL: &str = "https://api.anthropic.com/v1";
const ANTHROPIC_VERSION: &str = "2023-06-01";
/// Room for six minutes of dictation in any script.
const ANTHROPIC_MAX_TOKENS: u32 = 8192;

#[derive(Clone, Debug, PartialEq)]
pub enum Provider {
    /// Any server with `POST {base_url}/chat/completions`. The key may be
    /// empty for a local server that needs none.
    OpenAi {
        base_url: String,
        key: String,
        model: String,
    },
    Anthropic {
        key: String,
        model: String,
    },
}

impl Provider {
    /// The name people see in messages: the server's host, or "Anthropic".
    pub fn name(&self) -> String {
        match self {
            Provider::OpenAi { base_url, .. } => host(base_url),
            Provider::Anthropic { .. } => "Anthropic".into(),
        }
    }
    fn model(&self) -> &str {
        match self {
            Provider::OpenAi { model, .. } | Provider::Anthropic { model, .. } => model,
        }
    }
    fn headers(&self) -> Vec<(&'static str, String)> {
        match self {
            Provider::OpenAi { key, .. } if key.is_empty() => vec![],
            Provider::OpenAi { key, .. } => vec![("authorization", format!("Bearer {key}"))],
            Provider::Anthropic { key, .. } => vec![
                ("x-api-key", key.clone()),
                ("anthropic-version", ANTHROPIC_VERSION.into()),
            ],
        }
    }
}

fn host(base_url: &str) -> String {
    let rest = base_url
        .split_once("://")
        .map(|(_, r)| r)
        .unwrap_or(base_url);
    let h = rest.split('/').next().unwrap_or("");
    if h.is_empty() {
        "the server".into()
    } else {
        h.to_string()
    }
}

/// True when a request carries a recording.
pub fn has_audio(parts: &[Value]) -> bool {
    parts.iter().any(|p| p.get("inlineData").is_some())
}

/// The provider a writing request goes to instead of Gemini, or None for
/// Gemini. Recordings stay on Gemini unless the OpenAI-compatible model is
/// set to take audio; Anthropic reads text only.
pub fn route(s: &Settings, key_for: impl Fn(&str) -> String, audio: bool) -> Option<Provider> {
    let p = s.provider.as_str();
    let takes = match p {
        "openai" => !audio || s.openai_audio,
        "anthropic" => !audio,
        _ => false,
    };
    takes.then(|| of(s, p, key_for(p))).flatten()
}

/// "openai" or "anthropic" as set up in `s`, with `key`.
pub fn of(s: &Settings, name: &str, key: String) -> Option<Provider> {
    match name {
        "openai" => Some(Provider::OpenAi {
            base_url: s.openai_base_url.clone(),
            key,
            model: s.openai_model.clone(),
        }),
        "anthropic" => Some(Provider::Anthropic {
            key,
            model: s.anthropic_model.clone(),
        }),
        _ => None,
    }
}

// ---------- request bodies ----------

fn texts(parts: &[Value]) -> String {
    parts
        .iter()
        .filter_map(|p| p.get("text").and_then(Value::as_str))
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// The `input_audio` format for a MIME type, as chat/completions spells it.
fn audio_format(mime: &str) -> &str {
    match mime {
        "audio/mpeg" | "audio/mp3" => "mp3",
        _ => "wav",
    }
}

/// chat/completions body. Text-only requests send the user turn as one
/// string, which every compatible server accepts; recordings go as
/// `input_audio` parts in their original order.
pub fn openai_body(model: &str, system: &str, parts: &[Value], temperature: Option<f64>) -> Value {
    let content = if has_audio(parts) {
        Value::Array(
            parts
                .iter()
                .filter_map(|p| {
                    if let Some(t) = p.get("text").and_then(Value::as_str) {
                        return Some(json!({ "type": "text", "text": t }));
                    }
                    let d = p.get("inlineData")?;
                    Some(json!({ "type": "input_audio", "input_audio": {
                        "data": d.get("data").and_then(Value::as_str).unwrap_or(""),
                        "format": audio_format(d.get("mimeType").and_then(Value::as_str).unwrap_or("")),
                    } }))
                })
                .collect(),
        )
    } else {
        Value::String(texts(parts))
    };
    let mut b = json!({
        "model": model,
        "messages": [
            { "role": "system", "content": system },
            { "role": "user", "content": content }
        ]
    });
    if let Some(t) = temperature {
        b["temperature"] = json!(t);
    }
    b
}

/// Messages API body (text only).
pub fn anthropic_body(
    model: &str,
    system: &str,
    parts: &[Value],
    temperature: Option<f64>,
) -> Value {
    let mut b = json!({
        "model": model,
        "max_tokens": ANTHROPIC_MAX_TOKENS,
        "system": system,
        "messages": [{ "role": "user", "content": texts(parts) }]
    });
    if let Some(t) = temperature {
        b["temperature"] = json!(t);
    }
    b
}

// ---------- responses ----------

pub fn openai_text(j: &Value, name: &str) -> Result<String, GeminiError> {
    let Some(choice) = j.pointer("/choices/0") else {
        return Err(GeminiError::new(
            format!("{name} returned no result"),
            Kind::Api,
        ));
    };
    let refused = choice
        .pointer("/message/refusal")
        .and_then(Value::as_str)
        .is_some_and(|r| !r.is_empty());
    if refused || choice.get("finish_reason").and_then(Value::as_str) == Some("content_filter") {
        return Err(GeminiError::new(
            format!("{name} blocked this response"),
            Kind::Blocked,
        ));
    }
    Ok(match choice.pointer("/message/content") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(a)) => a
            .iter()
            .filter_map(|p| p.get("text").and_then(Value::as_str))
            .collect(),
        _ => String::new(),
    })
}

pub fn anthropic_text(j: &Value) -> Result<String, GeminiError> {
    if j.get("stop_reason").and_then(Value::as_str) == Some("refusal") {
        return Err(GeminiError::new(
            "Anthropic blocked this response",
            Kind::Blocked,
        ));
    }
    let Some(content) = j.get("content").and_then(Value::as_array) else {
        return Err(GeminiError::new("Anthropic returned no result", Kind::Api));
    };
    Ok(content
        .iter()
        .filter(|c| c.get("type").and_then(Value::as_str) == Some("text"))
        .filter_map(|c| c.get("text").and_then(Value::as_str))
        .collect())
}

/// Reasoning models on local servers put `<think>…</think>` before the answer.
pub fn strip_thinking(raw: &str) -> &str {
    let t = raw.trim_start();
    match t
        .strip_prefix("<think>")
        .and_then(|r| r.split_once("</think>"))
    {
        Some((_, rest)) => rest.trim_start(),
        None => raw,
    }
}

pub fn map_error(status: u16, body: &Value, name: &str, model: &str, retry: u64) -> GeminiError {
    let msg = body
        .pointer("/error/message")
        .or_else(|| body.get("error").filter(|e| e.is_string()))
        .or_else(|| body.get("message"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let e = |message: String, kind: Kind| GeminiError {
        message,
        status,
        retry_after: 0,
        kind,
    };
    match status {
        401 | 403 => e(
            format!("{name} rejected this API key. Check the key in Settings."),
            Kind::Auth,
        ),
        404 => e(
            format!("{name} has no model \"{model}\". Check the model name and address."),
            Kind::Model,
        ),
        429 => {
            let mut g = e(
                format!(
                    "{name} rate limit reached{}",
                    if retry > 0 {
                        format!(", try again in {retry}s")
                    } else {
                        String::new()
                    }
                ),
                Kind::Quota,
            );
            g.retry_after = retry;
            g
        }
        _ if !msg.is_empty() => {
            let short =
                String::from_utf16_lossy(&msg.encode_utf16().take(160).collect::<Vec<u16>>());
            e(format!("{name} error: {short}"), Kind::Api)
        }
        _ => e(format!("{name} error {status}"), Kind::Api),
    }
}

// ---------- HTTP ----------

async fn request(
    p: &Provider,
    url: &str,
    body: Option<&Value>,
    timeout: Duration,
    cancel: Option<&Cancel>,
) -> Result<Value, GeminiError> {
    let name = p.name();
    let mut req = match body {
        Some(b) => CLIENT.post(url).json(b),
        None => CLIENT.get(url),
    };
    for (k, v) in p.headers() {
        req = req.header(k, v);
    }
    let req = req.timeout(timeout);
    let net = |e: reqwest::Error| {
        if e.is_timeout() {
            GeminiError::new(format!("{name} took too long to respond"), Kind::Timeout)
        } else {
            GeminiError::new(format!("Could not reach {name}"), Kind::Network)
        }
    };
    let send = async {
        let res = req.send().await.map_err(net)?;
        let status = res.status().as_u16();
        let retry = res
            .headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.trim().parse::<u64>().ok())
            .unwrap_or(0);
        let text = res.text().await.map_err(net)?;
        let json: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        if !(200..300).contains(&status) {
            return Err(map_error(status, &json, &name, p.model(), retry));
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

// Models that rejected a temperature (some reasoning models): retried
// without it and remembered for this run.
static NO_TEMPERATURE: LazyLock<Mutex<HashSet<String>>> =
    LazyLock::new(|| Mutex::new(HashSet::new()));

fn missing(p: &Provider) -> Option<GeminiError> {
    if let Provider::Anthropic { key, .. } = p
        && key.is_empty()
    {
        return Some(GeminiError::new(
            "Add your Anthropic API key in Settings",
            Kind::Auth,
        ));
    }
    if p.model().is_empty() {
        return Some(GeminiError::new(
            format!("Choose a model for {name} in Settings", name = p.name()),
            Kind::Model,
        ));
    }
    None
}

async fn generate_raw(p: &Provider, o: &GenOpts<'_>) -> Result<String, GeminiError> {
    if let Some(e) = missing(p) {
        return Err(e);
    }
    let name = p.name();
    let remember = format!("{name}/{}", p.model());
    let mut attempt = 0;
    loop {
        let temperature =
            (!NO_TEMPERATURE.lock().unwrap().contains(&remember)).then_some(o.temperature);
        let r = match p {
            Provider::OpenAi {
                base_url, model, ..
            } => {
                let body = openai_body(model, o.system, &o.parts, temperature);
                let url = format!("{base_url}/chat/completions");
                request(p, &url, Some(&body), o.timeout, o.cancel)
                    .await
                    .and_then(|j| openai_text(&j, &name))
            }
            Provider::Anthropic { model, .. } => {
                if has_audio(&o.parts) {
                    return Err(GeminiError::new(
                        "Anthropic cannot listen to recordings",
                        Kind::Model,
                    ));
                }
                let body = anthropic_body(model, o.system, &o.parts, temperature);
                let url = format!("{ANTHROPIC_URL}/messages");
                request(p, &url, Some(&body), o.timeout, o.cancel)
                    .await
                    .and_then(|j| anthropic_text(&j))
            }
        };
        match r {
            Ok(t) => return Ok(strip_thinking(&t).to_string()),
            Err(e) => {
                attempt += 1;
                if e.status == 400
                    && temperature.is_some()
                    && e.message.to_lowercase().contains("temperature")
                    && NO_TEMPERATURE.lock().unwrap().insert(remember.clone())
                {
                    continue;
                }
                // 529: Anthropic is overloaded.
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

/// One writing request. With `detail`, the answer is read as
/// `{text, language, wrongLanguage}`, otherwise as `{text}`; either way a
/// plain-text answer still works.
pub async fn generate(p: &Provider, o: GenOpts<'_>, detail: bool) -> Result<Detail, GeminiError> {
    let raw = generate_raw(p, &o).await?;
    Ok(if detail {
        parse_detail(&raw)
    } else {
        Detail {
            text: parse_json_text(&raw).trim().to_string(),
            ..Default::default()
        }
    })
}

/// Model ids the provider offers, to suggest in Settings and to check a key.
pub async fn list_models(p: &Provider) -> Result<Vec<String>, GeminiError> {
    let url = match p {
        Provider::OpenAi { base_url, .. } => format!("{base_url}/models"),
        Provider::Anthropic { .. } => format!("{ANTHROPIC_URL}/models?limit=1000"),
    };
    let j = request(p, &url, None, Duration::from_secs(15), None).await?;
    let mut ids: Vec<String> = j
        .get("data")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|m| m.get("id").and_then(Value::as_str))
        .map(str::to_string)
        .collect();
    ids.sort();
    ids.dedup();
    Ok(ids)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::defaults;

    fn wav(data: &str) -> Value {
        json!({ "inlineData": { "mimeType": "audio/wav", "data": data } })
    }

    #[test]
    fn routes_writing_requests() {
        let key = |p: &str| format!("{p}-key");
        let mut s = defaults();
        assert_eq!(s.provider, "gemini", "Gemini stays the default");
        assert_eq!(route(&s, key, false), None);
        assert_eq!(route(&s, key, true), None);

        s.provider = "openai".into();
        s.openai_model = "gpt-4o-mini".into();
        let openai = Provider::OpenAi {
            base_url: "https://api.openai.com/v1".into(),
            key: "openai-key".into(),
            model: "gpt-4o-mini".into(),
        };
        assert_eq!(route(&s, key, false), Some(openai.clone()));
        assert_eq!(route(&s, key, true), None, "recordings stay on Gemini");
        s.openai_audio = true;
        assert_eq!(route(&s, key, true), Some(openai));

        s.provider = "anthropic".into();
        s.anthropic_model = "claude-haiku-5-5".into();
        assert_eq!(
            route(&s, key, false),
            Some(Provider::Anthropic {
                key: "anthropic-key".into(),
                model: "claude-haiku-5-5".into()
            })
        );
        assert_eq!(route(&s, key, true), None, "Anthropic reads text only");
    }

    #[test]
    fn names_and_headers() {
        let o = Provider::OpenAi {
            base_url: "http://localhost:11434/v1".into(),
            key: String::new(),
            model: "m".into(),
        };
        assert_eq!(o.name(), "localhost:11434");
        assert!(o.headers().is_empty(), "no key, no Authorization header");
        let o = Provider::OpenAi {
            base_url: "https://api.groq.com/openai/v1".into(),
            key: "gsk_x".into(),
            model: "m".into(),
        };
        assert_eq!(o.name(), "api.groq.com");
        assert_eq!(
            o.headers(),
            vec![("authorization", "Bearer gsk_x".to_string())]
        );
        let a = Provider::Anthropic {
            key: "sk-ant".into(),
            model: "m".into(),
        };
        assert_eq!(a.name(), "Anthropic");
        assert_eq!(
            a.headers(),
            vec![
                ("x-api-key", "sk-ant".to_string()),
                ("anthropic-version", ANTHROPIC_VERSION.to_string())
            ]
        );
    }

    #[test]
    fn builds_openai_bodies() {
        let parts = vec![json!({ "text": "one" }), json!({ "text": "two" })];
        assert_eq!(
            openai_body("gpt", "SYS", &parts, Some(0.1)),
            json!({
                "model": "gpt",
                "messages": [
                    { "role": "system", "content": "SYS" },
                    { "role": "user", "content": "one\n\ntwo" }
                ],
                "temperature": 0.1
            })
        );
        let parts = vec![wav("UklG"), json!({ "text": "Transcribe" })];
        assert_eq!(
            openai_body("gpt-audio", "SYS", &parts, None),
            json!({
                "model": "gpt-audio",
                "messages": [
                    { "role": "system", "content": "SYS" },
                    { "role": "user", "content": [
                        { "type": "input_audio", "input_audio": { "data": "UklG", "format": "wav" } },
                        { "type": "text", "text": "Transcribe" }
                    ] }
                ]
            })
        );
    }

    #[test]
    fn builds_anthropic_bodies() {
        let parts = vec![json!({ "text": "hello" })];
        assert_eq!(
            anthropic_body("claude", "SYS", &parts, Some(0.0)),
            json!({
                "model": "claude",
                "max_tokens": ANTHROPIC_MAX_TOKENS,
                "system": "SYS",
                "messages": [{ "role": "user", "content": "hello" }],
                "temperature": 0.0
            })
        );
    }

    #[test]
    fn reads_answers() {
        let j = json!({ "choices": [{ "message": { "content": "{\"text\":\"hi\"}" }, "finish_reason": "stop" }] });
        assert_eq!(openai_text(&j, "x").unwrap(), "{\"text\":\"hi\"}");
        let j = json!({ "choices": [{ "message": { "content": [{ "type": "text", "text": "a" }, { "type": "text", "text": "b" }] } }] });
        assert_eq!(openai_text(&j, "x").unwrap(), "ab");
        let j = json!({ "choices": [{ "message": { "content": null, "refusal": "no" } }] });
        assert_eq!(openai_text(&j, "x").unwrap_err().kind, Kind::Blocked);
        let j = json!({ "choices": [{ "finish_reason": "content_filter" }] });
        assert_eq!(openai_text(&j, "x").unwrap_err().kind, Kind::Blocked);
        assert_eq!(
            openai_text(&json!({}), "host").unwrap_err().message,
            "host returned no result"
        );

        let j = json!({ "content": [{ "type": "thinking", "thinking": "hmm" }, { "type": "text", "text": "ok" }], "stop_reason": "end_turn" });
        assert_eq!(anthropic_text(&j).unwrap(), "ok");
        assert_eq!(
            anthropic_text(&json!({ "content": [], "stop_reason": "refusal" }))
                .unwrap_err()
                .kind,
            Kind::Blocked
        );
        assert_eq!(anthropic_text(&json!({})).unwrap_err().kind, Kind::Api);

        assert_eq!(
            strip_thinking("<think>\nlet me see\n</think>\n\n{\"text\":\"x\"}"),
            "{\"text\":\"x\"}"
        );
        assert_eq!(strip_thinking("plain"), "plain");
        assert_eq!(strip_thinking("<think>never closed"), "<think>never closed");
        let d = parse_detail(strip_thinking(
            "<think>x</think>{\"language\":\"en\",\"wrongLanguage\":false,\"text\":\"Hi\"}",
        ));
        assert_eq!((d.text.as_str(), d.language.as_str()), ("Hi", "en"));
    }

    #[test]
    fn maps_errors() {
        let e = map_error(401, &Value::Null, "api.openai.com", "m", 0);
        assert_eq!(e.kind, Kind::Auth);
        assert_eq!(
            e.message,
            "api.openai.com rejected this API key. Check the key in Settings."
        );
        let e = map_error(404, &Value::Null, "Anthropic", "claude-x", 0);
        assert_eq!(e.kind, Kind::Model);
        assert!(e.message.contains("\"claude-x\""));
        let e = map_error(429, &Value::Null, "api.groq.com", "m", 7);
        assert_eq!(
            (e.kind, e.retry_after, e.message.as_str()),
            (
                Kind::Quota,
                7,
                "api.groq.com rate limit reached, try again in 7s"
            )
        );
        let e = map_error(
            400,
            &json!({ "type": "error", "error": { "type": "invalid_request_error", "message": "bad thing" } }),
            "Anthropic",
            "m",
            0,
        );
        assert_eq!(e.message, "Anthropic error: bad thing");
        // Ollama answers {"error": "..."}.
        let e = map_error(
            500,
            &json!({ "error": "model not loaded" }),
            "localhost",
            "m",
            0,
        );
        assert_eq!(e.message, "localhost error: model not loaded");
        assert_eq!(
            map_error(502, &Value::Null, "h", "m", 0).message,
            "h error 502"
        );
    }

    #[test]
    fn asks_for_what_is_missing() {
        let a = Provider::Anthropic {
            key: String::new(),
            model: "claude".into(),
        };
        assert_eq!(missing(&a).unwrap().kind, Kind::Auth);
        let o = Provider::OpenAi {
            base_url: "http://127.0.0.1:1234/v1".into(),
            key: String::new(),
            model: String::new(),
        };
        let e = missing(&o).unwrap();
        assert_eq!(
            (e.kind, e.message.as_str()),
            (Kind::Model, "Choose a model for 127.0.0.1:1234 in Settings")
        );
        let o = Provider::OpenAi {
            base_url: "http://127.0.0.1:1234/v1".into(),
            key: String::new(),
            model: "local".into(),
        };
        assert!(missing(&o).is_none(), "a local server needs no key");
    }
}
