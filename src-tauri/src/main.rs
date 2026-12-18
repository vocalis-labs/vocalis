// Vocalis: hold a shortcut, speak, and the text is typed where the cursor is.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod active_app;
mod audio;
mod backup;
mod bn_itn;
mod cli;
mod compat;
mod context;
mod controller;
mod diagnostics;
mod dpapi;
mod filedialog;
mod gemini;
mod hello;
mod hookwatch;
mod hotkeys;
mod i18n;
mod input;
mod lang;
mod live;
mod local;
mod local_api;
mod macros;
mod memory;
mod mics;
mod oauth;
mod people;
mod pill;
mod prompts;
mod prosody;
mod providers;
mod recipes;
mod sherpa;
mod speaker;
mod startup;
mod store;
mod sync;
mod terms;
mod transcribe;
mod types;
mod update;
mod variables;
mod voice;
mod voice_commands;
mod wav;
mod whisper;
mod win;

#[cfg(debug_assertions)]
mod file_mic;

use controller::{Controller, GeminiAi, Mic, Native, Review, Ui, UiEvent};
use hotkeys::{HotkeyEvent, Hotkeys};
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};
use std::time::Duration;
use store::Store;
use tauri::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use tauri::{
    AppHandle, Emitter, Manager, PhysicalPosition, PhysicalSize, WebviewUrl, WebviewWindow,
    WebviewWindowBuilder,
};
use tauri_plugin_autostart::ManagerExt;
use types::*;

const OVERLAY_W: f64 = 560.0;
const OVERLAY_H: f64 = 170.0;
const SETUP_MARK: &str = "setup.done";

// ---------- shared state ----------

#[derive(Clone, Copy, Debug, Deserialize)]
struct HitRect {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    scale: f64,
}

struct SetupRec {
    rec: Box<dyn Mic>,
    /// Running transcript while reading, so the page can light words up.
    live: Option<Arc<live::LiveTranscriber>>,
    pcm: Arc<Mutex<Vec<u8>>>,
}

struct AppState {
    store: Arc<Mutex<Store>>,
    controller: Arc<Controller>,
    hotkeys: Option<Hotkeys>,
    data_dir: PathBuf,
    setup_rec: Mutex<Option<SetupRec>>,
    /// Local access for scripts and AI agents, while it is on.
    local_api: Mutex<Option<local_api::Server>>,
    /// When Windows Hello last unlocked History (ms), 0 when locked.
    history_unlocked: AtomicI64,
    /// A Windows Hello prompt is open; a second one is refused.
    hello_asking: AtomicBool,
}

/// What the local access answers with: the controller, and file
/// transcription without the window.
struct ApiBackend {
    app: AppHandle,
}

impl local_api::Backend for ApiBackend {
    fn listen(&self, l: controller::Listen) -> local_api::BoxFuture<Result<String, String>> {
        let c = state(&self.app).controller.clone();
        Box::pin(async move { c.listen(l).await })
    }

    fn transcribe(
        &self,
        path: PathBuf,
        times: bool,
        speakers: bool,
    ) -> local_api::BoxFuture<Result<String, String>> {
        let app = self.app.clone();
        Box::pin(async move {
            let file = transcribe::check(&path)?;
            let (key, model, system) = transcribe_setup(&app, speakers);
            if key.is_empty() {
                return Err("Add your Gemini API key in Vocalis first".into());
            }
            let cancel = gemini::Cancel::default();
            let raw = transcribe::run(&key, &model, &file, &system, &cancel, |_| {})
                .await
                .map_err(|e| e.message)?;
            Ok(transcribe::text(&transcribe::parse(&raw), times))
        })
    }
}

/// Turns local access on or off to match the setting.
async fn apply_local_api(app: &AppHandle, on: bool) {
    let st = state(app);
    let running = st.local_api.lock().unwrap().is_some();
    if on && !running {
        let backend = Arc::new(ApiBackend { app: app.clone() });
        match local_api::Server::start(&st.data_dir, backend).await {
            Ok(server) => {
                let mut slot = st.local_api.lock().unwrap();
                match slot.as_ref() {
                    // Turned on twice at once: keep the first.
                    Some(_) => server.stop(),
                    None => *slot = Some(server),
                }
            }
            Err(_) => TauriUi.flash("error", "Local access could not start"),
        }
    } else if !on && let Some(server) = st.local_api.lock().unwrap().take() {
        server.stop();
    }
}

/// The key, model and instructions for transcribing a file.
fn transcribe_setup(app: &AppHandle, speakers: bool) -> (String, String, String) {
    let app_state = state(app);
    let st = app_state.store.lock().unwrap();
    let s = st.settings();
    let words: Vec<String> = s
        .dictionary
        .iter()
        .take(200)
        .cloned()
        .chain(terms::pack_words(&s.dictionary, &s.term_packs))
        .collect();
    let names = lang::language_names(&s.languages);
    (
        st.api_key().to_string(),
        s.text_model.clone(),
        transcribe::system_prompt(&names, &words, speakers),
    )
}

struct Shared {
    app: AppHandle,
    overlay_gen: AtomicU64,
    overlay_visible: AtomicBool,
    tray: Mutex<Option<TrayIcon>>,
    recording_icon: AtomicBool,
    /// How the recording pill looks, as last saved.
    pill: Mutex<pill::PillLook>,
}

static SHARED: OnceLock<Arc<Shared>> = OnceLock::new();

fn shared() -> &'static Arc<Shared> {
    SHARED.get().expect("shared state")
}

fn state(app: &AppHandle) -> tauri::State<'_, AppState> {
    app.state::<AppState>()
}

fn send_app(app: &AppHandle, kind: &str, data: Value) {
    let _ = app.emit_to("app", "app:event", json!({ "type": kind, "data": data }));
}

// ---------- windows ----------

fn open_app_window(app: &AppHandle, show: bool) -> Option<WebviewWindow> {
    if let Some(w) = app.get_webview_window("app") {
        if show {
            let _ = w.unminimize();
            let _ = w.show();
            let _ = w.set_focus();
        }
        return Some(w);
    }
    let w = WebviewWindowBuilder::new(app, "app", WebviewUrl::App("app/index.html".into()))
        .title("Vocalis")
        .inner_size(1080.0, 720.0)
        .min_inner_size(880.0, 600.0)
        .visible(false)
        .center()
        .build()
        .ok()?;
    if show {
        let _ = w.show();
        let _ = w.set_focus();
    }
    Some(w)
}

/// How long a closed main window stays ready to reopen at once.
const KEEP_CLOSED_WINDOW: Duration = Duration::from_secs(120);
/// Counts closes, so a timer from an earlier close leaves a window that was
/// opened and closed again since.
static WINDOW_CLOSES: AtomicU64 = AtomicU64::new(0);

/// Frees the closed main window's page (its WebView renderer) once it has
/// stayed closed for [`KEEP_CLOSED_WINDOW`]; [`open_app_window`] builds it
/// again when it is next opened.
fn release_hidden_window(app: &AppHandle) {
    let close = WINDOW_CLOSES.fetch_add(1, Ordering::SeqCst) + 1;
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(KEEP_CLOSED_WINDOW).await;
        if WINDOW_CLOSES.load(Ordering::SeqCst) != close {
            return;
        }
        if let Some(w) = app.get_webview_window("app")
            && !w.is_visible().unwrap_or(true)
        {
            let _ = w.destroy();
        }
    });
}

fn open_setup_window(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("setup") {
        let _ = w.show();
        let _ = w.set_focus();
        return;
    }
    let _ = WebviewWindowBuilder::new(app, "setup", WebviewUrl::App("setup/index.html".into()))
        .title(window_title(app, "setup"))
        .inner_size(640.0, 640.0)
        .min_inner_size(560.0, 560.0)
        .resizable(true)
        .maximizable(false)
        .center()
        .build();
}

const FIX_W: f64 = 480.0;
const FIX_H: f64 = 320.0;
/// The Fix-last window's data, for a page that loads after the event.
static FIX_VIEW: Mutex<Option<Value>> = Mutex::new(None);
static FIX_SHOWN_AT: AtomicI64 = AtomicI64::new(0);

/// Opens Fix last next to the mouse. The controller looks at the app in
/// front first, because the window takes the focus.
fn open_fixlast(app: &AppHandle, c: &Arc<Controller>) {
    let view = c.fix_open();
    if view["ok"] != json!(true) {
        let msg = view["error"].as_str().unwrap_or("Nothing to fix");
        Ui::flash(&TauriUi, "info", msg);
        return;
    }
    *FIX_VIEW.lock().unwrap() = Some(view.clone());
    let w = match app.get_webview_window("fixlast") {
        Some(w) => w,
        None => {
            let built = WebviewWindowBuilder::new(
                app,
                "fixlast",
                WebviewUrl::App("fixlast/index.html".into()),
            )
            .title(window_title(app, "fixlast"))
            .inner_size(FIX_W, FIX_H)
            .decorations(false)
            .resizable(false)
            .maximizable(false)
            .minimizable(false)
            .skip_taskbar(true)
            .always_on_top(true)
            .visible(false)
            .build();
            let Ok(w) = built else { return };
            let wc = w.clone();
            w.on_window_event(move |e| {
                // Clicking elsewhere closes it, but not the moment it opens.
                if let tauri::WindowEvent::Focused(false) = e
                    && types::now_ms() - FIX_SHOWN_AT.load(Ordering::SeqCst) > 500
                {
                    let _ = wc.hide();
                }
            });
            w
        }
    };
    if let Some((x, y, ww, wh, scale)) = work_area_at_cursor(app) {
        let (cx, cy) = win::cursor();
        let (pw, ph) = ((FIX_W * scale).round(), (FIX_H * scale).round());
        let left = (cx as f64 + 12.0 * scale).clamp(x, (x + ww - pw).max(x));
        let top = (cy as f64 + 18.0 * scale).clamp(y, (y + wh - ph).max(y));
        let _ = w.set_size(PhysicalSize::new(pw as u32, ph as u32));
        let _ = w.set_position(PhysicalPosition::new(left as i32, top as i32));
    }
    FIX_SHOWN_AT.store(types::now_ms(), Ordering::SeqCst);
    let _ = w.show();
    let _ = w.set_focus();
    let _ = w.emit("fix:open", view);
}

const REVIEW_W: f64 = 440.0;
const REVIEW_H: f64 = 300.0;
/// The Ask card: a question, an answer and its sources.
const ASK_H: f64 = 400.0;

/// What the "ask first" window shows: `{id, text, app}`.
static REVIEW_VIEW: Mutex<Option<Value>> = Mutex::new(None);

/// Opens the "ask first" window near the cursor with this text, or closes it.
/// It stays until it is answered: clicking elsewhere does not drop the words.
fn show_review(app: &AppHandle, view: Option<Value>) {
    let same = {
        let mut old = REVIEW_VIEW.lock().unwrap();
        let same = matches!((&*old, &view), (Some(o), Some(n)) if o.get("id") == n.get("id"));
        *old = view.clone();
        same
    };
    let Some(view) = view else {
        if let Some(w) = app.get_webview_window("review") {
            let _ = w.hide();
        }
        return;
    };
    let w = match app.get_webview_window("review") {
        Some(w) => w,
        None => {
            let built = WebviewWindowBuilder::new(
                app,
                "review",
                WebviewUrl::App("review/index.html".into()),
            )
            .title(window_title(app, "review"))
            .inner_size(REVIEW_W, REVIEW_H)
            .decorations(false)
            .resizable(false)
            .maximizable(false)
            .minimizable(false)
            .skip_taskbar(true)
            .always_on_top(true)
            .visible(false)
            .build();
            let Ok(w) = built else { return };
            w
        }
    };
    // The Ask card's answer arrives in the window already open: it stays put.
    if same && w.is_visible().unwrap_or(false) {
        let _ = w.emit("review:open", view);
        return;
    }
    if let Some((x, y, ww, wh, scale)) = work_area_at_cursor(app) {
        let (cx, cy) = win::cursor();
        let height = if view.get("kind").and_then(Value::as_str) == Some("ask") {
            ASK_H
        } else {
            REVIEW_H
        };
        let (pw, ph) = ((REVIEW_W * scale).round(), (height * scale).round());
        let left = (cx as f64 + 12.0 * scale).clamp(x, (x + ww - pw).max(x));
        let top = (cy as f64 + 18.0 * scale).clamp(y, (y + wh - ph).max(y));
        let _ = w.set_size(PhysicalSize::new(pw as u32, ph as u32));
        let _ = w.set_position(PhysicalPosition::new(left as i32, top as i32));
    }
    let _ = w.show();
    let _ = w.set_focus();
    let _ = w.emit("review:open", view);
}

#[tauri::command]
async fn review_state(window: WebviewWindow) -> CmdResult<Value> {
    guard(&window, &["review"])?;
    Ok(REVIEW_VIEW.lock().unwrap().clone().unwrap_or(Value::Null))
}

#[tauri::command]
async fn review_answer(
    app: AppHandle,
    window: WebviewWindow,
    id: u64,
    action: String,
    text: String,
) -> CmdResult<bool> {
    guard(&window, &["review"])?;
    let answer = Review::from_action(&action, &text).ok_or("unknown action")?;
    // Out of the way first, so the app it came from is in front again.
    let _ = window.hide();
    *REVIEW_VIEW.lock().unwrap() = None;
    Ok(state(&app).controller.answer_review(id, answer))
}

/// Reads the Ask card's answer aloud: Gemini speech, played by the window.
/// Returns base64 16-bit mono PCM and its sample rate.
#[tauri::command]
async fn review_speak(app: AppHandle, window: WebviewWindow, text: String) -> CmdResult<Value> {
    guard(&window, &["review"])?;
    let key = state(&app).store.lock().unwrap().api_key().to_string();
    let text: String = text.chars().take(4000).collect();
    match gemini::speak(&key, &text, &gemini::Cancel::default()).await {
        Ok((pcm, rate)) => Ok(json!({ "ok": true, "pcm": pcm, "rate": rate })),
        Err(e) => Ok(json!({ "ok": false, "error": e.message })),
    }
}

/// Opens one of the Ask card's sources in the browser. Only an address the
/// card is showing can be opened.
#[tauri::command]
async fn review_open(window: WebviewWindow, url: String) -> CmdResult<bool> {
    guard(&window, &["review"])?;
    let listed = REVIEW_VIEW
        .lock()
        .unwrap()
        .as_ref()
        .and_then(|v| v.get("sources").and_then(Value::as_array).cloned())
        .unwrap_or_default()
        .iter()
        .any(|s| s.get("url").and_then(Value::as_str) == Some(url.as_str()));
    if listed && url.starts_with("https://") {
        win::open_url(&url);
    }
    Ok(listed)
}

