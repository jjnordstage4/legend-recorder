//! Minimal HTTP client driven by the system `curl` binary. Request data is
//! given to curl on stdin as a config file so tokens and stream keys never
//! show up in the process argument list.

use std::io::Write;
use std::process::{Command, Stdio};

use crate::error::SigninError;

pub(crate) struct HttpResponse {
    pub status: u16,
    pub body: String,
}

impl HttpResponse {
    pub fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }

    pub fn json(&self) -> Option<serde_json::Value> {
        serde_json::from_str(self.body.trim()).ok()
    }
}

/// Escapes a value for a quoted curl config string.
fn config_escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 8);
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            other => out.push(other),
        }
    }
    out
}

fn has_control(value: &str) -> bool {
    value.chars().any(|ch| ch.is_control())
}

/// Sends one request. `form` is sent as `application/x-www-form-urlencoded`
/// (POST when `method` is POST); `json` is sent as `application/json`.
pub(crate) fn request(
    method: &str,
    url: &str,
    headers: &[(&str, &str)],
    form: Option<&[(&str, &str)]>,
    json: Option<&str>,
    timeout_secs: u64,
) -> Result<HttpResponse, SigninError> {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return Err(SigninError::message(
            "The sign-in service address is not valid.",
        ));
    }
    if has_control(url) || has_control(method) {
        return Err(SigninError::message(
            "The sign-in service address is not valid.",
        ));
    }
    if form.is_some() && json.is_some() {
        return Err(SigninError::message("Invalid sign-in request."));
    }

    let mut config = String::new();
    config.push_str(&format!("url = \"{}\"\n", config_escape(url)));
    config.push_str(&format!("request = \"{}\"\n", config_escape(method)));
    for (name, value) in headers {
        if has_control(name) || has_control(value) {
            return Err(SigninError::message("Invalid sign-in request header."));
        }
        config.push_str(&format!(
            "header = \"{}: {}\"\n",
            config_escape(name),
            config_escape(value)
        ));
    }
    if let Some(fields) = form {
        for (name, value) in fields {
            config.push_str(&format!(
                "data-urlencode = \"{}={}\"\n",
                config_escape(name),
                config_escape(value)
            ));
        }
    }
    if let Some(body) = json {
        config.push_str("header = \"Content-Type: application/json\"\n");
        config.push_str(&format!("data-binary = \"{}\"\n", config_escape(body)));
    }

    let mut child = Command::new("/usr/bin/curl")
        .args([
            "--silent",
            "--show-error",
            "--connect-timeout",
            "10",
            "--max-time",
            &timeout_secs.max(1).to_string(),
            "--proto",
            "=https,http",
            "--write-out",
            "\n%{http_code}",
            "--config",
            "-",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| SigninError::message(format!("Could not start curl: {error}")))?;

    if let Some(mut stdin) = child.stdin.take() {
        if let Err(error) = stdin.write_all(config.as_bytes()) {
            let _ = child.wait();
            return Err(SigninError::message(format!(
                "Could not send the sign-in request: {error}"
            )));
        }
    }
    let output = child
        .wait_with_output()
        .map_err(|error| SigninError::message(format!("The sign-in request failed: {error}")))?;
    if !output.status.success() {
        let exit_code = output.status.code().unwrap_or(-1);
        return Err(SigninError::message(crate::friendly::network_failure(
            exit_code,
        )));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let (body, code) = stdout
        .rsplit_once('\n')
        .ok_or_else(|| SigninError::message("The sign-in service returned an empty response."))?;
    let status: u16 = code
        .trim()
        .parse()
        .map_err(|_| SigninError::message("The sign-in service returned an invalid response."))?;
    Ok(HttpResponse {
        status,
        body: body.to_string(),
    })
}

pub(crate) fn get(
    url: &str,
    headers: &[(&str, &str)],
    timeout_secs: u64,
) -> Result<HttpResponse, SigninError> {
    request("GET", url, headers, None, None, timeout_secs)
}

pub(crate) fn post_form(
    url: &str,
    headers: &[(&str, &str)],
    form: &[(&str, &str)],
    timeout_secs: u64,
) -> Result<HttpResponse, SigninError> {
    request("POST", url, headers, Some(form), None, timeout_secs)
}

pub(crate) fn post_json(
    url: &str,
    headers: &[(&str, &str)],
    body: &serde_json::Value,
    timeout_secs: u64,
) -> Result<HttpResponse, SigninError> {
    request(
        "POST",
        url,
        headers,
        None,
        Some(&body.to_string()),
        timeout_secs,
    )
}

/// Lowercase error codes and messages from a provider error body, used to
/// pick a plain-English explanation.
pub(crate) fn error_code(resp: &HttpResponse) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some(value) = resp.json() {
        for pointer in [
            "/error",
            "/error/type",
            "/error/code",
            "/error/message",
            "/error_reason",
            "/error_description",
            "/message",
        ] {
            match value.pointer(pointer) {
                Some(serde_json::Value::String(text)) if !text.is_empty() => {
                    parts.push(text.clone());
                }
                Some(serde_json::Value::Number(number)) => parts.push(number.to_string()),
                _ => {}
            }
        }
    }
    parts.join(" ").to_ascii_lowercase()
}

