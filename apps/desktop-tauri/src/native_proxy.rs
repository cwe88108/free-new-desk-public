use crate::ssrf_proxy;
use base64::Engine as _;
use regex::Regex;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Mutex;

const HLS_MAX_BYTES: usize = 8 * 1024 * 1024;
const SUBTITLE_MAX_BYTES: usize = 16 * 1024 * 1024;
const HLS_REWRITE_MAX_BYTES: usize = 32 * 1024 * 1024;

fn uri_attr_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"URI="([^"]+)""#).expect("uri attr regex"))
}

fn srt_time_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(\d{2}:\d{2}:\d{2}),(\d{3})").expect("srt time regex"))
}

pub struct NativeProxyService {
    http: reqwest::Client,
    state: Arc<Mutex<Option<ProxyHandle>>>,
}

#[derive(Clone)]
struct ProxyHandle {
    base_url: String,
    token: String,
}

impl NativeProxyService {
    pub fn new(http: reqwest::Client) -> Self {
        Self {
            http,
            state: Arc::new(Mutex::new(None)),
        }
    }

    pub async fn descriptor(&self) -> Result<Value, String> {
        let mut guard = self.state.lock().await;
        if let Some(ref h) = *guard {
            return Ok(json!({ "baseUrl": h.base_url, "token": h.token }));
        }
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .map_err(|e| format!("本地代理绑定端口失败: {e}"))?;
        let port = listener.local_addr().map_err(|e| e.to_string())?.port();
        let base_url = format!("http://127.0.0.1:{port}");
        let raw_token = format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple());
        let token = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(raw_token.as_bytes());
        let handle = ProxyHandle {
            base_url: base_url.clone(),
            token: token.clone(),
        };
        *guard = Some(handle.clone());
        drop(guard);

        let http = self.http.clone();
        tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else { break };
                let http_c = http.clone();
                let h_c = handle.clone();
                tokio::spawn(async move {
                    let _ = handle_connection(stream, http_c, h_c).await;
                });
            }
        });

        Ok(json!({ "baseUrl": base_url, "token": token }))
    }
}

fn scoped_headers(headers: &HashMap<String, String>, from: &str, to: &str) -> HashMap<String, String> {
    let same_origin = url::Url::parse(from)
        .ok()
        .zip(url::Url::parse(to).ok())
        .map(|(a, b)| a.origin() == b.origin())
        .unwrap_or(false);
    if same_origin {
        return headers.clone();
    }
    let mut out = HashMap::new();
    for (k, v) in headers {
        let lower = k.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "user-agent" | "accept" | "accept-language" | "range" | "if-range" | "if-none-match" | "if-modified-since"
        ) {
            out.insert(k.clone(), v.clone());
        }
    }
    out
}

fn encode_proxy_url(base_url: &str, target: &str, headers: &HashMap<String, String>) -> String {
    let u_enc: String = url::form_urlencoded::byte_serialize(target.as_bytes()).collect();
    if headers.is_empty() {
        return format!("{base_url}/proxy?u={u_enc}");
    }
    let h_json = serde_json::to_string(headers).unwrap_or_default();
    let h_b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(h_json.as_bytes());
    let h_enc: String = url::form_urlencoded::byte_serialize(h_b64.as_bytes()).collect();
    format!("{base_url}/proxy?u={u_enc}&h={h_enc}")
}

fn rewrite_hls_manifest(
    body: &str,
    target: &str,
    headers: &HashMap<String, String>,
    base_url: &str,
) -> Result<String, String> {
    let base = url::Url::parse(target).map_err(|e| format!("Invalid HLS URL: {e}"))?;
    let mut out = String::with_capacity(body.len());
    for (idx, line) in body.lines().enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        let trimmed = line.trim();
        let rewritten = if trimmed.is_empty() {
            line.to_string()
        } else if trimmed.starts_with('#') {
            uri_attr_re()
                .replace_all(line, |caps: &regex::Captures<'_>| {
                    let uri = caps.get(1).map(|m| m.as_str()).unwrap_or("");
                    if let Ok(child) = base.join(uri) {
                        let cs = child.to_string();
                        let sh = scoped_headers(headers, target, &cs);
                        format!("URI=\"{}\"", encode_proxy_url(base_url, &cs, &sh))
                    } else {
                        format!("URI=\"{uri}\"")
                    }
                })
                .into_owned()
        } else if let Ok(child) = base.join(trimmed) {
            let cs = child.to_string();
            let sh = scoped_headers(headers, target, &cs);
            encode_proxy_url(base_url, &cs, &sh)
        } else {
            line.to_string()
        };
        if out.len() + rewritten.len() > HLS_REWRITE_MAX_BYTES {
            return Err("Proxy rewritten HLS exceeds byte safety limit".into());
        }
        out.push_str(&rewritten);
    }
    Ok(out)
}

