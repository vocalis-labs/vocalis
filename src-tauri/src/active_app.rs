//! Foreground window lookup through Win32. Port of src/main/activeApp.js.
//! Used to choose a writing style per app and to refocus the target window;
//! the title is never stored.

use crate::types::*;
use windows_sys::Win32::Foundation::{CloseHandle, HWND};
use windows_sys::Win32::System::Threading::{
    AttachThreadInput, GetCurrentThreadId, OpenProcess, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, GetForegroundWindow, GetWindowTextW, GetWindowThreadProcessId, IsWindow,
    SetForegroundWindow,
};

/// The window that has focus right now, or `None` (no foreground window, for
/// example while the secure desktop is up).
pub fn get_active_app() -> Option<AppInfo> {
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.is_null() {
            return None;
        }
        let mut title_buf = [0u16; 512];
        let n = GetWindowTextW(hwnd, title_buf.as_mut_ptr(), title_buf.len() as i32);
        let title = if n > 0 {
            String::from_utf16_lossy(&title_buf[..n as usize])
        } else {
            String::new()
        };
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, &mut pid);
        Some(AppInfo {
            process: process_name(pid).unwrap_or_default(),
            title,
            pid,
            hwnd: hwnd as isize,
        })
    }
}

/// The lower-case exe name of a process, e.g. "chrome.exe".
pub fn process_name(pid: u32) -> Option<String> {
    if pid == 0 {
        return None;
    }
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return None;
        }
        let mut name_buf = vec![0u16; 1024];
        let mut size = name_buf.len() as u32;
        let ok =
            QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, name_buf.as_mut_ptr(), &mut size)
                != 0;
        CloseHandle(h);
        ok.then(|| {
            let full = String::from_utf16_lossy(&name_buf[..size as usize]);
            basename(&full).to_lowercase()
        })
    }
}

fn basename(path: &str) -> &str {
    path.rsplit(['\\', '/']).next().unwrap_or(path)
}

/// Friendly app name for prompts and history, e.g. "chrome.exe" -> "Chrome".
pub fn friendly_name(app: Option<&AppInfo>) -> String {
    let Some(app) = app else { return String::new() };
    if app.process.is_empty() {
        return String::new();
    }
    let p = app.process.as_str();
    let base = if p.len() >= 4 && p[p.len() - 4..].eq_ignore_ascii_case(".exe") {
        &p[..p.len() - 4]
    } else {
        p
    };
    let known = match base {
        "winword" => Some("Microsoft Word"),
        "olk" | "outlook" => Some("Outlook"),
        "code" => Some("VS Code"),
        "windowsterminal" => Some("Windows Terminal"),
        "msedge" => Some("Edge"),
        "chrome" => Some("Chrome"),
        "ms-teams" => Some("Teams"),
        _ => None,
    };
    if let Some(k) = known {
        return k.to_string();
    }
    // JS: base.charAt(0).toUpperCase() + base.slice(1)
    let mut chars = base.chars();
    match chars.next() {
        Some(c) => c.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// Brings a window captured earlier by `get_active_app()` back to the front.
/// Returns true when the window is (or was reported to become) foreground.
pub fn focus_app(app: &AppInfo) -> bool {
    if app.hwnd == 0 {
        return false;
    }
    let hwnd = app.hwnd as HWND;
    unsafe {
        if IsWindow(hwnd) == 0 {
            return false;
        }
        if GetForegroundWindow() == hwnd {
            return true;
        }
        if SetForegroundWindow(hwnd) != 0 && GetForegroundWindow() == hwnd {
            return true;
        }
        // Foreground lock: Windows only lets the foreground process (or the
        // one that got the last input) change the foreground window. Joining
        // the current foreground thread's input queue for the duration of
        // the call lifts that restriction. Detach again at once.
        let fg = GetForegroundWindow();
        let me = GetCurrentThreadId();
        let fg_thread = if fg.is_null() {
            0
        } else {
            GetWindowThreadProcessId(fg, std::ptr::null_mut())
        };
        let attached =
            fg_thread != 0 && fg_thread != me && AttachThreadInput(me, fg_thread, 1) != 0;
        BringWindowToTop(hwnd);
        let ok = SetForegroundWindow(hwnd) != 0;
        if attached {
            AttachThreadInput(me, fg_thread, 0);
        }
        ok || GetForegroundWindow() == hwnd
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(p: &str) -> AppInfo {
        AppInfo {
            process: p.into(),
            ..Default::default()
        }
    }

    #[test]
    fn friendly() {
        assert_eq!(friendly_name(None), "");
        assert_eq!(friendly_name(Some(&app(""))), "");
        assert_eq!(friendly_name(Some(&app("chrome.exe"))), "Chrome");
        assert_eq!(friendly_name(Some(&app("winword.exe"))), "Microsoft Word");
        assert_eq!(friendly_name(Some(&app("ms-teams.exe"))), "Teams");
        assert_eq!(friendly_name(Some(&app("notepad.exe"))), "Notepad");
        assert_eq!(friendly_name(Some(&app("slack"))), "Slack");
    }

    #[test]
    fn basename_works() {
        assert_eq!(basename(r"C:\Windows\System32\notepad.exe"), "notepad.exe");
        assert_eq!(basename("x.exe"), "x.exe");
    }

    #[test]
    fn active_app_does_not_panic() {
        let _ = get_active_app();
    }
}
