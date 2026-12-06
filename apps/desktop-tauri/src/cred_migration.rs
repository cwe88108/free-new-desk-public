use crate::db::AppDatabase;
use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use serde::Deserialize;
use std::path::Path;
use thiserror::Error;

const DPAPI_PREFIX: &str = "fnd-dpapi-v1:";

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

#[cfg(windows)]
pub fn dpapi_protect(plaintext: &[u8]) -> Result<Vec<u8>, CredError> {
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{CryptProtectData, CRYPT_INTEGER_BLOB};

    let input = CRYPT_INTEGER_BLOB {
        cbData: plaintext.len() as u32,
        pbData: plaintext.as_ptr() as *mut u8,
    };
    let mut output = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: null_mut(),
    };
    let ok = unsafe {
        CryptProtectData(&input, null(), null(), null_mut(), null(), 0, &mut output)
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
pub fn dpapi_unprotect(ciphertext: &[u8]) -> Result<Vec<u8>, CredError> {
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{CryptUnprotectData, CRYPT_INTEGER_BLOB};

    let input = CRYPT_INTEGER_BLOB {
        cbData: ciphertext.len() as u32,
        pbData: ciphertext.as_ptr() as *mut u8,
    };
    let mut output = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: null_mut(),
    };
    let ok = unsafe {
        CryptUnprotectData(&input, null_mut(), null(), null_mut(), null(), 0, &mut output)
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

#[cfg(not(windows))]
pub fn dpapi_protect(_plaintext: &[u8]) -> Result<Vec<u8>, CredError> {
    Err(CredError::DpapiFailed)
}

#[cfg(not(windows))]
pub fn dpapi_unprotect(_ciphertext: &[u8]) -> Result<Vec<u8>, CredError> {
    Err(CredError::DpapiFailed)
}

pub fn encrypt_secret(plaintext: &str) -> Result<String, CredError> {
    let protected = dpapi_protect(plaintext.as_bytes())?;
    Ok(format!("{DPAPI_PREFIX}{}", BASE64.encode(protected)))
}

#[allow(dead_code)]
pub fn decrypt_secret(encoded: &str) -> Result<String, CredError> {
    let payload = encoded.strip_prefix(DPAPI_PREFIX).ok_or(CredError::InvalidPayload)?;
    let raw = BASE64.decode(payload).map_err(|_| CredError::InvalidPayload)?;
    let plain = dpapi_unprotect(&raw)?;
    String::from_utf8(plain).map_err(|_| CredError::InvalidPayload)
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
    Ok(Some(dpapi_unprotect(dpapi_blob)?))
}

/// Decrypts an Electron `safeStorage.encryptString` payload (`v10` + 12B nonce + AES-256-GCM ciphertext).
fn decrypt_electron_v10(raw_blob: &[u8], master_key: &[u8]) -> Result<String, CredError> {
    if raw_blob.len() <= 3 + 12 + 16 || !raw_blob.starts_with(b"v10") {
        return Err(CredError::InvalidPayload);
    }
    let cipher = Aes256Gcm::new_from_slice(master_key).map_err(|_| CredError::DecryptFailed)?;
    let nonce = Nonce::from_slice(&raw_blob[3..15]);
    let plaintext = cipher
        .decrypt(nonce, &raw_blob[15..])
        .map_err(|_| CredError::DecryptFailed)?;
    String::from_utf8(plaintext).map_err(|_| CredError::InvalidPayload)
}

/// One-time lossless migration from Electron `safeStorage` blobs to native Windows DPAPI blobs.
pub fn migrate_electron_credentials_if_needed(db: &AppDatabase, user_data_dir: &Path) -> usize {
    let Ok(Some(master_key)) = load_electron_master_key(user_data_dir) else {
        return 0;
    };
    let Ok(entries) = db.list_credential_entries() else {
        return 0;
    };
    let mut migrated = 0usize;
    let now = "migrated-to-dpapi-v1";
    for (key, value) in entries {
        if value.is_empty() || value.starts_with(DPAPI_PREFIX) {
            continue;
        }
        // Stored either directly as base64 or JSON `{ encrypted: "<base64>" }`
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
    migrated
}
