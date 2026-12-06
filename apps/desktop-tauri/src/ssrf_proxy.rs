use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use subtle::ConstantTimeEq;
use url::Url;

#[allow(dead_code)]
pub fn constant_time_bearer_matches(header_value: Option<&str>, expected_token: &str) -> bool {
    let Some(actual) = header_value else {
        return false;
    };
    let expected = format!("Bearer {expected_token}");
    let a = actual.as_bytes();
    let b = expected.as_bytes();
    a.len() == b.len() && bool::from(a.ct_eq(b))
}

pub fn is_private_ipv4(ip: Ipv4Addr) -> bool {
    let [a, b, _, _] = ip.octets();
    a == 0
        || a == 10
        || a == 127
        || a >= 224
        || (a == 100 && (64..=127).contains(&b))
        || (a == 169 && b == 254)
        || (a == 172 && (16..=31).contains(&b))
        || (a == 192 && b == 168)
        || (a == 198 && (b == 18 || b == 19))
}

pub fn is_private_ipv6(ip: Ipv6Addr) -> bool {
    if let Some(mapped) = ip.to_ipv4_mapped() {
        return is_private_ipv4(mapped);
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
        return is_private_ipv4(embedded);
    }
    // 6to4 prefix 2002::/16
    if segs[0] == 0x2002 {
        return true;
    }
    ip.is_unspecified()
        || ip.is_loopback()
        || ip.is_multicast()
        || (segs[0] & 0xfe00) == 0xfc00
        || (segs[0] & 0xffc0) == 0xfe80
}

pub fn is_metadata_host(host: &str) -> bool {
    let clean = host.trim().trim_start_matches('[').trim_end_matches(']').to_ascii_lowercase();
    clean == "metadata.google.internal"
        || clean == "169.254.169.254"
        || clean == "::ffff:169.254.169.254"
        || clean == "::ffff:a9fe:a9fe"
}

pub fn validate_outbound_url(raw: &str, block_private: bool, self_origin: Option<&str>) -> Result<Url, String> {
    let parsed = Url::parse(raw).map_err(|e| format!("Invalid URL: {e}"))?;
    if parsed.scheme() != "http" && parsed.scheme() != "https" {
        return Err("Only HTTP(S) outbound requests are permitted".into());
    }
    if let Some(origin) = self_origin {
        if parsed.origin().ascii_serialization() == origin {
            return Err("Recursive proxy target blocked".into());
        }
    }
    let host = parsed.host_str().ok_or_else(|| "URL missing host".to_string())?;
    if is_metadata_host(host) {
        return Err("Cloud metadata target blocked".into());
    }
    if block_private {
        let lower = host.to_ascii_lowercase();
        if lower == "localhost" || lower.ends_with(".localhost") || lower.ends_with(".local") {
            return Err(format!("Private host blocked: {host}"));
        }
        if let Ok(ip) = host.trim_matches(|c| c == '[' || c == ']').parse::<IpAddr>() {
            let blocked = match ip {
                IpAddr::V4(v4) => is_private_ipv4(v4),
                IpAddr::V6(v6) => is_private_ipv6(v6),
            };
            if blocked {
                return Err(format!("Private IP target blocked: {ip}"));
            }
        }
    }
    Ok(parsed)
}