#[tauri::command]
async fn fixlast_state(window: WebviewWindow) -> CmdResult<Value> {
    guard(&window, &["fixlast"])?;
    Ok(FIX_VIEW.lock().unwrap().clone().unwrap_or(Value::Null))
}

#[tauri::command]
async fn fixlast_apply(
    app: AppHandle,
    window: WebviewWindow,
    action: String,
    text: String,
) -> CmdResult<Value> {
    guard(&window, &["fixlast"])?;
    // Out of the way first, so the app it came from is in front again.
    let _ = window.hide();
    let c = state(&app).controller.clone();
    let out = c.fix_apply(&action, &text).await;
    if out["learned"].as_array().is_some_and(|l| !l.is_empty()) {
        let s = state(&app).store.lock().unwrap().settings().clone();
        send_app(
            &app,
            "settings",
            serde_json::to_value(&s).unwrap_or_default(),
        );
    }
    if out["ok"] != json!(true) {
        Ui::flash(
            &TauriUi,
            "error",
            out["error"].as_str().unwrap_or("Could not fix that"),
        );
    }
    Ok(out)
}

/// "Doesn't work in this app?": a new GitHub issue about the app, filled in
/// with its file name and versions only.
#[tauri::command]
async fn fixlast_report(app: AppHandle, window: WebviewWindow) -> CmdResult<()> {
    guard(&window, &["fixlast"])?;
    let _ = window.hide();
    if let Some(url) = state(&app).controller.report_app_url() {
        win::open_url(&url);
    }
    Ok(())
}

#[tauri::command]
async fn fixlast_close(window: WebviewWindow) -> CmdResult<()> {
    guard(&window, &["fixlast"])?;
    let _ = window.hide();
    Ok(())
}

fn floating(app: &AppHandle, label: &str, page: &str, w: f64, h: f64) -> Option<WebviewWindow> {
    let win = WebviewWindowBuilder::new(app, label, WebviewUrl::App(page.into()))
        .inner_size(w, h)
        .decorations(false)
        .transparent(true)
        .shadow(false)
        .resizable(false)
        .maximizable(false)
        .minimizable(false)
        .skip_taskbar(true)
        .always_on_top(true)
        .focused(false)
        .focusable(false)
        .visible(false)
        .build()
        .ok()?;
    win::make_no_activate(win::hwnd_of(&win));
    Some(win)
}

/// Work area (physical pixels) of the monitor under the mouse.
fn work_area_at_cursor(app: &AppHandle) -> Option<(f64, f64, f64, f64, f64)> {
    let (x, y) = win::cursor();
    let m = app
        .monitor_from_point(x as f64, y as f64)
        .ok()
        .flatten()
        .or_else(|| app.primary_monitor().ok().flatten())?;
    let wa = m.work_area();
    Some((
        wa.position.x as f64,
        wa.position.y as f64,
        wa.size.width as f64,
        wa.size.height as f64,
        m.scale_factor(),
    ))
}

/// A copy of the tray icon, taken without keeping the lock. Tray calls made
/// off the main thread wait for the main thread, and the main thread also
/// takes this lock (in refresh_tray), so holding it across a tray call can
/// freeze the whole app: the pill stops moving and nothing responds.
fn tray_icon() -> Option<TrayIcon> {
    shared().tray.lock().unwrap().clone()
}

fn set_tray_recording(rec: bool) {
    let sh = shared();
    if sh.recording_icon.swap(rec, Ordering::SeqCst) == rec {
        return;
    }
    if let Some(t) = tray_icon() {
        let bytes: &[u8] = if rec {
            include_bytes!("../../assets/tray-rec@2x.png")
        } else {
            include_bytes!("../../assets/tray@2x.png")
        };
        if let Ok(img) = tauri::image::Image::from_bytes(bytes) {
            let _ = t.set_icon(Some(img));
        }
    }
}

struct TauriUi;

impl TauriUi {
    fn overlay() -> Option<WebviewWindow> {
        shared().app.get_webview_window("overlay")
    }
}

impl Ui for TauriUi {
    fn show(&self) {
        let sh = shared();
        sh.overlay_gen.fetch_add(1, Ordering::SeqCst);
        let Some(w) = Self::overlay() else { return };
        if let Some((x, y, ww, wh, scale)) = work_area_at_cursor(&sh.app) {
            let look = sh.pill.lock().unwrap().clone();
            // A bigger pill gets a bigger window, so it still fits.
            let k = scale * pill::scale(&look);
            let (pw, ph) = (OVERLAY_W * k, OVERLAY_H * k);
            let _ = w.set_size(PhysicalSize::new(pw.round() as u32, ph.round() as u32));
            let top = if look.position == "top" {
                y + 8.0 * scale
            } else {
                y + wh - ph - 8.0 * scale
            };
            let _ = w.set_position(PhysicalPosition::new(
                (x + (ww - pw) / 2.0).round() as i32,
                top.round() as i32,
            ));
        }
        if !sh.overlay_visible.swap(true, Ordering::SeqCst) {
            win::show_no_activate(win::hwnd_of(&w));
        }
        set_tray_recording(true);
    }
    fn hide(&self) {
        let sh = shared();
        let g = sh.overlay_gen.fetch_add(1, Ordering::SeqCst) + 1;
        self.send("ov:state", json!({ "state": "hidden" }));
        set_tray_recording(false);
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(Duration::from_millis(220)).await;
            let sh = shared();
            if sh.overlay_gen.load(Ordering::SeqCst) == g
                && let Some(w) = TauriUi::overlay()
            {
                let _ = w.hide();
                sh.overlay_visible.store(false, Ordering::SeqCst);
            }
        });
    }
    fn send(&self, event: &str, payload: Value) {
        let _ = shared().app.emit_to("overlay", event, payload);
    }
    fn flash(&self, kind: &str, message: &str) {
        self.show();
        self.send("ov:state", json!({ "state": kind, "message": message }));
        let ms = match kind {
            "done" => 650,
            "info" => 1600,
            "warning" => 3500,
            "error" => 4500,
            _ => 1500,
        };
        let g = shared().overlay_gen.load(Ordering::SeqCst);
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(Duration::from_millis(ms)).await;
            if shared().overlay_gen.load(Ordering::SeqCst) == g {
                TauriUi.hide();
            }
        });
    }
    fn review(&self, view: Option<Value>) {
        show_review(&shared().app, view);
    }
    fn event(&self, e: UiEvent) {
        let app = &shared().app;
        match e {
            UiEvent::History => {
                send_app(app, "history", Value::Null);
                refresh_tray(app);
            }
            UiEvent::Status(s) => {
                send_app(app, "status", json!(s));
                refresh_tray(app);
            }
            UiEvent::NeedKey => {
                open_app_window(app, true);
                send_app(app, "navigate", json!("settings"));
            }
            UiEvent::Failed {
                entry,
                message,
                partial,
                can_retry,
            } => {
                let retry_id = entry.filter(|_| can_retry).map(|e| e.id);
                show_problem(app, &message, partial, retry_id);
            }
        }
    }
}

// ---------- problems ----------

/// Shows a dictation that failed, or went in without cleanup, in the pill,
/// with Retry when its recording was kept. A newer recording is never
/// covered; the dictation is in History either way.
fn show_problem(app: &AppHandle, message: &str, partial: bool, retry_id: Option<String>) {
    if state(app).controller.is_recording() {
        return;
    }
    let (kind, title) = if partial {
        ("warning", "Typed without cleanup")
    } else {
        ("error", "Dictation didn’t go through")
    };
    TauriUi.show();
    TauriUi.send(
        "ov:state",
        json!({ "state": kind, "message": title, "detail": message, "retryId": retry_id }),
    );
    hide_overlay_after(if retry_id.is_some() { 12000 } else { 6000 });
}

/// Hides the pill after `ms` unless something else has shown it since.
fn hide_overlay_after(ms: u64) {
    let g = shared().overlay_gen.load(Ordering::SeqCst);
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_millis(ms)).await;
        if shared().overlay_gen.load(Ordering::SeqCst) == g {
            TauriUi.hide();
        }
    });
}

/// The app language chosen in Settings.
fn ui_language(app: &AppHandle) -> String {
    state(app)
        .store
        .lock()
        .unwrap()
        .settings()
        .ui_language
        .clone()
}

/// A window's title in the app language.
fn window_title(app: &AppHandle, label: &str) -> String {
    let lang = state(app)
        .store
        .lock()
        .unwrap()
        .settings()
        .ui_language
        .clone();
    let t = |text: &str| i18n::tr(&lang, text);
    match label {
        "setup" => t("Set up Vocalis"),
        "fixlast" => t("Fix last"),
        "review" => t("Check before it goes in"),
        _ => "Vocalis".to_string(),
    }
}

// ---------- tray ----------

fn tray_menu(app: &AppHandle) -> tauri::Result<Menu<tauri::Wry>> {
    let st = state(app);
    let s = st.store.lock().unwrap().settings().clone();
    let c = &st.controller;
    let lang = s.ui_language.as_str();
    let t = |text: &str| i18n::tr(lang, text);
    let label = i18n::tr_with(
        lang,
        "Dictate: hold {keys}",
        &[("keys", &hotkeys::combo_label(&s.hotkeys.dictate))],
    );
    let last_app = c.last_app_name();
    let report = match &last_app {
        Some(name) => i18n::tr_with(lang, "Doesn't work in {app}? Report it…", &[("app", name)]),
        None => t("Report an app that doesn't work…"),
    };
    let menu = Menu::with_items(
        app,
        &[
            &MenuItem::with_id(app, "open", t("Open Vocalis"), true, None::<&str>)?,
            &PredefinedMenuItem::separator(app)?,
            &MenuItem::with_id(app, "hint", label, false, None::<&str>)?,
            &MenuItem::with_id(
                app,
                "handsfree",
                t("Start hands-free dictation"),
                !s.paused,
                None::<&str>,
            )?,
            &MenuItem::with_id(
                app,
                "retry",
                t("Retry last dictation"),
                c.has_last_audio(),
                None::<&str>,
            )?,
            &MenuItem::with_id(
                app,
                "paste",
                t("Paste last result"),
                !c.last_text().is_empty(),
                None::<&str>,
            )?,
            &MenuItem::with_id(
                app,
                "copy",
                t("Copy last result"),
                !c.last_text().is_empty(),
                None::<&str>,
            )?,
            &MenuItem::with_id(app, "voice", t("Voice check…"), true, None::<&str>)?,
            &MenuItem::with_id(app, "report", report, last_app.is_some(), None::<&str>)?,
            &PredefinedMenuItem::separator(app)?,
            &CheckMenuItem::with_id(
                app,
                "incognito",
                t("Incognito: keep nothing"),
                true,
                st.store.lock().unwrap().incognito(),
                None::<&str>,
            )?,
            &MenuItem::with_id(
                app,
                "pause",
                if s.paused {
                    t("Resume Vocalis")
                } else {
                    t("Pause Vocalis")
                },
                true,
                None::<&str>,
            )?,
            &MenuItem::with_id(app, "quit", t("Quit Vocalis"), true, None::<&str>)?,
        ],
    )?;
    // An update that waits for the person (automatic updates are off).
    if let Some(v) = update::offer() {
        menu.insert(
            &MenuItem::with_id(
                app,
                "update",
                i18n::tr_with(lang, "Update to {v}", &[("v", &v)]),
                true,
                None::<&str>,
            )?,
            0,
        )?;
        menu.insert(&PredefinedMenuItem::separator(app)?, 1)?;
    }
    Ok(menu)
}

fn refresh_tray(app: &AppHandle) {
    let app2 = app.clone();
    let _ = app.run_on_main_thread(move || {
        if let Ok(menu) = tray_menu(&app2)
            && let Some(t) = tray_icon()
        {
            let _ = t.set_menu(Some(menu));
        }
    });
}

fn on_menu(app: &AppHandle, id: &str) {
    let st = state(app);
    let c = st.controller.clone();
    match id {
        "open" => {
            open_app_window(app, true);
        }
        "handsfree" => c.spawn(|c| async move { c.toggle_hands_free().await }),
        "retry" => c.spawn(|c| async move { c.retry_last().await }),
        "paste" => c.spawn(|c| async move { c.paste_last().await }),
        "copy" => {
            win::set_clipboard_text(&c.last_text());
        }
        "voice" => open_setup_window(app),
        "report" => {
            if let Some(url) = c.report_app_url() {
                win::open_url(&url);
            }
        }
        "pause" => {
            let paused = st.store.lock().unwrap().settings().paused;
            set_paused(app, !paused);
        }
        "incognito" => {
            let on = st.store.lock().unwrap().incognito();
            set_incognito(app, !on);
        }
        "quit" => quit(app),
        "update" => update::install_now(app),
        _ => {}
    }
}

fn set_paused(app: &AppHandle, paused: bool) {
    let st = state(app);
    let s = st
        .store
        .lock()
        .unwrap()
        .update_settings(&json!({ "paused": paused }));
    if let Some(h) = &st.hotkeys {
        h.set_enabled(!paused);
    }
    send_app(
        app,
        "settings",
        serde_json::to_value(&s).unwrap_or_default(),
    );
    refresh_tray(app);
}

/// Incognito until Vocalis quits: no History, recordings, stats or
/// learning. The open pages and the tray show it.
fn set_incognito(app: &AppHandle, on: bool) {
    state(app).controller.set_incognito(on);
    send_app(app, "incognito", json!(on));
    refresh_tray(app);
}

#[tauri::command]
async fn incognito(app: AppHandle, window: WebviewWindow, on: Option<bool>) -> CmdResult<bool> {
    guard(&window, &["app"])?;
    if let Some(on) = on {
        set_incognito(&app, on);
    }
    Ok(state(&app).store.lock().unwrap().incognito())
}

fn quit(app: &AppHandle) {
    before_exit(app);
    app.exit(0);
}

/// Stops any dictation, releases the keyboard hook and saves everything.
fn before_exit(app: &AppHandle) {
    let st = state(app);
    st.controller.cancel(true);
    if let Some(h) = &st.hotkeys {
        h.shutdown();
    }
    st.store.lock().unwrap().flush();
    if let Some(server) = st.local_api.lock().unwrap().take() {
        server.stop();
    }
}

// ---------- commands ----------

type CmdResult<T> = Result<T, String>;

/// How long History stays open after Windows Hello, while the window is open.
const HISTORY_UNLOCK_MS: i64 = 15 * 60 * 1000;

