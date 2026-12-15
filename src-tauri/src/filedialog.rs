//! The Windows Open dialog, owned by the app window. Saving uses
//! `win::save_as`.

use std::path::{Path, PathBuf};
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::Controls::Dialogs::{
    GetOpenFileNameW, OFN_EXPLORER, OFN_FILEMUSTEXIST, OFN_HIDEREADONLY, OFN_NOCHANGEDIR,
    OFN_PATHMUSTEXIST, OPENFILENAMEW,
};

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

/// Asks for an existing file to open. `filters` are (label, pattern) pairs.
/// None when the person cancels.
pub fn open(owner: HWND, title: &str, dir: &Path, filters: &[(&str, &str)]) -> Option<PathBuf> {
    let mut file = vec![0u16; 1024];
    let mut filter: Vec<u16> = Vec::new();
    for (label, pattern) in filters {
        filter.extend(label.encode_utf16().chain([0]));
        filter.extend(pattern.encode_utf16().chain([0]));
    }
    filter.push(0);
    let (title, dir) = (wide(title), wide(&dir.display().to_string()));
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
    ofn.Flags =
        OFN_EXPLORER | OFN_NOCHANGEDIR | OFN_PATHMUSTEXIST | OFN_FILEMUSTEXIST | OFN_HIDEREADONLY;
    if unsafe { GetOpenFileNameW(&mut ofn) } == 0 {
        return None;
    }
    let len = file.iter().position(|&c| c == 0).unwrap_or(file.len());
    Some(String::from_utf16_lossy(&file[..len]).into())
}
