use crate::db::AppDatabase;
use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use serde::Deserialize;
use std::path::Path;
use std::sync::atomic::{compiler_fence, Ordering};
use thiserror::Error;

const DPAPI_PREFIX_V1: &str = "fnd-dpapi-v1:";
const DPAPI_PREFIX_V2: &str = "fnd-dpapi-v2:";
const DPAPI_APP_ENTROPY: &[u8] = b"org.free-new-desk.desktop::dpapi-v2::entropy";

#[derive(Debug, Error)]
pub enum CredError {
    #[error("Windows DPAPI operation failed")]
    DpapiFailed,
    #[error("AES-GCM decryption failed")]
    DecryptFailed,
    #[error("Invalid credential payload format")]
    InvalidPayload,
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
}

#[derive(Debug, Deserialize)]
struct ElectronLocalState {
    os_crypt: Option<OsCryptState>,
}

#[derive(Debug, Deserialize)]
struct OsCryptState {
    encrypted_key: Option<String>,
}

/// Volatile zeroization resistant to compiler dead-store elimination.
pub fn zeroize_bytes(buf: &mut [u8]) {
    for b in buf.iter_mut() {
        unsafe {
            std::ptr::write_volatile(b, 0);
        }
    }
    compiler_fence(Ordering::SeqCst);
}

#[cfg(windows)]
fn dpapi_protect_inner(plaintext: &[u8], entropy: Option<&[u8]>) -> Result<Vec<u8>, CredError> {
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CryptProtectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };

    let input = CRYPT_INTEGER_BLOB {
        cbData: plaintext.len() as u32,
        pbData: plaintext.as_ptr() as *mut u8,
    };
    let entropy_blob = entropy.map(|e| CRYPT_INTEGER_BLOB {
        cbData: e.len() as u32,
        pbData: e.as_ptr() as *mut u8,
    });
    let entropy_ptr = entropy_blob.as_ref().map(|b| b as *const _).unwrap_or(null());
    let mut output = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: null_mut(),
    };
    let ok = unsafe {
        CryptProtectData(
            &input,
            null(),
            entropy_ptr,
            null_mut(),
            null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
    };
    if ok == 0 || output.pbData.is_null() {
        return Err(CredError::DpapiFailed);
    }
    let bytes = unsafe { std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec() };
    unsafe {
        LocalFree(output.pbData as _);
    }
    Ok(bytes)
}

#[cfg(windows)]
fn dpapi_unprotect_inner(ciphertext: &[u8], entropy: Option<&[u8]>) -> Result<Vec<u8>, CredError> {
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };

    let input = CRYPT_INTEGER_BLOB {
        cbData: ciphertext.len() as u32,
        pbData: ciphertext.as_ptr() as *mut u8,
    };
    let entropy_blob = entropy.map(|e| CRYPT_INTEGER_BLOB {
        cbData: e.len() as u32,
        pbData: e.as_ptr() as *mut u8,
    });
    let entropy_ptr = entropy_blob.as_ref().map(|b| b as *const _).unwrap_or(null());
    let mut output = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: null_mut(),
    };
    let ok = unsafe {
        CryptUnprotectData(
            &input,
            null_mut(),
            entropy_ptr,
            null_mut(),
            null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
    };
    if ok == 0 || output.pbData.is_null() {
        return Err(CredError::DpapiFailed);
    }
    let slice = unsafe { std::slice::from_raw_parts_mut(output.pbData, output.cbData as usize) };
    let bytes = slice.to_vec();
    zeroize_bytes(slice);
    unsafe {
        LocalFree(output.pbData as _);
    }
    Ok(bytes)
}

#[cfg(windows)]
#[allow(dead_code)]
pub fn dpapi_protect(plaintext: &[u8]) -> Result<Vec<u8>, CredError> {
    dpapi_protect_inner(plaintext, Some(DPAPI_APP_ENTROPY))
}

#[cfg(windows)]
#[allow(dead_code)]
pub fn dpapi_unprotect(ciphertext: &[u8]) -> Result<Vec<u8>, CredError> {
    dpapi_unprotect_inner(ciphertext, Some(DPAPI_APP_ENTROPY))
}

#[cfg(not(windows))]
fn dpapi_protect_inner(_plaintext: &[u8], _entropy: Option<&[u8]>) -> Result<Vec<u8>, CredError> {
    Err(CredError::DpapiFailed)
}

#[cfg(not(windows))]
fn dpapi_unprotect_inner(_ciphertext: &[u8], _entropy: Option<&[u8]>) -> Result<Vec<u8>, CredError> {
    Err(CredError::DpapiFailed)
}

#[cfg(not(windows))]
#[allow(dead_code)]
pub fn dpapi_protect(_plaintext: &[u8]) -> Result<Vec<u8>, CredError> {
    Err(CredError::DpapiFailed)
}

#[cfg(not(windows))]
#[allow(dead_code)]
pub fn dpapi_unprotect(_ciphertext: &[u8]) -> Result<Vec<u8>, CredError> {
    Err(CredError::DpapiFailed)
}