/// Ok when History may be read: no lock, or unlocked a moment ago.
fn history_guard(app: &AppHandle) -> CmdResult<()> {
    let st = state(app);
    if !st.store.lock().unwrap().settings().history_lock {
        return Ok(());
    }
    let at = st.history_unlocked.load(Ordering::SeqCst);
    if at > 0 && now_ms() - at < HISTORY_UNLOCK_MS {
        Ok(())
    } else {
        Err("History is locked".into())
    }
}

/// Asks for Windows Hello and opens History for a while. With `check`
/// only says whether Windows Hello can be used, to turn the lock on.
#[tauri::command]
async fn history_unlock(
    app: AppHandle,
    window: WebviewWindow,
    check: Option<bool>,
) -> CmdResult<Value> {
    guard(&window, &["app"])?;
    if let Some(why) = tokio::task::spawn_blocking(hello::unavailable)
        .await
        .map_err(|e| e.to_string())?
    {
        return Ok(json!({ "ok": false, "error": why }));
    }
    if check == Some(true) {
        return Ok(json!({ "ok": true }));
    }
    if state(&app).hello_asking.swap(true, Ordering::SeqCst) {
        return Ok(json!({ "ok": false, "error": "Windows Hello is busy. Try again" }));
    }
    // Windows shows the prompt only over a window on screen: a minimized
    // owner would leave it waiting unseen.
    let _ = window.unminimize();
    let _ = window.show();
    let _ = window.set_focus();
    let owner = win::hwnd_of(&window) as isize;
    let message = i18n::tr(&ui_language(&app), "Unlock History in Vocalis");
    let verified = tokio::task::spawn_blocking(move || hello::verify(owner, &message)).await;
    state(&app).hello_asking.store(false, Ordering::SeqCst);
    let verified = verified.map_err(|e| e.to_string())?;
    Ok(match verified {
        Ok(()) => {
            state(&app)
                .history_unlocked
                .store(now_ms(), Ordering::SeqCst);
            json!({ "ok": true })
        }
        Err(why) => json!({ "ok": false, "error": why }),
    })
}

fn guard(w: &WebviewWindow, allowed: &[&str]) -> CmdResult<()> {
    if allowed.contains(&w.label()) {
        Ok(())
    } else {
        Err("blocked".into())
    }
}

fn app_state_json(app: &AppHandle) -> Value {
    let st = state(app);
    let store = st.store.lock().unwrap();
    json!({
        "settings": store.settings(),
        "hasKey": !store.api_key().is_empty(),
        "keyHint": store.key_hint(),
        "keys": keys_json(&store),
        "providerKeys": store.provider_key_hints(),
        "encryption": store.encryption(),
        "stats": store.stats(),
        "status": st.controller.status(),
        "version": app.package_info().version.to_string(),
        "failedCount": store.failed_count(),
        "incognito": store.incognito(),
        "update": update::status(),
        "dataDir": st.data_dir.to_string_lossy(),
        "localApi": local_api_json(&st),
        "uiLanguages": i18n::LANGUAGES.iter().map(|(code, _, name)| json!([code, name])).collect::<Vec<_>>(),
    })
}

/// Whether local access is running, and how to call it from this install.
fn local_api_json(st: &AppState) -> Value {
    let exe = std::env::current_exe().unwrap_or_default();
    let cmd = exe.with_file_name("vocalis.cmd");
    json!({
        "running": st.local_api.lock().unwrap().is_some(),
        "exe": exe.to_string_lossy(),
        "cmd": if cmd.exists() { json!(cmd.to_string_lossy()) } else { Value::Null },
    })
}

#[tauri::command]
async fn app_state(app: AppHandle, window: WebviewWindow) -> CmdResult<Value> {
    guard(&window, &["app"])?;
    Ok(app_state_json(&app))
}

/// The shortcuts of the Modes that are on, for the keyboard hook.
fn mode_shortcuts(s: &Settings) -> Vec<(String, Vec<String>)> {
    s.modes
        .iter()
        .filter(|m| m.on && !m.shortcut.is_empty())
        .map(|m| (m.id.clone(), m.shortcut.clone()))
        .collect()
}

#[tauri::command]
async fn save_settings(
    app: AppHandle,
    window: WebviewWindow,
    partial: Value,
) -> CmdResult<Settings> {
    guard(&window, &["app", "setup"])?;
    let st = state(&app);
    // Only an unlocked History lets the lock be turned off.
    let mut partial = partial;
    if partial.get("historyLock") == Some(&json!(false))
        && history_guard(&app).is_err()
        && let Some(o) = partial.as_object_mut()
    {
        o.remove("historyLock");
    }
    let lang_before = st.store.lock().unwrap().settings().ui_language.clone();
    let s = st.store.lock().unwrap().update_settings(&partial);
    if s.ui_language != lang_before {
        // The other windows draw their text once; open them again in the
        // new language. The main window redraws itself.
        for (label, w) in app.webview_windows() {
            if label != window.label() {
                let _ = w.eval("location.reload()");
            }
            let _ = w.set_title(&window_title(&app, &label));
        }
    }
    if let Some(h) = &st.hotkeys {
        h.set_enabled(!s.paused);
        h.set_toggle(s.toggle_mode);
        h.set_combos(s.hotkeys.clone());
        h.set_mode_combos(&mode_shortcuts(&s));
    }
    if partial.get("pill").is_some() {
        let look = pill::resolve(&s.pill);
        *shared().pill.lock().unwrap() = look.clone();
        let _ = app.emit_to("overlay", "ov:look", &look);
    }
    if partial.get("localApi").is_some() {
        apply_local_api(&app, s.local_api).await;
    }
    if partial.get("launchAtLogin").is_some() {
        let (a, on) = (app.clone(), s.launch_at_login);
        let _ = tauri::async_runtime::spawn_blocking(move || apply_startup(&a, on)).await;
    }
    refresh_tray(&app);
    if window.label() != "app" {
        send_app(
            &app,
            "settings",
            serde_json::to_value(&s).unwrap_or_default(),
        );
    }
    Ok(s)
}

/// The interface text in the chosen language, for any of our windows.
#[tauri::command]
fn ui_strings(app: AppHandle) -> Value {
    let lang = state(&app)
        .store
        .lock()
        .unwrap()
        .settings()
        .ui_language
        .clone();
    json!({ "lang": lang, "strings": i18n::table(&lang) })
}

#[tauri::command]
async fn set_key(
    app: AppHandle,
    window: WebviewWindow,
    key: String,
    extra: Option<bool>,
) -> CmdResult<Value> {
    guard(&window, &["app", "setup"])?;
    let k = key.trim().to_string();
    if k.len() < 20 || k.len() > 200 || k.chars().any(char::is_whitespace) {
        return Ok(json!({ "ok": false, "error": "That does not look like a Gemini API key" }));
    }
    match gemini::list_models(&k).await {
        Ok((text, live)) => {
            let st = state(&app);
            let mut s = st.store.lock().unwrap();
            if extra == Some(true) && s.key_count() > 0 {
                if s.key_count() >= store::MAX_KEYS {
                    return Ok(
                        json!({ "ok": false, "error": format!("Vocalis keeps up to {n} keys", n = store::MAX_KEYS) }),
                    );
                }
                if !s.add_api_key(k) {
                    return Ok(json!({ "ok": false, "error": "That key is already saved" }));
                }
            } else {
                s.set_api_key(k);
            }
            Ok(
                json!({ "ok": true, "keyHint": s.key_hint(), "keys": keys_json(&s), "models": { "text": text, "live": live } }),
            )
        }
        Err(e) => Ok(json!({ "ok": false, "error": e.message })),
    }
}

fn keys_json(s: &store::Store) -> Value {
    json!(
        s.key_hints()
            .into_iter()
            .map(|(hint, active)| json!({ "hint": hint, "active": active }))
            .collect::<Vec<_>>()
    )
}

#[tauri::command]
async fn remove_key(app: AppHandle, window: WebviewWindow, index: usize) -> CmdResult<Value> {
    guard(&window, &["app"])?;
    let st = state(&app);
    let mut s = st.store.lock().unwrap();
    s.remove_api_key(index);
    Ok(json!({ "hasKey": s.key_count() > 0, "keyHint": s.key_hint(), "keys": keys_json(&s) }))
}

#[tauri::command]
async fn clear_key(app: AppHandle, window: WebviewWindow) -> CmdResult<bool> {
    guard(&window, &["app"])?;
    state(&app).store.lock().unwrap().clear_api_key();
    Ok(true)
}

/// The model set when OpenRouter is chosen by signing in: small, cheap and
/// able to tidy text in many languages. The person can change it.
const OPENROUTER_MODEL: &str = "openai/gpt-4o-mini";

/// Signs in to OpenRouter in the browser and saves the key it gives, with
/// OpenRouter as the writing provider.
#[tauri::command]
async fn openrouter_login(app: AppHandle, window: WebviewWindow) -> CmdResult<Value> {
    guard(&window, &["app"])?;
    let key = match oauth::openrouter(win::open_url).await {
        Ok(k) => k,
        Err(e) => return Ok(json!({ "ok": false, "error": e })),
    };
    let st = state(&app);
    let hints = {
        let mut s = st.store.lock().unwrap();
        let cfg = s.settings();
        let mut partial = json!({ "provider": "openai", "openaiBaseUrl": oauth::OPENROUTER_BASE });
        if cfg.openai_base_url != oauth::OPENROUTER_BASE || cfg.openai_model.trim().is_empty() {
            partial["openaiModel"] = json!(OPENROUTER_MODEL);
        }
        // The address first: changing it removes a key saved for another server.
        s.update_settings(&partial);
        s.set_provider_key("openai", key);
        s.provider_key_hints()
    };
    send_settings(&app);
    Ok(json!({ "ok": true, "providerKeys": hints }))
}

#[tauri::command]
async fn openrouter_cancel(window: WebviewWindow) -> CmdResult<()> {
    guard(&window, &["app"])?;
    oauth::cancel();
    Ok(())
}

/// The clipboard text when it has the shape of `provider`'s key ("gemini",
/// "openai" or "anthropic"), else null: anything else on the clipboard never
/// reaches the page.
#[tauri::command]
async fn key_on_clipboard(window: WebviewWindow, provider: String) -> CmdResult<Option<String>> {
    guard(&window, &["app", "setup"])?;
    let text = tauri::async_runtime::spawn_blocking(input::clipboard_text)
        .await
        .unwrap_or_default();
    Ok(oauth::key_shape(&provider, &text))
}

/// Saves the key for another provider ("openai" or "anthropic") after a
/// quick check that the server accepts it. A server that answers but has no
/// model list (some local ones) still gets the key saved.
#[tauri::command]
async fn set_provider_key(
    app: AppHandle,
    window: WebviewWindow,
    provider: String,
    key: String,
) -> CmdResult<Value> {
    guard(&window, &["app"])?;
    let k = key.trim().to_string();
    if k.is_empty() || k.len() > 300 || k.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Ok(json!({ "ok": false, "error": "That does not look like an API key" }));
    }
    let settings = state(&app).store.lock().unwrap().settings().clone();
    let p = providers::of(&settings, &provider, k.clone()).ok_or("blocked")?;
    let models = match providers::list_models(&p).await {
        Ok(m) => m,
        Err(e)
            if matches!(
                e.kind,
                gemini::Kind::Auth | gemini::Kind::Network | gemini::Kind::Timeout
            ) =>
        {
            return Ok(json!({ "ok": false, "error": e.message }));
        }
        Err(_) => vec![],
    };
    let st = state(&app);
    let mut s = st.store.lock().unwrap();
    s.set_provider_key(&provider, k);
    Ok(json!({ "ok": true, "providerKeys": s.provider_key_hints(), "models": models }))
}

#[tauri::command]
async fn remove_provider_key(
    app: AppHandle,
    window: WebviewWindow,
    provider: String,
) -> CmdResult<Value> {
    guard(&window, &["app"])?;
    let st = state(&app);
    let mut s = st.store.lock().unwrap();
    if !s.set_provider_key(&provider, String::new()) {
        return Err("blocked".into());
    }
    Ok(json!({ "providerKeys": s.provider_key_hints() }))
}

/// Quality Lab: what a run would use and cost, to show before consent.
#[tauri::command]
async fn lab_plan(app: AppHandle, window: WebviewWindow) -> CmdResult<Value> {
    guard(&window, &["app"])?;
    history_guard(&app)?;
    let st = state(&app);
    let mut plan = st.controller.lab_plan();
    plan["keepAudio"] = json!(st.store.lock().unwrap().settings().keep_audio);
    Ok(plan)
}

/// Quality Lab: runs the engines again over the corrected dictations. The
/// recordings go to the AI provider, so the page must pass `consent`.
#[tauri::command]
async fn lab_run(app: AppHandle, window: WebviewWindow, consent: bool) -> CmdResult<Value> {
    guard(&window, &["app"])?;
    history_guard(&app)?;
    let c = state(&app).controller.clone();
    let a = app.clone();
    Ok(c.lab_run(consent, move |done, total| {
        send_app(&a, "labprogress", json!({ "done": done, "total": total }));
    })
    .await)
}

#[tauri::command]
async fn lab_stop(app: AppHandle, window: WebviewWindow) -> CmdResult<()> {
    guard(&window, &["app"])?;
    state(&app).controller.lab_stop();
    Ok(())
}

/// History: what running one dictation again would cost.
#[tauri::command]
async fn history_rerun_plan(app: AppHandle, window: WebviewWindow, id: String) -> CmdResult<Value> {
    guard(&window, &["app"])?;
    history_guard(&app)?;
    Ok(state(&app).controller.rerun_plan(&id))
}

/// History: runs one dictation again with another style or model, to
/// compare. Nothing is typed or saved; the page must pass `consent`.
#[tauri::command]
async fn history_rerun(
    app: AppHandle,
    window: WebviewWindow,
    id: String,
    style: String,
    model: String,
    consent: bool,
) -> CmdResult<Value> {
    guard(&window, &["app"])?;
    history_guard(&app)?;
    let c = state(&app).controller.clone();
    Ok(c.rerun_entry(&id, &style, &model, consent).await)
}

/// Model ids another provider offers, for the suggestions in Settings.
#[tauri::command]
async fn provider_models(
    app: AppHandle,
    window: WebviewWindow,
    provider: String,
) -> CmdResult<Value> {
    guard(&window, &["app"])?;
    let p = {
        let st = state(&app);
        let s = st.store.lock().unwrap();
        providers::of(
            s.settings(),
            &provider,
            s.provider_key(&provider).to_string(),
        )
        .ok_or("blocked")?
    };
    Ok(match providers::list_models(&p).await {
        Ok(models) => json!({ "ok": true, "models": models }),
        Err(e) => json!({ "ok": false, "error": e.message }),
    })
}

