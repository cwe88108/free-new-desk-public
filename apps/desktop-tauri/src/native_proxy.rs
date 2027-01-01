use crate::ssrf_proxy::{self, OutboundPolicy};
use base64::Engine as _;
use regex::Regex;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Mutex, Semaphore};

const HLS_MAX_BYTES: usize = 8 * 1024 * 1024;
const SUBTITLE_MAX_BYTES: usize = 16 * 1024 * 1024;
const IMAGE_MAX_BYTES: usize = 12 * 1024 * 1024;
const HLS_REWRITE_MAX_BYTES: usize = 32 * 1024 * 1024;
const MAX_HEADER_LINES: usize = 64;
const MAX_HEADER_BYTES: usize = 16 * 1024;
const MAX_CONCURRENT_PROXY_CONNS: usize = 64;

fn uri_attr_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"URI="([^"]+)""#).expect("uri attr regex"))
}

fn srt_time_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(\d{2}:\d{2}:\d{2}),(\d{3})").expect("srt time regex"))
}

pub struct NativeProxyService {
    /// Dedicated non-decompressing client so upstream `Content-Length` always matches forwarded stream bytes.
    http: reqwest::Client,
    state: Arc<Mutex<Option<ProxyHandle>>>,
}

#[derive(Clone)]
struct ProxyHandle {
    base_url: String,
    token: String,
}

