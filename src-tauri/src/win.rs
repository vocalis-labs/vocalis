//! Win32 helpers: window styles and click-through regions, the cursor
//! position, the clipboard, Explorer and browser links, and message boxes.

use windows_sys::Win32::Foundation::{GlobalFree, HWND, POINT};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows_sys::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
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
