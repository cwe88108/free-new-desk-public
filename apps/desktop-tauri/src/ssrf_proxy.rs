use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::redirect;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;
use subtle::ConstantTimeEq;
use url::Url;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutboundPolicy {
    /// Strict public internet only (blocks loopback, RFC1918 LAN, link-local, metadata, CGNAT).
    PublicOnly,
    /// Allows RFC1918 LAN for local IPTV / NAS WebDAV, while permanently blocking loopback & metadata.
    AllowLanNoLoopback,
}

pub fn constant_time_str_eq(actual: &str, expected: &str) -> bool {
    let a = actual.as_bytes();
    let b = expected.as_bytes();
    a.len() == b.len() && bool::from(a.ct_eq(b))
}

#[allow(dead_code)]
pub fn constant_time_bearer_matches(header_value: Option<&str>, expected_token: &str) -> bool {
    let Some(actual) = header_value else {
        return false;
    };
    let expected = format!("Bearer {expected_token}");
    constant_time_str_eq(actual, &expected)
}

pub fn is_rfc1918_ipv4(ip: Ipv4Addr) -> bool {
    let [a, b, _, _] = ip.octets();
    a == 10 || (a == 172 && (16..=31).contains(&b)) || (a == 192 && b == 168)
}

pub fn is_loopback_or_metadata_ipv4(ip: Ipv4Addr) -> bool {
    let [a, b, c, d] = ip.octets();
    a == 0
        || a == 127
        || (a == 169 && b == 254)
        || (a == 100 && b == 100 && c == 100 && d == 200) // Alibaba Cloud metadata
        || a >= 224
}

pub fn is_private_ipv4(ip: Ipv4Addr) -> bool {
    let [a, b, _, _] = ip.octets();
    is_loopback_or_metadata_ipv4(ip)
        || is_rfc1918_ipv4(ip)
        || (a == 100 && (64..=127).contains(&b))
        || (a == 198 && (b == 18 || b == 19))
}

pub fn is_loopback_or_metadata_ipv6(ip: Ipv6Addr) -> bool {
    if let Some(mapped) = ip.to_ipv4_mapped() {
        return is_loopback_or_metadata_ipv4(mapped);
    }
    let segs = ip.segments();
    // NAT64 well-known prefix 64:ff9b::/96
    if segs[0] == 0x0064 && segs[1] == 0xff9b && segs[2] == 0 && segs[3] == 0 && segs[4] == 0 && segs[5] == 0 {
        let embedded = Ipv4Addr::new(
            (segs[6] >> 8) as u8,
            (segs[6] & 0xff) as u8,
            (segs[7] >> 8) as u8,
            (segs[7] & 0xff) as u8,
        );
        return is_loopback_or_metadata_ipv4(embedded);
    }
    // AWS IPv6 IMDS fd00:ec2::254
    if segs == [0xfd00, 0x0ec2, 0, 0, 0, 0, 0, 0x0254] {
        return true;
    }
    ip.is_unspecified() || ip.is_loopback() || ip.is_multicast() || (segs[0] & 0xffc0) == 0xfe80
}

pub fn is_private_ipv6(ip: Ipv6Addr) -> bool {
    if let Some(mapped) = ip.to_ipv4_mapped() {
        return is_private_ipv4(mapped);
    }
    let segs = ip.segments();
    if segs[0] == 0x0064 && segs[1] == 0xff9b && segs[2] == 0 && segs[3] == 0 && segs[4] == 0 && segs[5] == 0 {
        let embedded = Ipv4Addr::new(
            (segs[6] >> 8) as u8,
            (segs[6] & 0xff) as u8,
            (segs[7] >> 8) as u8,
            (segs[7] & 0xff) as u8,
        );
        return is_private_ipv4(embedded);
    }
    // 6to4 prefix 2002::/16
    if segs[0] == 0x2002 {
        return true;
    }
    is_loopback_or_metadata_ipv6(ip) || (segs[0] & 0xfe00) == 0xfc00
}

pub fn is_ip_blocked(ip: IpAddr, policy: OutboundPolicy) -> bool {
    match policy {
        OutboundPolicy::PublicOnly => match ip {
            IpAddr::V4(v4) => is_private_ipv4(v4),
            IpAddr::V6(v6) => is_private_ipv6(v6),
        },
        OutboundPolicy::AllowLanNoLoopback => match ip {
            IpAddr::V4(v4) => is_loopback_or_metadata_ipv4(v4),
            IpAddr::V6(v6) => is_loopback_or_metadata_ipv6(v6),
        },
    }
}