impl NativeProxyService {
    pub fn new(_shared_http: reqwest::Client) -> Self {
        let http = ssrf_proxy::build_safe_http_client(OutboundPolicy::AllowLanNoLoopback, true, 5);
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
        let sem = Arc::new(Semaphore::new(MAX_CONCURRENT_PROXY_CONNS));
        tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else { break };
                let Ok(permit) = sem.clone().acquire_owned().await else { break };
                let http_c = http.clone();
                let h_c = handle.clone();
                tokio::spawn(async move {
                    let _permit = permit;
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

fn sanitize_passthrough_content_type(ct: &str) -> String {
    let clean = ct.replace(['\r', '\n'], "");
    let lower = clean.trim().to_ascii_lowercase();
    let mime = lower.split(';').next().unwrap_or("").trim();
    if matches!(
        mime,
        "text/html" | "application/xhtml+xml" | "image/svg+xml" | "application/javascript" | "text/javascript"
    ) {
        return "application/octet-stream".to_string();
    }
    if clean.trim().is_empty() {
        "application/octet-stream".to_string()
    } else {
        clean
    }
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
                        if ssrf_proxy::validate_outbound_url_with_policy(
                            &cs,
                            OutboundPolicy::AllowLanNoLoopback,
                            Some(base_url),
                            None,
                        )
                        .is_ok()
                        {
                            let sh = scoped_headers(headers, target, &cs);
                            format!("URI=\"{}\"", encode_proxy_url(base_url, &cs, &sh))
                        } else {
                            format!("URI=\"\"")
                        }
                    } else {
                        format!("URI=\"{uri}\"")
                    }
                })
                .into_owned()
        } else if let Ok(child) = base.join(trimmed) {
            let cs = child.to_string();
            if ssrf_proxy::validate_outbound_url_with_policy(
                &cs,
                OutboundPolicy::AllowLanNoLoopback,
                Some(base_url),
                None,
            )
            .is_ok()
            {
                let sh = scoped_headers(headers, target, &cs);
                encode_proxy_url(base_url, &cs, &sh)
            } else {
                String::new()
            }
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

async fn write_simple_response(
    stream: &mut TcpStream,
    status: u16,
    reason: &str,
    content_type: &str,
    extra_headers: &str,
    body: &[u8],
) {
    let safe_ct = content_type.replace(['\r', '\n'], "");
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {safe_ct}\r\nX-Content-Type-Options: nosniff\r\nContent-Length: {}\r\n{extra_headers}Cache-Control: no-store\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes()).await;
    if !body.is_empty() {
        let _ = stream.write_all(body).await;
    }
    let _ = stream.shutdown().await;
}

async fn read_http_request(
    stream: &mut TcpStream,
) -> Result<Option<(String, String, HashMap<String, String>)>, String> {
    let mut reader = BufReader::new(stream);
    let mut req_line = String::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let n = tokio::time::timeout_at(deadline, reader.read_line(&mut req_line))
        .await
        .map_err(|_| "request header timeout".to_string())?
        .map_err(|e| e.to_string())?;
    if n == 0 {
        return Ok(None);
    }
    if req_line.len() > 4096 {
        return Err("request line too long".into());
    }
    let mut parts = req_line.split_whitespace();
    let method = parts.next().unwrap_or("").to_ascii_uppercase();
    let raw_path = parts.next().unwrap_or("/").to_string();

    let mut req_headers: HashMap<String, String> = HashMap::new();
    let mut total_bytes = req_line.len();
    for _ in 0..MAX_HEADER_LINES {
        let mut line = String::new();
        let bytes = tokio::time::timeout_at(deadline, reader.read_line(&mut line))
            .await
            .map_err(|_| "header read timeout".to_string())?
            .map_err(|e| e.to_string())?;
        if bytes == 0 || line == "\r\n" || line == "\n" {
            return Ok(Some((method, raw_path, req_headers)));
        }
        total_bytes = total_bytes.saturating_add(bytes);
        if total_bytes > MAX_HEADER_BYTES {
            return Err("headers too large".into());
        }
        if let Some((k, v)) = line.split_once(':') {
            req_headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
    Err("too many headers".into())
}

async fn handle_connection(mut stream: TcpStream, http: reqwest::Client, handle: ProxyHandle) -> Result<(), String> {
    let Some((method, raw_path, req_headers)) = (match read_http_request(&mut stream).await {
        Ok(v) => v,
        Err(_) => {
            write_simple_response(&mut stream, 400, "Bad Request", "text/plain", "", b"Bad Request").await;
            return Ok(());
        }
    }) else {
        return Ok(());
    };

    if method != "GET" && method != "HEAD" {
        write_simple_response(&mut stream, 405, "Method Not Allowed", "text/plain", "", b"Method Not Allowed").await;
        return Ok(());
    }

    let full_url = format!("{}{}", handle.base_url, raw_path);
    let parsed = match url::Url::parse(&full_url) {
        Ok(u) => u,
        Err(_) => {
            write_simple_response(&mut stream, 400, "Bad Request", "text/plain", "", b"Bad URL").await;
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
        qmap.get("t")
            .map(|t| ssrf_proxy::constant_time_str_eq(t, &handle.token))
            .unwrap_or(false)
            || ssrf_proxy::constant_time_bearer_matches(auth_header, &handle.token)
    } else {
        ssrf_proxy::constant_time_bearer_matches(auth_header, &handle.token)
    };
    if !authorized {
        write_simple_response(&mut stream, 401, "Unauthorized", "text/plain", "", b"Unauthorized").await;
        return Ok(());
    }
    if path != "/proxy" && path != "/subtitle" && !is_image {
        write_simple_response(&mut stream, 404, "Not Found", "text/plain", "", b"Not Found").await;
        return Ok(());
    }

    let target = qmap.get("u").map(String::as_str).unwrap_or("");
    let target_policy = if is_image {
        OutboundPolicy::PublicOnly
    } else {
        OutboundPolicy::AllowLanNoLoopback
    };
    if ssrf_proxy::validate_outbound_url_with_policy(target, target_policy, Some(&handle.base_url), None).is_err() {
        write_simple_response(&mut stream, 400, "Bad Request", "text/plain", "", b"Invalid target").await;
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
            write_simple_response(&mut stream, 502, "Bad Gateway", "application/json", "", body.as_bytes()).await;
            return Ok(());
        }
    };
    let final_url = upstream.url().to_string();
    let status = upstream.status();
    let raw_ct = upstream
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("application/octet-stream")
        .to_string();
    let safe_ct = sanitize_passthrough_content_type(&raw_ct);

    if method == "HEAD" {
        let mut head = format!(
            "HTTP/1.1 {} {}\r\nContent-Type: {safe_ct}\r\nX-Content-Type-Options: nosniff\r\nCache-Control: no-store\r\nConnection: close\r\n",
            status.as_u16(),
            status.canonical_reason().unwrap_or("OK")
        );
        for hk in ["content-length", "content-range", "accept-ranges", "etag", "last-modified", "content-encoding"] {
            if let Some(v) = upstream.headers().get(hk).and_then(|x| x.to_str().ok()) {
                let cv = v.replace(['\r', '\n'], "");
                head.push_str(&format!("{hk}: {cv}\r\n"));
            }
        }
        head.push_str("\r\n");
        let _ = stream.write_all(head.as_bytes()).await;
        let _ = stream.shutdown().await;
        return Ok(());
    }

    if is_image {
        let bytes = match ssrf_proxy::read_response_capped(upstream, IMAGE_MAX_BYTES).await {
            Ok(b) => b,
            Err(_) => {
                write_simple_response(&mut stream, 502, "Bad Gateway", "text/plain", "", b"Image too large").await;
                return Ok(());
            }
        };
        let Some(raster_mime) = ssrf_proxy::sniff_raster_mime(&bytes) else {
            write_simple_response(&mut stream, 415, "Unsupported Media Type", "text/plain", "", b"Not a raster image").await;
            return Ok(());
        };
        let head = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: {raster_mime}\r\nX-Content-Type-Options: nosniff\r\nContent-Security-Policy: sandbox\r\nContent-Length: {}\r\nCache-Control: public, max-age=86400\r\nConnection: close\r\n\r\n",
            bytes.len()
        );
        let _ = stream.write_all(head.as_bytes()).await;
        let _ = stream.write_all(&bytes).await;
        let _ = stream.shutdown().await;
        return Ok(());
    }

    if path == "/subtitle" {
        let bytes = match ssrf_proxy::read_response_capped(upstream, SUBTITLE_MAX_BYTES).await {
            Ok(b) => b,
            Err(_) => {
                write_simple_response(&mut stream, 502, "Bad Gateway", "text/plain", "", b"Subtitle too large").await;
                return Ok(());
            }
        };
        let text = String::from_utf8_lossy(&bytes).into_owned();
        let is_srt = final_url.to_ascii_lowercase().contains(".srt") || raw_ct.to_ascii_lowercase().contains("subrip");
        let body = if is_srt {
            format!(
                "WEBVTT\n\n{}",
                srt_time_re().replace_all(text.trim_start_matches('\u{feff}'), "$1.$2")
            )
        } else {
            text
        };
        let out_ct = if body.starts_with("WEBVTT") {
            "text/vtt; charset=utf-8"
        } else {
            "text/plain; charset=utf-8"
        };
        write_simple_response(&mut stream, status.as_u16(), "OK", out_ct, "", body.as_bytes()).await;
        return Ok(());
    }

    let is_hls = raw_ct.to_ascii_lowercase().contains("mpegurl")
        || final_url.to_ascii_lowercase().contains(".m3u8");
    if is_hls {
        let bytes = match ssrf_proxy::read_response_capped(upstream, HLS_MAX_BYTES).await {
            Ok(b) => b,
            Err(_) => {
                write_simple_response(&mut stream, 502, "Bad Gateway", "text/plain", "", b"HLS manifest too large").await;
                return Ok(());
            }
        };
        let body_str = String::from_utf8_lossy(&bytes);
        match rewrite_hls_manifest(&body_str, &final_url, &forwarded, &handle.base_url) {
            Ok(rewritten) => {
                write_simple_response(
                    &mut stream,
                    status.as_u16(),
                    "OK",
                    "application/vnd.apple.mpegurl",
                    "",
                    rewritten.as_bytes(),
                )
                .await;
            }
            Err(err) => {
                let b = json!({ "error": err }).to_string();
                write_simple_response(&mut stream, 502, "Bad Gateway", "application/json", "", b.as_bytes()).await;
            }
        }
        return Ok(());
    }

    // Streaming pass-through for video segments / audio (no_gzip client preserves exact Content-Length)
    let mut head = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {safe_ct}\r\nX-Content-Type-Options: nosniff\r\nCache-Control: no-store\r\nConnection: close\r\n",
        status.as_u16(),
        status.canonical_reason().unwrap_or("OK")
    );
    for hk in ["content-length", "content-range", "accept-ranges", "etag", "last-modified", "content-encoding"] {
        if let Some(v) = upstream.headers().get(hk).and_then(|x| x.to_str().ok()) {
            let cv = v.replace(['\r', '\n'], "");
            head.push_str(&format!("{hk}: {cv}\r\n"));
        }
    }
    head.push_str("\r\n");
    if stream.write_all(head.as_bytes()).await.is_err() {
        return Ok(());
    }
    while let Ok(Some(chunk)) = tokio::time::timeout(Duration::from_secs(30), upstream.chunk())
        .await
        .unwrap_or(Ok(None))
    {
        if stream.write_all(&chunk).await.is_err() {
            break;
        }
    }
    let _ = stream.shutdown().await;
    Ok(())
}
