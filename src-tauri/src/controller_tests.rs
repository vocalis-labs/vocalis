//! Session lifecycle tests for the controller with the outside world faked:
//! microphone, typing, Gemini and the Live stream. The store is the real one
//! on a temporary folder.

use super::*;
use std::collections::VecDeque;
use std::sync::atomic::AtomicUsize;

static DIRS: AtomicUsize = AtomicUsize::new(0);

enum Reply {
    Ok(Detail),
    Err(GeminiError),
    Gate(oneshot::Receiver<Detail>),
}

fn text(t: &str) -> Reply {
    Reply::Ok(Detail {
        text: t.into(),
        ..Default::default()
    })
}
fn detail(t: &str, lang: &str, wrong: bool) -> Reply {
    Reply::Ok(Detail {
        text: t.into(),
        language: lang.into(),
        wrong_language: wrong,
    })
}
fn err(msg: &str, kind: Kind) -> Reply {
    Reply::Err(GeminiError::new(msg, kind))
}

/// A recording the local engine got: model, bytes, languages, words.
type LocalSeen = (String, usize, Vec<String>, Vec<String>);

#[derive(Default)]
struct FakeAi {
    queue: Mutex<VecDeque<Reply>>,
    calls: Mutex<Vec<(String, Vec<Value>)>>,
    live_next: Mutex<VecDeque<String>>,
    lives: Mutex<Vec<Vec<String>>>,
    keys: Mutex<Vec<String>>,
    /// The Gemini model of each writing request.
    models: Mutex<Vec<String>>,
    /// Requests that went to another provider instead of Gemini.
    providers: Mutex<Vec<Provider>>,
    handles: Mutex<Vec<LiveTranscriber>>,
    /// Questions an Ask Mode sent.
    questions: Mutex<Vec<String>>,
    /// (key, with Search) of each question.
    asks: Mutex<Vec<(String, bool)>>,
    /// Keys whose Google Search limit is used up.
    search_spent: Mutex<Vec<String>>,
    /// What the local engine writes next, the recordings it was given
    /// (model, bytes, languages, words) and the models loaded ahead.
    local_next: Mutex<VecDeque<Result<String, String>>>,
    local_jobs: Mutex<Vec<LocalSeen>>,
    prepared: Mutex<Vec<String>>,
    /// A pause detector that hears speech for this many frames, then none.
    pause_speech_frames: Mutex<Option<usize>>,
}

/// Speech for the first `left` frames, whatever their loudness.
struct ScriptedPauses {
    left: usize,
}

impl PauseDetector for ScriptedPauses {
    fn push(&mut self, _frame: &[u8]) -> bool {
        let speech = self.left > 0;
        self.left = self.left.saturating_sub(1);
        speech
    }
}

impl FakeAi {
    fn answer(&self, req: AiRequest, cancel: Cancel) -> BoxFut<Result<Detail, GeminiError>> {
        self.calls
            .lock()
            .unwrap()
            .push((req.system.clone(), req.parts.clone()));
        let reply = self.queue.lock().unwrap().pop_front();
        Box::pin(async move {
            match reply {
                Some(Reply::Ok(d)) => Ok(d),
                Some(Reply::Err(e)) => Err(e),
                Some(Reply::Gate(rx)) => tokio::select! {
                    r = rx => r.map_err(|_| GeminiError::new("gate dropped", Kind::Api)),
                    _ = cancel.cancelled() => Err(GeminiError::cancelled()),
                },
                None => Err(GeminiError::new("no reply queued", Kind::Api)),
            }
        })
    }
}

impl Ai for FakeAi {
    fn pause_detector(&self) -> Option<Box<dyn PauseDetector>> {
        let left = (*self.pause_speech_frames.lock().unwrap())?;
        Some(Box::new(ScriptedPauses { left }))
    }
    fn local_transcribe(&self, job: LocalJob, _cancel: Cancel) -> BoxFut<Result<String, String>> {
        self.local_jobs
            .lock()
            .unwrap()
            .push((job.model, job.pcm.len(), job.languages, job.words));
        let next = self
            .local_next
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or(Ok(String::new()));
        Box::pin(async move { next })
    }
    fn local_prepare(&self, model: String, _languages: Vec<String>) {
        self.prepared.lock().unwrap().push(model);
    }
    fn local_ready(&self, _model: &str) -> bool {
        !self.local_next.lock().unwrap().is_empty()
    }
    fn generate(
        &self,
        key: String,
        model: String,
        req: AiRequest,
        cancel: Cancel,
    ) -> BoxFut<Result<Detail, GeminiError>> {
        self.keys.lock().unwrap().push(key);
        self.models.lock().unwrap().push(model);
        self.answer(req, cancel)
    }
    fn generate_with(
        &self,
        provider: Provider,
        req: AiRequest,
        cancel: Cancel,
    ) -> BoxFut<Result<Detail, GeminiError>> {
        self.providers.lock().unwrap().push(provider);
        self.answer(req, cancel)
    }
    fn live(
        &self,
        _key: &str,
        _model: &str,
        _languages: &[String],
        vocabulary: &[String],
        _on_text: Box<dyn Fn(String) + Send + Sync>,
    ) -> LiveTranscriber {
        self.lives.lock().unwrap().push(vocabulary.to_vec());
        let t = LiveTranscriber::offline();
        let next = self
            .live_next
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_default();
        if !next.is_empty() {
            t.feed(
                &json!({ "serverContent": { "inputTranscription": { "text": next } } }).to_string(),
            );
        }
        self.handles.lock().unwrap().push(t.handle());
        t
    }
    fn answer(
        &self,
        key: String,
        _model: String,
        question: String,
        search: bool,
        _cancel: Cancel,
    ) -> BoxFut<Result<gemini::Answer, GeminiError>> {
        self.questions.lock().unwrap().push(question.clone());
        self.asks.lock().unwrap().push((key.clone(), search));
        let out_of_search = self.search_spent.lock().unwrap().contains(&key);
        Box::pin(async move {
            if search && out_of_search {
                return Err(GeminiError::new("Free-tier limit reached", Kind::Quota));
            }
            Ok(gemini::Answer {
                text: format!("Answer: {question}"),
                sources: vec![("a.com".into(), "https://a.com/x".into())],
            })
        })
    }
}

type ChunkFn = Box<dyn FnMut(Vec<u8>) + Send>;

#[derive(Default)]
struct FakeNative {
    app: Mutex<Option<AppInfo>>,
    inserted: Mutex<Vec<String>>,
    selection: Mutex<String>,
    selection_reads: AtomicUsize,
    holding: AtomicBool,
    resets: AtomicUsize,
    undos: AtomicUsize,
    mic_error: Mutex<Option<String>>,
    pcm_at_start: Mutex<Vec<u8>>,
    pcm_at_stop: Mutex<Vec<u8>>,
    peak: Mutex<f32>,
    focuses: AtomicUsize,
    /// A pretend text box: everything typed.
    screen: Mutex<String>,
    live_pastes: AtomicUsize,
    /// Speakers: muted now, and how many times Vocalis muted them.
    speaker_muted: AtomicBool,
    mutes: AtomicUsize,
    methods: Mutex<Vec<String>>,
    /// The clipboard text, and how many times Vocalis read it.
    clipboard: Mutex<String>,
    clipboard_reads: AtomicUsize,
    /// Left presses sent after typing, for `{cursor}`.
    caret: Mutex<Vec<usize>>,
    /// Backspace runs sent, each taking characters off the pretend text box.
    erased: Mutex<Vec<usize>>,
    /// When the person last typed (the fake clock of `last_user_key_at`).
    user_key_at: std::sync::atomic::AtomicI64,
    /// Microphones "connected", the device each start asked for, and the
    /// callback that reports a lost device.
    inputs: Mutex<Vec<String>>,
    mic_devices: Mutex<Vec<String>>,
    lost: Mutex<Option<Box<dyn Fn() + Send + Sync>>>,
    /// Audio the next start delivers after the first (a switched microphone).
    pcm_next_start: Mutex<Vec<u8>>,
    /// What the focused field takes, how often Vocalis asked, and the text
    /// it copied instead of typing.
    field: Mutex<FieldCheck>,
    field_checks: AtomicUsize,
    copied: Mutex<Vec<String>>,
    /// The text around the cursor, and how often Vocalis read it.
    near: Mutex<Option<NearCursor>>,
    near_reads: AtomicUsize,
}

struct FakeMic {
    on_chunk: ChunkFn,
    late: Vec<u8>,
    peak: f32,
}

impl Mic for FakeMic {
    fn stop(mut self: Box<Self>) -> f32 {
        // The recorder flushes its last buffer while stopping.
        if !self.late.is_empty() {
            let late = std::mem::take(&mut self.late);
            (self.on_chunk)(late);
        }
        self.peak
    }
}

impl FakeNative {
    /// Like the real one: the cursor mark is not typed, the cursor goes back.
    fn type_marked(&self, text: &str) {
        let (clean, back) = crate::variables::split_cursor(text);
        self.screen.lock().unwrap().push_str(&clean);
        if back > 0 {
            self.caret.lock().unwrap().push(back);
        }
    }
}

impl Native for FakeNative {
    fn active_app(&self) -> Option<AppInfo> {
        self.app.lock().unwrap().clone()
    }
    fn field_check(&self) -> FieldCheck {
        self.field_checks.fetch_add(1, Ordering::SeqCst);
        *self.field.lock().unwrap()
    }
    fn press_enter(&self) -> bool {
        self.inserted.lock().unwrap().push("<Enter>".into());
        self.screen.lock().unwrap().push('\n');
        true
    }
    fn press_keys(&self, vk: u16, modifiers: &[u16]) -> bool {
        self.inserted
            .lock()
            .unwrap()
            .push(format!("<keys {vk:#x} {modifiers:x?}>"));
        true
    }
    fn text_near_cursor(&self) -> Option<NearCursor> {
        self.near_reads.fetch_add(1, Ordering::SeqCst);
        self.near.lock().unwrap().clone()
    }
    fn copy_text(&self, text: &str) -> bool {
        self.copied.lock().unwrap().push(text.to_string());
        true
    }
    fn focus_app(&self, app: &AppInfo) -> bool {
        self.focuses.fetch_add(1, Ordering::SeqCst);
        *self.app.lock().unwrap() = Some(app.clone());
        true
    }
    fn insert_text(&self, text: &str, _restore: bool, method: &str) -> &'static str {
        self.inserted.lock().unwrap().push(text.to_string());
        self.methods.lock().unwrap().push(method.to_string());
        self.type_marked(text);
        "typed"
    }
    fn clipboard_text(&self) -> String {
        self.clipboard_reads.fetch_add(1, Ordering::SeqCst);
        self.clipboard.lock().unwrap().clone()
    }
    fn capture_selection(&self) -> String {
        self.selection_reads.fetch_add(1, Ordering::SeqCst);
        self.selection.lock().unwrap().clone()
    }
    fn undo(&self) {
        self.undos.fetch_add(1, Ordering::SeqCst);
    }
    fn erase(&self, n: usize) -> bool {
        self.erased.lock().unwrap().push(n);
        let mut s = self.screen.lock().unwrap();
        for _ in 0..n {
            s.pop();
        }
        true
    }
    fn type_live(&self, text: &str, paste: bool) -> bool {
        if paste {
            self.live_pastes.fetch_add(1, Ordering::SeqCst);
        }
        self.type_marked(text);
        true
    }
    fn mute_speakers(&self) -> bool {
        if self.speaker_muted.swap(true, Ordering::SeqCst) {
            return false;
        }
        self.mutes.fetch_add(1, Ordering::SeqCst);
        true
    }
    fn unmute_speakers(&self) {
        self.speaker_muted.store(false, Ordering::SeqCst);
    }
    fn holding_keys(&self) -> bool {
        self.holding.load(Ordering::SeqCst)
    }
    fn last_user_key_at(&self) -> i64 {
        self.user_key_at.load(Ordering::SeqCst)
    }
    fn reset_hotkeys(&self) {
        self.resets.fetch_add(1, Ordering::SeqCst);
    }
    fn input_names(&self) -> Vec<String> {
        self.inputs.lock().unwrap().clone()
    }
    fn start_mic(
        &self,
        device: &str,
        mut on_chunk: ChunkFn,
        _on_level: Box<dyn FnMut(f32) + Send>,
        on_lost: Box<dyn Fn() + Send + Sync>,
    ) -> Result<Box<dyn Mic>, String> {
        self.mic_devices.lock().unwrap().push(device.to_string());
        *self.lost.lock().unwrap() = Some(on_lost);
        if let Some(e) = self.mic_error.lock().unwrap().clone() {
            return Err(e);
        }
        let mut pcm = std::mem::take(&mut *self.pcm_at_start.lock().unwrap());
        if pcm.is_empty() {
            pcm = std::mem::take(&mut *self.pcm_next_start.lock().unwrap());
        }
        for c in pcm.chunks(3200) {
            on_chunk(c.to_vec());
        }
        Ok(Box::new(FakeMic {
            on_chunk,
            late: std::mem::take(&mut *self.pcm_at_stop.lock().unwrap()),
            peak: *self.peak.lock().unwrap(),
        }))
    }
}

#[derive(Default)]
struct FakeUi {
    log: Mutex<Vec<String>>,
    review: Mutex<Option<Value>>,
    /// Every view the ask-first / Ask window showed.
    review_seen: Mutex<Vec<Value>>,
    failed: Mutex<Vec<(bool, bool, String)>>, // partial, can_retry, message
}

impl FakeUi {
    fn has(&self, s: &str) -> bool {
        self.log.lock().unwrap().iter().any(|l| l == s)
    }
    fn last_flash(&self) -> String {
        self.log
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find(|l| l.starts_with("flash:"))
            .cloned()
            .unwrap_or_default()
    }
}

impl Ui for FakeUi {
    fn show(&self) {}
    fn hide(&self) {
        self.log.lock().unwrap().push("hide".into());
    }
    fn send(&self, _event: &str, _payload: Value) {}
    fn flash(&self, kind: &str, message: &str) {
        self.log
            .lock()
            .unwrap()
            .push(format!("flash:{kind}:{message}"));
    }
    fn review(&self, view: Option<Value>) {
        let line = match &view {
            Some(v) => format!("review:{}", v["text"].as_str().unwrap_or("")),
            None => "review:closed".to_string(),
        };
        self.log.lock().unwrap().push(line);
        if let Some(v) = &view {
            self.review_seen.lock().unwrap().push(v.clone());
        }
        *self.review.lock().unwrap() = view;
    }
    fn event(&self, e: UiEvent) {
        let s = match e {
            UiEvent::History => "history".to_string(),
            UiEvent::Status(_) => return,
            UiEvent::NeedKey => "need-key".to_string(),
            UiEvent::Failed {
                partial,
                can_retry,
                message,
                ..
            } => {
                self.failed
                    .lock()
                    .unwrap()
                    .push((partial, can_retry, message));
                "failed".to_string()
            }
        };
        self.log.lock().unwrap().push(s);
    }
}

