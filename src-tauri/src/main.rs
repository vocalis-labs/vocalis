// Vocalis: hold a shortcut, speak, and the text is typed where the cursor is.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod active_app;
mod audio;
mod channel;
mod controller;
mod dpapi;
mod gemini;
mod hotkeys;
mod input;
mod lang;
mod live;
mod memory;
mod prompts;
mod speaker;
mod store;
mod types;
mod wav;

use controller::{Controller, GeminiAi, Mic, Native, Ui, UiEvent};
use hotkeys::{HotkeyEvent, Hotkeys};
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use store::Store;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use tauri::{
    AppHandle, Emitter, Manager, PhysicalPosition, PhysicalSize, WebviewUrl, WebviewWindow,
    WebviewWindowBuilder,
};
use tauri_plugin_autostart::ManagerExt;
use types::*;

const OVERLAY_W: f64 = 560.0;
const OVERLAY_H: f64 = 170.0;
const TOAST_W: f64 = 400.0;
const TOAST_H: f64 = 176.0;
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
}

struct Shared {
    app: AppHandle,
    overlay_gen: AtomicU64,
    toast_gen: AtomicU64,
    toast_failures: AtomicU64,
    overlay_visible: AtomicBool,
    tray: Mutex<Option<TrayIcon>>,
    recording_icon: AtomicBool,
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

// ---------- Win32 helpers ----------

mod win {
    use windows_sys::Win32::Foundation::{GlobalFree, HWND, POINT};
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
    };
    use windows_sys::Win32::System::Memory::{
        GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock,
    };
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    pub fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub fn hwnd_of(w: &tauri::WebviewWindow) -> HWND {
        w.hwnd()
            .map(|h| h.0 as HWND)
            .unwrap_or(std::ptr::null_mut())
    }

    /// A window that never takes focus, so clicking it leaves the caret where it was.
    pub fn make_no_activate(h: HWND) {
        unsafe {
            let ex = GetWindowLongPtrW(h, GWL_EXSTYLE);
            SetWindowLongPtrW(
                h,
                GWL_EXSTYLE,
                ex | (WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW) as isize,
            );
        }
    }

    /// Limits the window, for drawing and for the mouse, to these boxes (CSS
    /// pixels relative to the window). Outside them clicks reach the app below.
    pub fn set_region(h: HWND, rects: &[super::HitRect]) {
        use windows_sys::Win32::Graphics::Gdi::{
            CombineRgn, CreateRectRgn, DeleteObject, RGN_OR, SetWindowRgn,
        };
        unsafe {
            let rgn = CreateRectRgn(0, 0, 0, 0);
            for r in rects {
                let px = |v: f64| (v * r.scale).round() as i32;
                let part = CreateRectRgn(px(r.x), px(r.y), px(r.x + r.w), px(r.y + r.h));
                CombineRgn(rgn, rgn, part, RGN_OR);
                DeleteObject(part);
            }
            // The system owns the region from here on.
            SetWindowRgn(h, rgn, 1);
        }
    }

    pub fn show_no_activate(h: HWND) {
        unsafe {
            ShowWindow(h, SW_SHOWNOACTIVATE);
            SetWindowPos(
                h,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }

    pub fn cursor() -> (i32, i32) {
        let mut p = POINT { x: 0, y: 0 };
        unsafe { GetCursorPos(&mut p) };
        (p.x, p.y)
    }

    pub fn set_clipboard_text(text: &str) -> bool {
        let w = wide(text);
        unsafe {
            let mut opened = false;
            for _ in 0..10 {
                if OpenClipboard(std::ptr::null_mut()) != 0 {
                    opened = true;
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            if !opened {
                return false;
            }
            EmptyClipboard();
            let bytes = w.len() * 2;
            let mem = GlobalAlloc(GMEM_MOVEABLE, bytes);
            let mut ok = false;
            if !mem.is_null() {
                let p = GlobalLock(mem) as *mut u16;
                if !p.is_null() {
                    std::ptr::copy_nonoverlapping(w.as_ptr(), p, w.len());
                    GlobalUnlock(mem);
                    ok = !SetClipboardData(13 /* CF_UNICODETEXT */, mem as _).is_null();
                }
                if !ok {
                    GlobalFree(mem);
                }
            }
            CloseClipboard();
            ok
        }
    }

    /// Opens Explorer with the file selected.
    pub fn reveal(path: &std::path::Path) {
        let (op, exe, args) = (
            wide("open"),
            wide("explorer.exe"),
            wide(&format!("/select,\"{}\"", path.display())),
        );
        unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                op.as_ptr(),
                exe.as_ptr(),
                args.as_ptr(),
                std::ptr::null(),
                SW_SHOWNORMAL,
            );
        }
    }

    pub fn open_url(url: &str) {
        let (op, target) = (wide("open"), wide(url));
        unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                op.as_ptr(),
                target.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                SW_SHOWNORMAL,
            );
        }
    }

