//! Real-time transcription over the Gemini Live API (WebSocket).
//!
//! Protocol (v1beta BidiGenerateContent):
//!   -> {setup:{model, generationConfig:{responseModalities:['TEXT']}, inputAudioTranscription:{languageCodes, customVocabulary}}}
//!   <- {setupComplete:{}}
//!   -> {realtimeInput:{audio:{data:<b64 PCM16 16k mono>, mimeType:'audio/pcm;rate=16000'}}}  (repeated)
//!   <- {serverContent:{interimInputTranscription:{text}}}   partial hypothesis
//!   <- {serverContent:{inputTranscription:{text}}}          final segment
//!   -> {realtimeInput:{audioStreamEnd:true}}
//!   <- {serverContent:{generationComplete:true}} / {turnComplete:true}
//!
//! Pauses split speech into segments. Each segment is kept separately so a
//! new segment's partial text can never overwrite an earlier one, and a late
//! final for an earlier segment lands in its own place.

use base64::Engine;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{Notify, mpsc};
use tokio_tungstenite::tungstenite::{self, Message, client::IntoClientRequest, http::HeaderValue};

const PHRASE_PAUSE_MS: u32 = 700;
const URL: &str = "wss://generativelanguage.googleapis.com/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent";

#[derive(Clone, Debug, Default)]
struct Segment {
    text: String,
    is_final: bool,
    closed: bool,
}

/// The transcript as a list of speech segments (pure, unit-tested).
#[derive(Clone, Debug, Default)]
pub struct Segments(Vec<Segment>);

fn join(a: &str, b: &str) -> String {
    if a.is_empty() {
        return b.to_string();
    }
    if b.is_empty() {
        return a.to_string();
    }
    if a.ends_with(char::is_whitespace) || b.starts_with(char::is_whitespace) {
        format!("{a}{b}")
    } else {
        format!("{a} {b}")
    }
}

impl Segments {
    pub fn text(&self) -> String {
        self.0
            .iter()
            .fold(String::new(), |acc, s| join(&acc, s.text.trim()))
            .trim()
            .to_string()
    }
    /// The phrases that are finished, from the start: how many segments that
    /// covers and their texts (one per segment, possibly empty). Stops at the
    /// first phrase still being heard.
    pub fn settled(&self) -> (usize, Vec<String>) {
        let n = self.0.iter().take_while(|s| s.is_final).count();
        (
            n,
            self.0[..n]
                .iter()
                .map(|s| s.text.trim().to_string())
                .collect(),
        )
    }
    /// For traces: one letter per segment, F final, C closed, O open.
    pub fn shape(&self) -> String {
        self.0
            .iter()
            .map(|s| {
                if s.is_final {
                    'F'
                } else if s.closed {
                    'C'
                } else {
                    'O'
                }
            })
            .collect()
    }
    /// Everything heard from segment `n` on.
    pub fn text_from(&self, n: usize) -> String {
        self.0
            .iter()
            .skip(n)
            .fold(String::new(), |acc, s| join(&acc, s.text.trim()))
            .trim()
            .to_string()
    }
    pub fn has_open_segment(&self) -> bool {
        self.0.iter().any(|s| !s.is_final && !s.text.is_empty())
    }
    pub fn on_interim(&mut self, text: &str) {
        match self.0.last_mut() {
            Some(last) if !last.is_final && !last.closed => last.text = text.to_string(),
            _ => self.0.push(Segment {
                text: text.to_string(),
                is_final: false,
                closed: false,
            }),
        }
    }
    pub fn on_final(&mut self, text: &str) {
        // Finals arrive in order, so this one belongs to the oldest open segment.
        let seg = self.0.iter_mut().find(|s| !s.is_final);
        if text.is_empty() {
            // An empty final closes the segment but must not erase what was heard.
            if let Some(s) = seg {
                s.is_final = true;
            }
            return;
        }
        match seg {
            Some(s) => {
                s.text = text.to_string();
                s.is_final = true;
            }
            None => self.0.push(Segment {
                text: text.to_string(),
                is_final: true,
                closed: true,
            }),
        }
    }
    /// New stretch of speech: the next partial text starts a new segment.
    pub fn activity_start(&mut self) {
        if let Some(last) = self.0.last_mut()
            && !last.is_final
            && !last.text.is_empty()
        {
            last.closed = true;
        }
    }
}

