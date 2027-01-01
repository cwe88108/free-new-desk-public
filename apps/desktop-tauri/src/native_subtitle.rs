use crate::db::{extract_episode_number, normalize_media_title, AppDatabase};
use crate::ssrf_proxy::{build_safe_http_client, read_response_capped, validate_outbound_url, OutboundPolicy};
use flate2::read::GzDecoder;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use zip::ZipArchive;

const MAX_SEARCH_BYTES: usize = 1024 * 1024;
const MAX_DOWNLOAD_BYTES: usize = 2 * 1024 * 1024;
const MAX_DECOMPRESSED_SUB_BYTES: usize = 4 * 1024 * 1024;
const MAX_LOCAL_SUB_BYTES: u64 = 16 * 1024 * 1024;

pub struct NativeSubtitleService {
    db: Arc<AppDatabase>,
    public_http: reqwest::Client,
    subtitles_dir: PathBuf,
}

pub fn is_supported_subtitle_ext(ext: &str) -> bool {
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "srt" | "ass" | "ssa" | "vtt" | "sup" | "sub"
    )
}

fn stable_hash_hex(a: &str, b: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(a.as_bytes());
    hasher.update(b"|");
    hasher.update(b.as_bytes());
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(24);
    for byte in &digest[..12] {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

fn safe_sub_ext(file_name: &str) -> &'static str {
    let ext = Path::new(file_name)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "ass" => "ass",
        "ssa" => "ssa",
        "vtt" => "vtt",
        "sup" => "sup",
        "sub" => "sub",
        _ => "srt",
    }
}

/// Decodes raw plain text / GZIP / ZIP subtitle payloads with Zip-Bomb & path-traversal guards.
pub fn extract_subtitle_bytes(name_hint: &str, raw: &[u8]) -> Result<(String, Vec<u8>), String> {
    if raw.is_empty() {
        return Err("字幕内容为空".into());
    }
    // GZIP magic: 1F 8B
    if raw.len() >= 2 && raw[0] == 0x1F && raw[1] == 0x8B {
        let mut decoder = GzDecoder::new(Cursor::new(raw));
        let mut out = Vec::new();
        decoder
            .by_ref()
            .take((MAX_DECOMPRESSED_SUB_BYTES + 1) as u64)
            .read_to_end(&mut out)
            .map_err(|e| format!("GZIP 字幕解压失败: {e}"))?;
        if out.len() > MAX_DECOMPRESSED_SUB_BYTES {
            return Err("解压后的字幕超过 4 MiB 安全限制".into());
        }
        let clean_name = name_hint
            .strip_suffix(".gz")
            .or_else(|| name_hint.strip_suffix(".GZ"))
            .unwrap_or(name_hint)
            .trim();
        let final_name = if clean_name.is_empty() {
            "online.srt".to_string()
        } else {
            clean_name.to_string()
        };
        return Ok((final_name, out));
    }

    // ZIP magic: 50 4B 03 04
    if raw.len() >= 4 && raw[0] == 0x50 && raw[1] == 0x4B && raw[2] == 0x03 && raw[3] == 0x04 {
        let mut archive = ZipArchive::new(Cursor::new(raw))
            .map_err(|e| format!("ZIP 字幕压缩包格式无效: {e}"))?;
        let count = archive.len().min(128);
        for idx in 0..count {
            let mut entry = archive
                .by_index(idx)
                .map_err(|e| format!("读取 ZIP 条目失败: {e}"))?;
            if entry.is_dir() {
                continue;
            }
            // Reject path traversal entries (../, absolute paths, drive prefixes)
            let Some(enclosed) = entry.enclosed_name().map(|p| p.to_path_buf()) else {
                continue;
            };
            let Some(ext) = enclosed.extension().and_then(|e| e.to_str()) else {
                continue;
            };
            if !matches!(ext.to_ascii_lowercase().as_str(), "srt" | "ass" | "ssa" | "vtt") {
                continue;
            }
            let mut out = Vec::new();
            entry
                .by_ref()
                .take((MAX_DECOMPRESSED_SUB_BYTES + 1) as u64)
                .read_to_end(&mut out)
                .map_err(|e| format!("解压 ZIP 字幕条目失败: {e}"))?;
            if out.len() > MAX_DECOMPRESSED_SUB_BYTES {
                return Err("ZIP 内字幕超过 4 MiB 安全限制".into());
            }
            if !out.is_empty() {
                let leaf = enclosed
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("online.srt")
                    .to_string();
                return Ok((leaf, out));
            }
        }
        return Err("压缩包内未找到 SRT / ASS / SSA / VTT 字幕文件".into());
    }

    // Plain subtitle text
    if raw.len() > MAX_DECOMPRESSED_SUB_BYTES {
        return Err("字幕内容超过 4 MiB 安全限制".into());
    }
    let clean = name_hint.trim();
    let final_name = if Path::new(clean)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(is_supported_subtitle_ext)
    {
        clean.to_string()
    } else if clean.is_empty() {
        "online.srt".to_string()
    } else {
        format!("{clean}.srt")
    };
    Ok((final_name, raw.to_vec()))
}