pub fn is_metadata_host(host: &str) -> bool {
    let clean = host
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.')
        .to_ascii_lowercase();
    clean == "metadata.google.internal"
        || clean == "metadata.goog"
        || clean == "metadata"
        || clean == "169.254.169.254"
        || clean == "100.100.100.200"
        || clean == "fd00:ec2::254"
        || clean == "::ffff:169.254.169.254"
        || clean == "::ffff:a9fe:a9fe"
        || clean == "::ffff:100.100.100.200"
}

pub fn validate_outbound_url_with_policy(
    raw: &str,
    policy: OutboundPolicy,
    self_origin: Option<&str>,
    pinned_origin: Option<&str>,
) -> Result<Url, String> {
    let parsed = Url::parse(raw).map_err(|e| format!("Invalid URL: {e}"))?;
    if parsed.scheme() != "http" && parsed.scheme() != "https" {
        return Err("Only HTTP(S) outbound requests are permitted".into());
    }
    let origin = parsed.origin().ascii_serialization();
    if let Some(self_orig) = self_origin {
        if origin == self_orig {
            return Err("Recursive proxy target blocked".into());
        }
    }
    if let Some(pinned) = pinned_origin {
        if !pinned.is_empty() && origin.eq_ignore_ascii_case(pinned) {
            return Ok(parsed);
        }
    }
    let host = parsed.host_str().ok_or_else(|| "URL missing host".to_string())?;
    if is_metadata_host(host) {
        return Err("Cloud metadata target blocked".into());
    }
    let lower = host.trim_end_matches('.').to_ascii_lowercase();
    if lower == "localhost" || lower.ends_with(".localhost") {
        return Err(format!("Loopback host blocked: {host}"));
    }
    if policy == OutboundPolicy::PublicOnly && lower.ends_with(".local") {
        return Err(format!("Private host blocked: {host}"));
    }
    if let Ok(ip) = host.trim_matches(|c| c == '[' || c == ']').parse::<IpAddr>() {
        if is_ip_blocked(ip, policy) {
            return Err(format!("Blocked IP target: {ip}"));
        }
    }
    Ok(parsed)
}

pub fn validate_outbound_url(raw: &str, block_private: bool, self_origin: Option<&str>) -> Result<Url, String> {
    let policy = if block_private {
        OutboundPolicy::PublicOnly
    } else {
        OutboundPolicy::AllowLanNoLoopback
    };
    validate_outbound_url_with_policy(raw, policy, self_origin, None)
}

/// DNS resolver that validates every resolved IP against `OutboundPolicy` before TCP connect,
/// preventing DNS rebinding and public-domain-to-private-IP SSRF bypasses.
pub struct SafeDnsResolver {
    policy: OutboundPolicy,
}

impl SafeDnsResolver {
    pub fn new(policy: OutboundPolicy) -> Self {
        Self { policy }
    }
}

impl Resolve for SafeDnsResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let host = name.as_str().to_string();
        let policy = self.policy;
        Box::pin(async move {
            if is_metadata_host(&host) {
                return Err(Box::new(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    format!("SSRF blocked metadata host: {host}"),
                )) as Box<dyn std::error::Error + Send + Sync>);
            }
            let lower = host.trim_end_matches('.').to_ascii_lowercase();
            if lower == "localhost" || lower.ends_with(".localhost") {
                return Err(Box::new(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    format!("SSRF blocked loopback host: {host}"),
                )) as Box<dyn std::error::Error + Send + Sync>);
            }
            let resolved: Vec<SocketAddr> = tokio::net::lookup_host((host.as_str(), 0))
                .await
                .map_err(|e| Box::new(e) as Box<dyn std::error::Error + Send + Sync>)?
                .collect();
            if resolved.is_empty() {
                return Err(Box::new(std::io::Error::new(
                    std::io::ErrorKind::AddrNotAvailable,
                    format!("DNS returned no addresses for {host}"),
                )) as Box<dyn std::error::Error + Send + Sync>);
            }
            for addr in &resolved {
                if is_ip_blocked(addr.ip(), policy) {
                    return Err(Box::new(std::io::Error::new(
                        std::io::ErrorKind::PermissionDenied,
                        format!("SSRF blocked resolved IP {} for {}", addr.ip(), host),
                    )) as Box<dyn std::error::Error + Send + Sync>);
                }
            }
            let iter: Addrs = Box::new(resolved.into_iter());
            Ok(iter)
        })
    }
}