#[derive(Default)]
struct Inner {
    segments: Segments,
    ready: bool,
    ended: bool,
    failed: Option<String>,
    speech: bool,
    done: bool,
    offline: bool,
    /// Stretches of the recording the recognizer marked as speech, in
    /// seconds from the start of the audio sent: (start, end if it ended).
    activity: Vec<(f64, Option<f64>)>,
    /// When the first audio was sent, and when text last arrived: the live
    /// service can go quiet in the middle of a stretch of speech.
    first_audio_at: Option<std::time::Instant>,
    last_text_at: Option<std::time::Instant>,
}

/// "7.440s" -> 7.44
fn offset_secs(m: &Value) -> Option<f64> {
    m.pointer("/voiceActivity/audioOffset")
        .and_then(Value::as_str)
        .and_then(|s| s.trim_end_matches('s').parse().ok())
}

enum Cmd {
    Audio(String),
    End,
    Close,
}

type OnText = Arc<dyn Fn(String) + Send + Sync>;

pub struct LiveTranscriber {
    inner: Arc<Mutex<Inner>>,
    done: Arc<Notify>,
    tx: mpsc::UnboundedSender<Cmd>,
}

impl LiveTranscriber {
    /// Connects in the background; audio pushed before the session is ready is queued.
    pub fn connect(
        api_key: &str,
        model: &str,
        languages: &[String],
        vocabulary: &[String],
        on_text: impl Fn(String) + Send + Sync + 'static,
    ) -> LiveTranscriber {
        let mut iat = json!({ "languageCodes": languages.iter().take(4).collect::<Vec<_>>() });
        let vocab: Vec<&String> = vocabulary
            .iter()
            .filter(|v| !v.is_empty())
            .take(100)
            .collect();
        if !vocab.is_empty() {
            iat["customVocabulary"] = json!(vocab);
        }
        // A pause of this length ends a phrase, so hands-free dictation can
        // type sentence by sentence instead of waiting for a long silence.
        let setup = json!({ "setup": {
            "model": format!("models/{model}"),
            "generationConfig": { "responseModalities": ["TEXT"] },
            "inputAudioTranscription": iat,
            "realtimeInputConfig": { "automaticActivityDetection": { "silenceDurationMs": PHRASE_PAUSE_MS } }
        } });
        let (tx, rx) = mpsc::unbounded_channel();
        let t = LiveTranscriber {
            inner: Arc::new(Mutex::new(Inner::default())),
            done: Arc::new(Notify::new()),
            tx,
        };
        let (inner, done, key) = (t.inner.clone(), t.done.clone(), api_key.to_string());
        let on_text: OnText = Arc::new(on_text);
        tauri::async_runtime::spawn(async move {
            run(key, setup, rx, inner.clone(), done.clone(), on_text).await;
            let mut g = inner.lock().unwrap();
            g.done = true;
            drop(g);
            done.notify_waiters();
        });
        t
    }

    /// For tests: a transcriber with no connection, fed through `feed`.
    #[cfg(test)]
    pub fn offline() -> LiveTranscriber {
        let (tx, _rx) = mpsc::unbounded_channel();
        LiveTranscriber {
            inner: Arc::new(Mutex::new(Inner {
                offline: true,
                ..Inner::default()
            })),
            done: Arc::new(Notify::new()),
            tx,
        }
    }

    /// For tests: the connection breaks with `msg`.
    #[cfg(test)]
    pub fn break_with(&self, msg: &str) {
        fail(&self.inner, &self.done, msg.to_string());
    }

    /// For tests: a second handle on the same session.
    #[cfg(test)]
    pub fn handle(&self) -> LiveTranscriber {
        LiveTranscriber {
            inner: self.inner.clone(),
            done: self.done.clone(),
            tx: self.tx.clone(),
        }
    }

    #[cfg(test)]
    pub fn feed(&self, msg: &str) {
        let v: Value = serde_json::from_str(msg).unwrap();
        handle(&v, &self.inner, &self.done, &(Arc::new(|_| {}) as OnText));
    }

    /// pcm: 16-bit little-endian mono samples at 16 kHz.
    pub fn push(&self, pcm: &[u8]) {
        {
            let mut g = self.inner.lock().unwrap();
            if g.ended || g.failed.is_some() {
                return;
            }
            g.first_audio_at.get_or_insert_with(std::time::Instant::now);
        }
        let _ = self.tx.send(Cmd::Audio(
            base64::engine::general_purpose::STANDARD.encode(pcm),
        ));
    }