#[tauri::command]
async fn models(app: AppHandle, window: WebviewWindow) -> CmdResult<Value> {
    guard(&window, &["app"])?;
    let key = state(&app).store.lock().unwrap().api_key().to_string();
    Ok(match gemini::list_models(&key).await {
        Ok((text, live)) => json!({ "ok": true, "text": text, "live": live }),
        Err(e) => json!({ "ok": false, "error": e.message }),
    })
}

#[tauri::command]
async fn history(
    app: AppHandle,
    window: WebviewWindow,
    q: String,
    pinned: Option<bool>,
) -> CmdResult<Vec<HistoryEntry>> {
    guard(&window, &["app"])?;
    history_guard(&app)?;
    Ok(state(&app)
        .store
        .lock()
        .unwrap()
        .query_history_pinned(&q, 300, pinned.unwrap_or(false)))
}

/// Pins or unpins a dictation: pinned ones are kept by "Keep history for".
#[tauri::command]
async fn history_pin(
    app: AppHandle,
    window: WebviewWindow,
    id: String,
    pinned: bool,
) -> CmdResult<bool> {
    guard(&window, &["app"])?;
    history_guard(&app)?;
    Ok(state(&app).store.lock().unwrap().set_pinned(&id, pinned))
}

/// Words per day for the last 30 days and the top apps. `offset_minutes`
/// is the page's local time minus UTC.
#[tauri::command]
async fn history_insights(
    app: AppHandle,
    window: WebviewWindow,
    offset_minutes: i64,
) -> CmdResult<Value> {
    guard(&window, &["app"])?;
    history_guard(&app)?;
    let offset = offset_minutes.clamp(-14 * 60, 14 * 60);
    Ok(state(&app)
        .store
        .lock()
        .unwrap()
        .insights(types::now_ms(), offset))
}

#[tauri::command]
async fn delete_history(app: AppHandle, window: WebviewWindow, id: String) -> CmdResult<bool> {
    guard(&window, &["app"])?;
    history_guard(&app)?;
    state(&app).store.lock().unwrap().delete_history(&id);
    Ok(true)
}

#[tauri::command]
async fn clear_history(app: AppHandle, window: WebviewWindow) -> CmdResult<bool> {
    guard(&window, &["app"])?;
    history_guard(&app)?;
    state(&app).store.lock().unwrap().clear_history();
    Ok(true)
}

/// The file the last export went to; the next one starts in its folder.
static LAST_EXPORT: Mutex<Option<std::path::PathBuf>> = Mutex::new(None);

/// Asks where to save the history (Save As, starting in the last folder
/// used, or Documents) and writes it there as Markdown or plain text.
/// Returns the path, or "" when the person cancels.
#[tauri::command]
async fn export_history(
    app: AppHandle,
    window: WebviewWindow,
    format: Option<String>,
) -> CmdResult<String> {
    guard(&window, &["app"])?;
    history_guard(&app)?;
    let format = match format.as_deref() {
        Some("json") => "json",
        Some("srt") => "srt",
        _ => "md",
    };
    let md = state(&app).store.lock().unwrap().history_export(format);
    let last = LAST_EXPORT.lock().unwrap().clone();
    let dir = match last.as_deref().and_then(|p| p.parent()) {
        Some(d) if d.is_dir() => d.to_path_buf(),
        _ => app.path().document_dir().map_err(|e| e.to_string())?,
    };
    let stamp = store::utc_minute(types::now_ms())
        .replace([' ', ':'], "-")
        .replace("-UTC", "");
    let name = format!("Vocalis history {stamp}.{format}");
    let filters: &'static [(&str, &str)] = match format {
        "json" => &[("JSON (*.json)", "*.json")],
        "srt" => &[("Subtitles (*.srt)", "*.srt")],
        _ => &[("Markdown (*.md)", "*.md"), ("Text (*.txt)", "*.txt")],
    };
    let owner = win::hwnd_of(&window) as isize;
    let title = i18n::tr(&ui_language(&app), "Export history");
    let picked =
        tokio::task::spawn_blocking(move || win::save_as(owner as _, &title, &dir, &name, filters))
            .await
            .map_err(|e| e.to_string())?;
    let Some(path) = picked else {
        return Ok(String::new());
    };
    std::fs::write(&path, md).map_err(|e| format!("Could not save the file: {e}"))?;
    let shown = path.display().to_string();
    *LAST_EXPORT.lock().unwrap() = Some(path);
    Ok(shown)
}

/// Shows the last exported file in Explorer.
#[tauri::command]
async fn show_export(window: WebviewWindow) -> CmdResult<()> {
    guard(&window, &["app"])?;
    if let Some(p) = LAST_EXPORT.lock().unwrap().as_deref() {
        win::reveal(p);
    }
    Ok(())
}

/// The recording of one dictation for playback: 16 kHz mono 16-bit PCM,
/// decrypted in memory and sent to the page as raw bytes. Nothing is written
/// to disk unencrypted.
#[tauri::command]
async fn history_audio(
    app: AppHandle,
    window: WebviewWindow,
    id: String,
) -> CmdResult<tauri::ipc::Response> {
    guard(&window, &["app"])?;
    history_guard(&app)?;
    let pcm = state(&app)
        .store
        .lock()
        .unwrap()
        .load_audio(&id)
        .ok_or_else(|| "The recording for this dictation was not kept".to_string())?;
    Ok(tauri::ipc::Response::new(pcm))
}

#[tauri::command]
async fn retry_history(app: AppHandle, window: WebviewWindow, id: String) -> CmdResult<Value> {
    guard(&window, &["app"])?;
    history_guard(&app)?;
    // Step aside so focus returns to the app the person was typing in.
    let _ = window.minimize();
    tokio::time::sleep(Duration::from_millis(350)).await;
    let c = state(&app).controller.clone();
    Ok(c.retry_entry(&id).await)
}

/// The person fixed a dictation: save the fix and remember the word
/// corrections so the same mistakes are fixed automatically next time.
#[tauri::command]
async fn edit_history(
    app: AppHandle,
    window: WebviewWindow,
    id: String,
    text: String,
) -> CmdResult<Value> {
    guard(&window, &["app"])?;
    history_guard(&app)?;
    let st = state(&app);
    let mut store = st.store.lock().unwrap();
    Ok(match controller::save_edit(&mut store, &id, &text) {
        Ok(learned) => json!({ "ok": true, "learned": learned, "settings": store.settings() }),
        Err(e) => json!({ "ok": false, "error": e }),
    })
}

#[tauri::command]
async fn copy_text(window: WebviewWindow, text: String) -> CmdResult<bool> {
    guard(&window, &["app"])?;
    Ok(text.len() < 200_000 && win::set_clipboard_text(&text))
}

#[tauri::command]
async fn record_hotkey(app: AppHandle, window: WebviewWindow) -> CmdResult<Option<Vec<String>>> {
    guard(&window, &["app"])?;
    let h = state(&app).hotkeys.clone();
    Ok(match h {
        Some(h) => h.record(Duration::from_secs(10)).await,
        None => None,
    })
}

const EXTERNAL_HOSTS: [&str; 5] = [
    "aistudio.google.com",
    "ai.google.dev",
    "platform.openai.com",
    "console.anthropic.com",
    "console.groq.com",
];

/// The project's own pages on GitHub and its contributors' profiles (About
/// links), and nothing else there.
fn is_project_page(rest: &str) -> bool {
    if let Some(path) = rest.strip_prefix("github.com/vocalis-labs/vocalis") {
        return (path.is_empty() || path.starts_with('/'))
            && !path.contains("..")
            && !path.contains('\\');
    }
    rest.strip_prefix("github.com/")
        .is_some_and(|login| people::valid_login(login) && people::is_known_login(login))
}

fn allowed_external(url: &str) -> bool {
    if url == "ms-settings:privacy-microphone" {
        return true;
    }
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    // No user info, no port, exactly one of our hosts.
    !host.contains('@')
        && !host.contains(':')
        && (EXTERNAL_HOSTS.contains(&host.to_ascii_lowercase().as_str()) || is_project_page(rest))
        && url.len() <= 500
        && !url.chars().any(|c| c.is_control() || c == ' ')
}

/// About: the creator and contributors, live from GitHub.
#[tauri::command]
async fn about_people(window: WebviewWindow) -> CmdResult<Value> {
    guard(&window, &["app"])?;
    Ok(people::load().await)
}

/// About > Open folder: the folder with settings, keys and history.
#[tauri::command]
async fn open_data_folder(app: AppHandle, window: WebviewWindow) -> CmdResult<()> {
    guard(&window, &["app"])?;
    // Opening a folder path shows it in Explorer.
    win::open_url(&state(&app).data_dir.to_string_lossy());
    Ok(())
}

#[tauri::command]
async fn update_check(app: AppHandle, window: WebviewWindow) -> CmdResult<()> {
    guard(&window, &["app"])?;
    update::check_now(&app);
    Ok(())
}

#[tauri::command]
async fn update_install(app: AppHandle, window: WebviewWindow) -> CmdResult<()> {
    guard(&window, &["app"])?;
    update::install_now(&app);
    Ok(())
}

#[tauri::command]
async fn open_external(window: WebviewWindow, url: String) -> CmdResult<()> {
    guard(&window, &["app", "setup"])?;
    if allowed_external(&url) {
        win::open_url(&url);
    }
    Ok(())
}

#[tauri::command]
async fn erase_all(app: AppHandle, window: WebviewWindow) -> CmdResult<bool> {
    guard(&window, &["app"])?;
    let lang = ui_language(&app);
    let ok = win::confirm(
        win::hwnd_of(&window),
        &i18n::tr(&lang, "Erase all data"),
        &i18n::tr(
            &lang,
            "Erase your API key, history, recordings, dictionary, snippets and settings?\n\nThis cannot be undone.",
        ),
    );
    if !ok {
        return Ok(false);
    }
    let st = state(&app);
    st.controller.cancel(true);
    st.controller.forget();
    {
        let mut s = st.store.lock().unwrap();
        s.erase_all();
        s.flush();
    }
    sync::stop();
    let _ = std::fs::remove_file(st.data_dir.join(SETUP_MARK));
    if let Some(h) = &st.hotkeys {
        h.set_enabled(true);
    }
    apply_startup(&app, false);
    refresh_tray(&app);
    Ok(true)
}

#[tauri::command]
async fn mics(window: WebviewWindow) -> CmdResult<Vec<String>> {
    guard(&window, &["app"])?;
    Ok(audio::list_inputs())
}

/// The microphones connected now, which are Bluetooth headsets, and which
/// one Vocalis would use at this moment.
#[tauri::command]
async fn mic_info(app: AppHandle, window: WebviewWindow) -> CmdResult<Value> {
    guard(&window, &["app"])?;
    let names = tokio::task::spawn_blocking(audio::list_inputs)
        .await
        .map_err(|e| e.to_string())?;
    let s = state(&app).store.lock().unwrap().settings().clone();
    let mut active = mics::pick(&s.mic_priority, &s.mic_device_id, &names);
    if active == "default" {
        active = audio::default_input_name().unwrap_or(active);
    }
    let list: Vec<Value> = names
        .iter()
        .map(|n| json!({ "name": n, "bluetooth": mics::is_bluetooth_headset(n) }))
        .collect();
    Ok(json!({ "mics": list, "active": active }))
}

static MIC_TESTING: AtomicBool = AtomicBool::new(false);

/// Listens to the microphone for a few seconds, sends the level to the page
/// as it goes, and says how it sounded. Nothing is kept or sent anywhere.
#[tauri::command]
async fn mic_test(app: AppHandle, window: WebviewWindow) -> CmdResult<Value> {
    guard(&window, &["app"])?;
    let st = state(&app);
    if st.controller.is_recording() || st.controller.busy() {
        return Ok(json!({ "ok": false, "error": "Finish dictating first" }));
    }
    if MIC_TESTING.swap(true, Ordering::SeqCst) {
        return Ok(json!({ "ok": false, "error": "Already listening" }));
    }
    let settings = st.store.lock().unwrap().settings().clone();
    let out = tokio::task::spawn_blocking(move || {
        let names = audio::list_inputs();
        let device = mics::pick(&settings.mic_priority, &settings.mic_device_id, &names);
        let shown = if device == "default" {
            audio::default_input_name().unwrap_or_default()
        } else {
            device.clone()
        };
        let a = app.clone();
        let seen = Arc::new(Mutex::new((0usize, 0usize)));
        let seen2 = seen.clone();
        let rec = open_mic(
            &device,
            Box::new(move |pcm: Vec<u8>| {
                let (c, t) = mics::count_clipped(&pcm);
                let mut g = seen2.lock().unwrap();
                g.0 += c;
                g.1 += t;
            }),
            Box::new(move |rms: f32| {
                let _ = a.emit_to(
                    "app",
                    "app:event",
                    json!({ "type": "miclevel", "data": rms }),
                );
            }),
            Box::new(|| {}),
        );
        let rec = match rec {
            Ok(r) => r,
            Err(e) => return json!({ "ok": false, "error": e }),
        };
        std::thread::sleep(Duration::from_secs(4));
        let peak = rec.stop();
        let (clipped, total) = *seen.lock().unwrap();
        json!({
            "ok": true,
            "device": shown,
            "bluetooth": mics::is_bluetooth_headset(&shown),
            "verdict": mics::verdict(peak, clipped, total),
        })
    })
    .await
    .map_err(|e| e.to_string());
    MIC_TESTING.store(false, Ordering::SeqCst);
    out
}

/// The Diagnostics page: four quick checks (when `run`) and the timing of
/// the last dictations. The only request is the list of Gemini models, which Settings already asks
/// for; nothing here carries text, app names or the key.
#[tauri::command]
async fn diagnostics(app: AppHandle, window: WebviewWindow, run: bool) -> CmdResult<Value> {
    guard(&window, &["app"])?;
    let st = state(&app);
    let mut out = if run {
        run_checks(&app).await
    } else {
        // Opening the page asks nothing from the network.
        diagnostics::timings_only(&st.controller.timings())
    };
    out["live"] = live_counts(&st.store.lock().unwrap());
    Ok(out)
}

/// Dictations that streamed to the live model and how many lost the
/// connection (counted from version 1.32.0 on).
fn live_counts(store: &store::Store) -> Value {
    let s = store.stats();
    json!({ "sessions": s.live_sessions, "drops": s.live_drops })
}

