use lru::LruCache;
use sha2::{Digest, Sha256};
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

const L1_MAX_BYTES: usize = 64 * 1024 * 1024;
const MAX_SINGLE_IMAGE_BYTES: usize = 12 * 1024 * 1024;

#[derive(Clone)]
pub struct CachedImage {
    pub bytes: Vec<u8>,
    pub content_type: String,
}

pub struct ImageCacheProtocol {
    disk_root: PathBuf,
    l1: Mutex<L1State>,
}

struct L1State {
    entries: LruCache<String, CachedImage>,
    bytes: usize,
}

impl ImageCacheProtocol {
    pub fn new(disk_root: PathBuf) -> Self {
        let _ = std::fs::create_dir_all(&disk_root);
        Self {
            disk_root,
            l1: Mutex::new(L1State {
                entries: LruCache::new(NonZeroUsize::new(2048).expect("non-zero")),
                bytes: 0,
            }),
        }
    }

    /// Rejects non-image responses and explicitly denies SVG to prevent active script payloads.
    pub fn is_safe_image_mime(content_type: &str) -> bool {
        let lower = content_type.trim().to_ascii_lowercase();
        let mime = lower.split(';').next().unwrap_or("").trim();
        mime.starts_with("image/") && !mime.starts_with("image/svg")
    }

    #[allow(dead_code)]
    pub fn cache_key(url: &str) -> String {
        let mut hasher = Sha256::new();
        hasher.update(url.as_bytes());
        let digest = hasher.finalize();
        let mut hex = String::with_capacity(64);
        for b in digest {
            use std::fmt::Write;
            let _ = write!(&mut hex, "{b:02x}");
        }
        hex
    }

    pub fn is_valid_cache_key(key: &str) -> bool {
        key.len() == 64 && key.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    }

    pub fn get(&self, key: &str) -> Option<CachedImage> {
        if !Self::is_valid_cache_key(key) {
            return None;
        }
        if let Ok(mut guard) = self.l1.lock() {
            if let Some(hit) = guard.entries.get(key) {
                return Some(hit.clone());
            }
        }
        let data_path = self.disk_root.join(format!("{key}.bin"));
        let meta_path = self.disk_root.join(format!("{key}.mime"));
        if !data_path.is_file() {
            return None;
        }
        let bytes = std::fs::read(&data_path).ok()?;
        if bytes.len() > MAX_SINGLE_IMAGE_BYTES {
            return None;
        }
        let content_type = std::fs::read_to_string(&meta_path)
            .ok()
            .filter(|m| Self::is_safe_image_mime(m))
            .unwrap_or_else(|| "image/jpeg".to_string());
        let entry = CachedImage { bytes, content_type };
        self.insert_l1(key.to_string(), entry.clone());
        Some(entry)
    }

    #[allow(dead_code)]
    pub fn put(&self, key: &str, bytes: Vec<u8>, content_type: &str) -> Result<(), String> {
        if !Self::is_valid_cache_key(key) {
            return Err("Invalid cache key format (must be 64-char lowercase hex SHA-256)".into());
        }
        if bytes.len() > MAX_SINGLE_IMAGE_BYTES {
            return Err("Image exceeds 12 MiB safety limit".into());
        }
        if !Self::is_safe_image_mime(content_type) {
            return Err("Unsupported or blocked image MIME type".into());
        }
        let data_path = self.disk_root.join(format!("{key}.bin"));
        let meta_path = self.disk_root.join(format!("{key}.mime"));
        let _ = std::fs::write(&data_path, &bytes);
        let _ = std::fs::write(&meta_path, content_type);
        self.insert_l1(
            key.to_string(),
            CachedImage {
                bytes,
                content_type: content_type.to_string(),
            },
        );
        Ok(())
    }

    fn insert_l1(&self, key: String, entry: CachedImage) {
        let Ok(mut guard) = self.l1.lock() else {
            return;
        };
        let size = entry.bytes.len();
        if size > L1_MAX_BYTES / 4 {
            return;
        }
        if let Some(prev) = guard.entries.put(key, entry) {
            guard.bytes = guard.bytes.saturating_sub(prev.bytes.len());
        }
        guard.bytes += size;
        while guard.bytes > L1_MAX_BYTES {
            let Some((_, evicted)) = guard.entries.pop_lru() else {
                break;
            };
            guard.bytes = guard.bytes.saturating_sub(evicted.bytes.len());
        }
    }

    pub fn disk_root(&self) -> &Path {
        &self.disk_root
    }

    pub fn clear_l1(&self) {
        if let Ok(mut guard) = self.l1.lock() {
            guard.entries.clear();
            guard.bytes = 0;
        }
    }
}