    /// Finished phrases so far (see `Segments::settled`).
    pub fn settled(&self) -> (usize, Vec<String>) {
        self.inner.lock().unwrap().segments.settled()
    }

    pub fn text_from(&self, n: usize) -> String {
        self.inner.lock().unwrap().segments.text_from(n)
    }

    pub fn shape(&self) -> String {
        self.inner.lock().unwrap().segments.shape()
    }

    pub fn text(&self) -> String {
        self.inner.lock().unwrap().segments.text()
    }

    /// Where the recognizer heard speech; see `Inner::activity`. A stretch
    /// still open ends where text last arrived, since the service may have
    /// stopped transcribing part way through it.
    pub fn activity(&self) -> Vec<(f64, Option<f64>)> {
        let g = self.inner.lock().unwrap();
        let heard_until = match (g.first_audio_at, g.last_text_at) {
            (Some(a), Some(t)) => Some(t.saturating_duration_since(a).as_secs_f64()),
            _ => None,
        };
        g.activity
            .iter()
            .map(|&(start, end)| match (end, heard_until) {
                (None, Some(h)) => (start, Some(h.max(start))),
                _ => (start, end),
            })
            .collect()
    }

    /// Seconds since the live service last sent text, if it ever did.
    fn quiet_for(&self) -> Option<Duration> {
        self.inner.lock().unwrap().last_text_at.map(|t| t.elapsed())
    }

    pub fn error(&self) -> Option<String> {
        self.inner.lock().unwrap().failed.clone()
    }

    /// Ends the audio stream and resolves with the final transcript.
    pub async fn finish(&self, timeout: Duration) -> String {
        let speech = {
            let mut g = self.inner.lock().unwrap();
            if g.failed.is_some() || g.offline {
                return g.segments.text();
            }
            g.ended = true;
            g.speech
        };
        let _ = self.tx.send(Cmd::End);
        // If no speech was ever detected there is nothing to wait for, and a
        // service that went quiet long ago is not about to send the rest.
        let stalled = self.quiet_for().is_some_and(|q| q > Duration::from_secs(4));
        let wait = if speech && !stalled {
            timeout
        } else {
            timeout.min(Duration::from_millis(700))
        };
        let deadline = tokio::time::Instant::now() + wait;
        loop {
            let n = self.done.notified();
            if self.inner.lock().unwrap().done {
                break;
            }
            if tokio::time::timeout_at(deadline, n).await.is_err() {
                break;
            }
        }
        let text = self.text();
        self.close();
        text
    }

    pub fn close(&self) {
        {
            let mut g = self.inner.lock().unwrap();
            g.ended = true;
            g.done = true;
        }
        self.done.notify_waiters();
        let _ = self.tx.send(Cmd::Close);
    }
}

impl Drop for LiveTranscriber {
    fn drop(&mut self) {
        let _ = self.tx.send(Cmd::Close);
    }
}

fn fail(inner: &Mutex<Inner>, done: &Notify, msg: String) {
    let mut g = inner.lock().unwrap();
    if g.failed.is_none() {
        g.failed = Some(msg);
    }
    g.done = true;
    drop(g);
    done.notify_waiters();
}

/// Applies one server message. Returns true once the session is ready.
fn handle(m: &Value, inner: &Mutex<Inner>, done: &Notify, on_text: &OnText) -> bool {
    let mut g = inner.lock().unwrap();
    if m.get("setupComplete").is_some() {
        g.ready = true;
        return true;
    }
    match m.pointer("/voiceActivity/type").and_then(Value::as_str) {
        Some("ACTIVITY_START") => {
            g.speech = true;
            g.segments.activity_start();
            if let Some(at) = offset_secs(m) {
                g.activity.push((at, None));
            }
        }
        Some("ACTIVITY_END") => {
            if let (Some(at), Some(last)) = (offset_secs(m), g.activity.last_mut())
                && last.1.is_none()
            {
                last.1 = Some(at);
            }
        }
        _ => {}
    }
    let Some(sc) = m.get("serverContent") else {
        return false;
    };
    let mut changed = false;
    if sc.get("interimInputTranscription").is_some() || sc.get("inputTranscription").is_some() {
        g.last_text_at = Some(std::time::Instant::now());
    }
    if let Some(t) = sc.get("interimInputTranscription") {
        g.segments
            .on_interim(t.get("text").and_then(Value::as_str).unwrap_or(""));
        g.speech = true;
        changed = true;
    }
    if let Some(t) = sc.get("inputTranscription") {
        g.segments
            .on_final(t.get("text").and_then(Value::as_str).unwrap_or("").trim());
        g.speech = true;
        changed = true;
    }
    let complete = sc.get("generationComplete").and_then(Value::as_bool) == Some(true)
        || sc.get("turnComplete").and_then(Value::as_bool) == Some(true)
        || sc.get("interactionStatus").and_then(Value::as_str) == Some("IDLE");
    let finished = g.ended && complete && !g.segments.has_open_segment();
    if finished {
        g.done = true;
    }
    let text = changed.then(|| g.segments.text());
    drop(g);
    if let Some(t) = text {
        on_text(t);
    }
    if finished {
        done.notify_waiters();
    }
    false
}