fn normalize_subtitle_encoding(bytes: &[u8]) -> Vec<u8> {
    if bytes.len() >= 2 && bytes[0] == 0xFF && bytes[1] == 0xFE {
        // UTF-16LE BOM -> UTF-8
        let units: Vec<u16> = bytes[2..]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        return String::from_utf16_lossy(&units).into_bytes();
    }
    if bytes.len() >= 2 && bytes[0] == 0xFE && bytes[1] == 0xFF {
        // UTF-16BE BOM -> UTF-8
        let units: Vec<u16> = bytes[2..]
            .chunks_exact(2)
            .map(|c| u16::from_be_bytes([c[0], c[1]]))
            .collect();
        return String::from_utf16_lossy(&units).into_bytes();
    }
    bytes.to_vec()
}

fn looks_like_subtitle_payload(bytes: &[u8]) -> bool {
    if bytes.is_empty() {
        return false;
    }
    if bytes.len() >= 2 && bytes[0] == 0x50 && bytes[1] == 0x47 {
        return true; // PGS .sup
    }
    let normalized = normalize_subtitle_encoding(&bytes[..bytes.len().min(16384)]);
    let text = String::from_utf8_lossy(&normalized);
    text.contains("-->")
        || text.contains("[Script Info]")
        || text.contains("Dialogue:")
        || text.contains("WEBVTT")
        || text.contains("[Events]")
}

impl NativeSubtitleService {
    pub fn new(db: Arc<AppDatabase>, user_data_dir: PathBuf) -> Self {
        let public_http = build_safe_http_client(OutboundPolicy::PublicOnly, false, 4);
        Self {
            db,
            public_http,
            subtitles_dir: user_data_dir.join("subtitles"),
        }
    }