/// Runs the four checks; the model check asks Gemini for its list of models.
async fn run_checks(app: &AppHandle) -> Value {
    let st = state(app);
    let (key, has_key, text_model, live_model, mic) = {
        let s = st.store.lock().unwrap();
        let cfg = s.settings();
        (
            s.api_key().to_string(),
            s.key_count() > 0,
            cfg.text_model.clone(),
            cfg.live_model.clone(),
            cfg.mic_device_id.clone(),
        )
    };
    let hotkeys = st.hotkeys.clone();
    let hook =
        tauri::async_runtime::spawn_blocking(move || hotkeys.map(|h| (h.check_now(), h.health())));
    let mics = tauri::async_runtime::spawn_blocking(audio::list_inputs);
    let models = async {
        if has_key {
            gemini::list_models(&key).await
        } else {
            Err(gemini::GeminiError::new("No API key", gemini::Kind::Auth))
        }
    };
    let (models, hook, mics) = tokio::join!(models, hook, mics);
    let (check, health) = match hook.ok().flatten() {
        Some((c, h)) => (Some(c), Some(h)),
        None => (None, None),
    };
    diagnostics::report(
        [
            ("key", diagnostics::key_check(has_key, &models)),
            (
                "model",
                diagnostics::model_check(&models, &text_model, &live_model),
            ),
            (
                "mic",
                diagnostics::mic_check(&mics.unwrap_or_default(), &mic),
            ),
            ("hook", diagnostics::hook_check(check, health)),
        ],
        &st.controller.timings(),
    )
}

// ---------- backup and restore ----------

const BACKUP_FILTER: [(&str, &str); 1] =
    [("Vocalis backup (*.vocalis-backup)", "*.vocalis-backup")];

fn backup_error(e: backup::BackupError) -> Value {
    json!({ "ok": false, "error": e.message() })
}

fn documents(app: &AppHandle) -> PathBuf {
    app.path()
        .document_dir()
        .or_else(|_| app.path().home_dir())
        .unwrap_or_default()
}

/// Saves a backup protected by `password`. Nothing is written until the
/// person has picked where.
#[tauri::command]
async fn backup_save(
    app: AppHandle,
    window: WebviewWindow,
    password: String,
    with_history: bool,
) -> CmdResult<Value> {
    guard(&window, &["app"])?;
    history_guard(&app)?;
    let payload = backup::build(&state(&app).store.lock().unwrap(), with_history);
    let sealed = tokio::task::spawn_blocking(move || backup::seal(&payload, &password))
        .await
        .map_err(|e| e.to_string())?;
    let file = match sealed {
        Ok(f) => f,
        Err(e) => return Ok(backup_error(e)),
    };
    let dir = documents(&app);
    let stamp = store::utc_minute(types::now_ms())
        .replace([' ', ':'], "-")
        .replace("-UTC", "");
    let name = format!("Vocalis backup {stamp}.vocalis-backup");
    let owner = win::hwnd_of(&window) as isize;
    let title = i18n::tr(&ui_language(&app), "Save backup");
    let picked = tokio::task::spawn_blocking(move || {
        win::save_as(owner as _, &title, &dir, &name, &BACKUP_FILTER)
    })
    .await
    .map_err(|e| e.to_string())?;
    let Some(path) = picked else {
        return Ok(json!({ "ok": false, "cancelled": true }));
    };
    std::fs::write(&path, file).map_err(|e| format!("Could not save the file: {e}"))?;
    Ok(json!({ "ok": true, "path": path.display().to_string() }))
}

/// Step 1 of a restore: the person picks the file.
#[tauri::command]
async fn backup_choose(app: AppHandle, window: WebviewWindow) -> CmdResult<Value> {
    guard(&window, &["app"])?;
    let dir = documents(&app);
    let owner = win::hwnd_of(&window) as isize;
    let picked = tokio::task::spawn_blocking(move || {
        filedialog::open(owner as _, "Choose a backup", &dir, &BACKUP_FILTER)
    })
    .await
    .map_err(|e| e.to_string())?;
    let Some(path) = picked else {
        return Ok(json!({ "ok": false, "cancelled": true }));
    };
    match std::fs::metadata(&path) {
        Ok(m) if m.len() as usize <= backup::MAX_FILE => {}
        Ok(_) => return Ok(backup_error(backup::BackupError::TooBig)),
        Err(_) => return Ok(json!({ "ok": false, "error": "The file could not be read." })),
    }
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    backup::choose_file(path);
    Ok(json!({ "ok": true, "name": name }))
}

/// Step 2: the password opens it, and the page learns what is inside and
/// what it would do here. Nothing is changed yet.
#[tauri::command]
async fn backup_inspect(
    app: AppHandle,
    window: WebviewWindow,
    password: String,
) -> CmdResult<Value> {
    guard(&window, &["app"])?;
    let Some(path) = backup::chosen_file() else {
        return Ok(json!({ "ok": false, "error": "Choose the backup file first." }));
    };
    let opened = tokio::task::spawn_blocking(move || {
        let bytes = std::fs::read(&path).map_err(|_| "The file could not be read.")?;
        backup::open(&bytes, &password).map_err(|e| e.message())
    })
    .await
    .map_err(|e| e.to_string())?;
    let payload = match opened {
        Ok(p) => p,
        Err(e) => return Ok(json!({ "ok": false, "error": e })),
    };
    let plan = backup::plan(&state(&app).store.lock().unwrap(), &payload);
    backup::keep_opened(payload);
    Ok(json!({ "ok": true, "plan": plan }))
}

/// Step 3: restores only what the person ticked.
#[tauri::command]
async fn backup_restore(
    app: AppHandle,
    window: WebviewWindow,
    choices: backup::Choices,
) -> CmdResult<Value> {
    guard(&window, &["app"])?;
    let Some(payload) = backup::take_opened() else {
        return Ok(json!({ "ok": false, "error": "That took too long. Choose the file again." }));
    };
    let st = state(&app);
    let mut store = st.store.lock().unwrap();
    let done = backup::apply(&mut store, &payload, choices);
    let settings = store.settings().clone();
    drop(store);
    backup::forget();
    send_app(
        &app,
        "settings",
        serde_json::to_value(&settings).unwrap_or_default(),
    );
    Ok(json!({ "ok": true, "done": done }))
}

/// The voice macros, for the editor.
#[tauri::command]
async fn macros_get(app: AppHandle, window: WebviewWindow) -> CmdResult<Value> {
    guard(&window, &["app"])?;
    Ok(json!(state(&app).store.lock().unwrap().macros()))
}

/// Saves the macros built in the editor. The only way a macro is made.
#[tauri::command]
async fn macros_save(app: AppHandle, window: WebviewWindow, list: Value) -> CmdResult<Value> {
    guard(&window, &["app"])?;
    let list = match macros::clean(&list) {
        Ok(l) => l,
        Err(why) => return Ok(json!({ "ok": false, "error": why })),
    };
    if !state(&app).store.lock().unwrap().set_macros(list.clone()) {
        return Ok(
            json!({ "ok": false, "error": "Macros need Windows encryption, which is not available on this PC." }),
        );
    }
    Ok(json!({ "ok": true, "macros": list }))
}

/// Saves a diagnostic report for a bug report: the checks (one request to
/// Gemini for its models), the timings, the PC and how Vocalis is set up,
/// with nothing personal. Nothing is sent anywhere.
#[tauri::command]
async fn diagnostics_save(app: AppHandle, window: WebviewWindow) -> CmdResult<Value> {
    guard(&window, &["app"])?;
    let checks = run_checks(&app).await;
    let st = state(&app);
    let (settings, facts) = {
        let s = st.store.lock().unwrap();
        let cfg = s.settings();
        let facts = json!({
            "app": env!("CARGO_PKG_VERSION"),
            "windows": win::windows_version(),
            "ramGb": (local::memory_gb() * 10.0).round() / 10.0,
            "logicalCores": local::logical_cores(),
            "encryption": s.encryption(),
            "localModels": local::MODELS.iter().filter(|m| local::installed(m)).map(|m| m.id).collect::<Vec<_>>(),
            "counts": {
                "history": s.query_history("", usize::MAX).len(),
                "failed": s.failed_count(),
                "dictionary": cfg.dictionary.len(),
                "snippets": cfg.snippets.len(),
                "corrections": cfg.corrections.len(),
                "modes": cfg.modes.len(),
                "macros": s.macros().len(),
            },
            "live": live_counts(&s),
            "createdAt": types::now_ms(),
        });
        (serde_json::to_value(cfg).unwrap_or_default(), facts)
    };
    let report = diagnostics::bundle(&settings, facts, checks, &st.controller.timings());
    let body = serde_json::to_vec_pretty(&report).unwrap_or_default();
    let dir = documents(&app);
    let owner = win::hwnd_of(&window) as isize;
    let title = i18n::tr(&ui_language(&app), "Save diagnostic report");
    let picked = tokio::task::spawn_blocking(move || {
        win::save_as(
            owner as _,
            &title,
            &dir,
            "Vocalis diagnostic report.json",
            &[("JSON (*.json)", "*.json")],
        )
    })
    .await
    .map_err(|e| e.to_string())?;
    let Some(path) = picked else {
        return Ok(json!({ "ok": false, "cancelled": true }));
    };
    Ok(match std::fs::write(&path, body) {
        Ok(()) => json!({ "ok": true, "path": path.display().to_string() }),
        Err(_) => json!({ "ok": false, "error": "The file could not be saved." }),
    })
}

const SYNC_FILTER: [(&str, &str); 1] = [("Vocalis sync (*.vocalis-sync)", "*.vocalis-sync")];

/// Where the sync dialogs start: the OneDrive folder when there is one.
fn sync_dir(app: &AppHandle) -> PathBuf {
    std::env::var_os("OneDrive")
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
        .unwrap_or_else(|| documents(app))
}

/// Starts syncing: a new sync file (`existing` false) saved in a folder a
/// cloud client syncs, or the file another PC made. The first sync adds
/// what each side has and loses nothing.
#[tauri::command]
async fn sync_start(
    app: AppHandle,
    window: WebviewWindow,
    password: String,
    existing: bool,
) -> CmdResult<Value> {
    guard(&window, &["app"])?;
    if password.chars().count() < backup::MIN_PASSWORD {
        return Ok(backup_error(backup::BackupError::ShortPassword));
    }
    let dir = sync_dir(&app);
    let owner = win::hwnd_of(&window) as isize;
    let lang = ui_language(&app);
    let picked = tokio::task::spawn_blocking(move || {
        if existing {
            let title = i18n::tr(&lang, "Choose the sync file");
            filedialog::open(owner as _, &title, &dir, &SYNC_FILTER)
        } else {
            let title = i18n::tr(&lang, "Save the sync file in a folder your cloud syncs");
            win::save_as(owner as _, &title, &dir, sync::FILE_NAME, &SYNC_FILTER)
        }
    })
    .await
    .map_err(|e| e.to_string())?;
    let Some(path) = picked else {
        return Ok(json!({ "ok": false, "cancelled": true }));
    };
    let store = state(&app).store.clone();
    let done = tokio::task::spawn_blocking(move || {
        sync::check(&path, &password)?;
        sync::start(&store, path, password)
    })
    .await
    .map_err(|e| e.to_string())?;
    Ok(match done {
        Ok(r) => {
            if r.changed_here {
                send_settings(&app);
            }
            json!({ "ok": true, "conflicts": r.conflicts, "status": sync::status() })
        }
        Err(why) => json!({ "ok": false, "error": why }),
    })
}

#[tauri::command]
async fn sync_status(window: WebviewWindow) -> CmdResult<Value> {
    guard(&window, &["app"])?;
    Ok(sync::status())
}

#[tauri::command]
async fn sync_now(window: WebviewWindow) -> CmdResult<()> {
    guard(&window, &["app"])?;
    sync::soon();
    Ok(())
}

/// Stops syncing on this PC; the file in the cloud folder stays.
#[tauri::command]
async fn sync_stop(window: WebviewWindow) -> CmdResult<Value> {
    guard(&window, &["app"])?;
    sync::stop();
    Ok(sync::status())
}

fn send_settings(app: &AppHandle) {
    let settings = state(app).store.lock().unwrap().settings().clone();
    send_app(
        app,
        "settings",
        serde_json::to_value(&settings).unwrap_or_default(),
    );
}

#[tauri::command]
async fn backup_cancel(window: WebviewWindow) -> CmdResult<()> {
    guard(&window, &["app"])?;
    backup::forget();
    Ok(())
}

#[tauri::command]
async fn open_setup(app: AppHandle, window: WebviewWindow) -> CmdResult<()> {
    guard(&window, &["app"])?;
    open_setup_window(&app);
    Ok(())
}

#[tauri::command]
async fn overlay_action(
    app: AppHandle,
    window: WebviewWindow,
    name: String,
    id: Option<String>,
) -> CmdResult<()> {
    guard(&window, &["overlay"])?;
    let c = state(&app).controller.clone();
    match name.as_str() {
        // A problem shown in the pill: keep it while the pointer is on it.
        "hold" => {
            shared().overlay_gen.fetch_add(1, Ordering::SeqCst);
        }
        "release" => hide_overlay_after(4000),
        "dismiss" if !c.is_recording() => TauriUi.hide(),
        "retry" => {
            if let Some(id) = id {
                // The pill never takes focus, so the text goes to the app the
                // person was typing in.
                let r = c.retry_entry(&id).await;
                if r["ok"] != json!(true) {
                    let msg = r["error"].as_str().unwrap_or("Retry failed").to_string();
                    show_problem(&app, &msg, false, Some(id));
                }
            }
        }
        "cancel" => c.cancel(false),
        "done" => c.stop().await,
        "restart" => {
            // Throw this take away and listen again at once; the new take is
            // hands-free, so the keys can be let go.
            c.cancel(true);
            tokio::time::sleep(Duration::from_millis(60)).await;
            c.start("dictate", true);
        }
        _ => {}
    }
    Ok(())
}

/// The pill's look, for the pill page when it loads.
#[tauri::command]
async fn overlay_look(window: WebviewWindow) -> CmdResult<pill::PillLook> {
    guard(&window, &["overlay"])?;
    Ok(shared().pill.lock().unwrap().clone())
}

/// The term packs, for the Dictionary page.
#[tauri::command]
async fn term_packs(app: AppHandle, window: WebviewWindow) -> CmdResult<Value> {
    guard(&window, &["app"])?;
    Ok(terms::packs_json(&ui_language(&app)))
}

const WORDS_FILTER: [(&str, &str); 1] = [("Text (*.txt; *.csv)", "*.txt;*.csv")];