fn audio_msg(b64: &str) -> Message {
    Message::text(json!({ "realtimeInput": { "audio": { "data": b64, "mimeType": "audio/pcm;rate=16000" } } }).to_string())
}

async fn run(
    key: String,
    setup: Value,
    mut rx: mpsc::UnboundedReceiver<Cmd>,
    inner: Arc<Mutex<Inner>>,
    done: Arc<Notify>,
    on_text: OnText,
) {
    let mut req = match URL.into_client_request() {
        Ok(r) => r,
        Err(_) => return fail(&inner, &done, "Live connection failed".into()),
    };
    match HeaderValue::from_str(&key) {
        Ok(v) => {
            req.headers_mut().insert("x-goog-api-key", v);
        }
        Err(_) => return fail(&inner, &done, "Invalid Gemini API key".into()),
    }
    let ws = match tokio::time::timeout(
        Duration::from_secs(8),
        tokio_tungstenite::connect_async(req),
    )
    .await
    {
        Ok(Ok((ws, _))) => ws,
        _ => return fail(&inner, &done, "Live connection failed".into()),
    };
    let (mut sink, mut stream) = ws.split();
    if sink.send(Message::text(setup.to_string())).await.is_err() {
        return fail(&inner, &done, "Live connection failed".into());
    }
    let mut pending: Vec<String> = vec![];
    let mut ready = false;
    let mut end_sent = false;
    loop {
        tokio::select! {
            msg = stream.next() => {
                let data = match msg {
                    Some(Ok(Message::Text(t))) => t.as_str().to_string(),
                    Some(Ok(Message::Binary(b))) => String::from_utf8_lossy(&b).into_owned(),
                    Some(Ok(Message::Close(frame))) => {
                        let ended = inner.lock().unwrap().ended;
                        let code = frame.as_ref().map(|f| u16::from(f.code)).unwrap_or(1005);
                        if !ended && code != 1000 {
                            let reason = frame.map(|f| f.reason.to_string()).filter(|r| !r.is_empty());
                            fail(&inner, &done, reason.unwrap_or_else(|| format!("Live connection closed ({code})")));
                        }
                        break;
                    }
                    Some(Ok(_)) => continue,
                    Some(Err(tungstenite::Error::ConnectionClosed)) | None => {
                        if !inner.lock().unwrap().ended {
                            fail(&inner, &done, "Live connection closed".into());
                        }
                        break;
                    }
                    Some(Err(_)) => {
                        fail(&inner, &done, "Live connection failed".into());
                        break;
                    }
                };
                let Ok(v) = serde_json::from_str::<Value>(&data) else { continue };
                if handle(&v, &inner, &done, &on_text) && !ready {
                    ready = true;
                    for b in pending.drain(..) {
                        let _ = sink.send(audio_msg(&b)).await;
                    }
                    if inner.lock().unwrap().ended && !end_sent {
                        end_sent = true;
                        let _ = sink.send(Message::text(json!({ "realtimeInput": { "audioStreamEnd": true } }).to_string())).await;
                    }
                }
            }
            cmd = rx.recv() => match cmd {
                Some(Cmd::Audio(b)) => {
                    if ready {
                        if sink.send(audio_msg(&b)).await.is_err() {
                            fail(&inner, &done, "Live connection failed".into());
                            break;
                        }
                    } else if pending.len() < 3600 {
                        pending.push(b);
                    }
                }
                Some(Cmd::End) => {
                    if ready && !end_sent {
                        end_sent = true;
                        let _ = sink.send(Message::text(json!({ "realtimeInput": { "audioStreamEnd": true } }).to_string())).await;
                    }
                }
                Some(Cmd::Close) | None => {
                    let _ = sink.send(Message::Close(None)).await;
                    break;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settled_phrases_stop_at_the_one_still_being_heard() {
        let mut g = Segments::default();
        g.on_interim("my name");
        g.on_final("My name is Maria.");
        g.activity_start();
        g.on_interim("I live");
        assert_eq!(g.settled(), (1, vec!["My name is Maria.".to_string()]));
        assert_eq!(g.text_from(1), "I live");
        g.on_final("I live in Dhaka.");
        assert_eq!(g.settled().0, 2);
        assert_eq!(g.text_from(2), "");
    }

    #[test]
    fn pause_keeps_earlier_words() {
        // "My name is" ... pause ... "Mariana Lopez": the second segment's
        // partials must never replace the first.
        let mut s = Segments::default();
        s.on_interim("My name");
        s.on_interim("My name is");
        s.activity_start();
        s.on_interim("Maria");
        s.on_interim("Mariana Lopez");
        assert_eq!(s.text(), "My name is Mariana Lopez");
        s.on_final("My name is.");
        assert_eq!(s.text(), "My name is. Mariana Lopez");
        assert!(s.has_open_segment());
        s.on_final("Mariana Lopez.");
        assert_eq!(s.text(), "My name is. Mariana Lopez.");
        assert!(!s.has_open_segment());
    }

    #[test]
    fn empty_final_keeps_text() {
        let mut s = Segments::default();
        s.on_interim("hello there");
        s.on_final("");
        assert_eq!(s.text(), "hello there");
        s.on_interim("next");
        assert_eq!(s.text(), "hello there next");
    }

    #[test]
    fn final_without_partial_appends() {
        let mut s = Segments::default();
        s.on_final("one");
        s.on_final("two");
        s.on_interim("three");
        assert_eq!(s.text(), "one two three");
    }

    #[test]
    fn an_open_stretch_ends_where_the_text_stopped() {
        let t = LiveTranscriber::offline();
        t.feed(r#"{"voiceActivity":{"type":"ACTIVITY_START","audioOffset":"1.0s"}}"#);
        t.feed(r#"{"voiceActivity":{"type":"ACTIVITY_END","audioOffset":"7.2s"}}"#);
        t.feed(r#"{"voiceActivity":{"type":"ACTIVITY_START","audioOffset":"21.1s"}}"#);
        assert_eq!(t.activity(), vec![(1.0, Some(7.2)), (21.1, None)]);
        {
            let mut g = t.inner.lock().unwrap();
            let start = std::time::Instant::now() - Duration::from_secs(30);
            g.first_audio_at = Some(start);
            g.last_text_at = Some(start + Duration::from_secs(25));
        }
        let a = t.activity();
        assert_eq!(a[0], (1.0, Some(7.2)));
        assert!((a[1].1.unwrap() - 25.0).abs() < 0.01, "{a:?}");
    }

    #[tokio::test]
    async fn finish_resolves_on_turn_complete_and_never_hangs() {
        let t = LiveTranscriber::offline();
        t.feed(r#"{"serverContent":{"interimInputTranscription":{"text":"আমার নাম"}}}"#);
        t.feed(r#"{"voiceActivity":{"type":"ACTIVITY_START"}}"#);
        t.feed(r#"{"serverContent":{"interimInputTranscription":{"text":"মারিয়ানা লোপেজ"}}}"#);
        assert_eq!(t.text(), "আমার নাম মারিয়ানা লোপেজ");
        let start = std::time::Instant::now();
        let text = t.finish(Duration::from_millis(400)).await;
        assert_eq!(text, "আমার নাম মারিয়ানা লোপেজ");
        assert!(start.elapsed() < Duration::from_millis(1000));
    }

    #[tokio::test]
    async fn failed_session_returns_partial_text_at_once() {
        let t = LiveTranscriber::offline();
        t.feed(r#"{"serverContent":{"inputTranscription":{"text":"partial words"}}}"#);
        fail(&t.inner, &t.done, "Live connection closed (1011)".into());
        assert_eq!(t.error().as_deref(), Some("Live connection closed (1011)"));
        assert_eq!(t.finish(Duration::from_secs(5)).await, "partial words");
    }
}