/// Human-readable error from a provider response body.
pub(crate) fn error_text(resp: &HttpResponse) -> String {
    if let Some(value) = resp.json() {
        if let Some(text) = value
            .pointer("/error/message")
            .and_then(serde_json::Value::as_str)
            .filter(|text| !text.is_empty())
        {
            return text.to_string();
        }
        for pointer in [
            "/error_description",
            "/message",
            "/error/error_description",
            "/error",
        ] {
            if let Some(text) = value
                .pointer(pointer)
                .and_then(serde_json::Value::as_str)
                .filter(|text| !text.is_empty())
            {
                return text.to_string();
            }
        }
    }
    let body = resp.body.trim();
    if body.is_empty() || body.starts_with('<') {
        format!("the service returned status {}.", resp.status)
    } else {
        format!(
            "the service returned status {} ({}).",
            resp.status,
            body.chars().take(160).collect::<String>()
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn curl_config_escaping() {
        assert_eq!(config_escape("a\"b\\c\nd"), "a\\\"b\\\\c\\nd");
    }

    #[test]
    fn rejects_non_http_urls_and_control_characters() {
        assert!(request("GET", "file:///etc/passwd", &[], None, None, 5).is_err());
        assert!(request("GET", "https://x.test/\r\nX: y", &[], None, None, 5).is_err());
        assert!(request("GET", "ftp://x.test/", &[], None, None, 5).is_err());
        assert!(request(
            "GET",
            "https://x.test/",
            &[("X", "bad\nvalue")],
            None,
            None,
            5
        )
        .is_err());
    }

    #[test]
    fn error_code_collects_error_fields() {
        let resp = HttpResponse {
            status: 401,
            body: r#"{"error":{"message":"Invalid client","type":"OAuthException","code":101}}"#
                .into(),
        };
        let code = error_code(&resp);
        assert!(code.contains("invalid client"), "{code}");
        assert!(code.contains("oauthexception"), "{code}");
        assert!(code.contains("101"), "{code}");
        let resp = HttpResponse {
            status: 400,
            body: r#"{"error":"invalid_grant","error_description":"Bad code"}"#.into(),
        };
        assert!(error_code(&resp).contains("invalid_grant"));
        assert_eq!(
            error_code(&HttpResponse {
                status: 500,
                body: "<html>x</html>".into()
            }),
            ""
        );
    }

    #[test]
    fn error_text_prefers_provider_messages() {
        let resp = HttpResponse {
            status: 400,
            body: r#"{"error":{"message":"Bad key","type":"OAuthException"}}"#.into(),
        };
        assert_eq!(error_text(&resp), "Bad key");
        let resp = HttpResponse {
            status: 400,
            body: r#"{"error":"invalid_grant","error_description":"Bad code"}"#.into(),
        };
        assert_eq!(error_text(&resp), "Bad code");
        let resp = HttpResponse {
            status: 500,
            body: "<html>oops</html>".into(),
        };
        assert_eq!(error_text(&resp), "the service returned status 500.");
    }
}