/// Reads words from a text file the person picks. The page adds them.
#[tauri::command]
async fn dictionary_import(app: AppHandle, window: WebviewWindow) -> CmdResult<Value> {
    guard(&window, &["app"])?;
    let dir = documents(&app);
    let owner = win::hwnd_of(&window) as isize;
    let title = i18n::tr(&ui_language(&app), "Import words");
    let picked = tokio::task::spawn_blocking(move || {
        filedialog::open(owner as _, &title, &dir, &WORDS_FILTER)
    })
    .await
    .map_err(|e| e.to_string())?;
    let Some(path) = picked else {
        return Ok(json!({ "ok": false, "cancelled": true }));
    };
    let text = match std::fs::metadata(&path) {
        Ok(m) if m.len() <= 1_000_000 => std::fs::read(&path)
            .map(|b| String::from_utf8_lossy(&b).into_owned())
            .map_err(|e| format!("Could not read the file: {e}"))?,
        Ok(_) => return Ok(json!({ "ok": false, "error": "The file is larger than 1 MB." })),
        Err(e) => return Err(format!("Could not read the file: {e}")),
    };
    Ok(json!({ "ok": true, "words": terms::words_from_file(&text) }))
}

/// Saves the dictionary as a text file, one word per line.
#[tauri::command]
async fn dictionary_export(app: AppHandle, window: WebviewWindow) -> CmdResult<Value> {
    guard(&window, &["app"])?;
    let words = state(&app)
        .store
        .lock()
        .unwrap()
        .settings()
        .dictionary
        .clone();
    let dir = documents(&app);
    let owner = win::hwnd_of(&window) as isize;
    let title = i18n::tr(&ui_language(&app), "Save words");
    let picked = tokio::task::spawn_blocking(move || {
        win::save_as(
            owner as _,
            &title,
            &dir,
            "Vocalis dictionary.txt",
            &WORDS_FILTER,
        )
    })
    .await
    .map_err(|e| e.to_string())?;
    let Some(path) = picked else {
        return Ok(json!({ "ok": false, "cancelled": true }));
    };
    let mut text = words.join("\r\n");
    text.push_str("\r\n");
    std::fs::write(&path, text).map_err(|e| format!("Could not save the file: {e}"))?;
    Ok(json!({ "ok": true, "count": words.len() }))
}

// ---------- Recipes ----------

const RECIPE_FILTER: [(&str, &str); 1] = [("Vocalis recipe (*.json)", "*.json")];

/// The recipes that come with Vocalis.
#[tauri::command]
async fn recipes(window: WebviewWindow) -> CmdResult<Value> {
    guard(&window, &["app"])?;
    Ok(json!(recipes::bundled()))
}

/// Checks a recipe and shows what it would add, as a Mode with `id`.
#[tauri::command]
async fn recipe_check(window: WebviewWindow, file: String, id: String) -> CmdResult<Value> {
    guard(&window, &["app"])?;
    Ok(match recipes::parse(&file, &id) {
        Ok(r) => json!({ "ok": true, "recipe": recipes::preview(&r) }),
        Err(e) => json!({ "ok": false, "error": e }),
    })
}

/// Reads a recipe file the person picks and checks it.
#[tauri::command]
async fn recipe_import(app: AppHandle, window: WebviewWindow, id: String) -> CmdResult<Value> {
    guard(&window, &["app"])?;
    let dir = documents(&app);
    let owner = win::hwnd_of(&window) as isize;
    let title = i18n::tr(&ui_language(&app), "Import a recipe");
    let picked = tokio::task::spawn_blocking(move || {
        filedialog::open(owner as _, &title, &dir, &RECIPE_FILTER)
    })
    .await
    .map_err(|e| e.to_string())?;
    let Some(path) = picked else {
        return Ok(json!({ "ok": false, "cancelled": true }));
    };
    let file = match std::fs::metadata(&path) {
        Ok(m) if m.len() <= 32 * 1024 => std::fs::read(&path)
            .map(|b| String::from_utf8_lossy(&b).into_owned())
            .map_err(|e| format!("Could not read the file: {e}"))?,
        Ok(_) => {
            return Ok(json!({ "ok": false, "error": "The recipe file is larger than 32 KB" }));
        }
        Err(e) => return Err(format!("Could not read the file: {e}")),
    };
    Ok(match recipes::parse(&file, &id) {
        Ok(r) => json!({ "ok": true, "recipe": recipes::preview(&r) }),
        Err(e) => json!({ "ok": false, "error": e }),
    })
}

/// Saves a Mode as a recipe file, to share.
#[tauri::command]
async fn recipe_export(app: AppHandle, window: WebviewWindow, id: String) -> CmdResult<Value> {
    guard(&window, &["app"])?;
    let mode = state(&app)
        .store
        .lock()
        .unwrap()
        .settings()
        .modes
        .iter()
        .find(|m| m.id == id)
        .cloned();
    let Some(mode) = mode else {
        return Ok(json!({ "ok": false, "error": "Unknown Mode" }));
    };
    let dir = documents(&app);
    let owner = win::hwnd_of(&window) as isize;
    let title = i18n::tr(&ui_language(&app), "Save the recipe");
    // A file name from the Mode's name, without characters Windows refuses.
    let stem: String = mode
        .name
        .chars()
        .map(|c| {
            if "<>:\"/\\|?*".contains(c) || c.is_control() {
                ' '
            } else {
                c
            }
        })
        .collect();
    let file_name = format!("{}.json", stem.trim());
    let picked = tokio::task::spawn_blocking(move || {
        win::save_as(owner as _, &title, &dir, &file_name, &RECIPE_FILTER)
    })
    .await
    .map_err(|e| e.to_string())?;
    let Some(path) = picked else {
        return Ok(json!({ "ok": false, "cancelled": true }));
    };
    std::fs::write(&path, recipes::export(&mode))
        .map_err(|e| format!("Could not save the file: {e}"))?;
    Ok(json!({ "ok": true }))
}

// ---------- Transcribe a file ----------

/// The file on the Transcribe a file page, the job running on it and its
/// last result. Kept in memory only, until Vocalis is closed.
#[derive(Default)]
struct FileJob {
    picked: Option<transcribe::Picked>,
    cancel: Option<gemini::Cancel>,
    progress: Value,
    result: Option<FileResult>,
}

struct FileResult {
    name: String,
    segments: Vec<transcribe::Segment>,
}

static FILE_JOB: LazyLock<Mutex<FileJob>> = LazyLock::new(Mutex::default);
/// The folder of the last file chosen; the next Open dialog starts there.
static LAST_MEDIA_DIR: Mutex<Option<PathBuf>> = Mutex::new(None);

fn file_view() -> Value {
    let job = FILE_JOB.lock().unwrap();
    let result = job.result.as_ref().map(|r| {
        let plain = transcribe::text(&r.segments, false);
        json!({
            "name": r.name,
            "text": plain,
            "timed": transcribe::text(&r.segments, true),
            "words": plain.split_whitespace().count(),
            "empty": r.segments.is_empty(),
        })
    });
    json!({
        "file": job.picked.as_ref().map(transcribe::Picked::view),
        "running": job.cancel.is_some(),
        "progress": job.progress,
        "result": result,
    })
}

/// Takes a file that was dropped on the window or chosen.
fn pick_file(path: &std::path::Path) -> Result<Value, String> {
    let picked = transcribe::check(path)?;
    let mut job = FILE_JOB.lock().unwrap();
    if job.cancel.is_some() {
        return Err("Wait until the file being transcribed is done.".into());
    }
    if let Some(dir) = path.parent() {
        *LAST_MEDIA_DIR.lock().unwrap() = Some(dir.to_path_buf());
    }
    let view = picked.view();
    job.picked = Some(picked);
    Ok(view)
}

/// A file dropped on the app window: shown on the Transcribe a file page.
fn on_file_drop(app: &AppHandle, event: &tauri::DragDropEvent) {
    match event {
        tauri::DragDropEvent::Enter { .. } => send_app(app, "filedrag", json!(true)),
        tauri::DragDropEvent::Leave => send_app(app, "filedrag", json!(false)),
        tauri::DragDropEvent::Drop { paths, .. } => {
            send_app(app, "filedrag", json!(false));
            let Some(path) = paths.first() else { return };
            let r = match pick_file(path) {
                Ok(_) => json!({ "ok": true }),
                Err(e) => json!({ "ok": false, "error": e }),
            };
            send_app(app, "filepicked", r);
        }
        _ => {}
    }
}

#[tauri::command]
async fn file_state(window: WebviewWindow) -> CmdResult<Value> {
    guard(&window, &["app"])?;
    Ok(file_view())
}

/// Asks for an audio or video file.
#[tauri::command]
async fn file_choose(app: AppHandle, window: WebviewWindow) -> CmdResult<Value> {
    guard(&window, &["app"])?;
    let last = LAST_MEDIA_DIR.lock().unwrap().clone();
    let dir = match last {
        Some(d) if d.is_dir() => d,
        _ => app
            .path()
            .download_dir()
            .unwrap_or_else(|_| documents(&app)),
    };
    let owner = win::hwnd_of(&window) as isize;
    let lang = ui_language(&app);
    let title = i18n::tr(&lang, "Choose a recording");
    let label = i18n::tr(&lang, "Audio and video");
    let picked = tokio::task::spawn_blocking(move || {
        filedialog::open(
            owner as _,
            &title,
            &dir,
            &[(&label, transcribe::FILTER[0].1)],
        )
    })
    .await
    .map_err(|e| e.to_string())?;
    let Some(path) = picked else {
        return Ok(json!({ "ok": false, "cancelled": true }));
    };
    Ok(match pick_file(&path) {
        Ok(_) => json!({ "ok": true }),
        Err(e) => json!({ "ok": false, "error": e }),
    })
}

/// Transcribes the chosen file. Progress goes to the page as "fileprogress"
/// events; the result stays until the next one or until Vocalis closes.
#[tauri::command]
async fn file_transcribe(
    app: AppHandle,
    window: WebviewWindow,
    speakers: bool,
) -> CmdResult<Value> {
    guard(&window, &["app"])?;
    let (key, model, system) = transcribe_setup(&app, speakers);
    if key.is_empty() {
        return Ok(json!({ "ok": false, "error": "Add your Gemini API key in Settings" }));
    }
    let cancel = gemini::Cancel::default();
    let file = {
        let mut job = FILE_JOB.lock().unwrap();
        if job.cancel.is_some() {
            return Ok(json!({ "ok": false, "error": "A file is being transcribed already." }));
        }
        let Some(file) = job.picked.clone() else {
            return Ok(json!({ "ok": false, "error": "Choose a file first." }));
        };
        job.cancel = Some(cancel.clone());
        job.progress = json!({ "step": "upload", "done": 0, "total": file.size });
        file
    };
    let app2 = app.clone();
    let progress = move |step: transcribe::Step| {
        let p = match step {
            transcribe::Step::Upload { done, total } => {
                json!({ "step": "upload", "done": done, "total": total })
            }
            transcribe::Step::Prepare => json!({ "step": "prepare" }),
            transcribe::Step::Write { part } => json!({ "step": "write", "part": part }),
        };
        FILE_JOB.lock().unwrap().progress = p.clone();
        send_app(&app2, "fileprogress", p);
    };
    let r = transcribe::run(&key, &model, &file, &system, &cancel, progress).await;
    let mut job = FILE_JOB.lock().unwrap();
    job.cancel = None;
    job.progress = Value::Null;
    match r {
        Ok(raw) => {
            job.result = Some(FileResult {
                name: file.name.clone(),
                segments: transcribe::parse(&raw),
            });
            Ok(json!({ "ok": true }))
        }
        Err(e) if e.kind == gemini::Kind::Cancelled => {
            Ok(json!({ "ok": false, "cancelled": true }))
        }
        Err(e) => Ok(json!({ "ok": false, "error": e.message })),
    }
}

/// The local engine's download in progress: its cancel switch and where it is.
struct LocalDownload {
    cancel: Option<Arc<std::sync::atomic::AtomicBool>>,
    progress: Value,
}

static LOCAL_DL: std::sync::LazyLock<Mutex<LocalDownload>> = std::sync::LazyLock::new(|| {
    Mutex::new(LocalDownload {
        cancel: None,
        progress: Value::Null,
    })
});

/// This PC, the local files and the suggestion, for Settings.
#[tauri::command]
async fn local_state(app: AppHandle, window: WebviewWindow) -> CmdResult<Value> {
    guard(&window, &["app"])?;
    let (chosen, languages) = {
        let app_state = state(&app);
        let st = app_state.store.lock().unwrap();
        (
            st.settings().local_model.clone(),
            st.settings().languages.clone(),
        )
    };
    let mut v = tauri::async_runtime::spawn_blocking(move || local::status(&chosen, &languages))
        .await
        .map_err(|e| e.to_string())?;
    v["progress"] = LOCAL_DL.lock().unwrap().progress.clone();
    Ok(v)
}

/// Downloads the runtime for this CPU and one model, each checked against
/// its pinned SHA-256. Progress goes to the page as "localprogress" events.
#[tauri::command]
async fn local_download(app: AppHandle, window: WebviewWindow, model: String) -> CmdResult<Value> {
    guard(&window, &["app"])?;
    // A model, or the pause detector.
    let (id, files) = if model == local::VAD_ID {
        (local::VAD_ID, local::vad_files())
    } else {
        let Some(m) = local::model(&model) else {
            return Ok(json!({ "ok": false, "error": "Unknown model" }));
        };
        (m.id, local::files_for(m))
    };
    let Some(files) = files else {
        return Ok(
            json!({ "ok": false, "error": "This computer's processor is too old for the local engine" }),
        );
    };
    let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
    {
        let mut dl = LOCAL_DL.lock().unwrap();
        if dl.cancel.is_some() {
            return Ok(json!({ "ok": false, "error": "A download is running already." }));
        }
        dl.cancel = Some(cancel.clone());
    }
    let total: u64 = files.iter().map(|a| a.size).sum();
    let mut r = Ok(());
    let mut before = 0;
    for a in files {
        let app2 = app.clone();
        let progress = move |done: u64, _: u64| {
            let p = json!({ "model": id, "done": before + done, "total": total });
            LOCAL_DL.lock().unwrap().progress = p.clone();
            send_app(&app2, "localprogress", p);
        };
        r = local::download(a, &progress, &cancel).await;
        if r.is_err() {
            break;
        }
        before += a.size;
    }
    let mut dl = LOCAL_DL.lock().unwrap();
    dl.cancel = None;
    dl.progress = Value::Null;
    Ok(match r {
        Ok(()) => json!({ "ok": true }),
        Err(_) if cancel.load(std::sync::atomic::Ordering::Relaxed) => {
            json!({ "ok": false, "cancelled": true })
        }
        Err(e) => json!({ "ok": false, "error": e }),
    })
}