/// Builds a hardened `reqwest::Client` with DNS-level IP validation and per-hop redirect SSRF checks.
pub fn build_safe_http_client(
    policy: OutboundPolicy,
    disable_gzip: bool,
    max_redirects: usize,
) -> reqwest::Client {
    let mut builder = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(30))
        .dns_resolver(Arc::new(SafeDnsResolver::new(policy)))
        .redirect(redirect::Policy::custom(move |attempt| {
            if attempt.previous().len() >= max_redirects {
                return attempt.error("Too many redirects");
            }
            if let Err(reason) = validate_outbound_url_with_policy(attempt.url().as_str(), policy, None, None) {
                return attempt.error(reason);
            }
            attempt.follow()
        }));
    if disable_gzip {
        builder = builder.no_gzip();
    }
    builder.build().expect("safe http client")
}

/// Reads an HTTP response body incrementally via `chunk()` and aborts immediately once `max_bytes`
/// is exceeded, eliminating unbounded `resp.bytes().await` memory DoS.
pub async fn read_response_capped(
    mut resp: reqwest::Response,
    max_bytes: usize,
) -> Result<Vec<u8>, String> {
    if let Some(cl) = resp.content_length() {
        if cl as usize > max_bytes {
            return Err(format!("Response size ({cl} bytes) exceeds {max_bytes}-byte safety limit"));
        }
    }
    let mut out = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|e| format!("读取响应流失败: {e}"))? {
        if out.len().saturating_add(chunk.len()) > max_bytes {
            return Err(format!("Response stream exceeded {max_bytes}-byte safety limit"));
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

/// Magic-byte raster image sniffer (explicitly excludes SVG/HTML/active formats).
pub fn sniff_raster_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.len() >= 8 && bytes[..8] == [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A] {
        return Some("image/png");
    }
    if bytes.len() >= 3 && bytes[0] == 0xFF && bytes[1] == 0xD8 && bytes[2] == 0xFF {
        return Some("image/jpeg");
    }
    if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some("image/webp");
    }
    if bytes.len() >= 6 && (&bytes[..6] == b"GIF87a" || &bytes[..6] == b"GIF89a") {
        return Some("image/gif");
    }
    if bytes.len() >= 2 && &bytes[..2] == b"BM" {
        return Some("image/bmp");
    }
    if bytes.len() >= 4 && bytes[..4] == [0x00, 0x00, 0x01, 0x00] {
        return Some("image/x-icon");
    }
    if bytes.len() >= 12 && &bytes[4..8] == b"ftyp" && (&bytes[8..12] == b"avif" || &bytes[8..12] == b"avis") {
        return Some("image/avif");
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_ssrf_policy_blocks_metadata_and_loopback_while_allowing_lan_when_configured() {
        assert!(validate_outbound_url("http://169.254.169.254/latest/meta-data", false, None).is_err());
        assert!(validate_outbound_url("http://100.100.100.200/latest/meta-data", false, None).is_err());
        assert!(validate_outbound_url("http://[fd00:ec2::254]/", false, None).is_err());
        assert!(validate_outbound_url("http://127.0.0.1:8080/admin", false, None).is_err());
        assert!(validate_outbound_url("http://localhost:18765/rpc", false, None).is_err());
        // LAN IPTV / WebDAV allowed under AllowLanNoLoopback (block_private = false)
        assert!(validate_outbound_url("http://192.168.50.10:5005/music", false, None).is_ok());
        // PublicOnly blocks LAN as well
        assert!(validate_outbound_url("http://192.168.50.10:5005/music", true, None).is_err());
        // Pinned companion origin explicitly permitted
        assert!(validate_outbound_url_with_policy(
            "http://127.0.0.1:18765/proxy?do=test",
            OutboundPolicy::PublicOnly,
            Some("http://127.0.0.1:54321"),
            Some("http://127.0.0.1:18765"),
        )
        .is_ok());
    }
}