    /// Yes/No question owned by `owner`; the safe answer (No) is the default.
    pub fn confirm(owner: HWND, title: &str, text: &str) -> bool {
        let (t, m) = (wide(title), wide(text));
        unsafe {
            MessageBoxW(
                owner,
                m.as_ptr(),
                t.as_ptr(),
                MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2,
            ) == IDYES
        }
    }

    pub fn error_box(text: &str) {
        let (t, m) = (wide("Vocalis"), wide(text));
        unsafe {
            MessageBoxW(
                std::ptr::null_mut(),
                m.as_ptr(),
                t.as_ptr(),
                MB_OK | MB_ICONERROR,
            )
        };
    }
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
        .title(channel::app_name(&app.package_info().version))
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

fn open_setup_window(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("setup") {
        let _ = w.show();
        let _ = w.set_focus();
        return;
    }
    let _ = WebviewWindowBuilder::new(app, "setup", WebviewUrl::App("setup/index.html".into()))
        .title("Set up Vocalis")
        .inner_size(640.0, 640.0)
        .min_inner_size(560.0, 560.0)
        .resizable(true)
        .maximizable(false)
        .center()
        .build();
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

fn set_tray_recording(rec: bool) {
    let sh = shared();
    if sh.recording_icon.swap(rec, Ordering::SeqCst) == rec {
        return;
    }
    if let Some(t) = sh.tray.lock().unwrap().as_ref() {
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
            let (pw, ph) = (OVERLAY_W * scale, OVERLAY_H * scale);
            let _ = w.set_size(PhysicalSize::new(pw.round() as u32, ph.round() as u32));
            let _ = w.set_position(PhysicalPosition::new(
                (x + (ww - pw) / 2.0).round() as i32,
                (y + wh - ph - 8.0 * scale).round() as i32,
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
                let id = entry.as_ref().map(|e| e.id.clone());
                let has_raw = entry.as_ref().is_some_and(|e| !e.raw.is_empty());
                show_toast(
                    app,
                    json!({ "id": id, "message": message, "partial": partial, "canRetry": can_retry && entry.is_some(), "hasRaw": has_raw }),
                );
            }
        }
    }
}

// ---------- retry popup ----------

fn show_toast(app: &AppHandle, mut payload: Value) {
    let sh = shared();
    let Some(w) = app.get_webview_window("toast") else {
        return;
    };
    let visible = w.is_visible().unwrap_or(false);
    let more = if visible {
        sh.toast_failures.fetch_add(1, Ordering::SeqCst) + 1
    } else {
        sh.toast_failures.store(0, Ordering::SeqCst);
        0
    };
    if let Some((x, y, ww, wh, scale)) = work_area_at_cursor(app) {
        let (pw, ph) = (TOAST_W * scale, TOAST_H * scale);
        let _ = w.set_size(PhysicalSize::new(pw.round() as u32, ph.round() as u32));
        let _ = w.set_position(PhysicalPosition::new(
            (x + ww - pw - 12.0 * scale).round() as i32,
            (y + wh - ph - 12.0 * scale).round() as i32,
        ));
    }
    payload["more"] = json!(more);
    let _ = app.emit_to("toast", "toast:show", payload);
    if !visible {
        win::show_no_activate(win::hwnd_of(&w));
    }
    arm_toast_timer(60000);
}

fn arm_toast_timer(ms: u64) {
    let g = shared().toast_gen.fetch_add(1, Ordering::SeqCst) + 1;
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_millis(ms)).await;
        if shared().toast_gen.load(Ordering::SeqCst) == g {
            hide_toast();
        }
    });
}

fn hide_toast() {
    let sh = shared();
    let g = sh.toast_gen.fetch_add(1, Ordering::SeqCst) + 1;
    sh.toast_failures.store(0, Ordering::SeqCst);
    let _ = sh.app.emit_to("toast", "toast:hide", ());
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_millis(180)).await;
        if shared().toast_gen.load(Ordering::SeqCst) == g
            && let Some(w) = shared().app.get_webview_window("toast")
        {
            let _ = w.hide();
        }
    });
}

