//! Windows Hello (face, fingerprint or PIN) before History opens.
//!
//! This is a convenience lock against someone at your unlocked PC, not a
//! security boundary: History stays encrypted for your Windows account as
//! before, and anyone signed in as you could still read the files with
//! enough effort. The prompt is owned by the Vocalis window
//! (`IUserConsentVerifierInterop`), as a desktop app must ask for it.

use windows::Foundation::IAsyncOperation;
use windows::Security::Credentials::UI::{
    UserConsentVerificationResult, UserConsentVerifier, UserConsentVerifierAvailability,
};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::WinRT::IUserConsentVerifierInterop;
use windows::core::{HSTRING, factory};

/// Runs `f` with COM set up on this (blocking) thread.
fn with_com<T>(f: impl FnOnce() -> T) -> T {
    // SAFETY: plain COM set-up on the current thread, balanced below when it
    // succeeded (S_OK or S_FALSE).
    let init = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    let out = f();
    if init.is_ok() {
        // SAFETY: matches the successful CoInitializeEx above.
        unsafe { CoUninitialize() };
    }
    out
}

/// Whether Windows Hello can be asked for: None if it can, else why not.
/// Blocking: call off the async threads.
pub fn unavailable() -> Option<&'static str> {
    with_com(|| {
        let a = UserConsentVerifier::CheckAvailabilityAsync()
            .and_then(|op| op.join())
            .unwrap_or(UserConsentVerifierAvailability::DeviceNotPresent);
        match a {
            UserConsentVerifierAvailability::Available => None,
            UserConsentVerifierAvailability::NotConfiguredForUser => {
                Some("Set up Windows Hello (a PIN is enough) in Windows Settings first")
            }
            UserConsentVerifierAvailability::DisabledByPolicy => {
                Some("Windows Hello is turned off on this PC by its administrator")
            }
            UserConsentVerifierAvailability::DeviceBusy => Some("Windows Hello is busy. Try again"),
            _ => Some("Windows Hello is not available on this PC"),
        }
    })
}

/// Asks for Windows Hello over the window `hwnd`. Ok(()) once the person
/// is verified, else why not. Blocking: call off the async threads.
pub fn verify(hwnd: isize, message: &str) -> Result<(), &'static str> {
    with_com(|| {
        let interop = factory::<UserConsentVerifier, IUserConsentVerifierInterop>()
            .map_err(|_| "Windows Hello is not available on this PC")?;
        // SAFETY: `hwnd` is the live Vocalis window that asked; the call
        // only reads it to own the prompt.
        let op: IAsyncOperation<UserConsentVerificationResult> = unsafe {
            interop.RequestVerificationForWindowAsync(HWND(hwnd as _), &HSTRING::from(message))
        }
        .map_err(|_| "Windows Hello is not available on this PC")?;
        match op.join() {
            Ok(UserConsentVerificationResult::Verified) => Ok(()),
            Ok(UserConsentVerificationResult::Canceled) => Err("Cancelled"),
            Ok(UserConsentVerificationResult::RetriesExhausted) => {
                Err("Too many tries. Try again later")
            }
            Ok(UserConsentVerificationResult::NotConfiguredForUser) => {
                Err("Set up Windows Hello (a PIN is enough) in Windows Settings first")
            }
            Ok(UserConsentVerificationResult::DisabledByPolicy) => {
                Err("Windows Hello is turned off on this PC by its administrator")
            }
            Ok(UserConsentVerificationResult::DeviceBusy) => {
                Err("Windows Hello is busy. Try again")
            }
            _ => Err("Windows Hello is not available on this PC"),
        }
    })
}
