//! Stream destination parsing and redaction.
//!
//! A destination holds a stream key. The key is a secret, so `Debug` and
//! `Display` never print it. Use [`StreamDestination::redacted`] for logs.

use std::fmt;

use thiserror::Error;

#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum DestinationError {
    #[error("Streaming address must start with rtmp:// or rtmps://.")]
    UnsupportedScheme,
    #[error("Streaming address is not valid.")]
    Malformed,
    #[error("Streaming address needs a host name.")]
    MissingHost,
    #[error("Streaming address must not contain a user name or password.")]
    CredentialsInUrl,
    #[error("Streaming address needs an application and a stream key, for example rtmp://host/live/key.")]
    MissingStreamKey,
}

#[derive(Clone, PartialEq, Eq)]
pub struct StreamDestination {
    /// RTMPS when true, plain RTMP when false.
    pub tls: bool,
    pub host: String,
    pub port: u16,
    pub app: String,
    pub stream_key: String,
}

impl StreamDestination {
    pub fn parse(input: &str) -> Result<Self, DestinationError> {
        let input = input.trim();
        let Some((scheme, rest)) = input.split_once("://") else {
            return Err(DestinationError::UnsupportedScheme);
        };
        let tls = if scheme.eq_ignore_ascii_case("rtmp") {
            false
        } else if scheme.eq_ignore_ascii_case("rtmps") {
            true
        } else {
            return Err(DestinationError::UnsupportedScheme);
        };

        let Some(slash) = rest.find('/') else {
            return Err(DestinationError::MissingStreamKey);
        };
        let authority = &rest[..slash];
        let path = &rest[slash + 1..];

        if authority.is_empty() {
            return Err(DestinationError::MissingHost);
        }
        if authority.contains('@') {
            return Err(DestinationError::CredentialsInUrl);
        }
        if authority
            .chars()
            .any(|c| c.is_whitespace() || c.is_control())
        {
            return Err(DestinationError::Malformed);
        }

        let (host, port) = split_authority(authority, tls)?;
        if host.is_empty() {
            return Err(DestinationError::MissingHost);
        }
        if host.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return Err(DestinationError::Malformed);
        }

        let path = path.trim_start_matches('/');
        let Some((app, stream_key)) = path.split_once('/') else {
            return Err(DestinationError::MissingStreamKey);
        };
        if app.is_empty() || stream_key.is_empty() {
            return Err(DestinationError::MissingStreamKey);
        }
        if path.chars().any(|c| c.is_control()) {
            return Err(DestinationError::Malformed);
        }

        Ok(Self {
            tls,
            host: host.to_string(),
            port,
            app: app.to_string(),
            stream_key: stream_key.to_string(),
        })
    }

    pub fn scheme(&self) -> &'static str {
        if self.tls {
            "rtmps"
        } else {
            "rtmp"
        }
    }

    /// `host:port`, with brackets for IPv6 hosts.
    pub fn authority(&self) -> String {
        if self.host.contains(':') {
            format!("[{}]:{}", self.host, self.port)
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }

    /// The connection URL for the RTMP `connect` command. It has no key.
    pub fn tc_url(&self) -> String {
        format!("{}://{}/{}", self.scheme(), self.authority(), self.app)
    }

    /// A form safe for logs and status messages. The stream key is hidden.
    pub fn redacted(&self) -> String {
        format!("{}://{}/{}/***", self.scheme(), self.authority(), self.app)
    }

    /// Remove any copy of the stream key from text that may be logged.
    pub fn sanitize(&self, text: &str) -> String {
        if self.stream_key.is_empty() {
            text.to_string()
        } else {
            text.replace(&self.stream_key, "***")
        }
    }
}