#[tauri::command]
async fn local_cancel(window: WebviewWindow) -> CmdResult<bool> {
    guard(&window, &["app"])?;
    if let Some(c) = LOCAL_DL.lock().unwrap().cancel.as_ref() {
        c.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    Ok(true)
}

/// Deletes one model, or every local file when `model` is empty.
#[tauri::command]
async fn local_delete(window: WebviewWindow, model: String) -> CmdResult<Value> {
    guard(&window, &["app"])?;
    if LOCAL_DL.lock().unwrap().cancel.is_some() {
        return Ok(json!({ "ok": false, "error": "Wait for the download to finish." }));
    }
    let r = tauri::async_runtime::spawn_blocking(move || {
        local::delete((!model.is_empty()).then_some(model.as_str()))
    })
    .await
    .map_err(|e| e.to_string())?;
    Ok(match r {
        Ok(()) => json!({ "ok": true }),
        Err(e) => json!({ "ok": false, "error": e }),
    })
}

/// Seconds this PC takes to write 10 seconds of speech with `model`.
#[tauri::command]
async fn local_speed(window: WebviewWindow, model: String) -> CmdResult<Value> {
    guard(&window, &["app"])?;
    let r = tauri::async_runtime::spawn_blocking(move || local::speed_test(&model))
        .await
        .map_err(|e| e.to_string())?;
    Ok(match r {
        Ok(secs) => json!({ "ok": true, "seconds": (secs * 100.0).round() / 100.0 }),
        Err(e) => json!({ "ok": false, "error": e }),
    })
}

#[tauri::command]
async fn file_cancel(window: WebviewWindow) -> CmdResult<bool> {
    guard(&window, &["app"])?;
    if let Some(c) = FILE_JOB.lock().unwrap().cancel.as_ref() {
        c.cancel();
    }
    Ok(true)
}

/// Clears the chosen file and the transcript from the page.
#[tauri::command]
async fn file_clear(window: WebviewWindow) -> CmdResult<bool> {
    guard(&window, &["app"])?;
    let mut job = FILE_JOB.lock().unwrap();
    if job.cancel.is_none() {
        job.picked = None;
        job.result = None;
    }
    Ok(true)
}

/// Saves the transcript as text (with or without times) or SRT subtitles,
/// next to the recording when that folder still exists.
#[tauri::command]
async fn file_save(
    app: AppHandle,
    window: WebviewWindow,
    format: String,
    times: bool,
) -> CmdResult<Value> {
    guard(&window, &["app"])?;
    let (content, name) = {
        let job = FILE_JOB.lock().unwrap();
        let Some(r) = job.result.as_ref() else {
            return Ok(json!({ "ok": false }));
        };
        let stem = std::path::Path::new(&r.name)
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Transcript".into());
        if format == "srt" {
            (transcribe::srt(&r.segments), format!("{stem}.srt"))
        } else {
            let mut t = transcribe::text(&r.segments, times).replace('\n', "\r\n");
            t.push_str("\r\n");
            (t, format!("{stem}.txt"))
        }
    };
    let last = LAST_MEDIA_DIR.lock().unwrap().clone();
    let dir = match last {
        Some(d) if d.is_dir() => d,
        _ => documents(&app),
    };
    let owner = win::hwnd_of(&window) as isize;
    let title = i18n::tr(&ui_language(&app), "Save the transcript");
    let srt = format == "srt";
    let picked = tokio::task::spawn_blocking(move || {
        let filters: &[(&str, &str)] = if srt {
            &[("Subtitles (*.srt)", "*.srt")]
        } else {
            &[("Text (*.txt)", "*.txt")]
        };
        win::save_as(owner as _, &title, &dir, &name, filters)
    })
    .await
    .map_err(|e| e.to_string())?;
    let Some(path) = picked else {
        return Ok(json!({ "ok": false, "cancelled": true }));
    };
    std::fs::write(&path, content).map_err(|e| format!("Could not save the file: {e}"))?;
    Ok(json!({ "ok": true, "path": path.display().to_string() }))
}

/// The ready-made looks of the pill, for Settings.
#[tauri::command]
async fn pill_presets(window: WebviewWindow) -> CmdResult<Value> {
    guard(&window, &["app"])?;
    Ok(pill::presets_json())
}

/// Shows the pill as it looks now for a few seconds. Nothing is recorded.
#[tauri::command]
async fn pill_preview(app: AppHandle, window: WebviewWindow) -> CmdResult<bool> {
    guard(&window, &["app"])?;
    let c = state(&app).controller.clone();
    if c.is_recording() || c.busy() {
        return Ok(false);
    }
    TauriUi.show();
    TauriUi.send("ov:state", json!({ "state": "preview" }));
    let g = shared().overlay_gen.load(Ordering::SeqCst);
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_millis(3500)).await;
        if shared().overlay_gen.load(Ordering::SeqCst) == g {
            TauriUi.hide();
        }
    });
    Ok(true)
}

#[tauri::command]
async fn overlay_hit(window: WebviewWindow, rects: Vec<HitRect>) -> CmdResult<()> {
    guard(&window, &["overlay"])?;
    if rects.len() <= 4 {
        win::set_region(win::hwnd_of(&window), &rects);
    }
    Ok(())
}

// ---------- first-run voice check ----------

#[tauri::command]
async fn setup_state(app: AppHandle, window: WebviewWindow) -> CmdResult<Value> {
    guard(&window, &["setup"])?;
    let st = state(&app);
    let s = st.store.lock().unwrap();
    Ok(json!({
        "hasKey": !s.api_key().is_empty(),
        "languages": s.settings().languages,
        "hotkey": hotkeys::combo_label(&s.settings().hotkeys.dictate),
    }))
}

#[tauri::command]
async fn setup_record(
    app: AppHandle,
    window: WebviewWindow,
    action: String,
    expected: Option<String>,
) -> CmdResult<Value> {
    guard(&window, &["setup"])?;
    let st = state(&app);
    match action.as_str() {
        "start" => {
            if st.controller.is_recording() {
                return Ok(
                    json!({ "ok": false, "error": "A dictation is running. Finish it first." }),
                );
            }
            let old = st.setup_rec.lock().unwrap().take();
            if let Some(old) = old {
                old.rec.stop();
                if let Some(l) = old.live {
                    l.close();
                }
            }
            let (device, key, settings) = {
                let s = st.store.lock().unwrap();
                (
                    s.settings().mic_device_id.clone(),
                    s.api_key().to_string(),
                    s.settings().clone(),
                )
            };
            let live = (!key.is_empty()).then(|| {
                let app3 = app.clone();
                Arc::new(live::LiveTranscriber::connect(
                    &key,
                    &settings.live_model,
                    &settings.languages,
                    &settings.dictionary,
                    move |t: String| {
                        let _ = app3.emit_to("setup", "setup:live", t);
                    },
                ))
            });
            let pcm = Arc::new(Mutex::new(Vec::<u8>::new()));
            let (p2, app2, l2) = (pcm.clone(), app.clone(), live.clone());
            let rec = open_mic(
                &device,
                Box::new(move |c: Vec<u8>| {
                    if let Some(l) = &l2 {
                        l.push(&c);
                    }
                    let mut g = p2.lock().unwrap();
                    if g.len() < 120 * 1000 * controller::BYTES_PER_MS {
                        g.extend_from_slice(&c);
                    }
                }),
                Box::new(move |rms: f32| {
                    let _ = app2.emit_to("setup", "setup:level", rms);
                }),
                Box::new(|| {}),
            );
            match rec {
                Ok(rec) => {
                    *st.setup_rec.lock().unwrap() = Some(SetupRec { rec, pcm, live });
                    Ok(json!({ "ok": true }))
                }
                Err(e) => {
                    if let Some(l) = live {
                        l.close();
                    }
                    Ok(json!({ "ok": false, "error": e }))
                }
            }
        }
        "cancel" => {
            let r = st.setup_rec.lock().unwrap().take();
            if let Some(r) = r {
                if let Some(l) = &r.live {
                    l.close();
                }
                tauri::async_runtime::spawn_blocking(move || r.rec.stop());
            }
            Ok(json!({ "ok": true }))
        }
        "stop" => {
            let taken = st.setup_rec.lock().unwrap().take();
            let Some(mut r) = taken else {
                return Ok(json!({ "ok": false, "error": "Not recording" }));
            };
            let pcm_ref = r.pcm.clone();
            if let Some(l) = r.live.take() {
                l.close();
            }
            let peak = tauri::async_runtime::spawn_blocking(move || r.rec.stop())
                .await
                .map_err(|e| e.to_string())?;
            let pcm = std::mem::take(&mut *pcm_ref.lock().unwrap());
            if pcm.len() / controller::BYTES_PER_MS < 800 || peak < 0.012 {
                return Ok(
                    json!({ "ok": false, "error": "Vocalis heard nothing. Check the microphone in Settings and read again." }),
                );
            }
            let (key, settings) = {
                let s = st.store.lock().unwrap();
                (s.api_key().to_string(), s.settings().clone())
            };
            // Verbatim: the check is about hearing, so nothing is cleaned up.
            let o = prompts::DictationOpts {
                style: "verbatim".into(),
                languages: settings.languages.clone(),
                from_audio: true,
                with_hint: false,
                detail: true,
                dictionary: settings.dictionary.clone(),
                ..Default::default()
            };
            let wav = base64::Engine::encode(
                &base64::engine::general_purpose::STANDARD,
                wav::pcm16_to_wav(&pcm),
            );
            let parts = vec![
                json!({ "inlineData": { "mimeType": "audio/wav", "data": wav } }),
                json!({ "text": "Transcribe this recording exactly as spoken, word for word, in the language(s) actually spoken. Write English words in English (Latin) letters even inside a Bangla or Hindi sentence, and write each word as one word. Do not correct, translate or complete anything." }),
            ];
            let _ = expected; // the comparison happens on the page
            let r = gemini::generate_detail(
                &key,
                &settings.text_model,
                gemini::GenOpts {
                    system: &prompts::dictation_system(&o),
                    parts,
                    thinking: "minimal",
                    timeout: Duration::from_secs(45),
                    cancel: None,
                    temperature: 0.0,
                },
            )
            .await;
            Ok(match r {
                Ok(d) => {
                    if !d.language.is_empty() {
                        st.store
                            .lock()
                            .unwrap()
                            .note_language(&lang::clean_code(&d.language));
                    }
                    json!({ "ok": true, "heard": d.text, "language": d.language })
                }
                Err(e) => json!({ "ok": false, "error": e.message }),
            })
        }
        _ => Err("bad action".into()),
    }
}

#[tauri::command]
async fn setup_learn(
    app: AppHandle,
    window: WebviewWindow,
    pairs: Vec<Correction>,
) -> CmdResult<bool> {
    guard(&window, &["setup"])?;
    let st = state(&app);
    let mut store = st.store.lock().unwrap();
    let clean: Vec<Correction> = pairs
        .into_iter()
        .take(50)
        .filter(|c| {
            !c.from.trim().is_empty()
                && !c.to.trim().is_empty()
                && c.from.len() <= 80
                && c.to.len() <= 200
        })
        .collect();
    let merged = memory::merge_corrections(&store.settings().corrections, &clean, 300);
    let s = store.update_settings(&json!({ "corrections": merged }));
    send_app(
        &app,
        "settings",
        serde_json::to_value(&s).unwrap_or_default(),
    );
    Ok(true)
}

#[tauri::command]
async fn setup_finish(app: AppHandle, window: WebviewWindow) -> CmdResult<()> {
    guard(&window, &["setup"])?;
    let st = state(&app);
    let _ = std::fs::write(st.data_dir.join(SETUP_MARK), b"1");
    if let Some(r) = st.setup_rec.lock().unwrap().take() {
        tauri::async_runtime::spawn_blocking(move || r.rec.stop());
    }
    let _ = window.close();
    open_app_window(&app, true);
    send_app(&app, "navigate", json!("home"));
    Ok(())
}

// ---------- native layer for the controller ----------

struct RealNative {
    hotkeys: Option<Hotkeys>,
}

struct RecMic(audio::Recorder);

impl Mic for RecMic {
    fn stop(self: Box<Self>) -> f32 {
        self.0.stop().peak
    }
}

impl Native for RealNative {
    fn active_app(&self) -> Option<AppInfo> {
        active_app::get_active_app()
    }
    fn field_check(&self) -> controller::FieldCheck {
        use context::Editable;
        use controller::FieldCheck;
        // Not known in time (a slow or hung app): type as usual.
        match context::focused_field(std::time::Duration::from_millis(250)) {
            Some(f) if f.password => FieldCheck::Password,
            Some(f) if f.editable == Editable::No => FieldCheck::NoTextBox,
            _ => FieldCheck::Ok,
        }
    }
    fn copy_text(&self, text: &str) -> bool {
        input::copy_text(text)
    }
    fn press_enter(&self) -> bool {
        input::tap(0x0D, &[]);
        true
    }
    fn press_keys(&self, vk: u16, modifiers: &[u16]) -> bool {
        input::press(vk, modifiers)
    }
    fn text_near_cursor(&self) -> Option<controller::NearCursor> {
        use context::FieldKind;
        // About 400 characters in all: more before the cursor than after it.
        let (field, around) = context::text_around(300, std::time::Duration::from_millis(250))?;
        if field.password || field.kind == FieldKind::Terminal {
            return None;
        }
        let a = around?;
        Some(controller::NearCursor {
            before: a.before,
            after: a.after.chars().take(100).collect(),
        })
    }
    fn focus_app(&self, app: &AppInfo) -> bool {
        if let Some(h) = self.hotkeys.as_ref().filter(|h| h.holding_keys()) {
            h.ignore_injected_modifiers(600);
        }
        active_app::focus_app(app)
    }
    fn insert_text(&self, text: &str, restore_clipboard: bool, method: &str) -> &'static str {
        let (text, back) = variables::split_cursor(text);
        let how = input::insert_text(&text, restore_clipboard, method);
        if how != "failed" {
            input::caret_left(back);
        }
        how
    }
    fn clipboard_text(&self) -> String {
        input::clipboard_text()
    }
    fn capture_selection(&self) -> String {
        input::capture_selection()
    }
    fn undo(&self) {
        input::tap(0x5A, &[0x11]);
    }
    fn erase(&self, n: usize) -> bool {
        input::erase(n)
    }
    fn type_live(&self, text: &str, paste: bool) -> bool {
        let (text, back) = variables::split_cursor(text);
        let go = || {
            let ok = if paste {
                input::insert_text(&text, true, "paste") != "failed"
            } else {
                input::wait_modifiers_released(std::time::Duration::from_millis(1500));
                input::type_text(&text).ok
            };
            if ok {
                input::caret_left(back);
            }
            ok
        };
        // Hold-to-talk: the shortcut is still down while a sentence goes in.
        match &self.hotkeys {
            Some(h) if h.holding_keys() => input::with_held_keys_lifted(go, |vk| h.is_held(vk)),
            _ => go(),
        }
    }
    fn mute_speakers(&self) -> bool {
        speaker::mute()
    }
    fn unmute_speakers(&self) {
        speaker::unmute()
    }
    fn holding_keys(&self) -> bool {
        self.hotkeys.as_ref().is_some_and(|h| h.holding_keys())
    }
    fn last_user_key_at(&self) -> i64 {
        self.hotkeys
            .as_ref()
            .map(|h| h.last_user_key_at())
            .unwrap_or(0)
    }
    fn reset_hotkeys(&self) {
        if let Some(h) = &self.hotkeys {
            h.reset();
        }
    }
    fn input_names(&self) -> Vec<String> {
        audio::list_inputs()
    }
    fn start_mic(
        &self,
        device: &str,
        on_chunk: Box<dyn FnMut(Vec<u8>) + Send>,
        on_level: Box<dyn FnMut(f32) + Send>,
        on_lost: Box<dyn Fn() + Send + Sync>,
    ) -> Result<Box<dyn Mic>, String> {
        open_mic(device, on_chunk, on_level, on_lost)
    }
}

