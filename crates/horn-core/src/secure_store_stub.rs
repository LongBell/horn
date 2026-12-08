//! Secure secret storage using Windows DPAPI (CryptProtectData / CryptUnprotectData).
//!
//! On **Windows**, secrets are encrypted with the user's DPAPI master key via the
//! Win32 `CryptProtectData` / `CryptUnprotectData` APIs.  The ciphertext is then
//! base64-encoded for safe JSON serialisation.
//!
//! On **non-Windows** platforms this module provides a **development stub**:
//! plaintext is merely base64-encoded — **no actual encryption is performed**.
//! This allows the build to succeed on macOS / Linux during development, but the
//! stored values are trivially reversible.  Do NOT deploy this stub in production.

use crate::session::SecureStoreError;
use base64::{engine::general_purpose::STANDARD, Engine};

/// Encrypt a plaintext secret and return a base64-encoded string.
///
/// # Windows behaviour
/// Calls `CryptProtectData` (interactive policy allows UI prompt unless
/// `CRYPTPROTECT_PROMPTSTRUCT` flags suppress it).  Result is base64-encoded.
///
/// # Non-Windows stub
/// **⚠️ DECRYPTION STUB — NOT SECURE ⚠️**
/// Simply base64-encodes the plaintext.  Reversible by anyone with file access.
pub fn protect_secret(plaintext: &str) -> Result<String, SecureStoreError> {
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::BSTR;
        use windows::Win32::Security::CRYPTPROTECT_PROMPTSTRUCT;
        use windows::Win32::Security::Cryptography::{CryptProtectData, DATA_BLOB};

        let plaintext_wide: Vec<u16> = plaintext.encode_utf16().chain(Some(0)).collect();
        let in_blob = DATA_BLOB {
            cbData: (plaintext_wide.len() * 2) as u32,
            pbData: plaintext_wide.as_ptr() as *mut _,
        };

        // Zero-length prompt struct → no UI dialog.
        let cps = CRYPTPROTECT_PROMPTSTRUCT {
            cbSize: std::mem::size_of::<CRYPTPROTECT_PROMPTSTRUCT>() as u32,
            ..Default::default()
        };

        let mut out_blob: DATA_BLOB = unsafe { std::mem::zeroed() };
        unsafe {
            CryptProtectData(
                &in_blob,
                None,
                None,
                None,
                Some(&cps),
                0, // CRYPTPROTECT_LOCAL_MACHINE = 0 (user-level protection)
                &mut out_blob,
            )
            .map_err(|e| SecureStoreError::EncryptionError(format!("CryptProtectData: {e}")))?;
        }

        // Convert DATA_BLOB to base64 string.
        let bytes = unsafe {
            std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize)
        };
        // Free the allocated blob (DPAPI allocates via LocalAlloc).
        unsafe {
            use windows::Win32::Foundation::LocalFree;
            let _ = LocalFree(out_blob.pbData as *mut _);
        }

        Ok(STANDARD.encode(bytes))
    }

    #[cfg(not(windows))]
    {
        // Stub: base64-encode only. NOT encrypted.
        // This allows cross-platform compilation, but DO NOT use in production.
        Ok(STANDARD.encode(plaintext.as_bytes()))
    }
}

/// Decrypt a previously-protected secret (base64-encoded input).
///
/// # Windows behaviour
/// Calls `CryptUnprotectData` to decrypt, then UTF-16 → UTF-8 decode.
///
/// # Non-Windows stub
/// **⚠️ DECRYPTION STUB — NOT SECURE ⚠️**
/// Simply base64-decodes and returns the plaintext.
pub fn unprotect_secret(encoded: &str) -> Result<String, SecureStoreError> {
    #[cfg(windows)]
    {
        use windows::Win32::Security::Cryptography::{CryptUnprotectData, DATA_BLOB};

        let bytes = STANDARD.decode(encoded).map_err(|e| {
            SecureStoreError::DecryptionError(format!("base64 decode failed: {e}"))
        })?;

        let in_blob = DATA_BLOB {
            cbData: bytes.len() as u32,
            pbData: bytes.as_ptr() as *mut _,
        };

        let mut out_blob: DATA_BLOB = unsafe { std::mem::zeroed() };
        unsafe {
            CryptUnprotectData(
                &in_blob,
                None,
                None,
                None,
                None,
                0,
                &mut out_blob,
            )
            .map_err(|e| SecureStoreError::DecryptionError(format!("CryptUnprotectData: {e}")))?;
        }

        // DATA_BLOB may contain arbitrary binary — we treat it as UTF-16LE.
        let data = unsafe {
            std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize)
        };
        // Remove trailing null if present (CryptUnprotectData appends one for strings).
        let data: &[u16] = if data.len() >= 2 && data[data.len() - 2] == 0 {
            &data[..data.len() - 2]
        } else {
            data
        };
        let utf16_str = std::str::from_utf16(data).map_err(|e| {
            SecureStoreError::DecryptionError(format!("UTF-16 decode failed: {e}"))
        })?;
        // Free the allocated blob.
        unsafe {
            use windows::Win32::Foundation::LocalFree;
            let _ = LocalFree(out_blob.pbData as *mut _);
        }

        Ok(utf16_str.to_string())
    }

    #[cfg(not(windows))]
    {
        // Stub: base64-decode only. NOT decrypted.
        let bytes = STANDARD.decode(encoded).map_err(|e| {
            SecureStoreError::DecryptionError(format!("base64 decode failed: {e}"))
        })?;
        String::from_utf8(bytes).map_err(|e| {
            SecureStoreError::DecryptionError(format!("UTF-8 decode failed: {e}"))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_protect_unprotect_roundtrip() {
        let plaintext = "MyS3cretP@ssw0rd!";
        let encoded = protect_secret(plaintext).expect("protect should succeed");
        let decoded = unprotect_secret(&encoded).expect("unprotect should succeed");
        // On Windows the round-trip recovers exact plaintext.
        // On non-Windows stub, base64 → base64 also round-trips cleanly.
        assert_eq!(decoded, plaintext);
    }

    #[test]
    fn test_protect_unprotect_empty() {
        let plaintext = "";
        let encoded = protect_secret(plaintext).expect("protect empty should succeed");
        let decoded = unprotect_secret(&encoded).expect("unprotect empty should succeed");
        assert_eq!(decoded, plaintext);
    }

    #[test]
    fn test_protect_unprotect_unicode() {
        let plaintext = "密碼 🔐 pass";
        let encoded = protect_secret(plaintext).expect("protect unicode should succeed");
        let decoded = unprotect_secret(&encoded).expect("unprotect unicode should succeed");
        assert_eq!(decoded, plaintext);
    }

    #[test]
    fn test_stored_value_not_plaintext() {
        // On non-Windows stub, the encoded value is base64(plaintext) — different
        // from raw plaintext, so at least it's not stored in cleartext in JSON.
        // On Windows it's base64(DPAPI ciphertext) — definitely not plaintext.
        let plaintext = "S3cret!";
        let encoded = protect_secret(plaintext).expect("protect should succeed");
        assert_ne!(encoded, plaintext);
    }
}
