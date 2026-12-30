//! End-to-end tests for the sign-in flows against a local mock HTTP server.
//! curl talks to 127.0.0.1 only; no real provider is contacted.

use std::collections::HashMap;
use std::io::{ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use legend_signin::{
    end_meta_live, prepare_meta_live, sign_in, start_instagram_live, AccountRecord, AuthUi,
    CancelFlag, Endpoints, GoogleClient, MetaClient, MetaTarget, Provider, SigninConfig,
    SigninContext, SigninError, TikTokClient, TwitchClient, TWITCH_SERVER_URL,
};

// ---------------------------------------------------------------- mock server

#[derive(Clone, Debug)]
struct Request {
    method: String,
    path: String,
    query: Vec<(String, String)>,
    headers: HashMap<String, String>,
    body: String,
    form: Vec<(String, String)>,
}

impl Request {
    fn form_get(&self, key: &str) -> Option<&str> {
        self.form
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.as_str())
    }

    fn query_get(&self, key: &str) -> Option<&str> {
        self.query
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.as_str())
    }

    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .get(&name.to_ascii_lowercase())
            .map(String::as_str)
    }

    fn json(&self) -> serde_json::Value {
        serde_json::from_str(&self.body).unwrap_or(serde_json::Value::Null)
    }
}

type Handler = Arc<dyn Fn(&Request) -> (u16, String) + Send + Sync>;

struct MockServer {
    base: String,
    requests: Arc<Mutex<Vec<Request>>>,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl MockServer {
    fn start(handler: Handler) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let addr = listener.local_addr().unwrap();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let log = requests.clone();
        let stop_flag = stop.clone();
        let handle = thread::spawn(move || {
            while !stop_flag.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        // Accepted sockets can inherit the listener's non-blocking
                        // mode on macOS; make the stream blocking before reading.
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_millis(1500)));
                        if let Some(request) = read_request(&mut stream) {
                            let (status, body) = handler(&request);
                            log.lock().unwrap().push(request);
                            let response = format!(
                                "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                                body.len()
                            );
                            let _ = stream.write_all(response.as_bytes());
                            let _ = stream.flush();
                        }
                    }
                    Err(error) if error.kind() == ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(4));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            base: format!("http://127.0.0.1:{}", addr.port()),
            requests,
            stop,
            handle: Some(handle),
        }
    }

    fn endpoints(&self) -> Endpoints {
        Endpoints::for_server(&self.base)
    }

    fn matching(&self, method: &str, path: &str) -> Vec<Request> {
        self.requests
            .lock()
            .unwrap()
            .iter()
            .filter(|request| request.method == method && request.path == path)
            .cloned()
            .collect()
    }

    fn count(&self, method: &str, path: &str) -> usize {
        self.matching(method, path).len()
    }
}

impl Drop for MockServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(port) = self
            .base
            .rsplit(':')
            .next()
            .and_then(|p| p.parse::<u16>().ok())
        {
            let _ = TcpStream::connect(("127.0.0.1", port));
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn read_request(stream: &mut TcpStream) -> Option<Request> {
    let mut data = Vec::new();
    let mut buffer = [0u8; 4096];
    loop {
        match stream.read(&mut buffer) {
            Ok(0) => break,
            Ok(count) => data.extend_from_slice(&buffer[..count]),
            Err(_) => break,
        }
        if data.windows(4).any(|window| window == b"\r\n\r\n") {
            break;
        }
    }
    let text = String::from_utf8_lossy(&data).into_owned();
    let (head, body_part) = text.split_once("\r\n\r\n")?;
    let mut lines = head.lines();
    let mut parts = lines.next()?.split_whitespace();
    let method = parts.next()?.to_string();
    let target = parts.next()?.to_string();
    let mut headers = HashMap::new();
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_string());
        }
    }
    let length: usize = headers
        .get("content-length")
        .and_then(|value| value.parse().ok())
        .unwrap_or(0);
    let mut body_bytes = body_part.as_bytes().to_vec();
    while body_bytes.len() < length {
        match stream.read(&mut buffer) {
            Ok(0) => break,
            Ok(count) => body_bytes.extend_from_slice(&buffer[..count]),
            Err(_) => break,
        }
    }
    body_bytes.truncate(length);
    let body = String::from_utf8_lossy(&body_bytes).into_owned();
    let (raw_path, raw_query) = target.split_once('?').unwrap_or((target.as_str(), ""));
    let is_form = headers
        .get("content-type")
        .is_some_and(|value| value.starts_with("application/x-www-form-urlencoded"));
    Some(Request {
        method,
        path: raw_path.to_string(),
        query: parse_pairs(raw_query),
        headers,
        form: if is_form {
            parse_pairs(&body)
        } else {
            Vec::new()
        },
        body,
    })
}

fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'+' => {
                out.push(b' ');
                index += 1;
            }
            b'%' if index + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[index + 1..index + 3]).unwrap_or("");
                match u8::from_str_radix(hex, 16) {
                    Ok(byte) => {
                        out.push(byte);
                        index += 3;
                    }
                    Err(_) => {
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

fn parse_pairs(query: &str) -> Vec<(String, String)> {
    query
        .split('&')
        .filter(|part| !part.is_empty())
        .map(|part| match part.split_once('=') {
            Some((key, value)) => (percent_decode(key), percent_decode(value)),
            None => (percent_decode(part), String::new()),
        })
        .collect()
}

fn raw_param(url: &str, key: &str) -> Option<String> {
    let query = url.split_once('?').map(|(_, query)| query).unwrap_or("");
    let query = query.split('#').next().unwrap_or(query);
    parse_pairs(query)
        .into_iter()
        .find(|(name, _)| name == key)
        .map(|(_, value)| value)
}

/// Minimal HTTP GET for the loopback redirect in the YouTube test.
fn http_get(url: &str) -> String {
    let rest = url.trim_start_matches("http://");
    let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
    let mut stream = TcpStream::connect(authority).unwrap();
    stream
        .write_all(format!("GET /{path} HTTP/1.1\r\nHost: {authority}\r\n\r\n").as_bytes())
        .unwrap();
    let mut response = String::new();
    let _ = stream.read_to_string(&mut response);
    response
}

// ---------------------------------------------------------------- fake UI

type Opener = Arc<dyn Fn(&str) + Send + Sync>;
type Redirect = Arc<dyn Fn(&str) -> Result<String, String> + Send + Sync>;

struct FakeUi {
    opener: Option<Opener>,
    redirect: Option<Redirect>,
    opened: Mutex<Vec<String>>,
}

impl FakeUi {
    fn browser(opener: impl Fn(&str) + Send + Sync + 'static) -> Self {
        Self {
            opener: Some(Arc::new(opener)),
            redirect: None,
            opened: Mutex::new(Vec::new()),
        }
    }

    fn web(redirect: impl Fn(&str) -> Result<String, String> + Send + Sync + 'static) -> Self {
        Self {
            opener: None,
            redirect: Some(Arc::new(redirect)),
            opened: Mutex::new(Vec::new()),
        }
    }

    fn opened(&self) -> Vec<String> {
        self.opened.lock().unwrap().clone()
    }
}

impl AuthUi for FakeUi {
    fn open_browser(&self, url: &str) -> Result<(), String> {
        self.opened.lock().unwrap().push(url.to_string());
        if let Some(opener) = &self.opener {
            opener(url);
        }
        Ok(())
    }

    fn web_login(
        &self,
        url: &str,
        _redirect_prefix: &str,
        _timeout_secs: u64,
    ) -> Result<String, String> {
        self.opened.lock().unwrap().push(url.to_string());
        match &self.redirect {
            Some(redirect) => redirect(url),
            None => Err("The sign-in window was closed before sign-in finished.".into()),
        }
    }
}

fn ok_json(body: &str) -> (u16, String) {
    (200, body.to_string())
}

fn bad_json(status: u16, body: &str) -> (u16, String) {
    (status, body.to_string())
}

// ---------------------------------------------------------------- tests

#[test]
fn twitch_device_flow_polls_until_approved_and_reads_the_key() {
    let token_calls = Arc::new(AtomicUsize::new(0));
    let poll_counter = token_calls.clone();
    let server = MockServer::start(Arc::new(move |request| {
        match (request.method.as_str(), request.path.as_str()) {
            ("POST", "/twitch/oauth2/device") => ok_json(
                r#"{"device_code":"dev-1","expires_in":60,"interval":0,"user_code":"ABCD-EFGH","verification_uri":"https://www.twitch.tv/activate"}"#,
            ),
            ("POST", "/twitch/oauth2/token") => {
                let call = poll_counter.fetch_add(1, Ordering::SeqCst);
                if call == 0 {
                    bad_json(400, r#"{"status":400,"message":"authorization_pending"}"#)
                } else {
                    ok_json(
                        r#"{"access_token":"tw-access","expires_in":14400,"refresh_token":"tw-refresh","scope":["channel:read:stream_key"]}"#,
                    )
                }
            }
            ("GET", "/twitch/helix/users") => {
                ok_json(r#"{"data":[{"id":"42","login":"tester","display_name":"Tester"}]}"#)
            }
            ("GET", "/twitch/helix/streams/key") => {
                ok_json(r#"{"data":[{"stream_key":"live_tw_key","user_id":"42"}]}"#)
            }
            _ => bad_json(404, r#"{"message":"not found"}"#),
        }
    }));
    let config = SigninConfig {
        twitch: Some(TwitchClient {
            client_id: "tw-client".into(),
        }),
        ..SigninConfig::default()
    };
    let context = SigninContext {
        config,
        endpoints: server.endpoints(),
    };
    let ui = FakeUi::browser(|_| {});
    let mut statuses = Vec::new();
    let result = sign_in(
        Provider::Twitch,
        &context,
        &ui,
        &CancelFlag::new(),
        &mut |text| statuses.push(text),
    )
    .unwrap();

    assert_eq!(result.record.account_name, "Tester");
    assert_eq!(result.record.account_id, "42");
    assert_eq!(result.record.access_token, "tw-access");
    assert_eq!(result.record.refresh_token, "tw-refresh");
    assert_eq!(result.server_url.as_deref(), Some(TWITCH_SERVER_URL));
    assert_eq!(result.stream_key.as_deref(), Some("live_tw_key"));
    assert!(statuses
        .iter()
        .any(|text| text.contains("ABCD-EFGH") && text.contains("twitch.tv/activate")));
    assert_eq!(ui.opened().len(), 1);

    let device = server.matching("POST", "/twitch/oauth2/device");
    assert_eq!(device[0].form_get("client_id"), Some("tw-client"));
    assert_eq!(
        device[0].form_get("scopes"),
        Some("channel:read:stream_key")
    );

    let tokens = server.matching("POST", "/twitch/oauth2/token");
    assert_eq!(tokens.len(), 2);
    assert_eq!(
        tokens[1].form_get("grant_type"),
        Some("urn:ietf:params:oauth:grant-type:device_code")
    );
    assert_eq!(tokens[1].form_get("device_code"), Some("dev-1"));
    assert_eq!(tokens[1].form_get("client_secret"), None);

    let key_request = &server.matching("GET", "/twitch/helix/streams/key")[0];
    assert_eq!(key_request.query_get("broadcaster_id"), Some("42"));
    assert_eq!(
        key_request.header("authorization"),
        Some("Bearer tw-access")
    );
    assert_eq!(key_request.header("client-id"), Some("tw-client"));
}

#[test]
fn twitch_refreshes_an_expired_token_without_a_secret() {
    let server = MockServer::start(Arc::new(|request| {
        match (request.method.as_str(), request.path.as_str()) {
            ("POST", "/twitch/oauth2/device") => ok_json(
                r#"{"device_code":"dev-2","expires_in":60,"interval":0,"user_code":"CODE-2","verification_uri":"https://www.twitch.tv/activate"}"#,
            ),
            ("POST", "/twitch/oauth2/token") => {
                if request.form_get("grant_type")
                    == Some("urn:ietf:params:oauth:grant-type:device_code")
                {
                    // Expires at once, so the first Helix call must refresh.
                    ok_json(
                        r#"{"access_token":"old-access","expires_in":1,"refresh_token":"old-refresh"}"#,
                    )
                } else {
                    ok_json(
                        r#"{"access_token":"new-access","expires_in":14400,"refresh_token":"new-refresh"}"#,
                    )
                }
            }
            ("GET", "/twitch/helix/users") => {
                if request.header("authorization") == Some("Bearer new-access") {
                    ok_json(
                        r#"{"data":[{"id":"7","login":"refresher","display_name":"Refresher"}]}"#,
                    )
                } else {
                    bad_json(401, r#"{"message":"Invalid OAuth token"}"#)
                }
            }
            ("GET", "/twitch/helix/streams/key") => {
                ok_json(r#"{"data":[{"stream_key":"live_refreshed"}]}"#)
            }
            _ => bad_json(404, r#"{"message":"not found"}"#),
        }
    }));
    let context = SigninContext {
        config: SigninConfig {
            twitch: Some(TwitchClient {
                client_id: "tw-client".into(),
            }),
            ..SigninConfig::default()
        },
        endpoints: server.endpoints(),
    };
    let ui = FakeUi::browser(|_| {});
    let result = sign_in(
        Provider::Twitch,
        &context,
        &ui,
        &CancelFlag::new(),
        &mut |_| {},
    )
    .unwrap();

    assert_eq!(result.record.access_token, "new-access");
    assert_eq!(result.record.refresh_token, "new-refresh");
    assert_eq!(result.stream_key.as_deref(), Some("live_refreshed"));

    let refresh = server
        .matching("POST", "/twitch/oauth2/token")
        .into_iter()
        .find(|request| request.form_get("grant_type") == Some("refresh_token"))
        .expect("refresh request");
    assert_eq!(refresh.form_get("refresh_token"), Some("old-refresh"));
    assert_eq!(refresh.form_get("client_id"), Some("tw-client"));
    assert_eq!(refresh.form_get("client_secret"), None);
}

fn youtube_config(privacy: &str) -> SigninConfig {
    SigninConfig {
        youtube: Some(GoogleClient {
            client_id: "yt-client".into(),
            client_secret: Some("yt-secret".into()),
            privacy: privacy.into(),
        }),
        ..SigninConfig::default()
    }
}

fn youtube_ui() -> FakeUi {
    FakeUi::browser(|url| {
        let redirect = raw_param(url, "redirect_uri").unwrap();
        let state = raw_param(url, "state").unwrap();
        assert_eq!(
            raw_param(url, "code_challenge_method").as_deref(),
            Some("S256")
        );
        assert_eq!(
            raw_param(url, "scope").as_deref(),
            Some("https://www.googleapis.com/auth/youtube")
        );
        assert_eq!(raw_param(url, "access_type").as_deref(), Some("offline"));
        assert_eq!(raw_param(url, "prompt").as_deref(), Some("consent"));
        let verifier_len = raw_param(url, "code_challenge").unwrap().len();
        assert_eq!(verifier_len, 43);
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(80));
            let response = http_get(&format!("{redirect}?code=yt-code&state={state}"));
            assert!(response.starts_with("HTTP/1.1 200"), "{response}");
        });
    })
}

#[test]
fn youtube_sign_in_reuses_existing_stream_and_broadcast() {
    let server = MockServer::start(Arc::new(|request| {
        match (request.method.as_str(), request.path.as_str()) {
            ("POST", "/google/token") => ok_json(
                r#"{"access_token":"ya29-token","refresh_token":"yt-refresh","expires_in":3599,"token_type":"Bearer"}"#,
            ),
            ("GET", "/youtube/v3/channels") => {
                ok_json(r#"{"items":[],"data":[{"id":"UC1","snippet":{"title":"My Channel"}}]}"#)
            }
            ("GET", "/youtube/v3/liveStreams") => ok_json(
                r#"{"data":[{"id":"stream-1","snippet":{"title":"Legend"},"cdn":{"ingestionInfo":{"rtmpsIngestionAddress":"rtmps://a.rtmps.youtube.com:443/live2","ingestionAddress":"rtmp://a.ingest.youtube.com/live2","streamName":"yt-key-1"}},"status":{"streamStatus":"ready"}}]}"#,
            ),
            ("GET", "/youtube/v3/liveBroadcasts") => ok_json(
                r#"{"data":[{"id":"bc-9","contentDetails":{"boundStreamId":"stream-1"},"status":{"lifeCycleStatus":"ready"}}]}"#,
            ),
            _ => bad_json(404, r#"{"error":{"message":"not found"}}"#),
        }
    }));
    let context = SigninContext {
        config: youtube_config("public"),
        endpoints: server.endpoints(),
    };
    let ui = youtube_ui();
    let result = sign_in(
        Provider::YouTube,
        &context,
        &ui,
        &CancelFlag::new(),
        &mut |_| {},
    )
    .unwrap();

    assert_eq!(result.record.account_id, "UC1");
    assert_eq!(result.record.account_name, "My Channel");
    assert_eq!(result.record.youtube_stream_id.as_deref(), Some("stream-1"));
    assert_eq!(result.record.youtube_broadcast_id.as_deref(), Some("bc-9"));
    assert_eq!(result.record.refresh_token, "yt-refresh");
    assert_eq!(
        result.server_url.as_deref(),
        Some("rtmps://a.rtmps.youtube.com:443/live2")
    );
    assert_eq!(result.stream_key.as_deref(), Some("yt-key-1"));

    let token = &server.matching("POST", "/google/token")[0];
    assert_eq!(token.form_get("code"), Some("yt-code"));
    assert_eq!(token.form_get("client_id"), Some("yt-client"));
    assert_eq!(token.form_get("client_secret"), Some("yt-secret"));
    assert_eq!(token.form_get("grant_type"), Some("authorization_code"));
    let verifier = token.form_get("code_verifier").unwrap();
    assert_eq!(verifier.len(), 64);
    assert!(token
        .form_get("redirect_uri")
        .unwrap()
        .starts_with("http://127.0.0.1:"));

    // Existing stream and broadcast were reused: no create or bind calls.
    assert_eq!(server.count("POST", "/youtube/v3/liveStreams"), 0);
    assert_eq!(server.count("POST", "/youtube/v3/liveBroadcasts"), 0);
    assert_eq!(server.count("POST", "/youtube/v3/liveBroadcasts/bind"), 0);
    let channels = &server.matching("GET", "/youtube/v3/channels")[0];
    assert_eq!(channels.header("authorization"), Some("Bearer ya29-token"));
}

#[test]
fn youtube_sign_in_creates_stream_and_bound_broadcast_when_none_exist() {
    let server = MockServer::start(Arc::new(|request| {
        match (request.method.as_str(), request.path.as_str()) {
            ("POST", "/google/token") => ok_json(
                r#"{"access_token":"ya29-token","refresh_token":"yt-refresh","expires_in":3599}"#,
            ),
            ("GET", "/youtube/v3/channels") => {
                ok_json(r#"{"data":[{"id":"UC2","snippet":{"title":"Fresh Channel"}}]}"#)
            }
            ("GET", "/youtube/v3/liveStreams") => ok_json(r#"{"data":[]}"#),
            ("POST", "/youtube/v3/liveStreams") => ok_json(
                r#"{"id":"stream-new","cdn":{"ingestionInfo":{"rtmpsIngestionAddress":"rtmps://b.rtmps.youtube.com:443/live2","streamName":"yt-key-new"}}}"#,
            ),
            ("GET", "/youtube/v3/liveBroadcasts") => ok_json(r#"{"data":[]}"#),
            ("POST", "/youtube/v3/liveBroadcasts") => ok_json(r#"{"id":"bc-new"}"#),
            ("POST", "/youtube/v3/liveBroadcasts/bind") => ok_json(r#"{"id":"bc-new"}"#),
            _ => bad_json(404, r#"{"error":{"message":"not found"}}"#),
        }
    }));
    let context = SigninContext {
        config: youtube_config("unlisted"),
        endpoints: server.endpoints(),
    };
    let ui = youtube_ui();
    let result = sign_in(
        Provider::YouTube,
        &context,
        &ui,
        &CancelFlag::new(),
        &mut |_| {},
    )
    .unwrap();

    assert_eq!(
        result.server_url.as_deref(),
        Some("rtmps://b.rtmps.youtube.com:443/live2")
    );
    assert_eq!(result.stream_key.as_deref(), Some("yt-key-new"));
    assert_eq!(
        result.record.youtube_stream_id.as_deref(),
        Some("stream-new")
    );
    assert_eq!(
        result.record.youtube_broadcast_id.as_deref(),
        Some("bc-new")
    );

    let create_stream = &server.matching("POST", "/youtube/v3/liveStreams")[0];
    assert_eq!(create_stream.json()["snippet"]["title"], "Legend");
    assert_eq!(create_stream.json()["cdn"]["ingestionType"], "rtmp");
    assert_eq!(create_stream.json()["contentDetails"]["isReusable"], true);

    let create_broadcast = &server.matching("POST", "/youtube/v3/liveBroadcasts")[0];
    let body = create_broadcast.json();
    assert_eq!(body["status"]["privacyStatus"], "unlisted");
    assert_eq!(body["status"]["selfDeclaredMadeForKids"], false);
    assert_eq!(body["contentDetails"]["enableAutoStart"], true);
    assert_eq!(body["contentDetails"]["enableAutoStop"], true);
    assert!(body["snippet"]["scheduledStartTime"].is_string());

    let bind = &server.matching("POST", "/youtube/v3/liveBroadcasts/bind")[0];
    assert_eq!(bind.query_get("id"), Some("bc-new"));
    assert_eq!(bind.query_get("streamId"), Some("stream-new"));
    assert_eq!(bind.query_get("part"), Some("id,contentDetails"));
    assert_eq!(bind.header("authorization"), Some("Bearer ya29-token"));
}

fn meta_context(server: &MockServer) -> SigninContext {
    SigninContext {
        config: SigninConfig {
            meta: Some(MetaClient {
                app_id: "fb-app".into(),
                app_secret: "fb-secret".into(),
                redirect_uri: "https://www.facebook.com/connect/login_success.html".into(),
            }),
            ..SigninConfig::default()
        },
        endpoints: server.endpoints(),
    }
}

#[test]
fn meta_sign_in_links_instagram_and_manages_live_videos() {
    let ready_polls = Arc::new(AtomicUsize::new(0));
    let poll_counter = ready_polls.clone();
    let server = MockServer::start(Arc::new(move |request| {
        let query = |name: &str| request.query_get(name).map(str::to_string);
        match (request.method.as_str(), request.path.as_str()) {
            ("GET", "/meta/graph/oauth/access_token") => {
                if query("grant_type").as_deref() == Some("fb_exchange_token") {
                    ok_json(
                        r#"{"access_token":"long-token","token_type":"bearer","expires_in":5184000}"#,
                    )
                } else {
                    bad_json(400, r#"{"error":{"message":"unexpected exchange"}}"#)
                }
            }
            ("GET", "/meta/graph/me") => ok_json(r#"{"id":"100","name":"Test User"}"#),
            ("GET", "/meta/graph/me/accounts") => ok_json(
                r#"{"data":[{"name":"My Page","access_token":"page-token","instagram_business_account":{"id":"ig-1","username":"tester_ig"}}]}"#,
            ),
            ("POST", "/meta/graph/me/live_videos") => ok_json(
                r#"{"id":"lv-1","secure_stream_url":"rtmps://live-api-s.facebook.com:443/rtmp/FBKEY123/?s_bl=1"}"#,
            ),
            ("POST", "/meta/graph/ig-1/live_media") => ok_json(
                r#"{"id":"ig-live-1","status":"PREVIEW","ingest_url":"rtmps://live-upload.instagram.com:443/rtmp/","ingest_key":"IGKEY"}"#,
            ),
            ("GET", "/meta/graph/ig-live-1") => {
                let call = poll_counter.fetch_add(1, Ordering::SeqCst);
                if call == 0 {
                    ok_json(r#"{"live_status":"PREVIEW","ingest_is_ready_to_start":false}"#)
                } else {
                    ok_json(r#"{"live_status":"PREVIEW","ingest_is_ready_to_start":true}"#)
                }
            }
            ("POST", "/meta/graph/ig-live-1") | ("POST", "/meta/graph/lv-1") => {
                ok_json(r#"{"success":true}"#)
            }
            _ => bad_json(404, r#"{"error":{"message":"not found"}}"#),
        }
    }));
    let context = meta_context(&server);
    let ui = FakeUi::web(|url| {
        assert_eq!(raw_param(url, "response_type").as_deref(), Some("token"));
        assert_eq!(raw_param(url, "client_id").as_deref(), Some("fb-app"));
        assert_eq!(
            raw_param(url, "redirect_uri").as_deref(),
            Some("https://www.facebook.com/connect/login_success.html")
        );
        let state = raw_param(url, "state").unwrap();
        let scope = raw_param(url, "scope").unwrap();
        assert!(scope.contains("publish_video"));
        assert!(scope.contains("instagram_content_publish"));
        Ok(format!(
            "https://www.facebook.com/connect/login_success.html#access_token=short-token&expires_in=3600&state={state}"
        ))
    });
    let result = sign_in(
        Provider::Meta,
        &context,
        &ui,
        &CancelFlag::new(),
        &mut |_| {},
    )
    .unwrap();
    let mut record = result.record.clone();

    assert_eq!(record.account_name, "Test User");
    assert_eq!(record.account_id, "100");
    assert_eq!(record.access_token, "long-token");
    assert_eq!(record.instagram_id.as_deref(), Some("ig-1"));
    assert_eq!(record.instagram_name.as_deref(), Some("tester_ig"));
    assert_eq!(record.instagram_token.as_deref(), Some("page-token"));
    assert_eq!(record.meta_target(), MetaTarget::Facebook);
    assert_eq!(
        result.server_url.as_deref(),
        Some("rtmps://rtmp-api.facebook.com/rtmp")
    );
    assert_eq!(result.stream_key, None);
    assert!(record.expires_at > 1_700_000_000);

    let exchange = &server.matching("GET", "/meta/graph/oauth/access_token")[0];
    assert_eq!(exchange.query_get("grant_type"), Some("fb_exchange_token"));
    assert_eq!(exchange.query_get("fb_exchange_token"), Some("short-token"));
    assert_eq!(exchange.query_get("client_secret"), Some("fb-secret"));

    // Prepare a Facebook live video at Go live.
    let live = prepare_meta_live(&context, &mut record).unwrap();
    assert_eq!(live.target, MetaTarget::Facebook);
    assert_eq!(live.live_media_id, "lv-1");
    assert_eq!(live.server_url, "rtmps://live-api-s.facebook.com:443/rtmp");
    assert_eq!(live.stream_key, "FBKEY123/?s_bl=1");
    assert_eq!(record.live_media_id.as_deref(), Some("lv-1"));
    let live_request = &server.matching("POST", "/meta/graph/me/live_videos")[0];
    assert_eq!(live_request.query_get("status"), Some("LIVE_NOW"));
    assert_eq!(
        live_request.header("authorization"),
        Some("Bearer long-token")
    );

    // End the Facebook live video.
    end_meta_live(&context, &record, MetaTarget::Facebook, &live.live_media_id).unwrap();
    let end_fb = &server.matching("POST", "/meta/graph/lv-1")[0];
    assert_eq!(end_fb.query_get("end_live_video"), Some("true"));

    // Switch to Instagram: create the broadcast, wait for ingest, start it.
    record.meta_target = Some(MetaTarget::Instagram);
    let live = prepare_meta_live(&context, &mut record).unwrap();
    assert_eq!(live.target, MetaTarget::Instagram);
    assert_eq!(live.live_media_id, "ig-live-1");
    assert_eq!(
        live.server_url,
        "rtmps://live-upload.instagram.com:443/rtmp"
    );
    assert_eq!(live.stream_key, "IGKEY");
    let create_ig = &server.matching("POST", "/meta/graph/ig-1/live_media")[0];
    assert_eq!(create_ig.form_get("title"), Some("Legend live"));
    assert_eq!(create_ig.form_get("is_practice"), Some("false"));
    assert_eq!(create_ig.header("authorization"), Some("Bearer page-token"));

    start_instagram_live(&context, &record, &live.live_media_id, &CancelFlag::new()).unwrap();
    let status_polls = server.matching("GET", "/meta/graph/ig-live-1");
    assert_eq!(status_polls.len(), 2);
    assert_eq!(server.matching("POST", "/meta/graph/ig-live-1").len(), 1);
    assert_eq!(
        server.matching("POST", "/meta/graph/ig-live-1")[0].form_get("status"),
        Some("started")
    );

    end_meta_live(
        &context,
        &record,
        MetaTarget::Instagram,
        &live.live_media_id,
    )
    .unwrap();
    let ig_posts = server.matching("POST", "/meta/graph/ig-live-1");
    assert_eq!(ig_posts.len(), 2);
    assert_eq!(ig_posts[1].form_get("status"), Some("ended"));
    assert_eq!(
        ig_posts[1].header("authorization"),
        Some("Bearer page-token")
    );
}

#[test]
fn meta_sign_in_rejects_a_state_mismatch() {
    let server = MockServer::start(Arc::new(|_| bad_json(500, "{}")));
    let context = meta_context(&server);
    let ui = FakeUi::web(|_| {
        Ok(
            "https://www.facebook.com/connect/login_success.html#access_token=short&state=wrong"
                .into(),
        )
    });
    let error = sign_in(
        Provider::Meta,
        &context,
        &ui,
        &CancelFlag::new(),
        &mut |_| {},
    )
    .unwrap_err();
    assert!(matches!(error, SigninError::Provider(_)));
    assert!(error.to_string().contains("invalid state"));
    assert_eq!(server.count("GET", "/meta/graph/me"), 0);
}

#[test]
fn expired_meta_sign_in_asks_the_user_to_sign_in_again() {
    let mut record = AccountRecord::new(Provider::Meta, "1", "Test", "token", "", 1);
    let context = SigninContext {
        config: SigninConfig::default(),
        endpoints: Endpoints::for_server("http://127.0.0.1:9"),
    };
    let error = prepare_meta_live(&context, &mut record).unwrap_err();
    assert!(matches!(error, SigninError::AccountExpired(_)));
}

#[test]
fn tiktok_sign_in_saves_the_account_and_says_keys_are_unavailable() {
    let server = MockServer::start(Arc::new(|request| {
        match (request.method.as_str(), request.path.as_str()) {
            ("POST", "/tiktok/oauth/token/") => ok_json(
                r#"{"access_token":"tt-access","refresh_token":"tt-refresh","expires_in":86400,"open_id":"open-1","scope":"user.info.basic","token_type":"Bearer"}"#,
            ),
            ("GET", "/tiktok/v2/user/info/") => ok_json(
                r#"{"data":{"user":{"open_id":"open-1","display_name":"TT User","username":"tt_user"}},"error":{"code":"ok","message":"","log_id":"x"}}"#,
            ),
            _ => bad_json(404, r#"{"error":"not found"}"#),
        }
    }));
    let context = SigninContext {
        config: SigninConfig {
            tiktok: Some(TikTokClient {
                client_key: "tt-key".into(),
                client_secret: "tt-secret".into(),
                redirect_uri: "https://localhost:8443/callback".into(),
            }),
            ..SigninConfig::default()
        },
        endpoints: server.endpoints(),
    };
    let ui = FakeUi::web(|url| {
        assert_eq!(raw_param(url, "client_key").as_deref(), Some("tt-key"));
        assert_eq!(raw_param(url, "scope").as_deref(), Some("user.info.basic"));
        assert_eq!(
            raw_param(url, "redirect_uri").as_deref(),
            Some("https://localhost:8443/callback")
        );
        assert_eq!(
            raw_param(url, "code_challenge_method").as_deref(),
            Some("S256")
        );
        let state = raw_param(url, "state").unwrap();
        Ok(format!(
            "https://localhost:8443/callback?code=tt-code&state={state}&scopes=user.info.basic"
        ))
    });
    let result = sign_in(
        Provider::TikTok,
        &context,
        &ui,
        &CancelFlag::new(),
        &mut |_| {},
    )
    .unwrap();

    assert_eq!(result.record.account_name, "TT User");
    assert_eq!(result.record.account_id, "open-1");
    assert_eq!(result.record.access_token, "tt-access");
    assert_eq!(result.record.refresh_token, "tt-refresh");
    assert_eq!(result.server_url, None);
    assert_eq!(result.stream_key, None);
    assert!(result.detail.contains("does not give stream keys"));

    let token = &server.matching("POST", "/tiktok/oauth/token/")[0];
    assert_eq!(token.form_get("client_key"), Some("tt-key"));
    assert_eq!(token.form_get("client_secret"), Some("tt-secret"));
    assert_eq!(token.form_get("code"), Some("tt-code"));
    assert_eq!(token.form_get("grant_type"), Some("authorization_code"));
    assert_eq!(
        token.form_get("redirect_uri"),
        Some("https://localhost:8443/callback")
    );
    assert_eq!(token.form_get("code_verifier").unwrap().len(), 64);
    let info = &server.matching("GET", "/tiktok/v2/user/info/")[0];
    assert_eq!(info.header("authorization"), Some("Bearer tt-access"));
    // Only fields granted by user.info.basic are requested.
    assert_eq!(
        info.query_get("fields"),
        Some("open_id,display_name,avatar_url")
    );
}

#[test]
fn missing_client_settings_return_a_setup_hint() {
    let context = SigninContext {
        config: SigninConfig::default(),
        endpoints: Endpoints::for_server("http://127.0.0.1:9"),
    };
    let ui = FakeUi::browser(|_| {});
    for provider in Provider::ALL {
        let error = sign_in(provider, &context, &ui, &CancelFlag::new(), &mut |_| {}).unwrap_err();
        assert!(
            matches!(error, SigninError::NotConfigured(_)),
            "{provider:?}"
        );
        assert!(error.to_string().contains("signin.toml"), "{error}");
    }
    assert!(ui.opened().is_empty());
}

#[test]
fn twitch_invalid_client_gives_a_plain_message() {
    let server = MockServer::start(Arc::new(|_| {
        bad_json(
            400,
            r#"{"status":400,"message":"invalid client","error":"invalid client"}"#,
        )
    }));
    let context = SigninContext {
        config: SigninConfig {
            twitch: Some(TwitchClient {
                client_id: "bad-client".into(),
            }),
            ..SigninConfig::default()
        },
        endpoints: server.endpoints(),
    };
    let ui = FakeUi::browser(|_| {});
    let error = sign_in(
        Provider::Twitch,
        &context,
        &ui,
        &CancelFlag::new(),
        &mut |_| {},
    )
    .unwrap_err();
    assert_eq!(
        error.to_string(),
        "Twitch did not accept the Twitch client ID. Check the values in Set up."
    );
    assert!(ui.opened().is_empty());
    assert_eq!(server.count("GET", "/twitch/helix/users"), 0);
}

#[test]
fn meta_cancelled_sign_in_gives_a_plain_message() {
    let server = MockServer::start(Arc::new(|_| bad_json(500, "{}")));
    let context = meta_context(&server);
    let ui = FakeUi::web(|url| {
        let state = raw_param(url, "state").unwrap();
        Ok(format!(
            "https://www.facebook.com/connect/login_success.html?error=access_denied&error_reason=user_denied&error_description=Permissions+error&state={state}"
        ))
    });
    let error = sign_in(
        Provider::Meta,
        &context,
        &ui,
        &CancelFlag::new(),
        &mut |_| {},
    )
    .unwrap_err();
    assert_eq!(
        error.to_string(),
        "Facebook sign-in was cancelled or denied. Try again."
    );
    assert_eq!(server.count("GET", "/meta/graph/me"), 0);
}

#[test]
fn meta_token_rejection_gives_a_plain_message() {
    let server = MockServer::start(Arc::new(|request| {
        match (request.method.as_str(), request.path.as_str()) {
            ("GET", "/meta/graph/oauth/access_token") => bad_json(
                400,
                r#"{"error":{"message":"Error validating client secret.","type":"OAuthException","code":1}}"#,
            ),
            _ => bad_json(404, r#"{"error":{"message":"not found"}}"#),
        }
    }));
    let context = meta_context(&server);
    let ui = FakeUi::web(|url| {
        let state = raw_param(url, "state").unwrap();
        Ok(format!(
            "https://www.facebook.com/connect/login_success.html?code=short-code&state={state}"
        ))
    });
    let error = sign_in(
        Provider::Meta,
        &context,
        &ui,
        &CancelFlag::new(),
        &mut |_| {},
    )
    .unwrap_err();
    assert!(
        error
            .to_string()
            .starts_with("Facebook did not accept the Facebook app ID or app secret."),
        "{error}"
    );
}