fn open_mic(
    device: &str,
    on_chunk: Box<dyn FnMut(Vec<u8>) + Send>,
    on_level: Box<dyn FnMut(f32) + Send>,
    on_lost: Box<dyn Fn() + Send + Sync>,
) -> Result<Box<dyn Mic>, String> {
    #[cfg(debug_assertions)]
    if let Ok(path) = std::env::var("VOCALIS_FAKE_MIC") {
        return file_mic::start(&path, on_chunk, on_level);
    }
    audio::Recorder::start(device, on_chunk, on_level, on_lost)
        .map(|r| Box::new(RecMic(r)) as Box<dyn Mic>)
        .map_err(|e| e.message())
}

/// Start with Windows (#103): a Task Scheduler task that runs at sign-in,
/// or the Run entry if the task cannot be made. Never both, so Vocalis is
/// not started twice.
fn apply_startup(app: &AppHandle, on: bool) {
    let al = app.autolaunch();
    if !on {
        startup::disable();
        let _ = al.disable();
        return;
    }
    let made = std::env::current_exe()
        .map_err(|e| e.to_string())
        .and_then(|exe| startup::enable(&exe));
    match made {
        Ok(()) => {
            let _ = al.disable();
        }
        Err(e) => {
            eprintln!("start with Windows: no sign-in task ({e}), using the Run entry");
            let _ = al.enable();
        }
    }
}

fn main() {
    // `vocalis listen`, `vocalis transcribe`, `vocalis mcp`: a command-line
    // tool that asks the running app, never a second app.
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|a| cli::is_command(a)) {
        if args[0] != "mcp" {
            cli::attach_console();
        }
        std::process::exit(cli::run(&args));
    }
    let hidden = std::env::args().any(|a| a == "--hidden");
    tauri::Builder::default()
        // No raw keyboard input for the windows: Windows does not call the
        // shortcut hook of a process that registered for it, so the
        // shortcuts (and recording a new one) would stop while a Vocalis
        // window is in front. Vocalis uses no device events.
        .device_event_filter(tauri::DeviceEventFilter::Always)
        .plugin(tauri_plugin_single_instance::init(|app, args, _cwd| {
            // A late start from Windows at sign-in leaves the open one alone.
            if !args.iter().any(|a| a == "--hidden") {
                open_app_window(app, true);
            }
        }))
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_autostart::init(tauri_plugin_autostart::MacosLauncher::LaunchAgent, Some(vec!["--hidden"])))
        .invoke_handler(tauri::generate_handler![
            app_state, save_settings, ui_strings, set_key, remove_key, clear_key, models, history, delete_history, clear_history,
            export_history, show_export, retry_history, history_audio, edit_history, copy_text, record_hotkey,
            open_external, erase_all, mics, mic_info, mic_test, diagnostics, open_setup, update_check, update_install, open_data_folder, about_people, overlay_action, overlay_hit, overlay_look, pill_presets, pill_preview, term_packs, dictionary_import, dictionary_export, history_pin, history_insights, review_speak, review_open, file_state, file_choose, file_transcribe, file_cancel, file_clear, file_save, setup_state, setup_record, setup_learn, setup_finish,
            fixlast_state, fixlast_apply, fixlast_close, fixlast_report,
            review_state, review_answer,
            backup_save, backup_choose, backup_inspect, backup_restore, backup_cancel,
            set_provider_key, remove_provider_key, provider_models, lab_plan, lab_run, lab_stop, history_rerun_plan, history_rerun,
            local_state, local_download, local_cancel, local_delete, local_speed,
            recipes, recipe_check, recipe_import, recipe_export, incognito, history_unlock, sync_start, sync_status, sync_now, sync_stop, macros_get, macros_save, diagnostics_save,
            openrouter_login, openrouter_cancel, key_on_clipboard
        ])
        .setup(move |app| {
            let handle = app.handle().clone();
            let _ = SHARED.set(Arc::new(Shared {
                app: handle.clone(),
                overlay_gen: AtomicU64::new(0),
                overlay_visible: AtomicBool::new(false),
                tray: Mutex::new(None),
                recording_icon: AtomicBool::new(true),
                pill: Mutex::new(pill::resolve(&pill::PillSettings::default())),
            }));
            let data_dir = app.path().app_data_dir()?;
            let store = Arc::new(Mutex::new(Store::open(data_dir.clone())));
            let settings = store.lock().unwrap().settings().clone();
            *shared().pill.lock().unwrap() = pill::resolve(&settings.pill);
            // Moves a Run entry from an older version to the sign-in task, and
            // keeps the task pointing at this exe.
            if settings.launch_at_login {
                let h = handle.clone();
                std::thread::spawn(move || apply_startup(&h, true));
            }
            // UI Automation is slow the first time; start it before the first
            // dictation needs the typing safety guard.
            if settings.typing_guard {
                std::thread::spawn(context::warm_up);
            }

            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<HotkeyEvent>();
            let hk = match Hotkeys::start(settings.hotkeys.clone(), tx) {
                Ok(h) => {
                    h.set_enabled(!settings.paused);
                    h.set_toggle(settings.toggle_mode);
                    h.set_mode_combos(&mode_shortcuts(&settings));
                    Some(h)
                }
                Err(e) => {
                    win::error_box(&format!("Could not start the global keyboard hook: {e}"));
                    None
                }
            };
            let controller = Controller::new(store.clone(), Arc::new(RealNative { hotkeys: hk.clone() }), Arc::new(GeminiAi), Arc::new(TauriUi));
            app.manage(AppState { store: store.clone(), controller: controller.clone(), hotkeys: hk, data_dir: data_dir.clone(), setup_rec: Mutex::new(None), local_api: Mutex::new(None), history_unlocked: AtomicI64::new(0), hello_asking: AtomicBool::new(false) });
            // Sync with the user's other PCs through a cloud folder, if on.
            sync::init(&data_dir);
            {
                let (h1, h2) = (handle.clone(), handle.clone());
                sync::spawn(store.clone(), move || send_settings(&h1), move || send_app(&h2, "sync", sync::status()));
            }
            // Local access for scripts and AI agents; a token file left by a
            // crash goes either way.
            let _ = std::fs::remove_file(data_dir.join(local_api::INFO_FILE));
            if settings.local_api {
                let h = handle.clone();
                tauri::async_runtime::spawn(async move { apply_local_api(&h, true).await });
            }

            // Hotkeys drive the controller.
            let c = controller.clone();
            let handle_for_fix = handle.clone();
            tauri::async_runtime::spawn(async move {
                while let Some(ev) = rx.recv().await {
                    match ev {
                        HotkeyEvent::Start { mode, hands_free } => c.start(mode.as_str(), hands_free),
                        HotkeyEvent::Stop => c.spawn(|c| async move { c.stop_from_hotkey().await }),
                        HotkeyEvent::Cancel { silent } => c.cancel(silent),
                        HotkeyEvent::Lock => c.on_lock(),
                        HotkeyEvent::ModeChange(m) => c.on_mode(m.as_str()),
                        HotkeyEvent::Escape => c.on_escape(),
                        HotkeyEvent::PasteLast => c.spawn(|c| async move { c.paste_last_here().await }),
                        HotkeyEvent::FixLast => open_fixlast(&handle_for_fix, &c),
                        HotkeyEvent::StartMode { id, hands_free } => c.start_mode(&id, hands_free),
                        HotkeyEvent::SwitchMode(id) => c.use_mode(&id),
                    }
                }
            });

            // A runtime an update replaced is fetched again for the models
            // already downloaded, so local writing keeps working.
            tauri::async_runtime::spawn(async {
                tokio::time::sleep(Duration::from_secs(20)).await;
                local::refresh_runtimes().await;
            });

            if let Some(w) = floating(&handle, "overlay", "overlay/index.html", OVERLAY_W, OVERLAY_H) {
                // Nothing is clickable until the page reports what it draws.
                win::set_region(win::hwnd_of(&w), &[]);
            }

            let tray = TrayIconBuilder::with_id("main")
                .tooltip(format!("Vocalis {}", handle.package_info().version))
                .menu(&tray_menu(&handle)?)
                .show_menu_on_left_click(false)
                .on_menu_event(|app, e| on_menu(app, e.id().as_ref()))
                .on_tray_icon_event(|t, e| {
                    if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = e {
                        open_app_window(t.app_handle(), true);
                    }
                })
                .build(app)?;
            *shared().tray.lock().unwrap() = Some(tray);
            set_tray_recording(false);

            let has_key = !store.lock().unwrap().api_key().is_empty();
            // Started again by an update: stay in the tray unless the window
            // was open, and say what was installed.
            let updated = update::take_mark(&data_dir, &handle.package_info().version);
            if !data_dir.join(SETUP_MARK).exists() {
                open_setup_window(&handle);
            } else {
                let hidden = match &updated {
                    Some(m) => !m.show,
                    None => hidden,
                };
                // Started in the tray: the window is built when it is first
                // opened, so its page takes no memory until then.
                let show = !hidden || !has_key;
                if show && open_app_window(&handle, true).is_none() {
                    win::error_box("Vocalis could not open its window. Check that Microsoft Edge WebView2 is installed.");
                }
            }

            if let Some(m) = updated {
                tauri::async_runtime::spawn(async move {
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    TauriUi.flash("info", &format!("Vocalis updated to {v}", v = m.version));
                });
            }

            let (h1, h2, h3, h4) = (handle.clone(), handle.clone(), handle.clone(), handle.clone());
            update::start(
                handle.clone(),
                update::Hooks {
                    busy: Box::new(move || state(&h1).controller.busy() || h1.get_webview_window("setup").is_some()),
                    automatic: Box::new(move || state(&h2).store.lock().unwrap().settings().auto_update),
                    window_open: Box::new(move || h3.get_webview_window("app").and_then(|w| w.is_visible().ok()).unwrap_or(false)),
                    changed: Box::new(move |s| {
                        send_app(&h4, "update", serde_json::to_value(s).unwrap_or_default());
                        refresh_tray(&h4);
                    }),
                    before_exit: {
                        let h = handle.clone();
                        Arc::new(move || before_exit(&h))
                    },
                    data_dir: data_dir.clone(),
                },
            );

            // Keep history and recordings within their retention periods.
            let s2 = store.clone();
            tauri::async_runtime::spawn(async move {
                loop {
                    tokio::time::sleep(Duration::from_secs(6 * 3600)).await;
                    let mut s = s2.lock().unwrap();
                    s.prune_history();
                    s.prune_audio();
                }
            });
            Ok(())
        })
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event
                && window.label() == "app"
            {
                api.prevent_close();
                let _ = window.hide();
                // A closed window locks History again.
                state(window.app_handle()).history_unlocked.store(0, Ordering::SeqCst);
                release_hidden_window(window.app_handle());
            }
            if let tauri::WindowEvent::DragDrop(drop) = event
                && window.label() == "app"
            {
                on_file_drop(window.app_handle(), drop);
            }
        })
        .build(tauri::generate_context!())
        .expect("error while building Vocalis")
        .run(|app, event| {
            if let tauri::RunEvent::ExitRequested { api, code, .. } = &event
                && code.is_none()
            {
                // Closing the last window keeps Vocalis in the tray.
                api.prevent_exit();
            }
            if let tauri::RunEvent::Exit = event {
                let st = state(app);
                st.store.lock().unwrap().flush();
                if let Some(server) = st.local_api.lock().unwrap().take() {
                    server.stop();
                }
            }
        });
}

#[cfg(test)]
mod tests {
    use super::allowed_external;

    #[test]
    fn external_links_are_allow_listed() {
        assert!(allowed_external("https://aistudio.google.com/apikey"));
        assert!(allowed_external("ms-settings:privacy-microphone"));
        assert!(allowed_external("https://github.com/vocalis-labs/vocalis"));
        assert!(allowed_external(
            "https://github.com/vocalis-labs/vocalis/issues/new/choose"
        ));
        assert!(allowed_external("https://github.com/Sakebul-islam"));
        for bad in [
            "http://aistudio.google.com/",
            "https://aistudio.google.com.evil.com/",
            "https://user@aistudio.google.com/",
            "https://aistudio.google.com:444/",
            "https://evil.com/?https://aistudio.google.com/",
            "ms-settings:privacy-microphone2",
            "file:///C:/Windows/System32/calc.exe",
            "https://aistudio.google.com/ x",
            "https://github.com/",
            "https://github.com/vocalis-labs/vocalis-evil",
            "https://github.com/someone/vocalis",
            "https://github.com/vocalis-labs/vocalis/../../someone",
            "https://github.com/Sakebul-islam/other-repo",
            "https://github.com/someone-else",
            "https://github.com.evil.com/vocalis-labs/vocalis",
            "https://user@github.com/vocalis-labs/vocalis",
        ] {
            assert!(!allowed_external(bad), "{bad}");
        }
    }
}
