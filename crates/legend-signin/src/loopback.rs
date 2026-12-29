//! Loopback HTTP listener for the Google OAuth redirect
//! (`http://127.0.0.1:<port>/callback?code=...`).

use std::io::{ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::thread;
use std::time::{Duration, Instant};

use crate::crypto::parse_params;
use crate::error::SigninError;
use crate::model::CancelFlag;

const SUCCESS_HTML: &str = "<!doctype html><html><head><meta charset=\"utf-8\"><title>Legend</title></head><body style=\"font-family:-apple-system,sans-serif;text-align:center;padding:3rem\"><h2>Sign-in complete</h2><p>You can close this tab and return to Legend.</p></body></html>";

pub(crate) struct Loopback {
    listener: TcpListener,
    port: u16,
}

impl Loopback {
    pub fn start() -> Result<Self, SigninError> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).map_err(|error| {
            SigninError::message(format!(
                "Could not open the local sign-in listener: {error}"
            ))
        })?;
        listener.set_nonblocking(true).map_err(|error| {
            SigninError::message(format!(
                "Could not open the local sign-in listener: {error}"
            ))
        })?;
        let port = listener
            .local_addr()
            .map_err(|error| SigninError::message(format!("Local listener failed: {error}")))?
            .port();
        Ok(Self { listener, port })
    }

    pub fn redirect_uri(&self) -> String {
        format!("http://127.0.0.1:{}/callback", self.port)
    }

    /// Waits for `GET /callback?...` and returns the decoded query pairs.
    pub fn wait_for_redirect(
        &self,
        path: &str,
        timeout: Duration,
        flag: &CancelFlag,
    ) -> Result<Vec<(String, String)>, SigninError> {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if flag.is_cancelled() {
                return Err(SigninError::Cancelled);
            }
            match self.listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_read_timeout(Some(Duration::from_millis(600)));
                    let mut data = Vec::new();
                    let mut buffer = [0u8; 2048];
                    loop {
                        match stream.read(&mut buffer) {
                            Ok(0) => break,
                            Ok(count) => {
                                data.extend_from_slice(&buffer[..count]);
                                if data.windows(4).any(|window| window == b"\r\n\r\n")
                                    || data.len() > 32_768
                                {
                                    break;
                                }
                            }
                            Err(_) => break,
                        }
                    }
                    let text = String::from_utf8_lossy(&data);
                    let Some(request_line) = text.lines().next() else {
                        continue;
                    };
                    let mut parts = request_line.split_whitespace();
                    let method = parts.next().unwrap_or("");
                    let target = parts.next().unwrap_or("");
                    if method != "GET" {
                        respond(&mut stream, "405 Method Not Allowed", "text/plain", "No");
                        continue;
                    }
                    let (request_path, query) = target.split_once('?').unwrap_or((target, ""));
                    if request_path != path {
                        respond(&mut stream, "404 Not Found", "text/plain", "Not found");
                        continue;
                    }
                    respond(
                        &mut stream,
                        "200 OK",
                        "text/html; charset=utf-8",
                        SUCCESS_HTML,
                    );
                    return Ok(parse_params(query));
                }
                Err(error) if error.kind() == ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(40));
                }
                Err(error) => {
                    return Err(SigninError::message(format!(
                        "The local sign-in listener failed: {error}"
                    )))
                }
            }
        }
        Err(SigninError::message("Sign-in timed out. Try again."))
    }
}

fn respond(stream: &mut TcpStream, status: &str, content_type: &str, body: &str) {
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes());
    let _ = stream.flush();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpStream as Client;

    #[test]
    fn receives_redirect_and_ignores_other_paths() {
        let loopback = Loopback::start().unwrap();
        let port = loopback.port;
        let flag = CancelFlag::new();
        let client = thread::spawn(move || {
            thread::sleep(Duration::from_millis(120));
            // Favicon request first: must be answered with 404 and skipped.
            let mut first = Client::connect(("127.0.0.1", port)).unwrap();
            first
                .write_all(b"GET /favicon.ico HTTP/1.1\r\nHost: x\r\n\r\n")
                .unwrap();
            let mut sink = String::new();
            let _ = first.read_to_string(&mut sink);
            assert!(sink.starts_with("HTTP/1.1 404"), "{sink}");
            let mut second = Client::connect(("127.0.0.1", port)).unwrap();
            second
                .write_all(b"GET /callback?code=abc%20123&state=s1 HTTP/1.1\r\nHost: x\r\n\r\n")
                .unwrap();
            let mut sink = String::new();
            let _ = second.read_to_string(&mut sink);
            assert!(sink.starts_with("HTTP/1.1 200"), "{sink}");
            assert!(sink.contains("Sign-in complete"), "{sink}");
        });
        let params = loopback
            .wait_for_redirect("/callback", Duration::from_secs(5), &flag)
            .unwrap();
        assert_eq!(crate::crypto::param(&params, "code"), Some("abc 123"));
        assert_eq!(crate::crypto::param(&params, "state"), Some("s1"));
        client.join().unwrap();
    }

    #[test]
    fn cancel_stops_the_wait() {
        let loopback = Loopback::start().unwrap();
        let flag = CancelFlag::new();
        flag.cancel();
        let result = loopback.wait_for_redirect("/callback", Duration::from_secs(5), &flag);
        assert!(matches!(result, Err(SigninError::Cancelled)));
    }
}