// ---------- tray ----------

fn tray_menu(app: &AppHandle) -> tauri::Result<Menu<tauri::Wry>> {
    let st = state(app);
    let s = st.store.lock().unwrap().settings().clone();
    let c = &st.controller;
    let label = format!("Dictate: hold {}", hotkeys::combo_label(&s.hotkeys.dictate));
    Menu::with_items(
        app,
        &[
            &MenuItem::with_id(app, "open", "Open Vocalis", true, None::<&str>)?,
            &PredefinedMenuItem::separator(app)?,
            &MenuItem::with_id(app, "hint", label, false, None::<&str>)?,
            &MenuItem::with_id(
                app,
                "handsfree",
                "Start hands-free dictation",
                !s.paused,
                None::<&str>,
            )?,
            &MenuItem::with_id(
                app,
                "retry",
                "Retry last dictation",
                c.has_last_audio(),
                None::<&str>,
            )?,
            &MenuItem::with_id(
                app,
                "paste",
                "Paste last result",
                !c.last_text().is_empty(),
                None::<&str>,
            )?,
            &MenuItem::with_id(
                app,
                "copy",
                "Copy last result",
                !c.last_text().is_empty(),
                None::<&str>,
            )?,
            &MenuItem::with_id(app, "voice", "Voice check…", true, None::<&str>)?,
            &PredefinedMenuItem::separator(app)?,
            &MenuItem::with_id(
                app,
                "pause",
                if s.paused {
                    "Resume Vocalis"
                } else {
                    "Pause Vocalis"
                },
                true,
                None::<&str>,
            )?,
            &MenuItem::with_id(app, "quit", "Quit Vocalis", true, None::<&str>)?,
        ],
    )
}

fn refresh_tray(app: &AppHandle) {
    let app2 = app.clone();
    let _ = app.run_on_main_thread(move || {
        if let Ok(menu) = tray_menu(&app2)
            && let Some(t) = shared().tray.lock().unwrap().as_ref()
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
        "pause" => {
            let paused = st.store.lock().unwrap().settings().paused;
            set_paused(app, !paused);
        }
        "quit" => quit(app),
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

fn quit(app: &AppHandle) {
    let st = state(app);
    st.controller.cancel(true);
    if let Some(h) = &st.hotkeys {
        h.shutdown();
    }
    st.store.lock().unwrap().flush();
    app.exit(0);
}

// ---------- commands ----------

type CmdResult<T> = Result<T, String>;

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
        "encryption": store.encryption(),
        "stats": store.stats(),
        "status": st.controller.status(),
        "version": app.package_info().version.to_string(),
        "versionLabel": channel::version_label(&app.package_info().version),
        "channel": channel::label(&app.package_info().version),
        "failedCount": store.failed_count(),
    })
}

#[tauri::command]
async fn app_state(app: AppHandle, window: WebviewWindow) -> CmdResult<Value> {
    guard(&window, &["app"])?;
    Ok(app_state_json(&app))
}