async fn write_simple_response(stream: &mut TcpStream, status: u16, reason: &str, content_type: &str, body: &[u8]) {
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes()).await;
    if !body.is_empty() {
        let _ = stream.write_all(body).await;
    }
    let _ = stream.shutdown().await;
}

async fn handle_connection(mut stream: TcpStream, http: reqwest::Client, handle: ProxyHandle) -> Result<(), String> {
    let mut reader = BufReader::new(&mut stream);
    let mut req_line = String::new();
    let n = tokio::time::timeout(Duration::from_secs(5), reader.read_line(&mut req_line))
        .await
        .map_err(|_| "timeout".to_string())?
        .map_err(|e| e.to_string())?;
    if n == 0 {
        return Ok(());
    }
    let mut parts = req_line.split_whitespace();
    let method = parts.next().unwrap_or("").to_ascii_uppercase();
    let raw_path = parts.next().unwrap_or("/").to_string();

    let mut req_headers: HashMap<String, String> = HashMap::new();
    loop {
        let mut line = String::new();
        let bytes = reader.read_line(&mut line).await.map_err(|e| e.to_string())?;
        if bytes == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            req_headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
    drop(reader);

    if method != "GET" && method != "HEAD" {
        write_simple_response(&mut stream, 405, "Method Not Allowed", "text/plain", b"Method Not Allowed").await;
        return Ok(());
    }

    let full_url = format!("{}{}", handle.base_url, raw_path);
    let parsed = match url::Url::parse(&full_url) {
        Ok(u) => u,
        Err(_) => {
            write_simple_response(&mut stream, 400, "Bad Request", "text/plain", b"Bad URL").await;
            return Ok(());
        }
    };
    let path = parsed.path().to_string();
    let mut qmap: HashMap<String, String> = HashMap::new();
    for (k, v) in parsed.query_pairs() {
        qmap.insert(k.into_owned(), v.into_owned());
    }

    let is_image = path == "/image";
    let auth_header = req_headers.get("authorization").map(String::as_str);
    let authorized = if is_image {
        qmap.get("t").map(|t| t == &handle.token).unwrap_or(false)
            || ssrf_proxy::constant_time_bearer_matches(auth_header, &handle.token)
    } else {
        ssrf_proxy::constant_time_bearer_matches(auth_header, &handle.token)
    };
    if !authorized {
        write_simple_response(&mut stream, 401, "Unauthorized", "text/plain", b"Unauthorized").await;
        return Ok(());
    }
    if path != "/proxy" && path != "/subtitle" && !is_image {
        write_simple_response(&mut stream, 404, "Not Found", "text/plain", b"Not Found").await;
        return Ok(());
    }

    let target = qmap.get("u").map(String::as_str).unwrap_or("");
    if ssrf_proxy::validate_outbound_url(target, false, Some(&handle.base_url)).is_err() {
        write_simple_response(&mut stream, 400, "Bad Request", "text/plain", b"Invalid target").await;
        return Ok(());
    }

    let mut forwarded: HashMap<String, String> = HashMap::new();
    if let Some(h_b64) = qmap.get("h") {
        if let Ok(bytes) = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(h_b64.trim_end_matches('=')) {
            if let Ok(Value::Object(map)) = serde_json::from_slice::<Value>(&bytes) {
                for (k, v) in map {
                    if let Some(sv) = v.as_str() {
                        let lower = k.to_ascii_lowercase();
                        if !matches!(lower.as_str(), "host" | "content-length" | "connection" | "transfer-encoding")
                            && !k.contains('\r')
                            && !k.contains('\n')
                            && !sv.contains('\r')
                            && !sv.contains('\n')
                        {
                            forwarded.insert(k, sv.to_string());
                        }
                    }
                }
            }
        }
    }
    for k in ["range", "if-range", "if-none-match", "if-modified-since", "accept"] {
        if let Some(v) = req_headers.get(k) {
            forwarded.insert(k.to_string(), v.clone());
        }
    }
    if !forwarded.keys().any(|k| k.eq_ignore_ascii_case("user-agent")) {
        forwarded.insert("User-Agent".into(), format!("FreeNewDesk/{}", env!("CARGO_PKG_VERSION")));
    }

    let req_builder = if method == "HEAD" {
        http.head(target)
    } else {
        http.get(target)
    };
    let mut req = req_builder.timeout(Duration::from_secs(20));
    for (k, v) in &forwarded {
        req = req.header(k.as_str(), v.as_str());
    }
    let mut upstream = match req.send().await {
        Ok(r) => r,
        Err(e) => {
            let body = json!({ "error": e.to_string() }).to_string();
            write_simple_response(&mut stream, 502, "Bad Gateway", "application/json", body.as_bytes()).await;
            return Ok(());
        }
    };
    let final_url = upstream.url().to_string();
    let status = upstream.status();
    let ct = upstream
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("application/octet-stream")
        .to_string();

    if method == "HEAD" {
        let mut head = format!(
            "HTTP/1.1 {} {}\r\nContent-Type: {ct}\r\nCache-Control: no-store\r\nConnection: close\r\n",
            status.as_u16(),
            status.canonical_reason().unwrap_or("OK")
        );
        for hk in ["content-length", "content-range", "accept-ranges", "etag", "last-modified"] {
            if let Some(v) = upstream.headers().get(hk).and_then(|x| x.to_str().ok()) {
                head.push_str(&format!("{hk}: {v}\r\n"));
            }
        }
        head.push_str("\r\n");
        let _ = stream.write_all(head.as_bytes()).await;
        let _ = stream.shutdown().await;
        return Ok(());
    }

    if path == "/subtitle" {
        let bytes = upstream.bytes().await.map_err(|e| e.to_string())?;
        if bytes.len() > SUBTITLE_MAX_BYTES {
            write_simple_response(&mut stream, 502, "Bad Gateway", "text/plain", b"Subtitle too large").await;
            return Ok(());
        }
        let text = String::from_utf8_lossy(&bytes).into_owned();
        let is_srt = final_url.to_ascii_lowercase().contains(".srt") || ct.to_ascii_lowercase().contains("subrip");
        let body = if is_srt {
            format!(
                "WEBVTT\n\n{}",
                srt_time_re().replace_all(text.trim_start_matches('\u{feff}'), "$1.$2")
            )
        } else {
            text
        };
        let out_ct = if body.starts_with("WEBVTT") { "text/vtt; charset=utf-8" } else { &ct };
        write_simple_response(&mut stream, status.as_u16(), "OK", out_ct, body.as_bytes()).await;
        return Ok(());
    }

    let is_hls = !is_image
        && (ct.to_ascii_lowercase().contains("mpegurl")
            || final_url.to_ascii_lowercase().contains(".m3u8"));
    if is_hls {
        let bytes = upstream.bytes().await.map_err(|e| e.to_string())?;
        if bytes.len() > HLS_MAX_BYTES {
            write_simple_response(&mut stream, 502, "Bad Gateway", "text/plain", b"HLS manifest too large").await;
            return Ok(());
        }
        let body_str = String::from_utf8_lossy(&bytes);
        match rewrite_hls_manifest(&body_str, &final_url, &forwarded, &handle.base_url) {
            Ok(rewritten) => {
                write_simple_response(&mut stream, status.as_u16(), "OK", &ct, rewritten.as_bytes()).await;
            }
            Err(err) => {
                let b = json!({ "error": err }).to_string();
                write_simple_response(&mut stream, 502, "Bad Gateway", "application/json", b.as_bytes()).await;
            }
        }
        return Ok(());
    }

    // Streaming pass-through for video segments / images / audio
    let mut head = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {ct}\r\nCache-Control: {}\r\nConnection: close\r\n",
        status.as_u16(),
        status.canonical_reason().unwrap_or("OK"),
        if is_image && status.is_success() { "public, max-age=86400" } else { "no-store" }
    );
    for hk in ["content-length", "content-range", "accept-ranges", "etag", "last-modified"] {
        if let Some(v) = upstream.headers().get(hk).and_then(|x| x.to_str().ok()) {
            head.push_str(&format!("{hk}: {v}\r\n"));
        }
    }
    head.push_str("\r\n");
    if stream.write_all(head.as_bytes()).await.is_err() {
        return Ok(());
    }
    while let Ok(Some(chunk)) = tokio::time::timeout(Duration::from_secs(30), upstream.chunk()).await.unwrap_or(Ok(None)) {
        if stream.write_all(&chunk).await.is_err() {
            break;
        }
    }
    let _ = stream.shutdown().await;
    Ok(())
}
