//! Thin wrapper over Windows DPAPI (CryptProtectData / CryptUnprotectData),
//! bound to the current Windows user. Used only by the store. On other
//! platforms every call fails, so the store runs without encryption.

/// Encrypts `data` for the current user. `entropy` is an extra secret the
/// same call to [`unprotect`] must repeat (an empty slice means none).
pub fn protect(data: &[u8], entropy: &[u8]) -> Option<Vec<u8>> {
    imp::call(data, entropy, true)
}

/// Decrypts what [`protect`] (or any DPAPI user-scope caller with the same
/// entropy) produced. `None` if the blob is damaged or belongs to another user.
pub fn unprotect(data: &[u8], entropy: &[u8]) -> Option<Vec<u8>> {
    imp::call(data, entropy, false)
}

#[cfg(windows)]
mod imp {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
    };

    pub fn call(data: &[u8], entropy: &[u8], encrypt: bool) -> Option<Vec<u8>> {
        let input = CRYPT_INTEGER_BLOB {
            cbData: u32::try_from(data.len()).ok()?,
            pbData: data.as_ptr() as *mut u8,
        };
        let ent = CRYPT_INTEGER_BLOB {
            cbData: u32::try_from(entropy.len()).ok()?,
            pbData: entropy.as_ptr() as *mut u8,
        };
        let ent_ptr: *const CRYPT_INTEGER_BLOB = if entropy.is_empty() {
            std::ptr::null()
        } else {
            &ent
        };
        let mut out = CRYPT_INTEGER_BLOB {
            cbData: 0,
            pbData: std::ptr::null_mut(),
        };
        // SAFETY: every pointer is valid for the duration of the call; DPAPI
        // only reads the input blobs and allocates `out` with LocalAlloc.
        let ok = unsafe {
            if encrypt {
                CryptProtectData(
                    &input,
                    std::ptr::null(),
                    ent_ptr,
                    std::ptr::null(),
                    std::ptr::null(),
                    CRYPTPROTECT_UI_FORBIDDEN,
                    &mut out,
                )
            } else {
                CryptUnprotectData(
                    &input,
                    std::ptr::null_mut(),
                    ent_ptr,
                    std::ptr::null(),
                    std::ptr::null(),
                    CRYPTPROTECT_UI_FORBIDDEN,
                    &mut out,
                )
            }
        };
        if ok == 0 || out.pbData.is_null() {
            return None;
        }
        // SAFETY: on success DPAPI returns `cbData` readable bytes at `pbData`,
        // which we copy and then release with LocalFree as documented.
        unsafe {
            let v = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
            // Plain text must not linger in freed memory.
            if !encrypt {
                std::ptr::write_bytes(out.pbData, 0, out.cbData as usize);
            }
            LocalFree(out.pbData as _);
            Some(v)
        }
    }
}

#[cfg(not(windows))]
mod imp {
    pub fn call(_data: &[u8], _entropy: &[u8], _encrypt: bool) -> Option<Vec<u8>> {
        None
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_entropy() {
        let blob = protect(b"hello", b"e1").expect("DPAPI available");
        assert_ne!(&blob[..], b"hello");
        assert_eq!(unprotect(&blob, b"e1").as_deref(), Some(&b"hello"[..]));
        assert!(unprotect(&blob, b"e2").is_none());
        assert!(unprotect(b"garbage", b"e1").is_none());
        let empty = protect(b"", b"").expect("empty input");
        assert_eq!(unprotect(&empty, b"").as_deref(), Some(&b""[..]));
    }
}
