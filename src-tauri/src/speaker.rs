//! Mutes the speakers while a dictation records (Settings: "Mute other sound
//! while I dictate"), so music or a video does not leak into the microphone.
//! Only a mute that Vocalis itself set is ever undone.

use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{IMMDeviceEnumerator, MMDeviceEnumerator, eConsole, eRender};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
};

fn endpoint() -> windows::core::Result<IAudioEndpointVolume> {
    unsafe {
        // Already initialised on this thread is fine.
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let speaker = devices.GetDefaultAudioEndpoint(eRender, eConsole)?;
        speaker.Activate(CLSCTX_ALL, None)
    }
}

/// Mutes the default speakers. True only if they were playing (not muted)
/// and are muted now, i.e. the caller must unmute them later.
pub fn mute() -> bool {
    let Ok(v) = endpoint() else { return false };
    unsafe {
        match v.GetMute() {
            Ok(m) if !m.as_bool() => v.SetMute(true, std::ptr::null()).is_ok(),
            _ => false,
        }
    }
}

pub fn unmute() {
    if let Ok(v) = endpoint() {
        unsafe {
            let _ = v.SetMute(false, std::ptr::null());
        }
    }
}

#[cfg(test)]
mod tests {
    /// Reads (never changes) the speaker mute state: proves the COM calls work.
    #[test]
    #[ignore]
    fn reads_the_speaker_state() {
        let v = super::endpoint().expect("default speaker endpoint");
        let muted = unsafe { v.GetMute() }.expect("GetMute");
        println!("speakers muted: {}", muted.as_bool());
    }
}