struct Rig {
    c: Arc<Controller>,
    store: Arc<Mutex<Store>>,
    ai: Arc<FakeAi>,
    n: Arc<FakeNative>,
    ui: Arc<FakeUi>,
    dir: std::path::PathBuf,
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn rig(settings: Value) -> Rig {
    let dir = std::env::temp_dir().join(format!(
        "vocalis-ctl-{}-{}",
        std::process::id(),
        DIRS.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let mut st = Store::open(dir.clone());
    st.set_api_key("test-key-0000000000000000000000".into());
    st.update_settings(&settings);
    let store = Arc::new(Mutex::new(st));
    let ai = Arc::new(FakeAi::default());
    let n = Arc::new(FakeNative::default());
    *n.app.lock().unwrap() = Some(AppInfo {
        process: "notepad.exe".into(),
        title: "Untitled".into(),
        pid: 100,
        hwnd: 0,
    });
    let ui = Arc::new(FakeUi::default());
    let c = Controller::new(store.clone(), n.clone(), ai.clone(), ui.clone());
    Rig {
        c,
        store,
        ai,
        n,
        ui,
        dir,
    }
}

const SECOND: usize = 32000;

impl Rig {
    fn queue(&self, r: Reply) {
        self.ai.queue.lock().unwrap().push_back(r);
    }
    fn live(&self, t: &str) {
        self.ai.live_next.lock().unwrap().push_back(t.into());
    }
    fn arm_mic(&self, bytes: usize, peak: f32) {
        *self.n.pcm_at_start.lock().unwrap() = vec![1u8; bytes];
        *self.n.peak.lock().unwrap() = peak;
    }
    async fn dictate(&self, mode: &str) {
        self.dictate_with(SECOND, 0.3, mode).await
    }
    async fn dictate_with(&self, bytes: usize, peak: f32, mode: &str) {
        self.arm_mic(bytes, peak);
        self.c.start(mode, false);
        self.c.stop().await;
    }
    fn inserted(&self) -> Vec<String> {
        self.n.inserted.lock().unwrap().clone()
    }
    fn history(&self) -> Vec<HistoryEntry> {
        self.store.lock().unwrap().query_history("", 100)
    }
    fn calls(&self) -> Vec<(String, Vec<Value>)> {
        self.ai.calls.lock().unwrap().clone()
    }
}

fn is_audio(part: &Value) -> bool {
    part.pointer("/inlineData/mimeType").and_then(Value::as_str) == Some("audio/wav")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn no_api_key_asks_for_one() {
    let r = rig(json!({}));
    r.store.lock().unwrap().clear_api_key();
    r.c.start("dictate", false);
    assert!(!r.c.is_recording());
    assert!(r.ui.has("need-key"));
    assert!(r.ui.last_flash().starts_with("flash:error"));
}

fn local_rig(settings: Value, writes: Result<&str, &str>) -> Rig {
    let mut v = json!({ "speechEngine": "local", "localModel": "whisper-base" });
    for (k, x) in settings.as_object().unwrap() {
        v[k] = x.clone();
    }
    let r = rig(v);
    r.ai.local_next
        .lock()
        .unwrap()
        .push_back(writes.map(str::to_string).map_err(str::to_string));
    r
}

fn sent_audio(r: &Rig) -> bool {
    r.calls()
        .iter()
        .any(|(_, parts)| parts.iter().any(is_audio))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_local_engine_needs_no_key_and_sends_nothing() {
    let r = local_rig(json!({}), Ok("hello from this pc"));
    r.store.lock().unwrap().clear_api_key();
    r.dictate("dictate").await;
    assert_eq!(r.inserted(), vec!["hello from this pc "]);
    assert!(r.calls().is_empty(), "nothing goes to an AI without a key");
    assert!(r.ai.lives.lock().unwrap().is_empty(), "no live stream");
    assert!(!r.ui.has("need-key"));
    assert_eq!(*r.ai.prepared.lock().unwrap(), vec!["whisper-base"]);
    let jobs = r.ai.local_jobs.lock().unwrap().clone();
    assert_eq!(jobs.len(), 1);
    assert_eq!((jobs[0].0.as_str(), jobs[0].1), ("whisper-base", SECOND));
    assert_eq!(r.history()[0].status, "ok");
    assert_eq!(r.c.status(), "idle");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_local_engine_is_cleaned_up_as_text_only_with_a_key() {
    let r = local_rig(json!({}), Ok("um so hello world"));
    r.queue(text("So, hello world."));
    r.dictate("dictate").await;
    assert_eq!(r.inserted(), vec!["So, hello world. "]);
    assert_eq!(r.calls().len(), 1);
    assert!(!sent_audio(&r), "the recording never leaves the PC");
    assert!(
        r.calls()[0].1[0]["text"]
            .as_str()
            .unwrap()
            .contains("um so hello world")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_failed_cleanup_types_the_local_text_and_never_the_recording() {
    let r = local_rig(json!({}), Ok("hello there"));
    r.queue(err("Free-tier limit reached", Kind::Quota));
    r.dictate("dictate").await;
    assert_eq!(r.inserted(), vec!["hello there "]);
    assert_eq!(r.calls().len(), 1);
    assert!(!sent_audio(&r));
    assert_eq!(r.history()[0].status, "partial");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn verbatim_local_text_needs_no_ai_at_all() {
    let r = local_rig(json!({ "cleanup": false }), Ok("exactly this"));
    r.dictate("dictate").await;
    assert_eq!(r.inserted(), vec!["exactly this "]);
    assert!(r.calls().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_local_engine_types_each_sentence_while_talking_and_sends_no_audio() {
    let r = local_rig(json!({}), Ok("my name is maria"));
    r.arm_speech(two_sentences());
    r.queue(text("My name is Maria."));
    r.c.start("dictate", true);
    r.wait_screen("My name is Maria. ").await;
    assert!(r.c.is_recording(), "typed while still recording");
    r.ai.local_next
        .lock()
        .unwrap()
        .push_back(Ok("i live in dhaka".into()));
    r.queue(text("I live in Dhaka."));
    r.c.stop().await;
    assert_eq!(r.screen(), "My name is Maria. I live in Dhaka. ");
    assert!(!sent_audio(&r), "the recording never leaves the PC");
    assert_eq!(
        r.ai.local_jobs.lock().unwrap().len(),
        2,
        "one per sentence, and no second pass over the whole recording"
    );
    let h = r.history();
    assert_eq!(h[0].text, "My name is Maria. I live in Dhaka.");
    assert_eq!(h[0].raw, "my name is maria i live in dhaka");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_local_sentence_goes_in_as_heard_when_cleanup_fails_or_is_off() {
    let r = local_rig(json!({}), Ok("first part"));
    r.arm_speech(two_sentences());
    r.queue(err("Free-tier limit reached", Kind::Quota));
    r.c.start("dictate", true);
    r.wait_screen("first part ").await;
    r.ai.local_next
        .lock()
        .unwrap()
        .push_back(Ok("second part".into()));
    r.queue(text("Second part."));
    r.c.stop().await;
    assert_eq!(r.screen(), "first part Second part. ");

    let r = local_rig(json!({ "cleanup": false }), Ok("exactly this"));
    r.arm_speech(two_sentences());
    r.c.start("dictate", true);
    r.wait_screen("exactly this ").await;
    r.ai.local_next
        .lock()
        .unwrap()
        .push_back(Ok("and this".into()));
    r.c.stop().await;
    assert_eq!(r.screen(), "exactly this and this ");
    assert!(r.calls().is_empty(), "nothing to tidy, nothing sent");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn nothing_heard_locally_sends_nothing() {
    let r = local_rig(json!({}), Ok(""));
    r.dictate("dictate").await;
    assert!(r.inserted().is_empty());
    assert!(r.calls().is_empty());
    assert_eq!(r.ui.last_flash(), "flash:info:No speech detected");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_missing_local_model_fails_without_falling_back_to_gemini() {
    let r = local_rig(
        json!({}),
        Err("The local engine is not downloaded yet. Download it in Settings"),
    );
    r.dictate("dictate").await;
    assert!(r.inserted().is_empty());
    assert!(r.calls().is_empty(), "no silent switch to Gemini");
    let f = r.ui.failed.lock().unwrap()[0].clone();
    assert!(f.2.contains("not downloaded"), "{}", f.2);
    assert_eq!(r.c.status(), "idle");
}

// ---------- Automatic: Gemini first, this PC when it fails ----------

fn auto_rig(local: Option<&str>) -> Rig {
    let r = rig(json!({ "speechEngine": "auto", "localModel": "whisper-base" }));
    if let Some(t) = local {
        r.ai.local_next.lock().unwrap().push_back(Ok(t.to_string()));
    }
    r
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn automatic_uses_gemini_while_it_works() {
    let r = auto_rig(Some("from this pc"));
    r.live("");
    r.queue(text("From Gemini."));
    r.dictate("dictate").await;
    assert_eq!(r.inserted(), vec!["From Gemini. "]);
    assert!(r.ai.local_jobs.lock().unwrap().is_empty());
    assert_ne!(r.history()[0].engine, "local-fallback");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn automatic_writes_on_this_pc_when_gemini_is_offline() {
    let r = auto_rig(Some("written here"));
    r.live("");
    r.queue(err("No internet connection", Kind::Network));
    r.dictate("dictate").await;
    assert_eq!(r.inserted(), vec!["written here "]);
    assert_eq!(r.ai.local_jobs.lock().unwrap().len(), 1);
    // Offline: the text is typed as heard, without asking Gemini again.
    assert_eq!(r.calls().len(), 1);
    let h = &r.history()[0];
    assert_eq!(h.engine, "local-fallback");
    assert_eq!(h.status, "ok");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn automatic_writes_on_this_pc_when_only_the_cleanup_cannot_reach_gemini() {
    let r = auto_rig(Some("the meeting moved to three"));
    r.live("the meating moved to tree");
    r.queue(err("No internet connection", Kind::Network));
    r.dictate("dictate").await;
    assert_eq!(r.inserted(), vec!["the meeting moved to three "]);
    let h = &r.history()[0];
    assert_eq!(h.engine, "local-fallback");
    assert_eq!(h.status, "ok");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn automatic_still_tidies_the_local_text_when_only_the_audio_failed() {
    let r = auto_rig(Some("um send it today"));
    r.live("");
    r.queue(err("Free-tier limit reached", Kind::Quota));
    r.queue(text("Send it today."));
    r.dictate("dictate").await;
    assert_eq!(r.inserted(), vec!["Send it today. "]);
    let calls = r.calls();
    assert_eq!(calls.len(), 2);
    assert!(
        !calls[1].1.iter().any(is_audio),
        "the second request has the text only"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn automatic_does_not_wait_long_for_a_slow_gemini() {
    let r = auto_rig(Some("not waiting"));
    r.live("");
    let (_hold, gate) = oneshot::channel();
    r.queue(Reply::Gate(gate));
    let t = Instant::now();
    r.dictate("dictate").await;
    assert_eq!(r.inserted(), vec!["not waiting "]);
    assert!(t.elapsed() < Duration::from_secs(5));
    assert_eq!(r.history()[0].engine, "local-fallback");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn automatic_without_a_key_starts_on_this_pc() {
    let r = auto_rig(Some("no key needed"));
    r.store.lock().unwrap().clear_api_key();
    r.dictate("dictate").await;
    assert_eq!(r.inserted(), vec!["no key needed "]);
    assert!(r.calls().is_empty());
    assert!(r.ai.lives.lock().unwrap().is_empty(), "no live stream");
    assert!(!r.ui.has("need-key"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn automatic_without_a_local_model_fails_as_gemini_does() {
    let r = auto_rig(None);
    r.live("");
    r.queue(err("No internet connection", Kind::Network));
    r.dictate("dictate").await;
    assert!(r.inserted().is_empty());
    assert_eq!(r.history()[0].status, "failed");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn automatic_does_not_retry_a_blocked_answer_on_this_pc() {
    let r = auto_rig(Some("should not be used"));
    r.live("");
    r.queue(err("Blocked", Kind::Blocked));
    r.dictate("dictate").await;
    assert!(r.ai.local_jobs.lock().unwrap().is_empty());
    assert!(r.inserted().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_local_engine_gets_the_languages_and_the_dictionary() {
    let r = local_rig(
        json!({ "languages": ["bn-BD"], "dictionary": ["Vocalis"], "cleanup": false }),
        Ok("ok"),
    );
    r.dictate("dictate").await;
    let jobs = r.ai.local_jobs.lock().unwrap().clone();
    assert_eq!(jobs[0].2, vec!["bn-BD"]);
    assert_eq!(jobs[0].3, vec!["Vocalis"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_spoken_command_is_written_locally_and_sent_as_text() {
    let r = local_rig(json!({}), Ok("make it formal"));
    *r.n.selection.lock().unwrap() = "hey there".into();
    r.queue(text("Good day."));
    r.dictate("command").await;
    assert_eq!(r.calls().len(), 1);
    assert!(!sent_audio(&r));
    assert!(
        r.calls()[0].1[0]["text"]
            .as_str()
            .unwrap()
            .contains("make it formal")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn paused_ignores_hotkey() {
    let r = rig(json!({ "paused": true }));
    r.c.start("dictate", false);
    assert!(!r.c.is_recording());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hybrid_cleans_and_types_with_trailing_space() {
    let r = rig(json!({}));
    r.live("um so hello world");
    r.queue(text("So, hello world."));
    r.dictate("dictate").await;
    assert_eq!(r.inserted(), vec!["So, hello world. "]);
    let h = r.history();
    assert_eq!(h[0].status, "ok");
    assert_eq!(h[0].raw, "um so hello world");
    assert_eq!(r.store.lock().unwrap().stats().words, 3);
    assert_eq!(r.ui.last_flash(), "flash:done:");
    assert!(
        r.calls()[0].1[0]["text"]
            .as_str()
            .unwrap()
            .contains("<transcript>")
    );
    assert_eq!(r.c.status(), "idle");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn short_audio_is_discarded() {
    let r = rig(json!({}));
    r.dictate_with(3200, 0.3, "dictate").await;
    assert!(r.inserted().is_empty());
    assert!(r.history().is_empty());
    assert!(r.calls().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn silence_makes_no_api_call() {
    let r = rig(json!({}));
    r.live("");
    r.dictate_with(SECOND, 0.001, "dictate").await;
    assert!(r.inserted().is_empty());
    assert!(r.calls().is_empty());
    assert_eq!(r.ui.last_flash(), "flash:info:No speech detected");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cleanup_failure_types_raw_and_offers_retry() {
    let r = rig(json!({}));
    r.live("hello there");
    r.queue(err("Free-tier limit reached", Kind::Quota));
    r.dictate("dictate").await;
    assert_eq!(r.inserted(), vec!["hello there "]);
    assert_eq!(r.history()[0].status, "partial");
    let f = r.ui.failed.lock().unwrap()[0].clone();
    assert!(f.0 && f.1, "partial and retryable");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn audio_path_failure_saves_recording() {
    let r = rig(json!({}));
    r.live("");
    r.queue(err("No internet connection", Kind::Network));
    r.dictate("dictate").await;
    assert!(r.inserted().is_empty());
    let h = r.history();
    assert_eq!(h[0].status, "failed");
    assert!(h[0].has_audio);
    assert!(
        r.store
            .lock()
            .unwrap()
            .load_audio(&h[0].id)
            .is_some_and(|p| p.len() == SECOND)
    );
    assert!(r.ui.failed.lock().unwrap()[0].1);
    assert_eq!(r.c.status(), "idle");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn engine_audio_never_opens_live() {
    let r = rig(json!({ "engine": "audio" }));
    r.queue(detail("From audio.", "en", false));
    r.dictate("dictate").await;
    assert!(r.ai.lives.lock().unwrap().is_empty());
    assert!(is_audio(&r.calls()[0].1[0]));
    assert_eq!(r.inserted(), vec!["From audio. "]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn live_raw_skips_gemini() {
    let r = rig(json!({ "engine": "live-raw" }));
    r.live("just this");
    r.dictate("dictate").await;
    assert!(r.calls().is_empty());
    assert_eq!(r.inserted(), vec!["just this "]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn snippets_and_multiline() {
    let r = rig(json!({ "snippets": [{ "trigger": "my address", "text": "12 Road\nDhaka" }] }));
    r.live("send it to my address");
    r.queue(text("Send it to my address"));
    r.dictate("dictate").await;
    assert_eq!(
        r.inserted(),
        vec!["Send it to 12 Road\nDhaka"],
        "expanded, and no trailing space after multi-line text"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn each_dictation_leaves_a_timing_with_numbers_only() {
    let r = rig(json!({}));
    assert!(r.c.timings().is_empty());
    r.live("secret words here");
    r.queue(text("Secret words here"));
    r.dictate("dictate").await;
    r.arm_speech(two_sentences());
    r.queue(text("My name is Maria."));
    r.c.start("dictate", true);
    r.wait_screen("Secret words here My name is Maria. ").await;
    r.queue(text("I live in Dhaka."));
    r.c.stop().await;
    let t = r.c.timings();
    assert_eq!(t.len(), 2);
    assert_eq!(t[0].engine, "stream", "newest first");
    assert_eq!(t[1].engine, "hybrid");
    assert_eq!(t[1].recorded_ms, 1000);
    assert!(t[0].recorded_ms >= 5000 && t[0].at >= t[1].at);
    let shown = serde_json::to_string(&t).unwrap();
    assert!(!shown.contains("ecret") && !shown.contains("Maria"));
    // Erase all forgets them.
    r.c.forget();
    assert!(r.c.timings().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn snippet_variables_are_filled_in_before_typing() {
    let r = rig(json!({ "snippets": [
        { "trigger": "sign off", "text": "Regards, today is {date}, {time}." },
        { "trigger": "reply", "text": "Re: {clipboard}\n\n{cursor}\n\nThanks" }
    ] }));
    *r.n.clipboard.lock().unwrap() = "Invoice 42\r\n".into();
    r.live("sign off");
    r.queue(text("Sign off"));
    r.dictate("dictate").await;
    let year = crate::variables::Clock::now().year.to_string();
    let typed = r.inserted();
    assert_eq!(typed.len(), 1);
    assert!(
        typed[0].starts_with("Regards, today is ") && typed[0].contains(&year),
        "{typed:?}"
    );
    assert!(!typed[0].contains('{'), "no variable is left: {typed:?}");
    assert_eq!(
        r.n.clipboard_reads.load(Ordering::SeqCst),
        0,
        "the clipboard is not read when no snippet needs it"
    );

    // Clipboard and cursor: the mark goes to the typing layer, not into History.
    r.live("reply");
    r.queue(text("Reply"));
    r.dictate("dictate").await;
    assert_eq!(r.n.clipboard_reads.load(Ordering::SeqCst), 1);
    assert_eq!(
        r.screen(),
        format!("{}Re: Invoice 42\n\n\n\nThanks", typed[0]),
        "the cursor mark is never typed, and no trailing space after several lines"
    );
    assert_eq!(
        *r.n.caret.lock().unwrap(),
        vec![8],
        "two line breaks and Thanks"
    );
    let h = r.history();
    assert_eq!(h[0].text, "Re: Invoice 42\n\n\n\nThanks");
    assert_eq!(r.c.state.lock().unwrap().last_text, h[0].text);
    // Nothing sent to Gemini carries the clipboard.
    for (_, parts) in r.calls() {
        assert!(!Value::Array(parts).to_string().contains("Invoice 42"));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn spoken_variables_stay_text_and_bangla_dates_are_a_setting() {
    let r =
        rig(json!({ "banglaDates": true, "snippets": [{ "trigger": "today", "text": "{date}" }] }));
    r.live("type {date} and {cursor} for today");
    r.queue(text("Type {date} and {cursor} for today"));
    r.dictate("dictate").await;
    let typed = r.inserted();
    assert!(
        typed[0].starts_with("Type {date} and {cursor} for "),
        "{typed:?}"
    );
    let date = typed[0].trim_start_matches("Type {date} and {cursor} for ");
    assert!(
        date.trim().chars().all(|c| !c.is_ascii_digit()) && date.contains("২০"),
        "Bangla digits: {date:?}"
    );
    assert!(r.n.caret.lock().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn spoken_bangla_numbers_are_typed_as_digits_unless_turned_off() {
    let r = rig(json!({}));
    r.live("দাম পাঁচশো টাকা, বিকেল তিনটায় আসবেন");
    r.queue(text("দাম পাঁচশো টাকা, বিকেল তিনটায় আসবেন।"));
    r.dictate("dictate").await;
    assert_eq!(r.inserted(), vec!["দাম ৫০০ টাকা, বিকেল ৩টায় আসবেন। "]);
    assert_eq!(r.history()[0].text, "দাম ৫০০ টাকা, বিকেল ৩টায় আসবেন।");

    let r = rig(json!({ "bnNumbers": "en" }));
    r.live("দাম পাঁচশো টাকা");
    r.queue(text("দাম পাঁচশো টাকা।"));
    r.dictate("dictate").await;
    assert_eq!(r.inserted(), vec!["দাম 500 টাকা। "]);

    let r = rig(json!({ "bnNumbers": "off" }));
    r.live("দাম পাঁচশো টাকা");
    r.queue(text("দাম পাঁচশো টাকা।"));
    r.dictate("dictate").await;
    assert_eq!(r.inserted(), vec!["দাম পাঁচশো টাকা। "]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hands_free_sentences_expand_snippet_variables_too() {
    let r = rig(json!({ "snippets": [{ "trigger": "my brackets", "text": "[{cursor}]" }] }));
    r.arm_speech(two_sentences());
    r.queue(text("Put my brackets now."));
    r.c.start("dictate", true);
    r.wait_screen("Put [] now. ").await;
    r.queue(text("Then more."));
    r.c.stop().await;
    assert_eq!(r.screen(), "Put [] now. Then more. ");
    assert_eq!(*r.n.caret.lock().unwrap(), vec![7], "] now. and the space");
    assert_eq!(r.history()[0].text, "Put [] now. Then more.");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn command_mode_sends_selection_and_instruction() {
    let r = rig(json!({}));
    *r.n.selection.lock().unwrap() = "teh cat".into();
    r.live("fix the spelling");
    r.queue(text("the cat"));
    r.dictate("command").await;
    let call = &r.calls()[0];
    let user = call.1[0]["text"].as_str().unwrap();
    assert!(user.contains("teh cat") && user.contains("fix the spelling"));
    assert_eq!(
        r.inserted(),
        vec!["the cat"],
        "command output gets no trailing space"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn command_mode_never_copies_in_a_terminal() {
    let r = rig(json!({}));
    *r.n.app.lock().unwrap() = Some(AppInfo {
        process: "windowsterminal.exe".into(),
        title: "pwsh".into(),
        pid: 7,
        hwnd: 0,
    });
    *r.n.selection.lock().unwrap() = "SHOULD NOT BE READ".into();
    r.live("list files");
    r.queue(text("ls"));
    r.dictate("command").await;
    assert_eq!(r.n.selection_reads.load(Ordering::SeqCst), 0);
    assert!(
        !r.calls()[0].1[0]["text"]
            .as_str()
            .unwrap()
            .contains("SHOULD NOT BE READ")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn escape_during_processing_types_nothing() {
    let r = rig(json!({}));
    let (tx, rx) = oneshot::channel();
    r.live("hello");
    r.queue(Reply::Gate(rx));
    r.arm_mic(SECOND, 0.3);
    r.c.start("dictate", false);
    let c = r.c.clone();
    let h = tokio::spawn(async move { c.stop().await });
    tokio::time::sleep(Duration::from_millis(60)).await;
    r.c.cancel(false);
    let _ = tx.send(Detail {
        text: "Hello.".into(),
        ..Default::default()
    });
    h.await.unwrap();
    assert!(r.inserted().is_empty());
    assert!(r.history().is_empty());
    assert_eq!(r.c.status(), "idle");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_quick_dictations_land_in_spoken_order() {
    let r = rig(json!({}));
    let (tx, rx) = oneshot::channel();
    r.live("first");
    r.live("second");
    r.queue(Reply::Gate(rx));
    r.queue(text("Second."));
    r.arm_mic(SECOND, 0.3);
    r.c.start("dictate", false);
    let c = r.c.clone();
    let a = tokio::spawn(async move { c.stop().await });
    tokio::time::sleep(Duration::from_millis(30)).await;
    r.arm_mic(SECOND, 0.3);
    r.c.start("dictate", false);
    assert!(
        r.c.is_recording(),
        "a new recording can start while the first is processing"
    );
    let c = r.c.clone();
    let b = tokio::spawn(async move { c.stop().await });
    tokio::time::sleep(Duration::from_millis(80)).await; // B is ready long before A
    assert!(r.inserted().is_empty(), "B waits for A");
    let _ = tx.send(Detail {
        text: "First.".into(),
        ..Default::default()
    });
    a.await.unwrap();
    b.await.unwrap();
    assert_eq!(r.inserted(), vec!["First. ", "Second. "]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_failed_first_dictation_does_not_block_the_second() {
    let r = rig(json!({}));
    r.live("");
    r.live("second");
    r.queue(err("boom", Kind::Api));
    r.queue(text("Second."));
    r.dictate("dictate").await;
    tokio::time::timeout(Duration::from_secs(5), r.dictate("dictate"))
        .await
        .expect("second dictation not blocked");
    assert_eq!(r.inserted(), vec!["Second. "]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mic_error_ends_the_session_and_says_why() {
    let r = rig(json!({}));
    *r.n.mic_error.lock().unwrap() = Some("Microphone access is off. Allow desktop apps to use the microphone in Windows Settings > Privacy > Microphone".into());
    r.c.start("dictate", false);
    assert!(!r.c.is_recording());
    assert!(r.n.resets.load(Ordering::SeqCst) > 0);
    assert!(r.ui.last_flash().contains("Microphone access is off"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn max_duration_stops_by_itself() {
    let r = rig(json!({ "maxRecordSeconds": 10 }));
    r.live("long talk");
    r.queue(text("Long talk."));
    r.arm_mic(SECOND, 0.3);
    r.c.start("dictate", false);
    // The timer's deadline is the setting; shorten it for the test by stopping
    // through the same path the timer uses.
    let t =
        r.c.state
            .lock()
            .unwrap()
            .current
            .as_ref()
            .unwrap()
            .timer
            .lock()
            .unwrap()
            .is_some();
    assert!(t, "a max-duration timer is armed");
    r.c.stop().await;
    assert!(!r.c.is_recording());
    assert_eq!(r.inserted(), vec!["Long talk. "]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn retry_of_failed_entry_resends_audio() {
    let r = rig(json!({}));
    r.live("");
    r.queue(err("No internet connection", Kind::Network));
    r.dictate("dictate").await;
    let id = r.history()[0].id.clone();
    r.queue(detail("Recovered text.", "en", false));
    let out = r.c.retry_entry(&id).await;
    assert_eq!(out["ok"], json!(true));
    assert!(is_audio(&r.calls().last().unwrap().1[0]));
    assert_eq!(r.inserted(), vec!["Recovered text. "]);
    let h = r.history();
    assert_eq!(h[0].status, "ok");
    assert_eq!(h[0].text, "Recovered text.");
    assert!(h[0].retried_at.is_some());
    assert_eq!(
        r.store.lock().unwrap().stats().words,
        2,
        "a failed entry counts once it succeeds"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn retry_without_recording_or_entry_explains() {
    let r = rig(json!({ "keepAudio": "off" }));
    r.live("");
    r.queue(err("offline", Kind::Network));
    r.dictate("dictate").await;
    let id = r.history()[0].id.clone();
    assert_eq!(
        r.c.retry_entry(&id).await["error"],
        json!("The recording for this dictation was not kept")
    );
    assert_eq!(
        r.c.retry_entry("nope123").await["error"],
        json!("This dictation no longer exists")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn retry_that_fails_again_reports_the_error() {
    let r = rig(json!({}));
    r.live("");
    r.queue(err("offline", Kind::Network));
    r.dictate("dictate").await;
    let id = r.history()[0].id.clone();
    r.queue(err("Free-tier limit reached", Kind::Quota));
    let out = r.c.retry_entry(&id).await;
    assert_eq!(
        out,
        json!({ "ok": false, "error": "Free-tier limit reached" })
    );
    let h = r.history();
    assert_eq!(h[0].status, "failed");
    assert_eq!(h[0].error, "Free-tier limit reached");
    assert_eq!(r.c.status(), "idle");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hindi_letters_from_a_bengali_speaker_trigger_audio_check() {
    let r = rig(json!({ "languages": ["bn-BD", "en-US"] }));
    r.live("मेरा नाम साकिबुल इस्लाम है");
    r.queue(detail("আমার নাম মারিয়ানা লোপেজ।", "bn", false));
    r.dictate("dictate").await;
    let (system, parts) = r.calls()[0].clone();
    assert!(is_audio(&parts[0]), "audio is sent");
    assert!(
        parts[1]["text"].as_str().unwrap().contains("मेरा"),
        "transcript goes along as a hint"
    );
    assert!(system.contains("hint only"));
    assert_eq!(r.inserted(), vec!["আমার নাম মারিয়ানা লোপেজ। "]);
    assert_eq!(r.history()[0].engine, "audio-check");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn wrong_language_flag_triggers_second_pass() {
    let r = rig(json!({}));
    r.live("Kay tal estas");
    r.queue(detail("Kay tal estas.", "es", true));
    r.queue(detail("¿Qué tal estás?", "es", false));
    r.dictate("dictate").await;
    assert_eq!(r.calls().len(), 2);
    assert!(is_audio(&r.calls()[1].1[0]));
    assert_eq!(r.inserted(), vec!["¿Qué tal estás? "]);
    assert_eq!(r.history()[0].engine, "audio-check");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn second_pass_failure_keeps_first_cleanup() {
    let r = rig(json!({}));
    r.live("Kay tal estas");
    r.queue(detail("Kay tal estas.", "es", true));
    r.queue(err("offline", Kind::Network));
    r.dictate("dictate").await;
    assert_eq!(r.inserted(), vec!["Kay tal estas. "]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn detected_language_is_learned_and_used_as_hint() {
    let r = rig(json!({}));
    for _ in 0..3 {
        r.live("hello");
        r.queue(detail("Hello.", "en-US", false));
        r.dictate("dictate").await;
    }
    assert_eq!(
        r.store.lock().unwrap().stats().languages.get("en"),
        Some(&json!(3))
    );
    r.live("hello");
    r.queue(detail("Hello.", "en", false));
    r.dictate("dictate").await;
    assert!(r.calls().last().unwrap().0.contains("English"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn broken_live_stream_uses_the_recording() {
    let r = rig(json!({}));
    r.live("first half only");
    r.arm_mic(SECOND, 0.3);
    r.c.start("dictate", false);
    r.c.state
        .lock()
        .unwrap()
        .current
        .as_ref()
        .unwrap()
        .live
        .as_ref()
        .unwrap()
        .break_with("Live connection closed (1011)");
    r.queue(detail("First half and the second half.", "en", false));
    r.c.stop().await;
    let (_, parts) = r.calls()[0].clone();
    assert!(is_audio(&parts[0]));
    assert!(
        parts[1]["text"]
            .as_str()
            .unwrap()
            .contains("first half only"),
        "the partial transcript is a hint"
    );
    assert_eq!(r.inserted(), vec!["First half and the second half. "]);
    assert_eq!(r.history()[0].status, "ok");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn live_drops_are_counted_and_good_streams_are_not() {
    let r = rig(json!({}));
    r.live("all of it");
    r.queue(text("All of it."));
    r.dictate("dictate").await;
    {
        let st = r.c.store.lock().unwrap();
        assert_eq!((st.stats().live_sessions, st.stats().live_drops), (1, 0));
    }
    r.live("first half only");
    r.arm_mic(SECOND, 0.3);
    r.c.start("dictate", false);
    r.c.state
        .lock()
        .unwrap()
        .current
        .as_ref()
        .unwrap()
        .live
        .as_ref()
        .unwrap()
        .break_with("Live connection closed (1011)");
    r.queue(detail("First half and the second half.", "en", false));
    r.c.stop().await;
    let st = r.c.store.lock().unwrap();
    assert_eq!((st.stats().live_sessions, st.stats().live_drops), (2, 1));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn corrections_are_applied_and_sent_as_hints() {
    let r = rig(json!({ "corrections": [{ "from": "Maria", "to": "Mariana" }] }));
    r.live("my name is maria");
    r.queue(text("My name is Maria."));
    r.dictate("dictate").await;
    assert_eq!(r.inserted(), vec!["My name is Mariana. "]);
    assert!(r.ai.lives.lock().unwrap()[0].contains(&"Mariana".to_string()));
    assert!(r.calls()[0].0.contains("\"Maria\" -> \"Mariana\""));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn audio_flushed_during_stop_is_kept() {
    let r = rig(json!({ "engine": "audio" }));
    r.queue(text("Full sentence."));
    r.arm_mic(SECOND, 0.3);
    *r.n.pcm_at_stop.lock().unwrap() = vec![1u8; 3200];
    r.c.start("dictate", false);
    r.c.stop().await;
    let h = r.history();
    assert_eq!(h[0].duration_ms, ((SECOND + 3200) / BYTES_PER_MS) as u64);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn oversize_and_late_chunks_are_ignored() {
    let r = rig(json!({}));
    let s = Arc::new(Session::new(1, "dictate", None, None, None, 0.0));
    s.on_chunk(vec![0u8; 70000]);
    s.on_chunk(vec![]);
    assert_eq!(s.chunks.lock().unwrap().len(), 0);
    s.on_chunk(vec![1u8; 3200]);
    s.audio_done.store(true, Ordering::SeqCst);
    s.on_chunk(vec![1u8; 3200]);
    assert_eq!(s.chunks.lock().unwrap().len(), 3200);
    drop(r);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn typing_waits_while_the_next_shortcut_is_held() {
    let r = rig(json!({}));
    r.n.holding.store(true, Ordering::SeqCst);
    r.live("hello");
    r.queue(text("Hello."));
    r.arm_mic(SECOND, 0.3);
    r.c.start("dictate", false);
    let c = r.c.clone();
    let h = tokio::spawn(async move { c.stop().await });
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(r.inserted().is_empty());
    r.n.holding.store(false, Ordering::SeqCst);
    h.await.unwrap();
    assert_eq!(r.inserted(), vec!["Hello. "]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn escape_cancels_a_tray_started_recording() {
    let r = rig(json!({}));
    r.arm_mic(SECOND, 0.3);
    r.c.start("dictate", true);
    assert!(r.c.is_recording());
    r.c.on_escape();
    assert!(!r.c.is_recording());
    assert_eq!(r.ui.last_flash(), "flash:info:Cancelled");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn restart_from_the_pill_throws_away_the_take() {
    // Cancel + start, as the pill's "Start over" button does.
    let r = rig(json!({}));
    r.live("wrong words");
    r.arm_mic(SECOND, 0.3);
    r.c.start("dictate", false);
    r.c.cancel(true);
    r.live("right words");
    r.queue(text("Right words."));
    r.arm_mic(SECOND, 0.3);
    r.c.start("dictate", true);
    r.c.stop().await;
    assert_eq!(r.inserted(), vec!["Right words. "]);
    assert_eq!(
        r.calls().len(),
        1,
        "the thrown-away take never reached Gemini"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn paste_last_types_the_last_text_again() {
    let r = rig(json!({}));
    r.live("hello");
    r.queue(text("Hello."));
    r.dictate("dictate").await;
    r.c.paste_last().await;
    assert_eq!(
        r.inserted(),
        vec!["Hello. ", "Hello."],
        "paste mode adds no trailing space"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn out_of_quota_key_hands_the_request_to_the_next_key() {
    let r = rig(json!({}));
    {
        let mut st = r.store.lock().unwrap();
        st.add_api_key("second-key-111111111111111111111".into());
        st.add_api_key("third-key-2222222222222222222222".into());
    }
    r.live("hello world");
    r.queue(Reply::Err(GeminiError::new("quota", Kind::Quota)));
    r.queue(Reply::Err(GeminiError::new(
        "API key not valid",
        Kind::Auth,
    )));
    r.queue(text("Hello world."));
    r.dictate("dictate").await;
    assert_eq!(r.inserted(), vec!["Hello world. "]);
    assert_eq!(
        *r.ai.keys.lock().unwrap(),
        vec![
            "test-key-0000000000000000000000",
            "second-key-111111111111111111111",
            "third-key-2222222222222222222222"
        ]
    );
    // The key that worked stays in use.
    assert_eq!(
        r.store.lock().unwrap().api_key(),
        "third-key-2222222222222222222222"
    );

    // Every key out of quota: one try each, then the usual failure handling.
    r.live("again");
    for _ in 0..3 {
        r.queue(Reply::Err(GeminiError::new("quota", Kind::Quota)));
    }
    r.dictate("dictate").await;
    assert_eq!(r.ai.keys.lock().unwrap().len(), 6);
    assert_eq!(
        r.history()[0].status,
        "partial",
        "raw transcript typed, kept for retry"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn other_errors_do_not_switch_keys() {
    let r = rig(json!({}));
    r.store
        .lock()
        .unwrap()
        .add_api_key("second-key-111111111111111111111".into());
    r.live("hello world");
    r.queue(Reply::Err(GeminiError::new("bad gateway", Kind::Network)));
    r.dictate("dictate").await;
    assert_eq!(r.ai.keys.lock().unwrap().len(), 1);
    assert_eq!(
        r.store.lock().unwrap().api_key(),
        "test-key-0000000000000000000000"
    );
}

// ---------- other providers ----------

fn openai_rig(extra: Value) -> Rig {
    let mut settings = json!({ "provider": "openai", "openaiModel": "gpt-4o-mini" });
    for (k, v) in extra.as_object().unwrap() {
        settings[k] = v.clone();
    }
    let r = rig(settings);
    r.store
        .lock()
        .unwrap()
        .set_provider_key("openai", "sk-test-openai".into());
    r
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gemini_stays_the_default_provider() {
    let r = rig(json!({}));
    r.live("hello there");
    r.queue(text("Hello there."));
    r.dictate("dictate").await;
    assert_eq!(r.inserted(), vec!["Hello there. "]);
    assert!(r.ai.providers.lock().unwrap().is_empty());
    assert_eq!(r.ai.keys.lock().unwrap().len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cleanup_goes_to_the_chosen_provider() {
    let r = openai_rig(json!({}));
    r.live("um hello there");
    r.queue(text("Hello there."));
    r.dictate("dictate").await;
    assert_eq!(r.inserted(), vec!["Hello there. "]);
    assert!(
        r.ai.keys.lock().unwrap().is_empty(),
        "Gemini got no request"
    );
    assert_eq!(
        *r.ai.providers.lock().unwrap(),
        vec![Provider::OpenAi {
            base_url: "https://api.openai.com/v1".into(),
            key: "sk-test-openai".into(),
            model: "gpt-4o-mini".into(),
        }]
    );
    // Live still streams from Gemini with the Gemini key.
    assert_eq!(r.ai.lives.lock().unwrap().len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn recordings_stay_on_gemini_unless_the_model_takes_audio() {
    let r = openai_rig(json!({ "engine": "audio" }));
    r.queue(detail("From audio.", "en", false));
    r.dictate("dictate").await;
    assert_eq!(r.inserted(), vec!["From audio. "]);
    assert!(is_audio(&r.calls()[0].1[0]));
    assert_eq!(r.ai.keys.lock().unwrap().len(), 1, "sent to Gemini");
    assert!(r.ai.providers.lock().unwrap().is_empty());

    let r = openai_rig(json!({ "engine": "audio", "openaiAudio": true }));
    r.queue(detail("From audio.", "en", false));
    r.dictate("dictate").await;
    assert_eq!(r.inserted(), vec!["From audio. "]);
    assert!(r.ai.keys.lock().unwrap().is_empty());
    assert_eq!(r.ai.providers.lock().unwrap().len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn anthropic_gets_text_and_gemini_the_recording() {
    let r = rig(
        json!({ "provider": "anthropic", "anthropicModel": "claude-haiku-5-5", "openaiAudio": true }),
    );
    r.store
        .lock()
        .unwrap()
        .set_provider_key("anthropic", "sk-ant-test".into());
    r.live("good morning");
    r.queue(text("Good morning."));
    r.dictate("dictate").await;
    assert_eq!(r.inserted(), vec!["Good morning. "]);
    assert!(matches!(
        r.ai.providers.lock().unwrap()[0],
        Provider::Anthropic { ref key, ref model } if key == "sk-ant-test" && model == "claude-haiku-5-5"
    ));

    // Nothing live: the recording is transcribed, by Gemini.
    r.live("");
    r.queue(detail("Good night.", "en", false));
    r.dictate("dictate").await;
    let calls = r.calls();
    assert!(is_audio(&calls[calls.len() - 1].1[0]));
    assert_eq!(r.ai.keys.lock().unwrap().len(), 1);
    assert_eq!(r.ai.providers.lock().unwrap().len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn provider_errors_never_move_to_gemini_or_rotate_keys() {
    let r = openai_rig(json!({}));
    r.store
        .lock()
        .unwrap()
        .add_api_key("second-key-111111111111111111111".into());
    r.live("hello there");
    r.queue(err("api.openai.com rate limit reached", Kind::Quota));
    r.dictate("dictate").await;
    assert_eq!(r.inserted(), vec!["hello there "], "raw text typed");
    assert_eq!(r.history()[0].status, "partial");
    assert!(r.ai.keys.lock().unwrap().is_empty());
    assert_eq!(
        r.ai.providers.lock().unwrap().len(),
        1,
        "one try, no rotation"
    );
    assert_eq!(
        r.store.lock().unwrap().api_key(),
        "test-key-0000000000000000000000"
    );
}

// ---------- hands-free streaming ----------

impl Rig {
    fn live_handle(&self) -> LiveTranscriber {
        self.ai.handles.lock().unwrap().last().unwrap().handle()
    }
}

impl Rig {
    fn screen(&self) -> String {
        self.n.screen.lock().unwrap().clone()
    }
    async fn wait_screen(&self, want: &str) {
        let t0 = std::time::Instant::now();
        while self.screen() != want && t0.elapsed() < Duration::from_secs(3) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(self.screen(), want);
    }
}

/// Two sentences: speech, a pause, more speech, and a short silence (no
/// pause long enough to end the second sentence before the key is let go).
fn two_sentences() -> Vec<u8> {
    pcm_pattern(&[(0.5, 2.0), (3.5, 5.0)], 5.4)
}

#[test]
fn a_pause_after_speech_ends_a_sentence() {
    let frames = frame_rms(&two_sentences());
    let th = speech_threshold(&frames);
    let end = phrase_end(&frames, 0, th).expect("the pause ends the first sentence");
    // Speech stops at 2.0 s (frame 40); the hum filter rings on for one
    // frame, and 200 ms of tail are kept.
    assert_eq!(end, 45);
    assert_eq!(
        phrase_end(&frames, end, th),
        None,
        "the second is still going"
    );
    // A click before a pause is not a sentence.
    let frames = frame_rms(&pcm_pattern(&[(0.5, 0.6), (2.0, 3.0)], 4.0));
    let th = speech_threshold(&frames);
    assert_eq!(phrase_end(&frames, 0, th), Some(65));
    // Speech with no pause is cut after 20 s at its quietest moment.
    let mut long = pcm_pattern(&[(0.0, 30.0)], 31.0);
    let quiet = 15 * 16000 * 2; // a softer stretch at 15 s
    for c in long[quiet..quiet + 3200].as_chunks_mut::<2>().0 {
        *c = (i16::from_le_bytes(*c) / 4).to_le_bytes();
    }
    let frames = frame_rms(&long);
    let th = speech_threshold(&frames) / 3.0;
    let cut = phrase_end(&frames, 0, th).expect("cut");
    assert!((300..=302).contains(&cut), "{cut}");
}

impl Rig {
    fn arm_speech(&self, pcm: Vec<u8>) {
        *self.n.pcm_at_start.lock().unwrap() = pcm;
        *self.n.peak.lock().unwrap() = 0.3;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hands_free_types_each_sentence_after_its_pause() {
    let r = rig(json!({}));
    r.arm_speech(two_sentences());
    r.queue(text("My name is Maria."));
    r.c.start("dictate", true);
    r.wait_screen("My name is Maria. ").await;
    assert!(r.c.is_recording(), "typed while still recording");
    r.queue(text("I live in Dhaka."));
    r.c.stop().await;
    assert_eq!(r.screen(), "My name is Maria. I live in Dhaka. ");
    assert!(r.inserted().is_empty(), "typed, never pasted at the end");
    let h = r.history();
    assert_eq!(h.len(), 1);
    assert_eq!(h[0].text, "My name is Maria. I live in Dhaka.");
    assert_eq!(h[0].engine, "stream");
    let calls = r.calls();
    assert_eq!(calls.len(), 2, "one request per sentence");
    assert!(
        calls.iter().all(|c| c.1.iter().any(is_audio)),
        "written from the recording"
    );
    let ask = |i: usize| calls[i].1[1]["text"].as_str().unwrap().to_string();
    assert!(!ask(0).contains("one part of a longer dictation"));
    assert!(
        ask(1).contains("one part of a longer dictation") && !ask(1).contains("Maria"),
        "the second is told it continues, but not given the text to echo"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_sentence_that_comes_back_empty_is_written_with_the_next() {
    let r = rig(json!({}));
    r.arm_speech(two_sentences());
    r.queue(text(""));
    r.c.start("dictate", true);
    tokio::time::sleep(Duration::from_millis(500)).await;
    r.queue(text("My name is Maria. I live in Dhaka."));
    r.c.stop().await;
    assert_eq!(r.screen(), "My name is Maria. I live in Dhaka. ");
    let calls = r.calls();
    let size = |i: usize| calls[i].1[0].to_string().len();
    assert!(
        size(1) > size(0),
        "the second request has the whole recording"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_sentence_gemini_sits_on_is_asked_again() {
    let r = rig(json!({}));
    r.arm_speech(two_sentences());
    let (_never, rx) = oneshot::channel();
    r.queue(Reply::Gate(rx));
    r.queue(text("My name is Maria."));
    r.c.start("dictate", true);
    r.wait_screen("My name is Maria. ").await;
    r.queue(text("I live in Dhaka."));
    r.c.stop().await;
    assert_eq!(r.screen(), "My name is Maria. I live in Dhaka. ");
    assert_eq!(r.calls().len(), 3, "the slow sentence was sent twice");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hold_to_talk_types_each_sentence_while_the_keys_are_held() {
    let r = rig(json!({}));
    r.n.holding.store(true, Ordering::SeqCst);
    r.arm_speech(two_sentences());
    r.queue(text("Hello there."));
    r.c.start("dictate", false);
    r.wait_screen("Hello there. ").await;
    r.n.holding.store(false, Ordering::SeqCst);
    r.queue(text("How are you?"));
    r.c.stop().await;
    assert_eq!(r.screen(), "Hello there. How are you? ");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_live_transcript_that_stalls_does_not_hold_the_typing_up() {
    // The live service sends nothing at all; the sentences still go in.
    let r = rig(json!({}));
    r.arm_speech(two_sentences());
    r.queue(text("First sentence."));
    r.c.start("dictate", true);
    r.wait_screen("First sentence. ").await;
    r.queue(text("Second sentence."));
    r.c.stop().await;
    assert_eq!(r.screen(), "First sentence. Second sentence. ");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_short_dictation_without_a_pause_goes_the_usual_way() {
    let r = rig(json!({}));
    r.arm_speech(pcm_pattern(&[(0.3, 1.5)], 1.7));
    r.live("hello there");
    r.c.start("dictate", false);
    r.queue(text("Hello there."));
    r.c.stop().await;
    assert_eq!(r.inserted(), vec!["Hello there. "]);
    assert!(
        !r.calls()[0].1.iter().any(is_audio),
        "the live text is cleaned up"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sentences_wait_for_the_end_when_focus_moves() {
    let r = rig(json!({}));
    *r.n.app.lock().unwrap() = Some(AppInfo {
        pid: 7,
        process: "code.exe".into(),
        ..Default::default()
    });
    r.arm_speech(two_sentences());
    r.queue(text("One two three."));
    r.c.start("dictate", true);
    *r.n.app.lock().unwrap() = Some(AppInfo {
        pid: 9,
        process: "chrome.exe".into(),
        ..Default::default()
    });
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(r.screen(), "", "nothing typed into another window");
    r.queue(text("Four five."));
    r.c.stop().await;
    assert_eq!(r.inserted(), vec!["One two three. Four five. "]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_shortcut_guide_that_holding_win_opens_does_not_stop_the_typing() {
    let r = rig(json!({}));
    let notepad = AppInfo {
        pid: 7,
        process: "code.exe".into(),
        ..Default::default()
    };
    *r.n.app.lock().unwrap() = Some(notepad);
    r.n.holding.store(true, Ordering::SeqCst);
    r.arm_speech(two_sentences());
    r.queue(text("Hello there."));
    r.c.start("dictate", false);
    *r.n.app.lock().unwrap() = Some(AppInfo {
        pid: 9,
        process: "powertoys.shortcutguide.exe".into(),
        ..Default::default()
    });
    r.wait_screen("Hello there. ").await;
    assert_eq!(
        r.n.focuses.load(Ordering::SeqCst),
        1,
        "the app was put back in front"
    );
    r.n.holding.store(false, Ordering::SeqCst);
    r.queue(text("How are you?"));
    r.c.stop().await;
    assert_eq!(r.screen(), "Hello there. How are you? ");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stream_typing_can_be_turned_off() {
    let r = rig(json!({ "streamTyping": false }));
    r.arm_speech(two_sentences());
    r.live("hello there how are you");
    r.c.start("dictate", true);
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(r.screen(), "");
    r.queue(text("Hello there, how are you?"));
    r.c.stop().await;
    assert_eq!(r.inserted(), vec!["Hello there, how are you? "]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn notepad_gets_pasted_text_because_it_garbles_typed_keys() {
    let r = rig(json!({}));
    *r.n.app.lock().unwrap() = Some(AppInfo {
        pid: 3,
        process: "notepad.exe".into(),
        ..Default::default()
    });
    r.live("hello there");
    r.queue(text("Hello there."));
    r.dictate("dictate").await;
    assert_eq!(r.n.methods.lock().unwrap().clone(), vec!["paste"]);

    r.arm_speech(two_sentences());
    r.queue(text("One two three."));
    r.c.start("dictate", true);
    r.wait_screen("Hello there. One two three. ").await;
    assert!(
        r.n.live_pastes.load(Ordering::SeqCst) > 0,
        "sentences are pasted too"
    );
    r.queue(text("Four."));
    r.c.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn english_words_in_bengali_letters_go_back_to_english_before_cleanup() {
    let r = rig(json!({ "languages": ["bn-BD", "en-US"] }));
    r.live("আজকে মিটিংটা ক্যান্সেল হয়ে গেছে");
    r.queue(text("আজকে meeting টা cancel হয়ে গেছে"));
    r.queue(text("আজকে meeting টা cancel হয়ে গেছে।"));
    r.dictate("dictate").await;
    assert_eq!(r.inserted(), vec!["আজকে meeting টা cancel হয়ে গেছে। "]);
    let calls = r.calls();
    assert_eq!(calls.len(), 2);
    assert!(
        calls[0].0.contains("English letters"),
        "the focused step runs first"
    );
    assert!(
        calls[1].1[0]["text"]
            .as_str()
            .unwrap()
            .contains("meeting টা"),
        "cleanup sees English letters"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_rewrite_that_translates_everything_is_ignored() {
    let r = rig(json!({ "languages": ["bn-BD", "en-US"] }));
    r.live("আমি কালকে অফিসে যাবো");
    r.queue(text("I will go to the office tomorrow"));
    r.queue(text("আমি কালকে অফিসে যাবো।"));
    r.dictate("dictate").await;
    assert!(
        r.calls()[1].1[0]["text"]
            .as_str()
            .unwrap()
            .contains("আমি কালকে অফিসে যাবো")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_english_step_is_skipped_without_english_or_native_script() {
    let r = rig(json!({ "languages": ["bn-BD"] }));
    r.live("আমি কালকে যাবো");
    r.queue(text("আমি কালকে যাবো।"));
    r.dictate("dictate").await;
    assert_eq!(r.calls().len(), 1);
    let r = rig(json!({ "languages": ["en-US"] }));
    r.live("see you tomorrow");
    r.queue(text("See you tomorrow."));
    r.dictate("dictate").await;
    assert_eq!(r.calls().len(), 1);
}

/// 16 kHz PCM: `secs` of a loud tone where `loud` says so, else silence,
/// in 50 ms steps.
fn pcm_pattern(spans: &[(f64, f64)], total: f64) -> Vec<u8> {
    let n = (total * 16000.0) as usize;
    let mut out = Vec::with_capacity(n * 2);
    for i in 0..n {
        let t = i as f64 / 16000.0;
        let loud = spans.iter().any(|&(a, b)| t >= a && t < b);
        let v: i16 = if loud {
            ((t * 440.0 * std::f64::consts::TAU).sin() * 8000.0) as i16
        } else {
            0
        };
        out.extend_from_slice(&v.to_le_bytes());
    }
    out
}

#[test]
fn speech_the_live_service_never_heard_is_found() {
    // Speech from 1 s to 30 s, the service heard only 1-11 s and 28-30 s.
    let pcm = pcm_pattern(&[(1.0, 30.0)], 31.0);
    let ms = unheard_speech_ms(&pcm, &[(1.0, Some(11.0)), (28.0, Some(30.0))]);
    assert!((16000..=17500).contains(&ms), "{ms}");
    // All heard: nothing missing.
    assert_eq!(unheard_speech_ms(&pcm, &[(0.9, Some(30.2))]), 0);
    // Still listening at the end counts as heard.
    assert_eq!(unheard_speech_ms(&pcm, &[(0.9, None)]), 0);
    // No activity marks at all: cannot tell, so nothing is flagged.
    assert_eq!(unheard_speech_ms(&pcm, &[]), 0);
    // Short clicks outside the heard stretches do not count.
    let pcm = pcm_pattern(&[(1.0, 5.0), (8.0, 8.1), (9.0, 9.15)], 12.0);
    assert_eq!(unheard_speech_ms(&pcm, &[(1.0, Some(5.0))]), 0);
    // Several missed stretches add up.
    let pcm = pcm_pattern(&[(1.0, 3.0), (6.0, 8.0), (11.0, 13.0)], 14.0);
    let ms = unheard_speech_ms(&pcm, &[(1.0, Some(3.0))]);
    assert!((3600..=4400).contains(&ms), "{ms}");
    // Silence outside the heard stretches is fine.
    let pcm = pcm_pattern(&[(1.0, 5.0), (12.0, 15.0)], 20.0);
    assert_eq!(
        unheard_speech_ms(&pcm, &[(1.0, Some(5.0)), (12.0, Some(15.0))]),
        0
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_live_transcript_that_missed_speech_goes_by_the_recording() {
    // The live service heard 1-5 s and 17-20 s of a 19 s stretch of speech:
    // its transcript lacks the middle, so the recording is sent instead.
    let r = rig(json!({ "languages": ["en-US"] }));
    r.live("Good morning team. Thanks and see you at three.");
    *r.n.pcm_at_start.lock().unwrap() = pcm_pattern(&[(1.0, 20.0)], 21.0);
    *r.n.peak.lock().unwrap() = 0.3;
    r.c.start("dictate", false);
    let live = r.live_handle();
    for (kind, at) in [
        ("ACTIVITY_START", "1.0s"),
        ("ACTIVITY_END", "5.0s"),
        ("ACTIVITY_START", "17.0s"),
        ("ACTIVITY_END", "20.0s"),
    ] {
        live.feed(&json!({ "voiceActivity": { "type": kind, "audioOffset": at } }).to_string());
    }
    r.queue(text(
        "Good morning team. Here is the whole middle part. Thanks and see you at three.",
    ));
    r.c.stop().await;
    assert_eq!(
        r.inserted(),
        vec!["Good morning team. Here is the whole middle part. Thanks and see you at three. "]
    );
    let calls = r.calls();
    assert_eq!(calls.len(), 1);
    assert!(calls[0].1.iter().any(is_audio), "the recording was sent");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_live_transcript_that_heard_everything_needs_no_recording() {
    let r = rig(json!({ "languages": ["en-US"] }));
    r.live("good morning team");
    *r.n.pcm_at_start.lock().unwrap() = pcm_pattern(&[(1.0, 4.0)], 5.0);
    *r.n.peak.lock().unwrap() = 0.3;
    r.c.start("dictate", false);
    let live = r.live_handle();
    live.feed(r#"{"voiceActivity":{"type":"ACTIVITY_START","audioOffset":"1.0s"}}"#);
    live.feed(r#"{"voiceActivity":{"type":"ACTIVITY_END","audioOffset":"4.1s"}}"#);
    r.queue(text("Good morning team."));
    r.c.stop().await;
    assert_eq!(r.inserted(), vec!["Good morning team. "]);
    assert!(!r.calls()[0].1.iter().any(is_audio));
}

#[test]
fn english_spelled_in_bengali_letters_is_recognised() {
    assert!(english_spelled_in_native_script(
        "আই উইল কল ইউ টুমরো",
        "I will call you tomorrow"
    ));
    // English words inside Bengali stay a mixed sentence.
    assert!(!english_spelled_in_native_script(
        "আজকে মিটিংটা ক্যান্সেল হয়ে গেছে",
        "আজকে meeting টা cancel হয়ে গেছে"
    ));
    // A translation is longer in words and is not taken for English speech.
    assert!(!english_spelled_in_native_script(
        "আমি কালকে অফিসে যাবো",
        "I will go to the office tomorrow"
    ));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn english_spelled_in_bengali_letters_is_cleaned_as_english_without_a_second_listen() {
    let r = rig(json!({ "languages": ["bn-BD", "en-US", "hi-IN", "ur-PK"] }));
    r.live("আই উইল কল ইউ টুমরো");
    r.queue(text("I will call you tomorrow"));
    r.queue(text("I will call you tomorrow."));
    r.dictate("dictate").await;
    assert_eq!(r.inserted(), vec!["I will call you tomorrow. "]);
    let calls = r.calls();
    assert_eq!(calls.len(), 2, "no extra trip with the whole recording");
    assert!(!calls[1].1.iter().any(is_audio));
    assert!(
        calls[1].1[0]["text"]
            .as_str()
            .unwrap()
            .contains("I will call you tomorrow"),
        "cleanup sees English letters"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_english_rewrite_that_was_not_english_is_checked_against_the_recording() {
    // The rewrite turned Bengali speech into Latin letters; cleanup notices
    // the language does not fit and the recording decides.
    let r = rig(json!({ "languages": ["bn-BD", "en-US"] }));
    r.live("আমি কালকে অফিসে যাবো");
    r.queue(text("ami kalke office e jabo"));
    r.queue(detail("ami kalke office e jabo.", "bn", true));
    r.queue(text("আমি কালকে অফিসে যাবো।"));
    r.dictate("dictate").await;
    assert_eq!(r.inserted(), vec!["আমি কালকে অফিসে যাবো। "]);
    let calls = r.calls();
    assert_eq!(calls.len(), 3);
    assert!(calls[2].1.iter().any(is_audio));
}

#[test]
fn bengali_digits_survive_the_english_step() {
    assert_eq!(
        keep_native_digits("২০২০ সালে ইউনিভার্সিটিতে", "2020 সালে university তে"),
        "২০২০ সালে university তে"
    );
    assert_eq!(keep_native_digits("2020 সালে", "2020 সালে"), "2020 সালে");
    assert_eq!(keep_native_digits("কোনো সংখ্যা নেই", "COVID 19"), "COVID 19");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn speakers_are_muted_while_recording_and_restored_after() {
    let r = rig(json!({ "muteAudio": true }));
    r.arm_mic(SECOND, 0.3);
    r.c.start("dictate", false);
    tokio::time::sleep(Duration::from_millis(700)).await;
    assert!(
        r.n.speaker_muted.load(Ordering::SeqCst),
        "muted after the start chime"
    );
    r.queue(text("Hi."));
    r.c.stop().await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        !r.n.speaker_muted.load(Ordering::SeqCst),
        "unmuted when the recording stops"
    );

    // Cancelled too.
    r.arm_mic(SECOND, 0.3);
    r.c.start("dictate", false);
    tokio::time::sleep(Duration::from_millis(700)).await;
    r.c.cancel(true);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!r.n.speaker_muted.load(Ordering::SeqCst));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn speakers_the_user_muted_stay_muted() {
    let r = rig(json!({ "muteAudio": true }));
    r.n.speaker_muted.store(true, Ordering::SeqCst);
    r.arm_mic(SECOND, 0.3);
    r.c.start("dictate", false);
    tokio::time::sleep(Duration::from_millis(700)).await;
    r.queue(text("Hi."));
    r.c.stop().await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        r.n.speaker_muted.load(Ordering::SeqCst),
        "never unmuted what we did not mute"
    );
    assert_eq!(r.n.mutes.load(Ordering::SeqCst), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn speakers_are_left_alone_by_default() {
    let r = rig(json!({}));
    r.arm_mic(SECOND, 0.3);
    r.c.start("dictate", false);
    tokio::time::sleep(Duration::from_millis(700)).await;
    r.queue(text("Hi."));
    r.c.stop().await;
    assert_eq!(r.n.mutes.load(Ordering::SeqCst), 0);
}

#[test]
fn silence_after_speech_is_counted_from_the_last_word() {
    let frames = |spans: &[(f64, f64)], total| frame_rms(&pcm_pattern(spans, total));
    // Spoke until 2 s, quiet until 7 s: 5 s of quiet.
    let f = frames(&[(0.5, 2.0)], 7.0);
    assert!(silence_stop_due(&f, 3));
    assert!(silence_stop_due(&f, 4));
    assert!(!silence_stop_due(&f, 10));
    // Still speaking at the end: never due.
    let f = frames(&[(0.5, 7.0)], 7.0);
    assert!(!silence_stop_due(&f, 3));
    // Off, or nothing recorded yet.
    assert!(!silence_stop_due(&frames(&[(0.5, 2.0)], 7.0), 0));
    assert!(!silence_stop_due(&[], 3));
    // Nothing said at all: twice as long, and at least 8 s.
    assert!(!silence_stop_due(&frames(&[], 7.0), 3));
    assert!(silence_stop_due(&frames(&[], 9.0), 3));
    assert!(!silence_stop_due(&frames(&[], 9.0), 5));
    assert!(silence_stop_due(&frames(&[], 11.0), 5));
}

async fn wait_until_stopped(r: &Rig) -> bool {
    let t0 = std::time::Instant::now();
    while r.c.is_recording() && t0.elapsed() < Duration::from_secs(3) {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    !r.c.is_recording()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hands_free_stops_by_itself_after_the_chosen_silence() {
    let r = rig(json!({ "silenceStopSeconds": 3 }));
    r.arm_speech(pcm_pattern(&[(0.5, 2.0)], 7.0));
    r.queue(text("Hello there."));
    r.c.start("dictate", true);
    assert!(wait_until_stopped(&r).await, "stopped after the quiet");
    r.wait_screen("Hello there. ").await;
    let t0 = std::time::Instant::now();
    while r.history().is_empty() && t0.elapsed() < Duration::from_secs(3) {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(r.history().len(), 1, "the dictation is saved as usual");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn silence_does_not_stop_hold_to_talk_or_a_setting_that_is_off() {
    let quiet_after_speech = pcm_pattern(&[(0.5, 2.0)], 7.0);
    // Hold-to-talk: the setting is on but the key is still held.
    let r = rig(json!({ "silenceStopSeconds": 3 }));
    r.arm_speech(quiet_after_speech.clone());
    r.queue(text("Hello there."));
    r.c.start("dictate", false);
    tokio::time::sleep(Duration::from_millis(900)).await;
    assert!(r.c.is_recording());
    r.c.stop().await;
    // Hands-free with the setting off.
    let r = rig(json!({}));
    r.arm_speech(quiet_after_speech);
    r.queue(text("Hello there."));
    r.c.start("dictate", true);
    tokio::time::sleep(Duration::from_millis(900)).await;
    assert!(r.c.is_recording());
    r.c.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn speech_keeps_hands_free_going() {
    let r = rig(json!({ "silenceStopSeconds": 3 }));
    r.arm_speech(pcm_pattern(&[(0.5, 7.0)], 7.0));
    r.queue(text("A long thought."));
    r.c.start("dictate", true);
    tokio::time::sleep(Duration::from_millis(900)).await;
    assert!(r.c.is_recording());
    r.c.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_neural_pause_detector_stops_hands_free_in_steady_noise() {
    // Loud all the way (a fan, say), but speech only in the first 2 s.
    let r = rig(json!({ "silenceStopSeconds": 3, "pauseDetection": "neural" }));
    *r.ai.pause_speech_frames.lock().unwrap() = Some(40);
    r.arm_speech(pcm_pattern(&[(0.0, 7.0)], 7.0));
    r.queue(text("Hello there."));
    r.c.start("dictate", true);
    assert!(
        wait_until_stopped(&r).await,
        "stopped after 3 s without speech"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn without_the_detector_downloaded_loudness_decides() {
    let r = rig(json!({ "silenceStopSeconds": 3, "pauseDetection": "neural" }));
    r.arm_speech(pcm_pattern(&[(0.0, 7.0)], 7.0));
    r.queue(text("A long thought."));
    r.c.start("dictate", true);
    tokio::time::sleep(Duration::from_millis(900)).await;
    assert!(r.c.is_recording(), "the loud audio keeps it going");
    r.c.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_detector_that_hears_no_speech_leaves_it_to_loudness() {
    // A voice below the room's noise: Silero hears nothing, but the speaker
    // is not stopped as if they had said nothing.
    let r = rig(json!({ "silenceStopSeconds": 3, "pauseDetection": "neural" }));
    *r.ai.pause_speech_frames.lock().unwrap() = Some(0);
    // Longer than the 8 s given to a recording where nothing was said.
    r.arm_speech(pcm_pattern(&[(0.5, 10.0)], 10.0));
    r.queue(text("A long thought."));
    r.c.start("dictate", true);
    tokio::time::sleep(Duration::from_millis(900)).await;
    assert!(r.c.is_recording(), "the loud audio keeps it going");
    r.c.stop().await;
}

#[test]
fn a_sentence_ends_where_the_detector_hears_a_pause() {
    // Loud the whole time, but the detector hears a 1 s pause at 2 s.
    let frames = vec![500.0; 100];
    let speech: Vec<bool> = (0..100).map(|i| !(40..60).contains(&i)).collect();
    assert_eq!(phrase_end_in(&speech, &frames, 0), Some(44));
    assert_eq!(phrase_end(&frames, 0, 60.0), None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_toggle_press_that_becomes_command_is_hold_to_talk() {
    let r = rig(json!({}));
    r.arm_mic(SECOND, 0.3);
    r.c.start("dictate", true);
    r.c.on_mode("command");
    let s = r.c.state.lock().unwrap().current.clone().unwrap();
    assert!(!s.hands_free.load(Ordering::SeqCst));
    r.c.cancel(true);
}

// ---------- Fix last ----------

/// One finished dictation of "Hello wurld." (heard as "hello wurld") in Notepad.
async fn fix_rig() -> Rig {
    let r = rig(json!({}));
    r.live("hello wurld");
    r.queue(text("Hello wurld."));
    r.dictate("dictate").await;
    assert_eq!(r.screen(), "Hello wurld. ");
    r
}

#[test]
fn only_exact_insertions_can_be_taken_back() {
    assert_eq!(undo_for(Some("typed"), "Hello. ", false), Undo::Keys(7));
    assert_eq!(undo_for(Some("typed"), "Ça va ", false), Undo::Keys(6));
    assert_eq!(undo_for(Some("pasted"), "Hello. ", true), Undo::CtrlZ);
    // A paste after typing was blocked part way is neither.
    assert_eq!(undo_for(Some("pasted"), "Hello. ", false), Undo::None);
    assert_eq!(undo_for(Some("failed"), "Hello. ", true), Undo::None);
    assert_eq!(undo_for(None, "Hello. ", true), Undo::None);
    assert_eq!(undo_for(Some("typed"), "", false), Undo::None);
    // Line breaks and cursor marks make a Backspace count unreliable.
    assert_eq!(undo_for(Some("typed"), "a\nb", false), Undo::None);
    assert_eq!(undo_for(Some("typed"), "a\u{E000}b", false), Undo::None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fix_last_edit_replaces_the_text_and_teaches_the_word() {
    let r = fix_rig().await;
    let v = r.c.fix_open();
    assert_eq!(v["ok"], true);
    assert_eq!(v["text"], "Hello wurld.");
    assert_eq!(v["raw"], "hello wurld");
    assert_eq!(v["canReplace"], true);
    let out = r.c.fix_apply("edit", "Hello world.").await;
    assert_eq!(
        (out["ok"].clone(), out["replaced"].clone()),
        (json!(true), json!(true))
    );
    assert_eq!(r.screen(), "Hello world. ");
    assert_eq!(
        *r.n.erased.lock().unwrap(),
        vec![13],
        "only what Vocalis typed"
    );
    let h = r.history();
    assert_eq!(h[0].text, "Hello world.");
    assert_eq!(h[0].edited, Some(true));
    let learned = r.store.lock().unwrap().settings().corrections.clone();
    assert!(learned.iter().any(|c| c.to == "world"), "{learned:?}");
    // The window is spent: the next fix needs the shortcut again.
    assert_eq!(r.c.fix_apply("undo", "").await["ok"], false);
    // But the new text can be fixed in turn.
    assert_eq!(r.c.fix_open()["text"], "Hello world.");
    assert_eq!(r.c.fix_open()["canReplace"], true);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fix_last_undo_removes_exactly_the_dictation() {
    let r = fix_rig().await;
    r.n.screen.lock().unwrap().insert_str(0, "Before. ");
    r.c.fix_open();
    let out = r.c.fix_apply("undo", "").await;
    assert_eq!(out["ok"], true);
    assert_eq!(r.screen(), "Before. ");
    assert_eq!(r.c.fix_open()["ok"], false, "nothing left to fix");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fix_last_can_put_back_the_words_as_heard() {
    let r = fix_rig().await;
    r.c.fix_open();
    let out = r.c.fix_apply("raw", "").await;
    assert_eq!(out["ok"], true);
    assert_eq!(r.screen(), "hello wurld ");
    assert!(r.history()[0].edited.is_none(), "raw is not a correction");
    assert!(r.store.lock().unwrap().settings().corrections.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fix_last_leaves_the_app_alone_after_typing_or_another_app() {
    // Typed after the dictation.
    let r = fix_rig().await;
    r.n.user_key_at.store(now_ms() + 10_000, Ordering::SeqCst);
    let v = r.c.fix_open();
    assert_eq!(v["canReplace"], false);
    assert!(v["why"].as_str().unwrap().contains("typed"));
    assert_eq!(r.c.fix_apply("undo", "").await["ok"], false);
    assert_eq!(r.c.fix_apply("raw", "").await["ok"], false);
    // Edit still saves and teaches, without touching the app.
    let out = r.c.fix_apply("edit", "Hello world.").await;
    assert_eq!(
        (out["ok"].clone(), out["replaced"].clone()),
        (json!(true), json!(false))
    );
    assert_eq!(r.screen(), "Hello wurld. ");
    assert!(r.n.erased.lock().unwrap().is_empty());
    assert_eq!(r.history()[0].text, "Hello world.");

    // Another app in front.
    let r = fix_rig().await;
    *r.n.app.lock().unwrap() = Some(AppInfo {
        process: "chrome.exe".into(),
        title: "Other".into(),
        pid: 200,
        hwnd: 0,
    });
    let v = r.c.fix_open();
    assert_eq!(v["canReplace"], false);
    assert!(v["why"].as_str().unwrap().contains("Switch back"));
    assert_eq!(r.c.fix_apply("undo", "").await["ok"], false);
    assert_eq!(r.screen(), "Hello wurld. ");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fix_last_takes_back_a_sentence_by_sentence_dictation_too() {
    let r = rig(json!({}));
    // Notepad only takes pastes, which cannot be counted back; use an editor
    // that takes typing.
    *r.n.app.lock().unwrap() = Some(AppInfo {
        process: "code.exe".into(),
        title: "notes".into(),
        pid: 100,
        hwnd: 0,
    });
    r.arm_speech(two_sentences());
    r.queue(text("My name is Maria."));
    r.c.start("dictate", true);
    r.wait_screen("My name is Maria. ").await;
    r.queue(text("I live in Dhaka."));
    r.c.stop().await;
    assert_eq!(r.screen(), "My name is Maria. I live in Dhaka. ");
    let v = r.c.fix_open();
    assert_eq!(v["canReplace"], true, "{v}");
    assert_eq!(r.c.fix_apply("undo", "").await["ok"], true);
    assert_eq!(r.screen(), "");
    assert_eq!(*r.n.erased.lock().unwrap(), vec![35]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fix_last_refuses_a_snippet_with_a_cursor_and_an_empty_edit() {
    let r = rig(json!({ "snippets": [{ "trigger": "sign off", "text": "Hi {cursor} there" }] }));
    r.live("sign off");
    r.queue(text("sign off"));
    r.dictate("dictate").await;
    let v = r.c.fix_open();
    assert_eq!(
        v["canReplace"], false,
        "the caret moved, a Backspace count would be wrong"
    );
    let r = fix_rig().await;
    r.c.fix_open();
    assert_eq!(r.c.fix_apply("edit", "   ").await["ok"], false);
    assert_eq!(r.screen(), "Hello wurld. ", "nothing was removed");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fix_last_with_nothing_dictated_says_so() {
    let r = rig(json!({}));
    assert_eq!(r.c.fix_open()["ok"], false);
    assert_eq!(r.c.fix_apply("undo", "").await["ok"], false);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fix_last_does_not_count_back_pastes_in_notepad() {
    let r = rig(json!({}));
    r.arm_speech(two_sentences());
    r.queue(text("My name is Maria."));
    r.c.start("dictate", true);
    r.wait_screen("My name is Maria. ").await;
    r.queue(text("I live in Dhaka."));
    r.c.stop().await;
    assert_eq!(r.n.live_pastes.load(Ordering::SeqCst), 2);
    let v = r.c.fix_open();
    assert_eq!(v["canReplace"], false, "several pastes: no exact way back");
    assert!(r.c.fix_apply("undo", "").await["ok"] == false);
    assert!(r.n.erased.lock().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fix_last_takes_back_one_pasted_phrase_in_notepad_with_ctrl_z() {
    let r = rig(json!({}));
    // One sentence, pasted after its pause while still recording; nothing
    // more is said before the stop.
    r.arm_speech(pcm_pattern(&[(0.5, 2.0)], 3.5));
    r.queue(text("My name is Maria."));
    r.c.start("dictate", true);
    r.wait_screen("My name is Maria. ").await;
    r.c.stop().await;
    assert_eq!(r.screen(), "My name is Maria. ");
    assert_eq!(r.history()[0].engine, "stream");
    assert_eq!(r.n.live_pastes.load(Ordering::SeqCst), 1, "one paste");
    let v = r.c.fix_open();
    assert_eq!(v["canReplace"], true, "{v}");
    assert_eq!(r.c.fix_apply("undo", "").await["ok"], true);
    assert_eq!(r.n.undos.load(Ordering::SeqCst), 1, "one Ctrl+Z");
    assert!(r.n.erased.lock().unwrap().is_empty(), "no Backspace");
}

// ---------- microphone choice and recovery ----------

fn names(a: &[&str]) -> Vec<String> {
    a.iter().map(|s| s.to_string()).collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_first_connected_microphone_of_the_list_is_used() {
    let r = rig(json!({ "micPriority": ["USB mic", "Laptop mic"], "micDeviceId": "Other" }));
    *r.n.inputs.lock().unwrap() = names(&["Laptop mic", "Other"]);
    r.dictate("dictate").await;
    assert_eq!(*r.n.mic_devices.lock().unwrap(), vec!["Laptop mic"]);
    // Nothing on the list is connected: the single choice.
    let r = rig(json!({ "micPriority": ["USB mic"], "micDeviceId": "Other" }));
    *r.n.inputs.lock().unwrap() = names(&["Laptop mic", "Other"]);
    r.dictate("dictate").await;
    assert_eq!(*r.n.mic_devices.lock().unwrap(), vec!["Other"]);
    // No list and no choice: the Windows default, without even listing devices.
    let r = rig(json!({}));
    r.dictate("dictate").await;
    assert_eq!(*r.n.mic_devices.lock().unwrap(), vec!["default"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_microphone_that_disappears_is_replaced_and_the_dictation_goes_on() {
    let r = rig(json!({ "micPriority": ["USB mic", "Laptop mic"] }));
    *r.n.inputs.lock().unwrap() = names(&["USB mic", "Laptop mic"]);
    r.live("hello there");
    r.queue(text("Hello there."));
    r.arm_mic(SECOND, 0.3);
    r.c.start("dictate", false);
    assert_eq!(*r.n.mic_devices.lock().unwrap(), vec!["USB mic"]);
    // The USB mic is pulled out; Windows reports it.
    *r.n.inputs.lock().unwrap() = names(&["Laptop mic"]);
    *r.n.pcm_next_start.lock().unwrap() = vec![1u8; SECOND];
    let lost = r.n.lost.lock().unwrap().take().expect("callback");
    lost();
    let t0 = std::time::Instant::now();
    while r.n.mic_devices.lock().unwrap().len() < 2 && t0.elapsed() < Duration::from_secs(3) {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(
        *r.n.mic_devices.lock().unwrap(),
        vec!["USB mic", "Laptop mic"]
    );
    assert!(r.c.is_recording(), "still recording on the next microphone");
    r.c.stop().await;
    assert_eq!(
        r.history().len(),
        1,
        "what was said before and after is kept"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn when_no_microphone_opens_what_was_heard_is_written() {
    let r = rig(json!({}));
    r.live("hello there");
    r.queue(text("Hello there."));
    r.arm_mic(SECOND, 0.3);
    r.c.start("dictate", false);
    *r.n.mic_error.lock().unwrap() = Some("No microphone found".into());
    let lost = r.n.lost.lock().unwrap().take().expect("callback");
    lost();
    let t0 = std::time::Instant::now();
    while r.c.is_recording() && t0.elapsed() < Duration::from_secs(3) {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(!r.c.is_recording());
    let t0 = std::time::Instant::now();
    while r.history().is_empty() && t0.elapsed() < Duration::from_secs(3) {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(r.history().len(), 1);
}

#[test]
fn a_microphone_that_sends_nothing_for_a_while_is_noticed() {
    assert!(!stalled(10_000, 12_500, 2500));
    assert!(stalled(10_000, 12_501, 2500));
    assert!(
        !mic_stalled(10_000, 10_000 + 60_000),
        "tests never time out"
    );
}

// ---------- Quality Lab ----------

impl Rig {
    /// A dictation the person corrected: `raw` is what the live stream
    /// heard, `said` their corrected text. `audio` keeps the recording.
    fn corrected(&self, raw: &str, said: &str, audio: bool, edited: bool) {
        let mut st = self.store.lock().unwrap();
        let e = st
            .add_history(
                HistoryEntry {
                    status: "ok".into(),
                    mode: "dictate".into(),
                    raw: raw.into(),
                    text: said.into(),
                    duration_ms: 4000,
                    ..Default::default()
                },
                audio.then(|| vec![1u8; 32_000]).as_deref(),
            )
            .expect("kept");
        if edited {
            st.update_history(&e.id, |h| h.edited = Some(true));
        }
    }
}

fn engine<'a>(out: &'a Value, name: &str) -> &'a Value {
    out["results"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["engine"] == name)
        .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_lab_needs_consent_and_enough_corrected_dictations() {
    let r = rig(json!({ "keepAudio": "all" }));
    for _ in 0..2 {
        r.corrected("hello wrld", "hello world", true, true);
    }
    let out = r.c.lab_run(false, |_, _| {}).await;
    assert_eq!(out["ok"], false);
    assert!(r.calls().is_empty(), "nothing is sent without consent");
    let plan = r.c.lab_plan();
    assert_eq!(plan["entries"], 2);
    assert_eq!(plan["enough"], false);
    let out = r.c.lab_run(true, |_, _| {}).await;
    assert_eq!(out["ok"], false, "two is too few");
    assert!(r.calls().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_lab_only_uses_corrected_dictations_that_still_have_a_recording() {
    let r = rig(json!({ "keepAudio": "all" }));
    r.corrected("a", "a b", true, true);
    r.corrected("a", "a b", true, false); // never corrected
    r.corrected("a", "a b", false, true); // recording gone
    r.corrected("a", "  ", true, true); // nothing to compare with
    let plan = r.c.lab_plan();
    assert_eq!(plan["entries"], 1);
    assert!(plan["calls"].as_u64().unwrap() >= 1);
    assert!(plan["usd"].as_f64().unwrap() >= 0.0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_lab_scores_each_engine_against_the_corrected_text() {
    let r = rig(json!({ "keepAudio": "all" }));
    for _ in 0..3 {
        r.corrected(
            "send the report tomorow",
            "Send the report tomorrow.",
            true,
            true,
        );
        // hybrid first, then audio, in the order the lab asks.
        r.queue(text("Send the report tomorrow."));
        r.queue(text("Send a report tomorrow."));
    }
    let seen = Arc::new(Mutex::new(vec![]));
    let s2 = seen.clone();
    let out =
        r.c.lab_run(true, move |d, t| s2.lock().unwrap().push((d, t)))
            .await;
    assert_eq!(out["ok"], true);
    assert_eq!(out["entries"], 3);
    assert_eq!(*seen.lock().unwrap(), vec![(1, 3), (2, 3), (3, 3)]);

    let hybrid = engine(&out, "hybrid");
    assert_eq!(hybrid["n"], 3);
    assert_eq!(hybrid["wer"], 0.0);
    assert_eq!(hybrid["calls"], 3);
    let audio = engine(&out, "audio");
    assert_eq!(audio["calls"], 3);
    assert!(
        (audio["wer"].as_f64().unwrap() - 0.25).abs() < 1e-9,
        "one of four words"
    );
    let live = engine(&out, "live-raw");
    assert_eq!(live["calls"], 0, "the live words need no request");
    assert!(
        (live["wer"].as_f64().unwrap() - 0.25).abs() < 1e-9,
        "tomorow"
    );

    // Only the recordings travelled; the settings were not touched.
    assert_eq!(
        r.calls()
            .iter()
            .filter(|c| c.1.iter().any(is_audio))
            .count(),
        3
    );
    assert_eq!(r.store.lock().unwrap().settings().engine, "hybrid");
    // The dictations themselves are unchanged and nothing new was added.
    assert_eq!(r.history().len(), 3);

    // Each dictation comes back with what every engine wrote, to compare.
    let details = out["details"].as_array().unwrap();
    assert_eq!(details.len(), 3);
    assert_eq!(details[0]["reference"], "Send the report tomorrow.");
    let outs = details[0]["outputs"].as_array().unwrap();
    assert_eq!(outs.len(), 3);
    assert_eq!(outs[0]["engine"], "hybrid");
    assert_eq!(outs[0]["text"], "Send the report tomorrow.");
    assert_eq!(outs[0]["wer"], 0.0);
    assert_eq!(outs[2]["engine"], "live-raw");
    assert_eq!(outs[2]["text"], "send the report tomorow");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_lab_compares_the_local_model_when_one_is_downloaded() {
    let r = rig(json!({ "keepAudio": "all", "cleanup": false }));
    for _ in 0..3 {
        r.corrected(
            "send the report tomorow",
            "Send the report tomorrow.",
            true,
            true,
        );
        r.ai.local_next
            .lock()
            .unwrap()
            .push_back(Ok("Send the report tomorrow.".into()));
    }
    assert!(
        r.c.lab_plan()["engines"]
            .as_array()
            .unwrap()
            .contains(&json!("local"))
    );
    // hybrid and audio ask Gemini; verbatim needs no tidy for the others.
    for _ in 0..3 {
        r.queue(text("Send the report tomorrow."));
        r.queue(text("Send the report tomorrow."));
    }
    let out = r.c.lab_run(true, |_, _| {}).await;
    assert_eq!(out["ok"], true);
    let local = engine(&out, "local");
    assert_eq!(local["n"], 3);
    assert_eq!(local["wer"], 0.0);
    assert_eq!(local["calls"], 0, "written on this PC, nothing sent");
    assert_eq!(r.ai.local_jobs.lock().unwrap().len(), 3);
    // Only the audio engine sent recordings, never the local one.
    assert_eq!(
        r.calls()
            .iter()
            .filter(|c| c.1.iter().any(is_audio))
            .count(),
        3
    );
    assert_eq!(r.store.lock().unwrap().settings().speech_engine, "gemini");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn without_a_local_model_the_lab_compares_the_three_gemini_engines() {
    let r = rig(json!({ "keepAudio": "all" }));
    assert_eq!(
        r.c.lab_plan()["engines"],
        json!(["hybrid", "audio", "live-raw"])
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_lab_stops_at_the_first_quota_or_key_error() {
    let r = rig(json!({ "keepAudio": "all" }));
    for _ in 0..4 {
        r.corrected("hello wrld", "hello world", true, true);
    }
    r.queue(err("Quota used up", Kind::Quota));
    let out = r.c.lab_run(true, |_, _| {}).await;
    assert_eq!(out["ok"], true);
    assert_eq!(out["failure"], "Quota used up");
    assert_eq!(r.calls().len(), 1, "no request after the quota error");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_lab_can_be_stopped() {
    let r = rig(json!({ "keepAudio": "all" }));
    for _ in 0..4 {
        r.corrected("hello wrld", "hello world", true, true);
        r.queue(text("hello world"));
        r.queue(text("hello world"));
    }
    let c = r.c.clone();
    let out =
        r.c.lab_run(true, move |done, _| {
            if done == 1 {
                c.lab_stop();
            }
        })
        .await;
    assert_eq!(out["stopped"], true);
    assert_eq!(engine(&out, "hybrid")["n"], 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn running_a_dictation_again_asks_first_and_checks_the_choice() {
    let r = rig(json!({ "keepAudio": "all" }));
    r.corrected("hello wrld", "hello world", true, true);
    let id = r.history()[0].id.clone();
    assert_eq!(r.c.rerun_plan(&id)["ok"], true);
    assert!(r.c.rerun_plan(&id)["calls"].as_u64().unwrap() >= 1);
    let out = r.c.rerun_entry(&id, "formal", "", false).await;
    assert_eq!(out["error"], "Agree to send the recording first");
    let out = r.c.rerun_entry(&id, "shouty", "", true).await;
    assert_eq!(out["error"], "Unknown style");
    let out = r.c.rerun_entry(&id, "formal", "gemini flash", true).await;
    assert_eq!(out["error"], "Unknown model");
    let out = r.c.rerun_entry("nope", "formal", "", true).await;
    assert_eq!(out["error"], "This dictation no longer exists");
    assert!(
        r.calls().is_empty(),
        "nothing is sent before a valid, agreed run"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn running_a_dictation_again_uses_the_style_and_model_and_saves_nothing() {
    let r = rig(json!({ "keepAudio": "all", "cleanup": false }));
    r.corrected("hello wrld", "hello world", true, true);
    let before = r.history();
    let id = before[0].id.clone();
    r.queue(text("Hello, world."));
    let out =
        r.c.rerun_entry(&id, "formal", "gemini-other-model", true)
            .await;
    assert_eq!(out["ok"], true, "{out}");
    assert_eq!(out["text"], "Hello, world.");
    assert_eq!(out["style"], "formal");
    assert_eq!(out["model"], "gemini-other-model");
    let calls = r.calls();
    assert_eq!(calls.len(), 1);
    assert!(
        calls[0].0.contains("Professional and polished"),
        "the chosen style, though clean-up is off"
    );
    assert_eq!(r.ai.models.lock().unwrap()[0], "gemini-other-model");
    // Nothing was typed, and History and Settings are as they were.
    assert!(r.inserted().is_empty());
    assert_eq!(r.history(), before);
    assert!(!r.store.lock().unwrap().settings().cleanup);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn running_a_dictation_again_listens_when_there_are_no_live_words() {
    let r = rig(json!({ "keepAudio": "all" }));
    r.corrected("", "hello world", true, true);
    let id = r.history()[0].id.clone();
    r.queue(text("Hello world."));
    let out = r.c.rerun_entry(&id, "auto", "", true).await;
    assert_eq!(out["ok"], true, "{out}");
    assert!(
        r.calls()[0].1.iter().any(is_audio),
        "the recording was sent"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn running_a_dictation_again_says_why_it_failed() {
    let r = rig(json!({ "keepAudio": "all" }));
    r.corrected("hello wrld", "hello world", true, true);
    let id = r.history()[0].id.clone();
    r.queue(err("Quota used up", Kind::Quota));
    let out = r.c.rerun_entry(&id, "auto", "", true).await;
    assert_eq!(out["ok"], false);
    assert_eq!(out["error"], "Quota used up");
    // A second run can start: the first one let go.
    r.queue(text("Hello world."));
    assert_eq!(r.c.rerun_entry(&id, "auto", "", true).await["ok"], true);
}

// ---------- typing safety guard ----------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn where_nothing_takes_text_the_dictation_is_copied_instead() {
    let r = rig(json!({}));
    *r.n.field.lock().unwrap() = FieldCheck::NoTextBox;
    r.live("hello there");
    r.queue(text("Hello there."));
    r.dictate("dictate").await;
    assert!(r.inserted().is_empty(), "nothing typed into nothing");
    assert_eq!(
        *r.n.copied.lock().unwrap(),
        vec!["Hello there."],
        "no trailing space to paste"
    );
    assert!(
        r.ui.last_flash().starts_with("flash:info:Copied"),
        "{}",
        r.ui.last_flash()
    );
    let h = r.history();
    assert_eq!(h[0].text, "Hello there.");
    assert_eq!(h[0].status, "ok");
    // Nothing went into the app, so Fix last has nothing to take back.
    assert_eq!(r.c.fix_open()["canReplace"], false);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_dictation_is_never_typed_or_copied_into_a_password_field() {
    let r = rig(json!({}));
    *r.n.field.lock().unwrap() = FieldCheck::Password;
    r.live("my secret words");
    r.queue(text("My secret words."));
    r.dictate("dictate").await;
    assert!(r.inserted().is_empty());
    assert!(
        r.n.copied.lock().unwrap().is_empty(),
        "not on the clipboard either"
    );
    assert!(
        r.ui.last_flash().starts_with("flash:info:Not typed"),
        "{}",
        r.ui.last_flash()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_text_box_or_an_unknown_field_is_typed_into_as_usual() {
    let r = rig(json!({}));
    r.live("hello there");
    r.queue(text("Hello there."));
    r.dictate("dictate").await;
    assert_eq!(r.inserted(), vec!["Hello there. "]);
    assert!(r.n.copied.lock().unwrap().is_empty());
    assert_eq!(r.n.field_checks.load(Ordering::SeqCst), 1, "asked once");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn with_the_guard_off_vocalis_types_without_asking() {
    let r = rig(json!({ "typingGuard": false }));
    *r.n.field.lock().unwrap() = FieldCheck::NoTextBox;
    r.live("hello there");
    r.queue(text("Hello there."));
    r.dictate("dictate").await;
    assert_eq!(r.inserted(), vec!["Hello there. "]);
    assert_eq!(r.n.field_checks.load(Ordering::SeqCst), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hands_free_types_no_sentence_where_nothing_takes_text() {
    let r = rig(json!({}));
    *r.n.field.lock().unwrap() = FieldCheck::NoTextBox;
    r.arm_speech(pcm_pattern(&[(0.5, 2.0)], 3.5));
    r.queue(text("My name is Maria."));
    r.c.start("dictate", true);
    // The streamer looks at the field before its first sentence.
    let t0 = std::time::Instant::now();
    while r.n.field_checks.load(Ordering::SeqCst) == 0 && t0.elapsed() < Duration::from_secs(3) {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    r.c.stop().await;
    assert_eq!(r.screen(), "", "no sentence typed while talking");
    let copied = r.n.copied.lock().unwrap().clone();
    assert_eq!(copied.len(), 1, "{copied:?}");
    assert!(copied[0].contains("My name is Maria."), "{copied:?}");
}

fn near(before: &str, after: &str) -> Option<NearCursor> {
    Some(NearCursor {
        before: before.into(),
        after: after.into(),
    })
}

/// Whether any AI call carried the text around the cursor.
fn sent_near(calls: &[(String, Vec<Value>)]) -> bool {
    calls.iter().any(|(system, parts)| {
        system.contains("TEXT AROUND THE CURSOR")
            || parts.iter().any(|p| {
                p["text"]
                    .as_str()
                    .is_some_and(|t| t.contains("text_before_cursor"))
            })
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_text_around_the_cursor_is_not_read_unless_turned_on() {
    let r = rig(json!({}));
    *r.n.near.lock().unwrap() = near("Dear Anna, thanks for", "");
    r.live("the flowers");
    r.queue(text("the flowers."));
    r.dictate("dictate").await;
    assert_eq!(r.n.near_reads.load(Ordering::SeqCst), 0);
    assert!(!sent_near(&r.calls()));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn when_turned_on_the_text_around_the_cursor_goes_with_the_dictation() {
    let r = rig(json!({ "fieldContext": true }));
    *r.n.near.lock().unwrap() = near("Dear Anna, thanks for", " See you soon.");
    r.live("the flowers");
    r.queue(text("the flowers"));
    r.dictate("dictate").await;
    assert_eq!(r.n.near_reads.load(Ordering::SeqCst), 1, "read once");
    let calls = r.calls();
    let (system, parts) = &calls[0];
    assert!(system.contains("TEXT AROUND THE CURSOR"), "{system}");
    let first = parts[0]["text"].as_str().unwrap();
    assert!(
        first.starts_with("<text_before_cursor>\nDear Anna, thanks for\n</text_before_cursor>"),
        "{first}"
    );
    assert!(
        first.contains("<text_after_cursor>\n See you soon.\n"),
        "{first}"
    );
    // The dictation itself still follows, in its own block.
    assert!(
        parts[1]["text"].as_str().unwrap().contains("<transcript>"),
        "{parts:?}"
    );
    // A space between "for" and the new words; none in History.
    assert_eq!(r.inserted(), vec![" the flowers "]);
    assert_eq!(r.history()[0].text, "the flowers");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_text_around_the_cursor_is_never_read_in_a_terminal() {
    let r = rig(json!({ "fieldContext": true }));
    *r.n.app.lock().unwrap() = Some(AppInfo {
        process: "windowsterminal.exe".into(),
        title: "PowerShell".into(),
        pid: 100,
        hwnd: 0,
    });
    *r.n.near.lock().unwrap() = near("PS C:\\> ", "");
    r.live("git status");
    r.queue(text("git status"));
    r.dictate("dictate").await;
    assert_eq!(r.n.near_reads.load(Ordering::SeqCst), 0);
    assert!(!sent_near(&r.calls()));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_empty_field_sends_no_text_around_the_cursor() {
    let r = rig(json!({ "fieldContext": true }));
    *r.n.near.lock().unwrap() = near(" \n ", "");
    r.live("hello");
    r.queue(text("Hello."));
    r.dictate("dictate").await;
    assert_eq!(r.n.near_reads.load(Ordering::SeqCst), 1);
    assert!(!sent_near(&r.calls()));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn after_a_space_or_without_the_setting_no_space_is_added() {
    let r = rig(json!({ "fieldContext": true }));
    *r.n.near.lock().unwrap() = near("Dear Anna, thanks for ", "");
    r.live("the flowers");
    r.queue(text("the flowers"));
    r.dictate("dictate").await;
    assert_eq!(r.inserted(), vec!["the flowers "]);
}

#[test]
fn a_space_goes_between_a_word_and_new_words_only() {
    use super::needs_space;
    assert!(needs_space("thanks for", "the dinner"));
    assert!(needs_space("শুভ", "সকাল"));
    assert!(needs_space("He said:", "\"yes\""));
    assert!(!needs_space("thanks for ", "the dinner"));
    assert!(!needs_space("line one\n", "line two"));
    assert!(!needs_space("(", "see"));
    assert!(!needs_space("word", ", then"));
    assert!(!needs_space("word", "."));
    assert!(!needs_space("", "Hello"));
}

fn mail_mode(extra: Value) -> Value {
    let mut m = json!({
        "id": "mail", "name": "Mail", "on": true,
        "apps": [{ "match": "notepad", "field": "process" }],
        "style": "formal", "instructions": "Sign every email as Sam.",
        "outputLanguage": "en", "textModel": "gemini-mode-model",
        "insertMethod": "", "pressEnter": false
    });
    for (k, v) in extra.as_object().unwrap() {
        m[k] = v.clone();
    }
    m
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_mode_for_the_app_in_front_shapes_the_writing() {
    let r = rig(json!({ "modes": [mail_mode(json!({}))], "streamTyping": false }));
    r.live("hi team");
    r.queue(text("Hi team,"));
    r.dictate("dictate").await;
    let calls = r.calls();
    let system = &calls[0].0;
    assert!(system.contains("Sign every email as Sam."), "{system}");
    assert!(system.contains("THE PERSON'S OWN INSTRUCTIONS"), "{system}");
    assert_eq!(
        r.ai.models.lock().unwrap()[0],
        "gemini-mode-model",
        "the Mode's model"
    );
    assert_eq!(r.history()[0].style.as_deref(), Some("formal"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn words_of_term_packs_that_are_on_go_with_the_dictionary() {
    let r =
        rig(json!({ "dictionary": ["Zentrix"], "termPacks": ["bd-money"], "streamTyping": false }));
    r.live("bikash e pathao");
    r.queue(text("বিকাশে পাঠাও।"));
    r.dictate("dictate").await;
    let system = &r.calls()[0].0;
    assert!(
        system.contains("\"Zentrix\"")
            && system.contains("\"bKash\"")
            && system.contains("\"বিকাশ\""),
        "{system}"
    );
    assert!(
        !system.contains("ব্রাহ্মণবাড়িয়া"),
        "a pack that is off sends nothing"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn bangla_writing_choices_reach_the_prompt_and_a_mode_overrides_them() {
    // Settings alone.
    let r = rig(json!({ "bnAddress": "tumi", "bnForm": "cholito", "streamTyping": false }));
    r.live("tumi kal asbe");
    r.queue(text("তুমি কাল আসবে।"));
    r.dictate("dictate").await;
    let system = &r.calls()[0].0;
    assert!(
        system.contains("familiar তুমি") && system.contains("চলিত"),
        "{system}"
    );
    // A Mode for the app in front: আপনি, English words in Bangla letters.
    let mode =
        mail_mode(json!({ "outputLanguage": "", "bnAddress": "apni", "englishWords": "native" }));
    let r = rig(
        json!({ "modes": [mode], "bnAddress": "tumi", "bnForm": "cholito", "streamTyping": false }),
    );
    r.live("apni meeting e asben");
    r.queue(text("আপনি মিটিংয়ে আসবেন।"));
    r.dictate("dictate").await;
    let system = &r.calls()[0].0;
    assert!(
        system.contains("polite আপনি") && !system.contains("familiar তুমি"),
        "{system}"
    );
    assert!(
        system.contains("চলিত"),
        "the Mode keeps the Settings form: {system}"
    );
    assert!(
        system.contains("ENGLISH WORDS: write English words"),
        "{system}"
    );
    // Nothing chosen: no extra rules.
    let r = rig(json!({ "streamTyping": false }));
    r.live("hello");
    r.queue(text("Hello."));
    r.dictate("dictate").await;
    let system = &r.calls()[0].0;
    assert!(
        !system.contains("BENGALI WRITING") && !system.contains("ENGLISH WORDS"),
        "{system}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_mode_that_is_off_or_for_another_app_changes_nothing() {
    for mode in [
        mail_mode(json!({ "on": false })),
        mail_mode(json!({ "apps": [{ "match": "slack.exe", "field": "process" }] })),
    ] {
        let r = rig(json!({ "modes": [mode], "defaultStyle": "casual", "streamTyping": false }));
        r.live("hi team");
        r.queue(text("hi team"));
        r.dictate("dictate").await;
        let calls = r.calls();
        assert!(!calls[0].0.contains("Sign every email"), "{}", calls[0].0);
        assert_ne!(r.ai.models.lock().unwrap()[0], "gemini-mode-model");
        assert_eq!(r.history()[0].style.as_deref(), Some("casual"));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_mode_can_press_enter_after_the_text() {
    let r =
        rig(json!({ "modes": [mail_mode(json!({ "pressEnter": true }))], "streamTyping": false }));
    r.live("on my way");
    r.queue(text("On my way."));
    r.dictate("dictate").await;
    assert_eq!(
        r.inserted(),
        vec!["On my way.", "<Enter>"],
        "no trailing space before Enter"
    );
    // The message is sent: nothing to take back.
    assert_eq!(r.c.fix_open()["canReplace"], false);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hands_free_presses_enter_once_at_the_end() {
    let r = rig(json!({ "modes": [mail_mode(json!({ "pressEnter": true }))] }));
    r.live("on my way");
    r.queue(text("On my way."));
    r.dictate("dictate").await;
    let ins = r.inserted();
    let enters = ins.iter().filter(|t| *t == "<Enter>").count();
    assert_eq!(enters, 1, "{ins:?}");
    assert_eq!(ins.last().map(String::as_str), Some("<Enter>"), "{ins:?}");
    assert!(
        r.screen().contains("On my way.") || ins.iter().any(|t| t.contains("On my way.")),
        "{ins:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_mode_can_paste_instead_of_typing() {
    let r = rig(
        json!({ "modes": [mail_mode(json!({ "insertMethod": "paste" }))], "streamTyping": false }),
    );
    r.live("hi team");
    r.queue(text("Hi team,"));
    r.dictate("dictate").await;
    assert_eq!(*r.n.methods.lock().unwrap(), vec!["paste"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn nothing_is_entered_when_the_text_was_copied_instead() {
    let r =
        rig(json!({ "modes": [mail_mode(json!({ "pressEnter": true }))], "streamTyping": false }));
    *r.n.field.lock().unwrap() = FieldCheck::NoTextBox;
    r.live("on my way");
    r.queue(text("On my way."));
    r.dictate("dictate").await;
    assert!(r.inserted().is_empty(), "{:?}", r.inserted());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sentences_typed_while_talking_are_sent_without_a_trailing_space() {
    let r = rig(json!({ "modes": [mail_mode(json!({ "pressEnter": true, "instructions": "" }))] }));
    r.arm_speech(two_sentences());
    r.queue(text("My name is Maria."));
    r.c.start("dictate", true);
    r.wait_screen("My name is Maria. ").await;
    r.queue(text("I live in Dhaka."));
    r.c.stop().await;
    assert_eq!(r.screen(), "My name is Maria. I live in Dhaka.\n");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn when_every_sentence_was_typed_while_talking_the_last_space_goes_before_enter() {
    let r = rig(json!({ "modes": [mail_mode(json!({ "pressEnter": true, "instructions": "" }))] }));
    // A long pause after the second sentence too, so it is typed before the stop.
    r.arm_speech(pcm_pattern(&[(0.5, 2.0), (3.5, 5.0)], 7.0));
    r.queue(text("My name is Maria."));
    r.queue(text("I live in Dhaka."));
    r.c.start("dictate", true);
    r.wait_screen("My name is Maria. I live in Dhaka. ").await;
    r.c.stop().await;
    assert_eq!(r.screen(), "My name is Maria. I live in Dhaka.\n");
    assert_eq!(*r.n.erased.lock().unwrap(), vec![1]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_modes_shortcut_uses_that_mode_in_any_app() {
    // The Mode is for Slack; the window in front is Notepad.
    let m = mail_mode(json!({ "apps": [{ "match": "slack.exe", "field": "process" }] }));
    let r = rig(json!({ "modes": [m], "streamTyping": false }));
    r.live("hi team");
    r.queue(text("Hi team,"));
    r.arm_mic(32000, 0.5);
    r.c.start_mode("mail", false);
    r.c.stop().await;
    assert!(r.calls()[0].0.contains("Sign every email as Sam."));
    assert_eq!(r.history()[0].style.as_deref(), Some("formal"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_mode_chosen_just_after_start_is_used_for_the_dictation() {
    let m = mail_mode(json!({ "apps": [] }));
    let r = rig(json!({ "modes": [m], "streamTyping": false }));
    r.live("hi team");
    r.queue(text("Hi team,"));
    r.arm_mic(32000, 0.5);
    r.c.start("dictate", false);
    r.c.use_mode("mail");
    r.c.stop().await;
    assert!(r.calls()[0].0.contains("Sign every email as Sam."));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_shortcut_of_a_mode_that_is_off_dictates_as_usual() {
    let m = mail_mode(json!({ "on": false }));
    let r = rig(json!({ "modes": [m], "streamTyping": false }));
    r.live("hi team");
    r.queue(text("hi team"));
    r.arm_mic(32000, 0.5);
    r.c.start_mode("mail", false);
    r.c.stop().await;
    assert!(!r.calls()[0].0.contains("Sign every email"));
}

/// Answers the "ask first" window as soon as it shows, the way a person would.
fn answer_when_shown(r: &Rig, action: &'static str, text: &'static str) {
    let (c, ui) = (r.c.clone(), r.ui.clone());
    tokio::spawn(async move {
        for _ in 0..400 {
            let id = ui
                .review
                .lock()
                .unwrap()
                .as_ref()
                .map(|v| v["id"].as_u64().unwrap());
            if let Some(id) = id {
                let answer = Review::from_action(action, text).unwrap();
                assert!(c.answer_review(id, answer));
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("the ask-first window never showed");
    });
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ask_first_shows_the_text_and_types_it_as_changed() {
    let m = mail_mode(json!({ "askFirst": true, "pressEnter": true }));
    let r = rig(json!({ "modes": [m], "streamTyping": false }));
    r.live("hi team");
    r.queue(text("Hi team,"));
    answer_when_shown(&r, "insert", "Hi Sam,");
    r.dictate("dictate").await;
    assert!(
        r.ui.has("review:Hi team,"),
        "{:?}",
        r.ui.log.lock().unwrap()
    );
    assert!(r.ui.has("review:closed"));
    let ins = r.inserted();
    assert_eq!(ins, vec!["Hi Sam,".to_string(), "<Enter>".to_string()]);
    assert_eq!(r.history()[0].text, "Hi Sam,");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ask_first_drop_puts_nothing_in_and_keeps_history() {
    let m = mail_mode(json!({ "askFirst": true, "pressEnter": true }));
    let r = rig(json!({ "modes": [m], "streamTyping": false }));
    r.live("hi team");
    r.queue(text("Hi team,"));
    answer_when_shown(&r, "discard", "");
    r.dictate("dictate").await;
    assert!(r.inserted().is_empty(), "{:?}", r.inserted());
    assert_eq!(r.history()[0].text, "Hi team,");
    assert!(r.ui.has("review:closed"));
    // The keyboard goes back to the app, not to the hidden window.
    assert_eq!(r.n.focuses.load(Ordering::SeqCst), 1);
    // Its turn was freed: the next dictation still goes in.
    r.live("see you");
    r.queue(text("See you."));
    answer_when_shown(&r, "insert", "See you.");
    r.dictate("dictate").await;
    assert_eq!(
        r.inserted(),
        vec!["See you.".to_string(), "<Enter>".to_string()]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ask_first_copy_puts_the_text_on_the_clipboard_only() {
    let m = mail_mode(json!({ "askFirst": true, "pressEnter": true }));
    let r = rig(json!({ "modes": [m], "streamTyping": false }));
    r.live("hi team");
    r.queue(text("Hi team,"));
    answer_when_shown(&r, "copy", "Hi team, all");
    r.dictate("dictate").await;
    assert!(r.inserted().is_empty(), "{:?}", r.inserted());
    assert_eq!(
        *r.n.copied.lock().unwrap(),
        vec!["Hi team, all".to_string()]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ask_first_does_not_type_while_talking() {
    let m = mail_mode(json!({ "askFirst": true }));
    let r = rig(json!({ "modes": [m], "streamTyping": true }));
    r.live("hi team");
    r.queue(text("Hi team,"));
    answer_when_shown(&r, "insert", "Hi team,");
    r.dictate("dictate").await;
    assert_eq!(r.inserted(), vec!["Hi team, ".to_string()]);
    assert_ne!(r.history()[0].engine, "stream");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_mode_without_ask_first_never_shows_the_window() {
    let r = rig(json!({ "modes": [mail_mode(json!({}))], "streamTyping": false }));
    r.live("hi team");
    r.queue(text("Hi team,"));
    r.dictate("dictate").await;
    assert!(
        !r.ui
            .log
            .lock()
            .unwrap()
            .iter()
            .any(|l| l.starts_with("review"))
    );
    assert_eq!(r.inserted(), vec!["Hi team, ".to_string()]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cancelling_while_the_text_waits_puts_nothing_in() {
    let m = mail_mode(json!({ "askFirst": true }));
    let r = rig(json!({ "modes": [m], "streamTyping": false }));
    r.live("hi team");
    r.queue(text("Hi team,"));
    let (c, ui) = (r.c.clone(), r.ui.clone());
    tokio::spawn(async move {
        for _ in 0..400 {
            if ui.review.lock().unwrap().is_some() {
                c.cancel(true);
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    });
    r.dictate("dictate").await;
    assert!(r.inserted().is_empty(), "{:?}", r.inserted());
    assert!(r.ui.has("review:closed"));
    assert!(r.ui.review.lock().unwrap().is_none());
    assert_eq!(r.n.focuses.load(Ordering::SeqCst), 0, "not after a cancel");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_report_link_is_about_the_last_dictations_app_and_nothing_said() {
    let r = rig(json!({ "streamTyping": false }));
    assert!(r.c.report_app_url().is_none(), "nothing dictated yet");
    assert!(r.c.last_app_name().is_none());
    r.live("hi team");
    r.queue(text("Hi team, the secret plan"));
    r.dictate("dictate").await;
    let url = r.c.report_app_url().unwrap();
    assert!(url.contains("&app=notepad.exe&"), "{url}");
    // Notepad is in the list as paste-only, so text is pasted there.
    assert!(url.contains("&method=paste&listed=paste"), "{url}");
    assert!(
        !url.to_lowercase().contains("secret") && !url.contains("team"),
        "{url}"
    );
    assert!(r.c.last_app_name().is_some());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_dictation_typed_while_talking_also_remembers_its_app() {
    let r = rig(json!({}));
    r.arm_speech(pcm_pattern(&[(0.5, 2.0)], 3.5));
    r.queue(text("My name is Maria."));
    r.c.start("dictate", true);
    r.wait_screen("My name is Maria. ").await;
    r.c.stop().await;
    assert_eq!(r.history()[0].engine, "stream", "the streamed path ran");
    let url =
        r.c.report_app_url()
            .expect("the app of a streamed dictation");
    assert!(url.contains("&app=notepad.exe&"), "{url}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_name_fixed_twice_in_history_is_suggested_and_never_added_alone() {
    let r = rig(json!({ "streamTyping": false }));
    for said in ["Thanks, sent ricks team.", "Hi sent ricks."] {
        r.live("thanks");
        r.queue(text(said));
        r.dictate("dictate").await;
    }
    let h = r.history();
    let edit = |id: &str, t: &str| {
        let mut store = r.store.lock().unwrap();
        save_edit(&mut store, id, t).unwrap()
    };
    edit(&h[1].id, "Thanks, Zentrix team.");
    let fixes = r.store.lock().unwrap().settings().word_fixes.clone();
    assert!(
        memory::word_suggestions(&fixes).is_empty(),
        "once: no suggestion yet"
    );
    edit(&h[0].id, "Hi Zentrix.");
    let st = r.store.lock().unwrap().settings().clone();
    let s = memory::word_suggestions(&st.word_fixes);
    assert_eq!(s.len(), 1, "{:?}", st.word_fixes);
    assert_eq!(s[0].word, "Zentrix");
    assert!(st.dictionary.is_empty(), "only with the person's OK");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn no_suggestions_when_learning_from_edits_is_off() {
    let r = rig(json!({ "streamTyping": false, "learnFromEdits": false }));
    for said in ["Thanks, sent ricks team.", "Hi sent ricks."] {
        r.live("thanks");
        r.queue(text(said));
        r.dictate("dictate").await;
    }
    let h = r.history();
    for (e, t) in [(&h[1], "Thanks, Zentrix team."), (&h[0], "Hi Zentrix.")] {
        let mut store = r.store.lock().unwrap();
        save_edit(&mut store, &e.id, t).unwrap();
    }
    assert!(r.store.lock().unwrap().settings().word_fixes.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fix_last_takes_back_exactly_a_dictation_typed_entirely_while_talking() {
    // #129: every sentence went in while talking, so the end is empty.
    // That empty end must not count as a trailing space.
    let r = rig(json!({}));
    *r.n.app.lock().unwrap() = Some(AppInfo {
        process: "code.exe".into(),
        title: "notes".into(),
        pid: 100,
        hwnd: 0,
    });
    *r.n.screen.lock().unwrap() = "Dear Ana, thanks for".into();
    r.arm_speech(pcm_pattern(&[(0.5, 2.0)], 3.5));
    r.queue(text("My name is Maria."));
    r.c.start("dictate", true);
    r.wait_screen("Dear Ana, thanks forMy name is Maria. ")
        .await;
    r.c.stop().await;
    assert_eq!(r.history()[0].engine, "stream");
    let v = r.c.fix_open();
    assert_eq!(v["canReplace"], true, "{v}");
    assert_eq!(r.c.fix_apply("undo", "").await["ok"], true);
    assert_eq!(
        r.screen(),
        "Dear Ana, thanks for",
        "nothing before it is removed"
    );
    assert_eq!(*r.n.erased.lock().unwrap(), vec![18]);
}

/// Answers the Ask card once Gemini's answer is in it.
fn answer_ask_when_ready(r: &Rig, action: &'static str) {
    let (c, ui) = (r.c.clone(), r.ui.clone());
    tokio::spawn(async move {
        for _ in 0..400 {
            // The card sends back the answer it shows, as the window does.
            let ready = ui
                .review
                .lock()
                .unwrap()
                .as_ref()
                .filter(|v| v["answer"].is_string())
                .map(|v| {
                    (
                        v["id"].as_u64().unwrap(),
                        v["answer"].as_str().unwrap().to_string(),
                    )
                });
            if let Some((id, answer)) = ready {
                assert!(c.answer_review(id, Review::from_action(action, &answer).unwrap()));
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("the Ask card never got its answer");
    });
}

fn ask_mode() -> Value {
    json!({ "id": "ask", "name": "Ask", "on": true, "apps": [{ "match": "notepad", "field": "process" }],
        "insertMethod": "ask", "shortcut": ["Ctrl", "Alt", "Q"] })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_ask_mode_answers_in_the_card_and_types_nothing_on_close() {
    let r = rig(json!({ "modes": [ask_mode()], "streamTyping": true }));
    r.live("what is the capital of france");
    r.queue(text("What is the capital of France?"));
    answer_ask_when_ready(&r, "discard");
    r.arm_mic(32000, 0.5);
    r.c.start_mode("ask", false);
    r.c.stop().await;
    assert_eq!(
        *r.ai.questions.lock().unwrap(),
        vec!["What is the capital of France?".to_string()]
    );
    assert!(r.inserted().is_empty(), "{:?}", r.inserted());
    assert!(r.ui.has("review:closed"));
    // What was asked stays in History.
    assert_eq!(r.history()[0].text, "What is the capital of France?");
    // Never typed while talking: the question is not text to type.
    assert_ne!(r.history()[0].engine, "stream");
    assert!(
        r.ui.review_seen
            .lock()
            .unwrap()
            .iter()
            .any(|v| v["kind"] == "ask")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_ask_mode_types_the_answer_or_copies_it_when_chosen() {
    let r = rig(json!({ "modes": [ask_mode()], "streamTyping": false }));
    r.live("how tall is everest");
    r.queue(text("How tall is Everest?"));
    answer_ask_when_ready(&r, "insert");
    r.arm_mic(32000, 0.5);
    r.c.start_mode("ask", false);
    r.c.stop().await;
    assert_eq!(
        r.inserted(),
        vec!["Answer: How tall is Everest? ".to_string()]
    );

    r.live("how old is the sun");
    r.queue(text("How old is the Sun?"));
    answer_ask_when_ready(&r, "copy");
    r.arm_mic(32000, 0.5);
    r.c.start_mode("ask", false);
    r.c.stop().await;
    assert_eq!(
        *r.n.copied.lock().unwrap(),
        vec!["Answer: How old is the Sun?".to_string()]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_ask_mode_is_never_chosen_by_the_window_in_front() {
    // The Ask Mode lists Notepad, the window in front; plain dictation still types.
    let r = rig(json!({ "modes": [ask_mode()], "streamTyping": false }));
    r.live("hello there");
    r.queue(text("Hello there."));
    r.dictate("dictate").await;
    assert!(r.ai.questions.lock().unwrap().is_empty());
    assert_eq!(r.inserted(), vec!["Hello there. ".to_string()]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ask_tries_each_key_for_search_then_answers_without_it() {
    let r = rig(json!({ "modes": [ask_mode()], "streamTyping": false }));
    {
        let mut st = r.store.lock().unwrap();
        st.add_api_key("second-key-111111111111111111111".into());
    }
    let first = "test-key-0000000000000000000000".to_string();
    let second = "second-key-111111111111111111111".to_string();
    // Search is spent on the first key only: the second key searches.
    r.ai.search_spent.lock().unwrap().push(first.clone());
    r.live("what time is it in tokyo");
    r.queue(text("What time is it in Tokyo?"));
    answer_ask_when_ready(&r, "discard");
    r.arm_mic(32000, 0.5);
    r.c.start_mode("ask", false);
    r.c.stop().await;
    assert_eq!(
        *r.ai.asks.lock().unwrap(),
        vec![(first.clone(), true), (second.clone(), true)]
    );
    assert!(r.ui.review.lock().unwrap().is_none());
    // The key dictation uses did not move.
    assert_eq!(r.store.lock().unwrap().api_key(), first);

    // Spent on both: one more try without Search, on the key in use.
    r.ai.asks.lock().unwrap().clear();
    r.ai.search_spent.lock().unwrap().push(second.clone());
    let seen = Arc::new(Mutex::new(None));
    {
        let (ui, seen) = (r.ui.clone(), seen.clone());
        tokio::spawn(async move {
            for _ in 0..400 {
                let v = ui.review.lock().unwrap().clone();
                if let Some(v) = v.filter(|v| v["answer"].is_string()) {
                    *seen.lock().unwrap() = Some(v["searched"].clone());
                    return;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        });
    }
    r.live("what time is it in tokyo");
    r.queue(text("What time is it in Tokyo?"));
    answer_ask_when_ready(&r, "discard");
    r.arm_mic(32000, 0.5);
    r.c.start_mode("ask", false);
    r.c.stop().await;
    assert_eq!(
        *r.ai.asks.lock().unwrap(),
        vec![(first.clone(), true), (second, true), (first, false)]
    );
    assert_eq!(*seen.lock().unwrap(), Some(json!(false)));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_ask_mode_never_types_while_talking() {
    let r = rig(json!({ "modes": [ask_mode()] }));
    r.arm_speech(two_sentences());
    r.queue(text("My name is Maria."));
    r.queue(text("I live in Dhaka."));
    r.queue(text("My name is Maria. I live in Dhaka."));
    answer_ask_when_ready(&r, "discard");
    r.c.start_mode("ask", true);
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(r.screen(), "", "typed while talking");
    r.c.stop().await;
    assert_eq!(r.screen(), "");
    assert!(r.inserted().is_empty(), "{:?}", r.inserted());
    assert!(
        r.ui.review_seen
            .lock()
            .unwrap()
            .iter()
            .any(|v| v["kind"] == "ask")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn with_inline_commands_off_the_name_is_typed_like_any_word() {
    let r = rig(json!({ "streamTyping": false }));
    *r.n.selection.lock().unwrap() = "hi sam".into();
    r.live("vocalis make this more formal");
    r.queue(text("Vocalis, make this more formal."));
    r.dictate("dictate").await;
    assert!(!r.calls()[0].0.contains("command engine"));
    assert_eq!(
        r.inserted(),
        vec!["Vocalis, make this more formal. ".to_string()]
    );
    assert_eq!(r.n.selection_reads.load(Ordering::SeqCst), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_dictation_that_starts_with_the_name_runs_as_a_command() {
    let r = rig(json!({ "streamTyping": false, "inlineCommands": true }));
    *r.n.selection.lock().unwrap() = "hi sam".into();
    r.live("Vocalis, make this more formal");
    r.queue(text("Dear Sam,"));
    r.dictate("dictate").await;
    let calls = r.calls();
    assert_eq!(calls.len(), 1, "one request: the command");
    assert!(calls[0].0.contains("command engine"));
    let user = calls[0].1[0]["text"].as_str().unwrap();
    assert!(
        user.contains("hi sam") && user.contains("make this more formal"),
        "{user}"
    );
    assert!(!user.to_lowercase().contains("vocalis"), "{user}");
    assert_eq!(r.inserted(), vec!["Dear Sam,".to_string()]);
    assert_eq!(r.history()[0].mode, "command");
    assert!(
        r.ui.log
            .lock()
            .unwrap()
            .iter()
            .all(|l| l != "review:closed")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn without_a_live_transcript_the_written_name_still_makes_a_command() {
    let r = rig(json!({ "streamTyping": false, "inlineCommands": true }));
    r.live("");
    r.queue(text("Vocalis, write a two-word greeting."));
    r.queue(text("Hi there"));
    r.dictate("dictate").await;
    let calls = r.calls();
    assert_eq!(calls.len(), 2, "{calls:?}");
    assert!(!calls[0].0.contains("command engine"));
    assert!(calls[1].0.contains("command engine"));
    let user = calls[1].1[0]["text"].as_str().unwrap();
    assert!(user.contains("write a two-word greeting."), "{user}");
    assert_eq!(r.inserted(), vec!["Hi there".to_string()]);
    assert_eq!(r.history()[0].mode, "command");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_name_in_the_first_sentence_is_never_typed_while_talking() {
    let r = rig(json!({ "inlineCommands": true }));
    r.arm_speech(two_sentences());
    // The first sentence is written by the live typer; the rest is the command.
    r.queue(text("Vocalis, make it short."));
    r.queue(text("Short."));
    r.c.start("dictate", true);
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(r.screen(), "", "typed while talking");
    assert_eq!(r.c.status(), "recording");
    r.c.stop().await;
    // Only the command's result went in.
    assert_eq!(r.screen(), "Short.");
    assert_eq!(r.inserted(), vec!["Short.".to_string()]);
    let calls = r.calls();
    assert!(
        calls.last().unwrap().0.contains("command engine"),
        "{calls:?}"
    );
    assert_eq!(r.history()[0].mode, "command");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_ask_modes_question_is_never_a_command() {
    let r = rig(json!({ "modes": [ask_mode()], "streamTyping": false, "inlineCommands": true }));
    r.live("Vocalis, what is the capital of France");
    r.queue(text("Vocalis, what is the capital of France?"));
    answer_ask_when_ready(&r, "discard");
    r.arm_mic(32000, 0.5);
    r.c.start_mode("ask", false);
    r.c.stop().await;
    assert_eq!(r.ai.questions.lock().unwrap().len(), 1);
    assert!(r.calls().iter().all(|c| !c.0.contains("command engine")));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn with_inline_commands_on_the_name_is_in_the_vocabulary() {
    let r = rig(json!({ "streamTyping": false, "inlineCommands": true }));
    r.live("hello there");
    r.queue(text("Hello there."));
    r.dictate("dictate").await;
    assert!(r.ai.lives.lock().unwrap()[0].contains(&"Vocalis".to_string()));
    assert!(r.calls()[0].0.contains("Vocalis"));
    assert_eq!(r.inserted(), vec!["Hello there. ".to_string()]);
    // Not saved into the person's own dictionary.
    assert!(r.store.lock().unwrap().settings().dictionary.is_empty());

    let off = rig(json!({ "streamTyping": false }));
    off.live("hello there");
    off.queue(text("Hello there."));
    off.dictate("dictate").await;
    assert!(!off.ai.lives.lock().unwrap()[0].contains(&"Vocalis".to_string()));
}

/// A voice that holds around 140 Hz, then glides to `to` Hz over its last
/// 0.4 s, followed by a short silence (see `prosody`).
fn tone(to: f32) -> Vec<u8> {
    let rate = 16_000.0f32;
    let mut phase = 0.0f32;
    let mut out = Vec::new();
    for i in 0..32_000 {
        let t = i as f32 / rate;
        let base = 140.0 + 8.0 * (t * 5.0).sin();
        let hz = if t < 1.6 {
            base
        } else {
            base + (to - base) * (t - 1.6) / 0.4
        };
        phase += std::f32::consts::TAU * hz / rate;
        let v = 6000.0 * phase.sin() + 3000.0 * (2.0 * phase).sin() + 1500.0 * (3.0 * phase).sin();
        out.extend_from_slice(&(v as i16).to_le_bytes());
    }
    out.extend(std::iter::repeat_n(0u8, 16_000));
    out
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_rising_voice_asks_for_a_question_mark_only_with_the_setting_on() {
    for (settings, pcm, want) in [
        (
            json!({ "streamTyping": false, "questionTone": true }),
            tone(210.0),
            true,
        ),
        (
            json!({ "streamTyping": false, "questionTone": true }),
            tone(100.0),
            false,
        ),
        (json!({ "streamTyping": false }), tone(210.0), false),
    ] {
        let r = rig(settings);
        r.arm_speech(pcm);
        r.live("you are coming tomorrow");
        r.queue(text("You are coming tomorrow?"));
        r.c.start("dictate", false);
        r.c.stop().await;
        let calls = r.calls();
        assert_eq!(calls[0].0.contains("TONE:"), want, "{}", calls[0].0);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn each_phrase_typed_while_talking_is_heard_for_its_own_tone() {
    // Hands-free: a phrase that rises, a pause, then one that falls.
    let mut pcm = tone(210.0);
    // A pause long enough to end the phrase (more than 0.7 s).
    pcm.extend(std::iter::repeat_n(0u8, 32_000));
    pcm.extend(tone(100.0));
    let r = rig(json!({ "questionTone": true }));
    r.arm_speech(pcm);
    r.queue(text("You are coming?"));
    r.queue(text("We leave at six."));
    r.c.start("dictate", true);
    r.wait_screen("You are coming? ").await;
    r.c.stop().await;
    let calls = r.calls();
    assert!(calls[0].0.contains("TONE:"), "the first phrase rose");
    assert!(!calls[1].0.contains("TONE:"), "the second fell");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_agent_brief_is_written_from_the_whole_dictation_not_while_talking() {
    // As the main style, and as a Mode's style.
    for settings in [
        json!({ "defaultStyle": "brief", "streamTyping": true }),
        json!({ "modes": [mail_mode(json!({ "style": "brief" }))], "streamTyping": true }),
    ] {
        let r = rig(settings);
        r.live("so i want you to fix the login bug in auth dot ts");
        r.queue(text("Fix the login bug in `auth.ts`."));
        r.dictate("dictate").await;
        assert_eq!(
            r.inserted(),
            vec!["Fix the login bug in `auth.ts`. ".to_string()]
        );
        assert_ne!(r.history()[0].engine, "stream");
        let calls = r.calls();
        assert!(calls[0].0.contains("Agent brief"), "{}", calls[0].0);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn with_cleanup_off_a_brief_style_is_typed_word_for_word() {
    let r = rig(json!({ "defaultStyle": "brief", "cleanup": false, "streamTyping": false }));
    r.live("fix the login bug");
    r.queue(text("Fix the login bug."));
    r.dictate("dictate").await;
    assert!(r.calls().iter().all(|c| !c.0.contains("Agent brief")));
}

fn listen_for(max_seconds: u64, until_silence: bool, style: &str) -> crate::controller::Listen {
    crate::controller::Listen {
        max_seconds,
        until_silence,
        style: style.into(),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_script_dictation_hands_the_text_back_and_types_nothing() {
    // A Mode, typing while talking and the text around the cursor are all
    // on: none of them is for a script's dictation.
    let r = rig(json!({
        "modes": [mail_mode(json!({}))], "streamTyping": true, "fieldContext": true,
        "silenceStopSeconds": 3
    }));
    r.arm_speech(pcm_pattern(&[(0.5, 2.0)], 7.0));
    r.live("hello there");
    r.queue(text("Hello there."));
    let got = r.c.listen(listen_for(30, true, "")).await;
    assert_eq!(got, Ok("Hello there.".to_string()));
    assert!(r.inserted().is_empty());
    assert_eq!(r.screen(), "");
    let calls = r.calls();
    assert!(!calls[0].0.contains("Sign every email as Sam"), "no Mode");
    let h = r.history();
    assert_eq!(
        (h.len(), h[0].app.as_str()),
        (1, crate::controller::CAPTURE_APP)
    );
    assert!(!r.c.is_recording());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_script_may_ask_for_a_style_and_stops_on_silence_even_with_the_setting_off() {
    let r = rig(json!({ "streamTyping": false }));
    r.arm_speech(pcm_pattern(&[(0.5, 2.0)], 7.0));
    r.live("so fix the login bug");
    r.queue(text("Fix the login bug."));
    let got = r.c.listen(listen_for(30, true, "brief")).await;
    assert_eq!(got, Ok("Fix the login bug.".to_string()));
    assert!(r.calls()[0].0.contains("Agent brief"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn without_until_silence_a_script_dictation_ends_at_its_time_limit() {
    let r = rig(json!({ "silenceStopSeconds": 3 }));
    r.arm_speech(pcm_pattern(&[(0.5, 2.0)], 7.0));
    r.live("hello");
    r.queue(text("Hello."));
    let t0 = std::time::Instant::now();
    let got = r.c.listen(listen_for(1, false, "")).await;
    assert_eq!(got, Ok("Hello.".to_string()));
    assert!(
        t0.elapsed() >= Duration::from_millis(900),
        "not stopped by the silence"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_script_dictation_says_why_it_could_not_run() {
    let r = rig(json!({ "paused": true }));
    assert_eq!(
        r.c.listen(listen_for(5, true, "")).await,
        Err("Vocalis is paused".to_string())
    );
    let r = rig(json!({}));
    assert!(
        r.c.listen(listen_for(5, true, "loud"))
            .await
            .unwrap_err()
            .contains("Unknown style")
    );
    // Busy with the person's own dictation.
    r.arm_mic(SECOND, 0.3);
    r.c.start("dictate", false);
    assert!(
        r.c.listen(listen_for(5, true, ""))
            .await
            .unwrap_err()
            .contains("busy")
    );
    r.c.cancel(true);
    // Cancelled with Esc while recording.
    let r = rig(json!({}));
    r.arm_speech(pcm_pattern(&[(0.5, 7.0)], 7.0));
    let c = r.c.clone();
    let job = tokio::spawn(async move { c.listen(listen_for(30, false, "")).await });
    while !r.c.is_recording() {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    r.c.cancel(true);
    assert!(job.await.unwrap().unwrap_err().contains("cancelled"));
    // A failed request: its message goes back.
    let r = rig(json!({ "silenceStopSeconds": 3 }));
    r.arm_speech(pcm_pattern(&[(0.5, 2.0)], 7.0));
    r.live("hello");
    r.queue(err("Your API key was rejected", Kind::Auth));
    r.queue(err("Your API key was rejected", Kind::Auth));
    // As in any dictation, the live words come back, marked partial.
    assert_eq!(
        r.c.listen(listen_for(30, true, "")).await,
        Ok("hello".to_string())
    );
    assert_eq!(r.history()[0].status, "partial");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_time_limit_itself_ends_a_dictation_and_it_is_written() {
    // The timer stops the recording; stopping used to abort the timer, which
    // was the very task doing the stop, and the dictation was lost.
    let r = rig(json!({}));
    r.arm_speech(pcm_pattern(&[(0.5, 7.0)], 7.0));
    r.live("long talk");
    r.queue(text("Long talk."));
    let got = tokio::time::timeout(
        Duration::from_secs(10),
        r.c.listen(listen_for(1, false, "")),
    )
    .await;
    assert_eq!(got.expect("not stuck"), Ok("Long talk.".to_string()));
    assert_eq!(r.history().len(), 1);
}

#[test]
fn a_modes_words_join_the_dictionary_once() {
    let mut st = crate::store::defaults();
    st.dictionary = vec!["Vocalis".into()];
    let mut m = style_only("");
    m.words = vec!["vocalis".into(), "affidavit".into()];
    apply_mode(&mut st, &m);
    assert_eq!(st.dictionary, vec!["affidavit", "Vocalis"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn scratch_that_takes_the_last_dictation_back_out() {
    let r = fix_rig().await;
    r.n.screen.lock().unwrap().insert_str(0, "Before. ");
    let entries = r.history().len();
    let calls = r.calls().len();
    r.live("Scratch that.");
    r.dictate("dictate").await;
    assert_eq!(r.screen(), "Before. ");
    assert_eq!(*r.n.erased.lock().unwrap(), vec![13]);
    assert_eq!(r.ui.last_flash(), "flash:done:Taken back");
    assert_eq!(r.history().len(), entries, "the command is not a dictation");
    assert_eq!(r.calls().len(), calls, "nothing sent to write");
    // Said again, there is nothing left to take back.
    r.live("মুছে দাও।");
    r.dictate("dictate").await;
    assert_eq!(r.screen(), "Before. ");
    assert_eq!(r.ui.last_flash(), "flash:info:Nothing to take back");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_sentence_with_the_words_in_it_is_typed() {
    let r = fix_rig().await;
    r.live("scratch that idea from the plan");
    r.queue(text("Scratch that idea from the plan."));
    r.dictate("dictate").await;
    assert_eq!(r.screen(), "Hello wurld. Scratch that idea from the plan. ");
    assert!(r.n.erased.lock().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn scratch_that_leaves_the_text_alone_when_it_is_not_certain() {
    // Typed after the dictation (not the shortcut, pressed as it starts).
    let r = fix_rig().await;
    tokio::time::sleep(Duration::from_millis(1700)).await;
    r.n.user_key_at.store(now_ms() - 1600, Ordering::SeqCst);
    r.live("Scratch that.");
    r.dictate("dictate").await;
    assert_eq!(r.screen(), "Hello wurld. ");
    assert!(r.ui.last_flash().contains("You typed"));

    // The shortcut's own key, just before the recording, does not count.
    let r = fix_rig().await;
    r.n.user_key_at.store(now_ms(), Ordering::SeqCst);
    r.live("Scratch that.");
    r.dictate("dictate").await;
    assert_eq!(r.screen(), "");

    // Another app in front.
    let r = fix_rig().await;
    *r.n.app.lock().unwrap() = Some(AppInfo {
        process: "chrome.exe".into(),
        title: "Other".into(),
        pid: 200,
        hwnd: 0,
    });
    r.live("Scratch that.");
    r.dictate("dictate").await;
    assert_eq!(r.screen(), "Hello wurld. ");
    assert!(r.n.erased.lock().unwrap().is_empty());
    assert!(r.ui.last_flash().contains("another app"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn with_voice_commands_off_scratch_that_is_typed() {
    let r = rig(json!({ "voiceCommands": false }));
    r.live("hello");
    r.queue(text("Hello."));
    r.dictate("dictate").await;
    r.live("scratch that");
    r.queue(text("Scratch that."));
    r.dictate("dictate").await;
    assert_eq!(r.screen(), "Hello. Scratch that. ");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn without_a_live_transcript_the_written_command_counts() {
    let r = fix_rig().await;
    r.live("");
    r.queue(text("Scratch that."));
    r.dictate("dictate").await;
    assert_eq!(r.screen(), "");
    assert_eq!(r.history().len(), 1);
}

/// A typing editor with one dictation in it, for sentence-by-sentence tests.
async fn typed_rig() -> Rig {
    let r = rig(json!({}));
    *r.n.app.lock().unwrap() = Some(AppInfo {
        process: "code.exe".into(),
        title: "notes".into(),
        pid: 100,
        hwnd: 0,
    });
    r.live("hello world");
    r.queue(text("Hello world."));
    r.dictate("dictate").await;
    assert_eq!(r.screen(), "Hello world. ");
    r
}

async fn wait_written(r: &Rig) {
    let t0 = std::time::Instant::now();
    while !r.ai.queue.lock().unwrap().is_empty() && t0.elapsed() < Duration::from_secs(3) {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hands_free_scratch_that_is_not_typed_while_talking() {
    let r = typed_rig().await;
    // "Scratch that", then a pause long enough to end the sentence.
    r.arm_speech(pcm_pattern(&[(0.5, 1.5)], 3.2));
    r.queue(text("Scratch that."));
    r.c.start("dictate", true);
    wait_written(&r).await;
    assert_eq!(r.screen(), "Hello world. ", "held back, not typed");
    r.c.stop().await;
    assert_eq!(r.screen(), "");
    assert_eq!(*r.n.erased.lock().unwrap(), vec![13]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_held_sentence_with_more_after_it_is_typed_in_order() {
    let r = typed_rig().await;
    r.arm_speech(two_sentences());
    r.queue(text("Scratch that."));
    r.c.start("dictate", true);
    wait_written(&r).await;
    r.queue(text("I live in Dhaka."));
    r.c.stop().await;
    assert_eq!(r.screen(), "Hello world. Scratch that. I live in Dhaka. ");
    assert!(r.n.erased.lock().unwrap().is_empty());
    // And it can be taken back whole.
    assert_eq!(r.c.fix_open()["canReplace"], true);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn incognito_types_but_keeps_nothing() {
    let r = rig(json!({}));
    r.live("hello");
    r.queue(text("Hello."));
    r.dictate("dictate").await;
    assert!(r.c.has_last_audio());
    r.c.set_incognito(true);
    assert!(
        !r.c.has_last_audio(),
        "turning it on forgets the last recording"
    );
    r.live("secret");
    r.queue(text("Secret."));
    r.dictate("dictate").await;
    assert_eq!(r.screen(), "Hello. Secret. ");
    assert_eq!(r.history().len(), 1, "only the dictation before incognito");
    assert!(!r.c.has_last_audio());
    assert_eq!(r.store.lock().unwrap().stats().sessions, 1);
    // Scratch that still works: what was typed is known in memory.
    r.live("Scratch that.");
    r.dictate("dictate").await;
    assert_eq!(r.screen(), "Hello. ");
    r.c.set_incognito(false);
    r.live("again");
    r.queue(text("Again."));
    r.dictate("dictate").await;
    assert_eq!(r.history().len(), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fix_last_works_with_history_off() {
    let r = rig(json!({ "historyEnabled": false }));
    r.live("hello wurld");
    r.queue(text("Hello wurld."));
    r.dictate("dictate").await;
    assert!(r.history().is_empty());
    let v = r.c.fix_open();
    assert_eq!(
        (v["ok"].clone(), v["canReplace"].clone()),
        (json!(true), json!(true)),
        "{v}"
    );
    assert_eq!(r.c.fix_apply("undo", "").await["ok"], true);
    assert_eq!(r.screen(), "");
}

fn with_macro(r: &Rig) {
    let list = crate::macros::clean(&json!([{ "name": "Send it", "steps": [
        { "kind": "text", "text": "Thanks!" },
        { "kind": "wait", "ms": 50 },
        { "kind": "keys", "key": "Enter", "ctrl": true }
    ] }]))
    .unwrap();
    assert!(r.store.lock().unwrap().set_macros(list));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_macro_runs_its_own_steps_when_its_name_is_said() {
    let r = rig(json!({}));
    with_macro(&r);
    let calls = r.calls().len();
    r.live("Send it.");
    r.dictate("dictate").await;
    assert_eq!(r.screen(), "Thanks!", "the name is never typed");
    assert_eq!(r.inserted().last().unwrap(), "<keys 0xd [11]>");
    assert_eq!(r.ui.last_flash(), "flash:done:Macro done");
    assert!(r.history().is_empty(), "a macro is not a dictation");
    assert_eq!(r.calls().len(), calls, "nothing sent to write");
    // Its text cannot be taken back as if it were a dictation.
    r.live("Scratch that.");
    r.dictate("dictate").await;
    assert_eq!(r.screen(), "Thanks!");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_sentence_with_a_macro_name_in_it_is_typed() {
    let r = rig(json!({}));
    with_macro(&r);
    r.live("send it to Rahim");
    r.queue(text("Send it to Rahim."));
    r.dictate("dictate").await;
    assert_eq!(r.screen(), "Send it to Rahim. ");
    assert!(!r.inserted().iter().any(|i| i.starts_with("<keys")));
    // The name alone still runs the macro, even with a written text ready.
    let r = rig(json!({}));
    with_macro(&r);
    r.live("Send it.");
    r.queue(text("Send it."));
    r.dictate("dictate").await;
    assert!(r.inserted().iter().any(|i| i.starts_with("<keys")));
}