#[tauri::command]
async fn save_settings(
    app: AppHandle,
    window: WebviewWindow,
    partial: Value,
) -> CmdResult<Settings> {
    guard(&window, &["app", "setup"])?;
    let st = state(&app);
    let s = st.store.lock().unwrap().update_settings(&partial);
    if let Some(h) = &st.hotkeys {
        h.set_enabled(!s.paused);
        h.set_combos(s.hotkeys.clone());
    }
    let al = app.autolaunch();
    if s.launch_at_login {
        let _ = al.enable();
    } else {
        let _ = al.disable();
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
                        json!({ "ok": false, "error": format!("Vocalis keeps up to {} keys", store::MAX_KEYS) }),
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
async fn history(app: AppHandle, window: WebviewWindow, q: String) -> CmdResult<Vec<HistoryEntry>> {
    guard(&window, &["app"])?;
    Ok(state(&app).store.lock().unwrap().query_history(&q, 300))
}

#[tauri::command]
async fn delete_history(app: AppHandle, window: WebviewWindow, id: String) -> CmdResult<bool> {
    guard(&window, &["app"])?;
    state(&app).store.lock().unwrap().delete_history(&id);
    Ok(true)
}

#[tauri::command]
async fn clear_history(app: AppHandle, window: WebviewWindow) -> CmdResult<bool> {
    guard(&window, &["app"])?;
    state(&app).store.lock().unwrap().clear_history();
    Ok(true)
}

/// Writes the history as Markdown to Documents and shows the file.
#[tauri::command]
async fn export_history(app: AppHandle, window: WebviewWindow) -> CmdResult<String> {
    guard(&window, &["app"])?;
    let md = state(&app).store.lock().unwrap().history_markdown();
    let dir = app.path().document_dir().map_err(|e| e.to_string())?;
    let stamp = store::utc_minute(types::now_ms())
        .replace([' ', ':'], "-")
        .replace("-UTC", "");
    let path = dir.join(format!("Vocalis history {stamp}.md"));
    std::fs::write(&path, md).map_err(|e| e.to_string())?;
    win::reveal(&path);
    Ok(path.display().to_string())
}

#[tauri::command]
async fn retry_history(app: AppHandle, window: WebviewWindow, id: String) -> CmdResult<Value> {
    guard(&window, &["app"])?;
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
    if text.len() > 100_000 {
        return Ok(json!({ "ok": false, "error": "Invalid edit" }));
    }
    let st = state(&app);
    let mut store = st.store.lock().unwrap();
    let Some(entry) = store.get_history(&id).cloned() else {
        return Ok(json!({ "ok": false, "error": "This dictation no longer exists" }));
    };
    let after = text.trim().to_string();
    if after.is_empty() {
        return Ok(json!({ "ok": false, "error": "The text cannot be empty" }));
    }
    let before = if entry.text.is_empty() {
        entry.raw.clone()
    } else {
        entry.text.clone()
    };
    let words = prompts::count_words(&after);
    let a2 = after.clone();
    store.update_history(&id, move |h| {
        h.text = a2;
        h.words = words;
        h.edited = Some(true);
    });
    let s = store.settings().clone();
    let mut learned = vec![];
    if s.learn_from_edits && !before.is_empty() && before != after {
        learned = memory::learn_corrections(&before, &after);
        if !learned.is_empty() {
            let merged = memory::merge_corrections(&s.corrections, &learned, 300);
            store.update_settings(&json!({ "corrections": merged }));
        }
    }
    Ok(json!({ "ok": true, "learned": learned, "settings": store.settings() }))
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

const EXTERNAL_HOSTS: [&str; 2] = ["aistudio.google.com", "ai.google.dev"];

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
        && EXTERNAL_HOSTS.contains(&host.to_ascii_lowercase().as_str())
        && url.len() <= 500
        && !url.chars().any(|c| c.is_control() || c == ' ')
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
    let ok = win::confirm(
        win::hwnd_of(&window),
        "Erase all data",
        "Erase your API key, history, recordings, dictionary, snippets and settings?\n\nThis cannot be undone.",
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
    let _ = std::fs::remove_file(st.data_dir.join(SETUP_MARK));
    if let Some(h) = &st.hotkeys {
        h.set_enabled(true);
    }
    let _ = app.autolaunch().disable();
    refresh_tray(&app);
    Ok(true)
}

#[tauri::command]
async fn mics(window: WebviewWindow) -> CmdResult<Vec<String>> {
    guard(&window, &["app"])?;
    Ok(audio::list_inputs())
}

#[tauri::command]
async fn open_setup(app: AppHandle, window: WebviewWindow) -> CmdResult<()> {
    guard(&window, &["app"])?;
    open_setup_window(&app);
    Ok(())
}

#[tauri::command]
async fn overlay_action(app: AppHandle, window: WebviewWindow, name: String) -> CmdResult<()> {
    guard(&window, &["overlay"])?;
    let c = state(&app).controller.clone();
    match name.as_str() {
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

#[tauri::command]
async fn overlay_hit(window: WebviewWindow, rects: Vec<HitRect>) -> CmdResult<()> {
    guard(&window, &["overlay"])?;
    if rects.len() <= 4 {
        win::set_region(win::hwnd_of(&window), &rects);
    }
    Ok(())
}

#[tauri::command]
async fn toast_action(
    app: AppHandle,
    window: WebviewWindow,
    action: String,
    id: Option<String>,
) -> CmdResult<Value> {
    guard(&window, &["toast"])?;
    let st = state(&app);
    let entry = id
        .as_deref()
        .and_then(|id| st.store.lock().unwrap().get_history(id).cloned());
    Ok(match action.as_str() {
        "dismiss" => {
            hide_toast();
            Value::Null
        }
        "hover" => {
            arm_toast_timer(60000);
            Value::Null
        }
        "open-history" => {
            hide_toast();
            open_app_window(&app, true);
            send_app(&app, "navigate", json!("history"));
            Value::Null
        }
        "copy-raw" => {
            let ok = entry
                .as_ref()
                .is_some_and(|e| !e.raw.is_empty() && win::set_clipboard_text(&e.raw));
            json!({ "ok": ok })
        }
        "retry" if entry.is_some() => {
            shared().toast_gen.fetch_add(1, Ordering::SeqCst);
            let c = st.controller.clone();
            let r = c.retry_entry(&entry.unwrap().id).await;
            arm_toast_timer(if r["ok"] == json!(true) { 2500 } else { 60000 });
            r
        }
        _ => json!({ "ok": false }),
    })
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
    fn focus_app(&self, app: &AppInfo) -> bool {
        active_app::focus_app(app)
    }
    fn insert_text(&self, text: &str, restore_clipboard: bool, method: &str) -> &'static str {
        input::insert_text(text, restore_clipboard, method)
    }
    fn capture_selection(&self) -> String {
        input::capture_selection()
    }
    fn undo(&self) {
        input::tap(0x5A, &[0x11]);
    }
    fn type_live(&self, text: &str, paste: bool) -> bool {
        if paste {
            return input::insert_text(text, true, "paste") != "failed";
        }
        input::wait_modifiers_released(std::time::Duration::from_millis(1500));
        input::type_text(text).ok
    }
    fn mute_speakers(&self) -> bool {
        speaker::mute()
    }
    fn unmute_speakers(&self) {
        speaker::unmute()
    }
    fn erase(&self, chars: usize) -> bool {
        input::wait_modifiers_released(std::time::Duration::from_millis(1500));
        input::backspace(chars)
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
    fn start_mic(
        &self,
        device: &str,
        on_chunk: Box<dyn FnMut(Vec<u8>) + Send>,
        on_level: Box<dyn FnMut(f32) + Send>,
    ) -> Result<Box<dyn Mic>, String> {
        open_mic(device, on_chunk, on_level)
    }
}

fn open_mic(
    device: &str,
    on_chunk: Box<dyn FnMut(Vec<u8>) + Send>,
    on_level: Box<dyn FnMut(f32) + Send>,
) -> Result<Box<dyn Mic>, String> {
    #[cfg(debug_assertions)]
    if let Ok(path) = std::env::var("VOCALIS_FAKE_MIC") {
        return file_mic::start(&path, on_chunk, on_level);
    }
    audio::Recorder::start(device, on_chunk, on_level)
        .map(|r| Box::new(RecMic(r)) as Box<dyn Mic>)
        .map_err(|e| e.message())
}

/// Development builds only: VOCALIS_FAKE_MIC=<16 kHz mono PCM16 WAV> plays
/// the file as the microphone, in real time, for end-to-end tests.
#[cfg(debug_assertions)]
mod file_mic {
    use super::Mic;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    struct FileMic(Arc<AtomicBool>, Option<std::thread::JoinHandle<f32>>);

    impl Mic for FileMic {
        fn stop(mut self: Box<Self>) -> f32 {
            self.0.store(true, Ordering::SeqCst);
            self.1.take().and_then(|h| h.join().ok()).unwrap_or(0.0)
        }
    }

    pub fn start(
        path: &str,
        mut on_chunk: Box<dyn FnMut(Vec<u8>) + Send>,
        mut on_level: Box<dyn FnMut(f32) + Send>,
    ) -> Result<Box<dyn Mic>, String> {
        let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
        let at = bytes
            .windows(4)
            .position(|w| w == b"data")
            .ok_or("not a wav")?
            + 8;
        let pcm = bytes[at..].to_vec();
        let stop = Arc::new(AtomicBool::new(false));
        let s2 = stop.clone();
        let h = std::thread::spawn(move || {
            let mut peak = 0f32;
            for c in pcm.chunks(3200) {
                if s2.load(Ordering::SeqCst) {
                    break;
                }
                let n = c.len() / 2;
                let rms = (c
                    .chunks(2)
                    .map(|b| {
                        let v = i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0;
                        v * v
                    })
                    .sum::<f32>()
                    / n.max(1) as f32)
                    .sqrt();
                peak = peak.max(rms);
                on_level(rms);
                on_chunk(c.to_vec());
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            peak
        });
        Ok(Box::new(FileMic(stop, Some(h))))
    }
}

fn main() {
    let hidden = std::env::args().any(|a| a == "--hidden");
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            open_app_window(app, true);
        }))
        .plugin(tauri_plugin_autostart::init(tauri_plugin_autostart::MacosLauncher::LaunchAgent, Some(vec!["--hidden"])))
        .invoke_handler(tauri::generate_handler![
            app_state, save_settings, set_key, remove_key, clear_key, models, history, delete_history, clear_history,
            export_history, retry_history, edit_history, copy_text, record_hotkey,
            open_external, erase_all, mics, open_setup, overlay_action, overlay_hit, toast_action, setup_state, setup_record, setup_learn, setup_finish
        ])
        .setup(move |app| {
            let handle = app.handle().clone();
            let _ = SHARED.set(Arc::new(Shared {
                app: handle.clone(),
                overlay_gen: AtomicU64::new(0),
                toast_gen: AtomicU64::new(0),
                toast_failures: AtomicU64::new(0),
                overlay_visible: AtomicBool::new(false),
                tray: Mutex::new(None),
                recording_icon: AtomicBool::new(true),
            }));
            let data_dir = app.path().app_data_dir()?;
            let legacy = app.path().data_dir().ok().map(|d| d.join("vocalis"));
            let store = Arc::new(Mutex::new(Store::open(data_dir.clone(), legacy)));
            let settings = store.lock().unwrap().settings().clone();

            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<HotkeyEvent>();
            let hk = match Hotkeys::start(settings.hotkeys.clone(), tx) {
                Ok(h) => {
                    h.set_enabled(!settings.paused);
                    Some(h)
                }
                Err(e) => {
                    win::error_box(&format!("Could not start the global keyboard hook: {e}"));
                    None
                }
            };
            let controller = Controller::new(store.clone(), Arc::new(RealNative { hotkeys: hk.clone() }), Arc::new(GeminiAi), Arc::new(TauriUi));
            app.manage(AppState { store: store.clone(), controller: controller.clone(), hotkeys: hk, data_dir: data_dir.clone(), setup_rec: Mutex::new(None) });

            // Hotkeys drive the controller.
            let c = controller.clone();
            tauri::async_runtime::spawn(async move {
                while let Some(ev) = rx.recv().await {
                    match ev {
                        HotkeyEvent::Start { mode, hands_free } => c.start(mode.as_str(), hands_free),
                        HotkeyEvent::Stop => c.spawn(|c| async move { c.stop().await }),
                        HotkeyEvent::Cancel { silent } => c.cancel(silent),
                        HotkeyEvent::Lock => c.on_lock(),
                        HotkeyEvent::ModeChange(m) => c.on_mode(m.as_str()),
                        HotkeyEvent::Escape => c.on_escape(),
                        HotkeyEvent::PasteLast => c.spawn(|c| async move { c.paste_last_here().await }),
                    }
                }
            });

            if let Some(w) = floating(&handle, "overlay", "overlay/index.html", OVERLAY_W, OVERLAY_H) {
                // Nothing is clickable until the page reports what it draws.
                win::set_region(win::hwnd_of(&w), &[]);
            }
            floating(&handle, "toast", "toast/index.html", TOAST_W, TOAST_H);

            let tray = TrayIconBuilder::with_id("main")
                .tooltip(format!("Vocalis {}", channel::version_label(&handle.package_info().version)))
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
            if !data_dir.join(SETUP_MARK).exists() {
                open_setup_window(&handle);
            } else {
                let show = !hidden || !has_key;
                if open_app_window(&handle, show).is_none() {
                    win::error_box("Vocalis could not open its window. Check that Microsoft Edge WebView2 is installed.");
                }
            }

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
                state(app).store.lock().unwrap().flush();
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
        for bad in [
            "http://aistudio.google.com/",
            "https://aistudio.google.com.evil.com/",
            "https://user@aistudio.google.com/",
            "https://aistudio.google.com:444/",
            "https://evil.com/?https://aistudio.google.com/",
            "ms-settings:privacy-microphone2",
            "file:///C:/Windows/System32/calc.exe",
            "https://aistudio.google.com/ x",
        ] {
            assert!(!allowed_external(bad), "{bad}");
        }
    }
}
