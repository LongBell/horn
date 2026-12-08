use crate::session::SecureStoreError;
use base64::{engine::general_purpose::STANDARD, Engine};
use windows::Win32::Security::Cryptography::{
    CryptProtectData, CryptUnprotectData, CRYPTPROTECT_PROMPTSTRUCT, CRYPT_INTEGER_BLOB,
};
use windows::Win32::Foundation::HLOCAL;

/// Encrypt a plaintext secret and return a base64-encoded string.
///
/// Calls `CryptProtectData` with user-level protection (`CRYPTPROTECT_LOCAL_MACHINE = 0`).
/// No UI prompt is shown (default behaviour).
pub fn protect_secret(plaintext: &str) -> Result<String, SecureStoreError> {
    let plaintext_wide: Vec<u16> = plaintext.encode_utf16().chain(Some(0)).collect();
    // Build the blob via raw pointer access.
    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: (plaintext_wide.len() * 2) as u32,
        pbData: plaintext_wide.as_ptr() as *mut u8,
    };

    let cps = CRYPTPROTECT_PROMPTSTRUCT {
        cbSize: std::mem::size_of::<CRYPTPROTECT_PROMPTSTRUCT>() as u32,
        ..Default::default()
    };

    let mut out_blob: CRYPT_INTEGER_BLOB = unsafe { std::mem::zeroed() };

    // CRYPTPROTECT_LOCAL_MACHINE = 0 (user-level protection)
    let protected = unsafe {
        CryptProtectData(
            &in_blob,
            None,
            None,
            None,
            Some(&cps),
            0,
            &mut out_blob,
        )
    };

    if protected.is_err() {
        return Err(SecureStoreError::EncryptionError(
            "CryptProtectData failed".to_string(),
        ));
    }

    // SAFETY: out_blob.pbData points to valid memory of size cbData.
    let bytes = unsafe { std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize) };
    let encoded = STANDARD.encode(bytes);

    // Free the allocated blob (DPAPI allocates via LocalAlloc/HLocalFree).
    if !out_blob.pbData.is_null() {
        unsafe {
            let _ = windows::Win32::Foundation::LocalFree(HLOCAL(out_blob.pbData.cast()));
        }
    }

    Ok(encoded)
}

/// Decrypt a previously-protected secret (base64-encoded input).
pub fn unprotect_secret(encoded: &str) -> Result<String, SecureStoreError> {
    let bytes = STANDARD.decode(encoded).map_err(|e| {
        SecureStoreError::DecryptionError(format!("base64 decode failed: {e}"))
    })?;

    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: bytes.len() as u32,
        pbData: bytes.as_ptr() as *mut u8,
    };

    let mut out_blob: CRYPT_INTEGER_BLOB = unsafe { std::mem::zeroed() };

    // flags = 0 (user-level)
    let protected = unsafe {
        CryptUnprotectData(
            &in_blob,
            None,
            None,
            None,
            None,
            0,
            &mut out_blob,
        )
    };

    if protected.is_err() {
        return Err(SecureStoreError::DecryptionError(
            "CryptUnprotectData failed".to_string(),
        ));
    }

    // SAFETY: out_blob.pbData points to valid memory of size cbData.
    let data = unsafe { std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize) };

    // DPAPI returns UTF-16LE; reconstruct via byte pairs (avoids alignment UB).
    let mut u16_vec: Vec<u16> = data
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    if matches!(u16_vec.last(), Some(0)) {
        u16_vec.pop();
    }

    let result = String::from_utf16(&u16_vec).map_err(|e| {
        SecureStoreError::DecryptionError(format!("UTF-16 decode failed: {e}"))
    });

    if !out_blob.pbData.is_null() {
        unsafe {
            let _ = windows::Win32::Foundation::LocalFree(HLOCAL(out_blob.pbData.cast()));
        }
    }

    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_protect_unprotect_roundtrip() {
        let plaintext = "MyS3cretP@ssw0rd!";
        let encoded = protect_secret(plaintext).expect("protect should succeed");
        let decoded = unprotect_secret(&encoded).expect("unprotect should succeed");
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
        let plaintext = "S3cret!";
        let encoded = protect_secret(plaintext).expect("protect should succeed");
        assert_ne!(encoded, plaintext);
    }
}