    pub async fn search_online(&self, raw_title: &str, episode_name: &str) -> Result<Value, String> {
        let clean_title = normalize_media_title(raw_title);
        if clean_title.is_empty() {
            return Ok(json!([]));
        }
        let encoded: String = url::form_urlencoded::byte_serialize(clean_title.as_bytes()).collect();
        let search_url = format!(
            "https://rest.opensubtitles.org/search/query-{encoded}/sublanguageid-chi,zht,zhe"
        );
        validate_outbound_url(&search_url, true, None)?;

        let resp = self
            .public_http
            .get(&search_url)
            .header("User-Agent", "TemporaryUserAgent")
            .header("Accept", "application/json")
            .timeout(std::time::Duration::from_secs(10))
            .send()
            .await
            .map_err(|e| format!("在线字幕检索请求失败: {e}"))?;

        if !resp.status().is_success() {
            return Err(format!("在线字幕源返回 HTTP {}", resp.status().as_u16()));
        }
        let bytes = read_response_capped(resp, MAX_SEARCH_BYTES).await?;
        let text = String::from_utf8_lossy(&bytes);
        let parsed: Value = serde_json::from_str(&text)
            .map_err(|_| "在线字幕接口返回格式异常".to_string())?;
        let Some(arr) = parsed.as_array() else {
            return Ok(json!([]));
        };

        let mut seen_urls = HashSet::new();
        let mut results: Vec<Value> = Vec::new();
        for item in arr.iter().take(32) {
            let file_name = item
                .get("SubFileName")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    item.get("MovieReleaseName")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                })
                .unwrap_or("");
            let dl = item
                .get("SubDownloadLink")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    item.get("ZipDownloadLink")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                })
                .unwrap_or("");
            if file_name.is_empty() || dl.is_empty() {
                continue;
            }
            if validate_outbound_url(dl, true, None).is_err() {
                continue;
            }
            if !seen_urls.insert(dl.to_string()) {
                continue;
            }
            let fmt = item
                .get("SubFormat")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| safe_sub_ext(file_name))
                .to_ascii_uppercase();
            let lang = item
                .get("LanguageName")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("中文");
            let id = item
                .get("IDSubtitleFile")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| stable_hash_hex("OpenSubtitles", dl));

            results.push(json!({
                "id": id,
                "title": file_name,
                "language": lang,
                "format": fmt,
                "downloadUrl": dl,
                "sourceName": "OpenSubtitles"
            }));
        }

        if let Some(ep_num) = extract_episode_number(episode_name) {
            results.sort_by_key(|cand| {
                let title = cand.get("title").and_then(Value::as_str).unwrap_or("");
                if extract_episode_number(title) == Some(ep_num) {
                    0u8
                } else {
                    1u8
                }
            });
        }
        results.truncate(20);
        Ok(Value::Array(results))
    }

    pub async fn download_and_bind(
        &self,
        candidate: &Value,
        binding_key: &str,
    ) -> Result<Value, String> {
        let dl_url = candidate
            .get("downloadUrl")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "缺少字幕下载地址".to_string())?;
        let title_hint = candidate
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("online.srt");
        let cand_id = candidate
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(dl_url);

        validate_outbound_url(dl_url, true, None)?;
        let resp = self
            .public_http
            .get(dl_url)
            .header("User-Agent", "TemporaryUserAgent")
            .timeout(std::time::Duration::from_secs(15))
            .send()
            .await
            .map_err(|e| format!("字幕下载失败: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("字幕下载返回 HTTP {}", resp.status().as_u16()));
        }
        let raw_bytes = read_response_capped(resp, MAX_DOWNLOAD_BYTES).await?;
        let (file_name, extracted_bytes) = extract_subtitle_bytes(title_hint, &raw_bytes)?;
        let plain_bytes = normalize_subtitle_encoding(&extracted_bytes);
        if !looks_like_subtitle_payload(&plain_bytes) {
            return Err("下载的文件未识别为有效字幕内容".into());
        }

        tokio::fs::create_dir_all(&self.subtitles_dir)
            .await
            .map_err(|e| format!("创建字幕缓存目录失败: {e}"))?;
        let ext = safe_sub_ext(&file_name);
        let key_clean = if binding_key.trim().is_empty() {
            "ad-hoc"
        } else {
            binding_key.trim()
        };
        let out_name = format!("{}.{ext}", stable_hash_hex(key_clean, cand_id));
        let out_path = self.subtitles_dir.join(out_name);
        tokio::fs::write(&out_path, &plain_bytes)
            .await
            .map_err(|e| format!("保存字幕文件失败: {e}"))?;

        let path_str = out_path.to_string_lossy().into_owned();
        if !binding_key.trim().is_empty() {
            self.db
                .save_subtitle_binding(key_clean, &path_str, &file_name, "online")
                .map_err(|e| e.to_string())?;
        }
        Ok(json!({
            "ok": true,
            "path": path_str,
            "name": file_name,
            "source": "online"
        }))
    }

    pub async fn bind_local_file(
        &self,
        raw_path: &str,
        binding_key: &str,
    ) -> Result<Value, String> {
        let trimmed = raw_path.trim();
        if trimmed.is_empty() {
            return Err("缺少本地字幕文件路径".into());
        }
        let src = PathBuf::from(trimmed);
        let ext = src
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("");
        if !is_supported_subtitle_ext(ext) {
            return Err("仅支持 .srt / .ass / .ssa / .vtt / .sup / .sub 字幕文件".into());
        }
        let meta = tokio::fs::metadata(&src)
            .await
            .map_err(|_| "无法访问所选字幕文件".to_string())?;
        if !meta.is_file() {
            return Err("所选路径不是有效文件".into());
        }
        if meta.len() == 0 || meta.len() > MAX_LOCAL_SUB_BYTES {
            return Err("本地字幕文件为空或超过 16 MiB 限制".into());
        }
        let bytes = tokio::fs::read(&src)
            .await
            .map_err(|e| format!("读取本地字幕失败: {e}"))?;
        let file_name = src
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("local.srt")
            .to_string();

        tokio::fs::create_dir_all(&self.subtitles_dir)
            .await
            .map_err(|e| format!("创建字幕目录失败: {e}"))?;
        let safe_ext = safe_sub_ext(&file_name);
        let key_clean = if binding_key.trim().is_empty() {
            "local-adhoc"
        } else {
            binding_key.trim()
        };
        let out_path = self
            .subtitles_dir
            .join(format!("{}.{safe_ext}", stable_hash_hex(key_clean, &file_name)));
        tokio::fs::write(&out_path, &bytes)
            .await
            .map_err(|e| format!("复制本地字幕失败: {e}"))?;

        let path_str = out_path.to_string_lossy().into_owned();
        if !binding_key.trim().is_empty() {
            self.db
                .save_subtitle_binding(key_clean, &path_str, &file_name, "local")
                .map_err(|e| e.to_string())?;
        }
        Ok(json!({
            "ok": true,
            "path": path_str,
            "name": file_name,
            "source": "local"
        }))
    }

    pub fn get_binding(&self, binding_key: &str) -> Result<Value, String> {
        let key = binding_key.trim();
        if key.is_empty() {
            return Ok(Value::Null);
        }
        let Some(entry) = self.db.get_subtitle_binding(key).map_err(|e| e.to_string())? else {
            return Ok(Value::Null);
        };
        let path = entry.get("path").and_then(Value::as_str).unwrap_or("");
        if path.is_empty() || !Path::new(path).is_file() {
            let _ = self.db.clear_subtitle_binding(key);
            return Ok(Value::Null);
        }
        Ok(entry)
    }

    pub fn clear_binding(&self, binding_key: &str) -> Result<Value, String> {
        let key = binding_key.trim();
        if !key.is_empty() {
            self.db
                .clear_subtitle_binding(key)
                .map_err(|e| e.to_string())?;
        }
        Ok(Value::Bool(true))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{write::GzEncoder, Compression};
    use std::io::Write;

    #[test]
    fn test_extract_subtitle_gzip_zip_and_traversal_guard() {
        let sample_srt = b"1\n00:00:01,000 --> 00:00:03,000\nHello World\n";
        // Plain
        let (name, plain) = extract_subtitle_bytes("movie.srt", sample_srt).unwrap();
        assert_eq!(name, "movie.srt");
        assert_eq!(plain, sample_srt);

        // GZIP
        let mut gz = GzEncoder::new(Vec::new(), Compression::default());
        gz.write_all(sample_srt).unwrap();
        let gz_bytes = gz.finish().unwrap();
        let (gz_name, gz_out) = extract_subtitle_bytes("demo.srt.gz", &gz_bytes).unwrap();
        assert_eq!(gz_name, "demo.srt");
        assert_eq!(gz_out, sample_srt);

        // ZIP with traversal entry skipped & valid entry extracted
        let mut buf = Cursor::new(Vec::new());
        {
            let mut zw = zip::ZipWriter::new(&mut buf);
            let opts = zip::write::SimpleFileOptions::default();
            zw.start_file("../evil.srt", opts).unwrap();
            zw.write_all(b"evil").unwrap();
            zw.start_file("sub/ep01.ass", opts).unwrap();
            zw.write_all(b"[Script Info]\nDialogue: 0,0:00:01.00,0:00:03.00,Default,,0,0,0,,Test\n")
                .unwrap();
            zw.finish().unwrap();
        }
        let (zip_name, zip_out) = extract_subtitle_bytes("pack.zip", &buf.into_inner()).unwrap();
        assert_eq!(zip_name, "ep01.ass");
        assert!(String::from_utf8_lossy(&zip_out).contains("Dialogue:"));

        // UTF-16LE BOM subtitle normalization & detection
        let mut utf16le = vec![0xFFu8, 0xFEu8];
        for unit in "1\r\n00:00:01,000 --> 00:00:03,000\r\n中文字幕\r\n".encode_utf16() {
            utf16le.extend_from_slice(&unit.to_le_bytes());
        }
        assert!(looks_like_subtitle_payload(&utf16le));
        let normalized = normalize_subtitle_encoding(&utf16le);
        assert!(String::from_utf8_lossy(&normalized).contains("中文字幕"));
    }
}