fn split_authority(authority: &str, tls: bool) -> Result<(&str, u16), DestinationError> {
    let default_port = if tls { 443 } else { 1935 };
    if let Some(after_bracket) = authority.strip_prefix('[') {
        let Some(end) = after_bracket.find(']') else {
            return Err(DestinationError::Malformed);
        };
        let host = &after_bracket[..end];
        let remainder = &after_bracket[end + 1..];
        let port = if remainder.is_empty() {
            default_port
        } else if let Some(value) = remainder.strip_prefix(':') {
            parse_port(value)?
        } else {
            return Err(DestinationError::Malformed);
        };
        return Ok((host, port));
    }

    match authority.rsplit_once(':') {
        Some((host, port_text)) => {
            if host.contains(':') {
                return Err(DestinationError::Malformed);
            }
            Ok((host, parse_port(port_text)?))
        }
        None => Ok((authority, default_port)),
    }
}

fn parse_port(text: &str) -> Result<u16, DestinationError> {
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(DestinationError::Malformed);
    }
    text.parse::<u16>()
        .ok()
        .filter(|port| *port != 0)
        .ok_or(DestinationError::Malformed)
}

impl fmt::Display for StreamDestination {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.redacted())
    }
}

impl fmt::Debug for StreamDestination {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("StreamDestination")
            .field("url", &self.redacted())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_rtmp_and_rtmps_destinations() {
        let rtmp = StreamDestination::parse("rtmp://ingest.example.com/live/abc-123").unwrap();
        assert!(!rtmp.tls);
        assert_eq!(rtmp.host, "ingest.example.com");
        assert_eq!(rtmp.port, 1935);
        assert_eq!(rtmp.app, "live");
        assert_eq!(rtmp.stream_key, "abc-123");
        assert_eq!(rtmp.tc_url(), "rtmp://ingest.example.com:1935/live");

        let rtmps = StreamDestination::parse("RTMPS://ingest.example.com/app/key?token=x").unwrap();
        assert!(rtmps.tls);
        assert_eq!(rtmps.port, 443);
        assert_eq!(rtmps.app, "app");
        assert_eq!(rtmps.stream_key, "key?token=x");
        assert_eq!(rtmps.tc_url(), "rtmps://ingest.example.com:443/app");

        let custom = StreamDestination::parse("rtmps://host:1936/live/key").unwrap();
        assert_eq!(custom.port, 1936);
    }

    #[test]
    fn parses_ipv6_hosts() {
        let v6 = StreamDestination::parse("rtmp://[::1]:1935/live/key").unwrap();
        assert_eq!(v6.host, "::1");
        assert_eq!(v6.port, 1935);
        assert_eq!(v6.authority(), "[::1]:1935");
    }

    #[test]
    fn rejects_bad_addresses() {
        assert_eq!(
            StreamDestination::parse("http://host/live/key").unwrap_err(),
            DestinationError::UnsupportedScheme
        );
        assert_eq!(
            StreamDestination::parse("rtmp://host").unwrap_err(),
            DestinationError::MissingStreamKey
        );
        assert_eq!(
            StreamDestination::parse("rtmp://host/live").unwrap_err(),
            DestinationError::MissingStreamKey
        );
        assert_eq!(
            StreamDestination::parse("rtmp://host//key").unwrap_err(),
            DestinationError::MissingStreamKey
        );
        assert_eq!(
            StreamDestination::parse("rtmp://user:pass@host/live/key").unwrap_err(),
            DestinationError::CredentialsInUrl
        );
        assert_eq!(
            StreamDestination::parse("rtmp://host:99999/live/key").unwrap_err(),
            DestinationError::Malformed
        );
        assert_eq!(
            StreamDestination::parse("rtmp://host:abc/live/key").unwrap_err(),
            DestinationError::Malformed
        );
    }

    #[test]
    fn display_and_debug_never_include_the_stream_key() {
        let destination =
            StreamDestination::parse("rtmps://ingest.example.com/live/super-secret-key").unwrap();
        let shown = format!("{destination} {destination:?}");
        assert!(!shown.contains("super-secret-key"), "{shown}");
        assert!(shown.contains("live/***"), "{shown}");
        assert!(shown.contains("rtmps://ingest.example.com:443/live/***"));
        assert_eq!(
            destination.sanitize("failed for super-secret-key"),
            "failed for ***"
        );
    }
}
