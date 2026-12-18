//! Win32 helpers: window styles and click-through regions, the cursor
//! position, the clipboard, Explorer and browser links, message boxes and
//! the Save As dialog.

use windows_sys::Win32::Foundation::{GlobalFree, HWND, POINT};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows_sys::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows_sys::Win32::UI::Controls::Dialogs::{
    GetSaveFileNameW, OFN_EXPLORER, OFN_NOCHANGEDIR, OFN_OVERWRITEPROMPT, OFN_PATHMUSTEXIST,
    OPENFILENAMEW,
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

/// The PC's local date and time: (year, month, day, weekday 0 = Sunday,
/// hour, minute) and local time minus UTC in minutes.
pub fn local_now() -> ((u16, u16, u16, u16, u16, u16), i64) {
    use windows_sys::Win32::System::SystemInformation::{GetLocalTime, GetSystemTime};
    let (mut l, mut u) = unsafe { (std::mem::zeroed(), std::mem::zeroed()) };
    unsafe {
        GetLocalTime(&mut l);
        GetSystemTime(&mut u);
    }
    let mins = |t: &windows_sys::Win32::Foundation::SYSTEMTIME| {
        // Days only matter across midnight: compare by day of month, which
        // differs by at most one.
        t.wHour as i64 * 60 + t.wMinute as i64
    };
    let mut offset = mins(&l) - mins(&u);
    if l.wDay != u.wDay {
        let local_ahead = (l.wYear, l.wMonth, l.wDay) > (u.wYear, u.wMonth, u.wDay);
        offset += if local_ahead { 1440 } else { -1440 };
    }
    (
        (l.wYear, l.wMonth, l.wDay, l.wDayOfWeek, l.wHour, l.wMinute),
        offset,
    )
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

/// The Windows Save As dialog, owned by `owner`, starting in `dir` with the
/// name `name`. `filters` are (label, pattern) pairs; the first is the
/// default and gives the extension added when the name has none.
/// None when the person cancels.
pub fn save_as(
    owner: HWND,
    title: &str,
    dir: &std::path::Path,
    name: &str,
    filters: &[(&str, &str)],
) -> Option<std::path::PathBuf> {
    let mut file = vec![0u16; 1024];
    for (i, c) in name.encode_utf16().take(1000).enumerate() {
        file[i] = c;
    }
    let mut filter: Vec<u16> = Vec::new();
    for (label, pattern) in filters {
        filter.extend(label.encode_utf16().chain([0]));
        filter.extend(pattern.encode_utf16().chain([0]));
    }
    filter.push(0);
    let ext = filters
        .first()
        .map(|f| f.1.trim_start_matches("*.").to_string())
        .unwrap_or_default();
    let (title, dir, ext) = (wide(title), wide(&dir.display().to_string()), wide(&ext));
    let mut ofn: OPENFILENAMEW = unsafe { std::mem::zeroed() };
    ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
    ofn.hwndOwner = owner;
    ofn.lpstrFilter = filter.as_ptr();
    ofn.nFilterIndex = 1;
    ofn.lpstrFile = file.as_mut_ptr();
    ofn.nMaxFile = file.len() as u32;
    ofn.lpstrInitialDir = dir.as_ptr();
    ofn.lpstrTitle = title.as_ptr();
    ofn.lpstrDefExt = ext.as_ptr();
    ofn.Flags = OFN_EXPLORER | OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR;
    if unsafe { GetSaveFileNameW(&mut ofn) } == 0 {
        return None;
    }
    let len = file.iter().position(|&c| c == 0).unwrap_or(file.len());
    Some(String::from_utf16_lossy(&file[..len]).into())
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

/// The Windows version and build, such as "10.0.26100", for a bug report.
/// `RtlGetVersion` reports the real version; `GetVersionExW` reports 6.2 to
/// a program whose manifest does not list Windows 10.
pub fn windows_version() -> String {
    use windows_sys::Wdk::System::SystemServices::RtlGetVersion;
    use windows_sys::Win32::System::SystemInformation::OSVERSIONINFOW;
    let mut v = OSVERSIONINFOW {
        dwOSVersionInfoSize: std::mem::size_of::<OSVERSIONINFOW>() as u32,
        ..Default::default()
    };
    // SAFETY: `v` is a valid OSVERSIONINFOW with its size set, which is all
    // the call reads; it only writes inside it.
    if unsafe { RtlGetVersion(&mut v) } != 0 {
        return String::new();
    }
    format!(
        "{}.{}.{}",
        v.dwMajorVersion, v.dwMinorVersion, v.dwBuildNumber
    )
}