pub fn encrypt_secret(plaintext: &str) -> Result<String, CredError> {
    let protected = dpapi_protect_inner(plaintext.as_bytes(), Some(DPAPI_APP_ENTROPY))?;
    Ok(format!("{DPAPI_PREFIX_V2}{}", BASE64.encode(protected)))
}

pub fn decrypt_secret(encoded: &str) -> Result<String, CredError> {
    let (raw, use_entropy) = if let Some(payload) = encoded.strip_prefix(DPAPI_PREFIX_V2) {
        (BASE64.decode(payload).map_err(|_| CredError::InvalidPayload)?, true)
    } else if let Some(payload) = encoded.strip_prefix(DPAPI_PREFIX_V1) {
        // Legacy V1 compatibility for previously saved user credentials without app entropy.
        (BASE64.decode(payload).map_err(|_| CredError::InvalidPayload)?, false)
    } else {
        return Err(CredError::InvalidPayload);
    };
    let mut plain = dpapi_unprotect_inner(&raw, if use_entropy { Some(DPAPI_APP_ENTROPY) } else { None })?;
    let res = String::from_utf8(plain.clone()).map_err(|_| CredError::InvalidPayload);
    zeroize_bytes(&mut plain);
    res
}

/// Reads Electron's `Local State` DPAPI-wrapped AES-256 master key (`DPAPI` prefix stripped).
fn load_electron_master_key(user_data_dir: &Path) -> Result<Option<Vec<u8>>, CredError> {
    let local_state_path = user_data_dir.join("Local State");
    if !local_state_path.is_file() {
        return Ok(None);
    }
    let content = std::fs::read_to_string(&local_state_path)?;
    let parsed: ElectronLocalState = serde_json::from_str(&content)?;
    let Some(encoded_key) = parsed.os_crypt.and_then(|c| c.encrypted_key) else {
        return Ok(None);
    };
    let decoded = BASE64.decode(encoded_key).map_err(|_| CredError::InvalidPayload)?;
    let dpapi_blob = decoded.strip_prefix(b"DPAPI").ok_or(CredError::InvalidPayload)?;
    // Electron Local State uses OS-standard DPAPI without custom entropy.
    Ok(Some(dpapi_unprotect_inner(dpapi_blob, None)?))
}

/// Decrypts an Electron `safeStorage.encryptString` payload (`v10` + 12B nonce + AES-256-GCM ciphertext).
fn decrypt_electron_v10(raw_blob: &[u8], master_key: &[u8]) -> Result<String, CredError> {
    if raw_blob.len() <= 3 + 12 + 16 || !raw_blob.starts_with(b"v10") {
        return Err(CredError::InvalidPayload);
    }
    let cipher = Aes256Gcm::new_from_slice(master_key).map_err(|_| CredError::DecryptFailed)?;
    let nonce = Nonce::from_slice(&raw_blob[3..15]);
    let mut plaintext = cipher
        .decrypt(nonce, &raw_blob[15..])
        .map_err(|_| CredError::DecryptFailed)?;
    let res = String::from_utf8(plaintext.clone()).map_err(|_| CredError::InvalidPayload);
    zeroize_bytes(&mut plaintext);
    res
}

/// One-time lossless migration from Electron `safeStorage` or legacy v1 DPAPI blobs to v2 entropy DPAPI.
pub fn migrate_electron_credentials_if_needed(db: &AppDatabase, user_data_dir: &Path) -> usize {
    let Ok(entries) = db.list_credential_entries() else {
        return 0;
    };
    let mut migrated = 0usize;
    let now = "migrated-to-dpapi-v2";

    // 1. Upgrade legacy v1 (no entropy) blobs to v2 (with application entropy)
    for (key, value) in &entries {
        if value.starts_with(DPAPI_PREFIX_V1) {
            if let Ok(plain) = decrypt_secret(value) {
                if let Ok(re_enc) = encrypt_secret(&plain) {
                    if db.set_setting(key, &re_enc, now).is_ok() {
                        migrated += 1;
                    }
                }
            }
        }
    }

    // 2. Migrate any remaining Electron safeStorage blobs
    let Ok(Some(mut master_key)) = load_electron_master_key(user_data_dir) else {
        return migrated;
    };
    for (key, value) in entries {
        if value.is_empty() || value.starts_with(DPAPI_PREFIX_V1) || value.starts_with(DPAPI_PREFIX_V2) {
            continue;
        }
        let candidate_b64 = serde_json::from_str::<serde_json::Value>(&value)
            .ok()
            .and_then(|v| v.get("encrypted").and_then(|e| e.as_str()).map(ToOwned::to_owned))
            .unwrap_or_else(|| value.clone());
        let Ok(raw_blob) = BASE64.decode(candidate_b64.trim()) else {
            continue;
        };
        let Ok(plaintext) = decrypt_electron_v10(&raw_blob, &master_key) else {
            continue;
        };
        if let Ok(re_encrypted) = encrypt_secret(&plaintext) {
            if db.set_setting(&key, &re_encrypted, now).is_ok() {
                migrated += 1;
            }
        }
    }
    zeroize_bytes(&mut master_key);
    migrated
}
