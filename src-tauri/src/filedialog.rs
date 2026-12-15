//! The Windows Open and Save dialogs, owned by the app window.

use std::path::{Path, PathBuf};
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::Controls::Dialogs::{
    GetOpenFileNameW, GetSaveFileNameW, OFN_EXPLORER, OFN_FILEMUSTEXIST, OFN_HIDEREADONLY,
    OFN_NOCHANGEDIR, OFN_OVERWRITEPROMPT, OFN_PATHMUSTEXIST, OPENFILENAMEW,
};

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

/// Asks for a file to save (`save`) or to open. `filters` are (label,
/// pattern) pairs; the first gives the extension added to a saved name that
/// has none. None when the person cancels.
pub fn pick(
    owner: HWND,
    save: bool,
    title: &str,
    dir: &Path,
    name: &str,
    filters: &[(&str, &str)],
) -> Option<PathBuf> {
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
    // SAFETY: an all-zero OPENFILENAMEW is valid; the fields set below point
    // at buffers that live until the call returns.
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
    ofn.Flags = OFN_EXPLORER | OFN_NOCHANGEDIR | OFN_PATHMUSTEXIST;
    let ok = unsafe {
        if save {
            ofn.Flags |= OFN_OVERWRITEPROMPT;
            GetSaveFileNameW(&mut ofn)
        } else {
            ofn.Flags |= OFN_FILEMUSTEXIST | OFN_HIDEREADONLY;
            GetOpenFileNameW(&mut ofn)
        }
    };
    if ok == 0 {
        return None;
    }
    let len = file.iter().position(|&c| c == 0).unwrap_or(file.len());
    Some(String::from_utf16_lossy(&file[..len]).into())
}
