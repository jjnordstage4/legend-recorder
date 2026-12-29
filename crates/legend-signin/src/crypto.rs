//! Small helpers for OAuth: random tokens, PKCE (SHA-256), base64url, URL
//! percent-encoding, and query/fragment parsing.

use ring::digest::{digest, SHA256};
use ring::rand::{SecureRandom, SystemRandom};

use crate::error::SigninError;

fn random_bytes(len: usize) -> Result<Vec<u8>, SigninError> {
    let mut bytes = vec![0u8; len];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| SigninError::message("The secure random generator is not available."))?;
    Ok(bytes)
}

/// Lower-case hex string with `2 * bytes` characters.
pub(crate) fn random_hex(bytes: usize) -> Result<String, SigninError> {
    let raw = random_bytes(bytes)?;
    let mut text = String::with_capacity(raw.len() * 8 / 4);
    for byte in raw {
        text.push_str(&format!("{byte:02x}"));
    }
    Ok(text)
}

pub(crate) fn base64url_nopad(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(ALPHABET[((triple >> 18) & 0x3f) as usize] as char);
        out.push(ALPHABET[((triple >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(ALPHABET[((triple >> 6) & 0x3f) as usize] as char);
        }
        if chunk.len() > 2 {
            out.push(ALPHABET[(triple & 0x3f) as usize] as char);
        }
    }
    out
}

/// Returns `(code_verifier, code_challenge)` for PKCE with S256.
pub(crate) fn pkce_pair() -> Result<(String, String), SigninError> {
    let verifier = base64url_nopad(&random_bytes(48)?);
    let challenge = base64url_nopad(digest(&SHA256, verifier.as_bytes()).as_ref());
    Ok((verifier, challenge))
}

pub(crate) fn percent_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(byte as char);
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'+' => {
                out.push(b' ');
                index += 1;
            }
            b'%' if index + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[index + 1..index + 3]).ok();
                match hex.and_then(|hex| u8::from_str_radix(hex, 16).ok()) {
                    Some(byte) => {
                        out.push(byte);
                        index += 3;
                    }
                    None => {
                        out.push(b'%');
                        index += 1;
                    }
                }
            }
            byte => {
                out.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `a=b&c=d` (already-encoded values) from pairs.
pub(crate) fn encode_query(pairs: &[(&str, &str)]) -> String {
    pairs
        .iter()
        .map(|(key, value)| format!("{}={}", percent_encode(key), percent_encode(value)))
        .collect::<Vec<_>>()
        .join("&")
}

/// Parses `a=b&c=d` into decoded pairs. Empty segments are skipped.
pub(crate) fn parse_params(query: &str) -> Vec<(String, String)> {
    query
        .trim_start_matches(['?', '#'])
        .split('&')
        .filter(|part| !part.is_empty())
        .map(|part| match part.split_once('=') {
            Some((key, value)) => (percent_decode(key), percent_decode(value)),
            None => (percent_decode(part), String::new()),
        })
        .collect()
}

/// First value for `name`, if present.
pub(crate) fn param<'a>(pairs: &'a [(String, String)], name: &str) -> Option<&'a str> {
    pairs
        .iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.as_str())
}

/// Merges the query and fragment of a redirect URL and decodes them.
pub(crate) fn url_params(url: &str) -> Vec<(String, String)> {
    let mut params = Vec::new();
    let before_fragment = match url.split_once('#') {
        Some((head, fragment)) => {
            params.extend(parse_params(fragment));
            head
        }
        None => url,
    };
    if let Some((_, query)) = before_fragment.split_once('?') {
        // Fragment tokens come first; query values stay available as fallback.
        let query_params = parse_params(query);
        for pair in query_params {
            if !params.iter().any(|(key, _)| key == &pair.0) {
                params.push(pair);
            }
        }
    }
    params
}

/// Splits a provider stream URL `scheme://host[:port]/app/key` into the
/// server address (`scheme://host[:port]/app`) and the stream key.
pub(crate) fn split_rtmp_destination(url: &str) -> Option<(String, String)> {
    let trimmed = url.trim();
    let trimmed = trimmed.trim_end_matches('/');
    if let Some(index) = trimmed.find("/rtmp/") {
        let server = &trimmed[..index + "/rtmp".len()];
        let key = trimmed[index + "/rtmp/".len()..].trim_matches('/');
        if !key.is_empty() {
            return Some((server.to_string(), key.to_string()));
        }
    }
    let (server, key) = trimmed.rsplit_once('/')?;
    let key = key.trim();
    if key.is_empty() || !server.contains("://") {
        return None;
    }
    Some((server.to_string(), key.to_string()))
}

pub(crate) fn normalize_server_url(url: &str) -> String {
    url.trim().trim_end_matches('/').to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64url_matches_rfc_vectors() {
        assert_eq!(base64url_nopad(b""), "");
        assert_eq!(base64url_nopad(b"f"), "Zg");
        assert_eq!(base64url_nopad(b"fo"), "Zm8");
        assert_eq!(base64url_nopad(b"foo"), "Zm9v");
        assert_eq!(base64url_nopad(b"foob"), "Zm9vYg");
        assert_eq!(base64url_nopad(&[0xfb, 0xff]), "-_8");
    }

    #[test]
    fn pkce_challenge_is_sha256_base64url_of_verifier() {
        let (verifier, challenge) = pkce_pair().unwrap();
        assert_eq!(verifier.len(), 64);
        assert_eq!(
            challenge,
            base64url_nopad(digest(&SHA256, verifier.as_bytes()).as_ref())
        );
        assert!(verifier
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'));
    }

    #[test]
    fn percent_encoding_round_trips() {
        let encoded = percent_encode("a b&c=d/é~_.-");
        assert_eq!(encoded, "a%20b%26c%3Dd%2F%C3%A9~_.-");
        let parsed = parse_params(&format!("x={encoded}&y=1+2"));
        assert_eq!(param(&parsed, "x"), Some("a b&c=d/é~_.-"));
        assert_eq!(param(&parsed, "y"), Some("1 2"));
    }

    #[test]
    fn fragment_token_wins_over_query() {
        let params = url_params(
            "https://www.facebook.com/connect/login_success.html#access_token=abc&state=xyz",
        );
        assert_eq!(param(&params, "access_token"), Some("abc"));
        assert_eq!(param(&params, "state"), Some("xyz"));
        let params = url_params("https://app.local/cb?code=123&state=s#_=_");
        assert_eq!(param(&params, "code"), Some("123"));
    }

    #[test]
    fn splits_provider_destinations() {
        assert_eq!(
            split_rtmp_destination("rtmps://rtmp-api.facebook.com/rtmp/AB-123/?s_bl=1"),
            Some((
                "rtmps://rtmp-api.facebook.com/rtmp".into(),
                "AB-123/?s_bl=1".into()
            ))
        );
        assert_eq!(
            split_rtmp_destination("rtmps://live-api-s.facebook.com:443/rtmp/KEY123"),
            Some((
                "rtmps://live-api-s.facebook.com:443/rtmp".into(),
                "KEY123".into()
            ))
        );
        assert_eq!(split_rtmp_destination("rtmp://host/"), None);
        assert_eq!(split_rtmp_destination("rtmp://host"), None);
        assert_eq!(
            split_rtmp_destination("rtmp://host/live2/secret"),
            Some(("rtmp://host/live2".into(), "secret".into()))
        );
    }
}
