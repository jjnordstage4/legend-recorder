//! Provider sign-in flows and Meta live-video helpers.
//!
//! * Google / YouTube: OAuth loopback flow with PKCE, then the YouTube Data
//!   API finds or creates a reusable stream and a bound broadcast.
//! * Twitch: device code flow (public client, no secret), then the Helix API
//!   reads the stream key.
//! * Facebook / Instagram: Facebook Login in an in-app web window, then a
//!   long-lived token, profile name, and optional linked Instagram account.
//!   Live videos are created at Go live and ended at Stop.
//! * TikTok: Login Kit with PKCE in an in-app web window. TikTok does not give
//!   stream keys to third-party apps, so sign-in only saves the account.

use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use chrono::{DateTime, Utc};
use serde_json::{json, Value};

use crate::config::{GoogleClient, SigninConfig, TwitchClient};
use crate::crypto::{
    encode_query, normalize_server_url, param, pkce_pair, random_hex, split_rtmp_destination,
    url_params,
};
use crate::endpoints::Endpoints;
use crate::error::SigninError;
use crate::friendly;
use crate::http;
use crate::loopback::Loopback;
use crate::model::{AccountRecord, AuthUi, CancelFlag, MetaTarget, Provider, SignInSuccess};

pub const TWITCH_SERVER_URL: &str = "rtmps://ingest.global-contribute.live-video.net/app";
const YOUTUBE_SCOPE: &str = "https://www.googleapis.com/auth/youtube";
const YOUTUBE_STREAM_TITLE: &str = "Legend";
const YOUTUBE_BROADCAST_TITLE: &str = "Legend live";
const META_SCOPES: &str =
    "publish_video,pages_show_list,pages_read_engagement,instagram_basic,instagram_content_publish";
const TWITCH_DEVICE_SCOPE: &str = "channel:read:stream_key";
const TWITCH_DEVICE_GRANT: &str = "urn:ietf:params:oauth:grant-type:device_code";
const TIKTOK_SCOPE: &str = "user.info.basic";
const META_LIVE_TITLE: &str = "Legend live";
const LOOPBACK_TIMEOUT_SECS: u64 = 300;
const WEB_LOGIN_TIMEOUT_SECS: u64 = 300;
const IG_START_POLL_INTERVAL: Duration = Duration::from_secs(2);
const IG_START_TIMEOUT: Duration = Duration::from_secs(90);

/// Settings plus provider addresses for one sign-in or live-video call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SigninContext {
    pub config: SigninConfig,
    pub endpoints: Endpoints,
}

impl SigninContext {
    /// Loads `signin.toml` and environment overrides.
    pub fn load() -> Result<Self, SigninError> {
        Ok(Self {
            config: SigninConfig::load()?,
            endpoints: Endpoints::default(),
        })
    }
}

/// Result of creating the provider live object at Go live.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MetaLive {
    pub target: MetaTarget,
    pub live_media_id: String,
    pub server_url: String,
    pub stream_key: String,
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
}

fn expires_at(expires_in: i64) -> i64 {
    if expires_in > 0 {
        unix_now() + expires_in
    } else {
        0
    }
}

fn sleep_cancel(flag: &CancelFlag, duration: Duration) -> Result<(), SigninError> {
    let deadline = std::time::Instant::now() + duration;
    while std::time::Instant::now() < deadline {
        if flag.is_cancelled() {
            return Err(SigninError::Cancelled);
        }
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        thread::sleep(left.min(Duration::from_millis(50)));
    }
    if flag.is_cancelled() {
        return Err(SigninError::Cancelled);
    }
    Ok(())
}

fn str_field<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
}

fn bearer(token: &str) -> String {
    format!("Bearer {token}")
}

/// Builds a friendly error from a failed provider response.
fn provider_error(provider: Provider, resp: &http::HttpResponse, fallback: &str) -> SigninError {
    let raw = http::error_text(resp);
    let code = http::error_code(resp);
    let sentence = format!("{fallback}: {raw}");
    SigninError::provider(friendly::oauth_error(provider, &code, &sentence))
}

/// Error returned in the redirect URL (`?error=...`) for Google, Meta, TikTok.
fn redirect_error(provider: Provider, params: &[(String, String)]) -> Option<SigninError> {
    let error = param(params, "error").or_else(|| param(params, "error_reason"))?;
    let description = param(params, "error_description")
        .or_else(|| param(params, "error_message"))
        .or_else(|| param(params, "error_reason"))
        .unwrap_or(error);
    let code = format!("{error} {description}").to_ascii_lowercase();
    let raw = format!("{} sign-in failed: {description}.", provider.short_name());
    Some(SigninError::provider(friendly::oauth_error(
        provider, &code, &raw,
    )))
}

/// Runs the sign-in flow for `provider`. `on_status` receives short progress
/// text for the Settings row (for example the Twitch device code).
pub fn sign_in(
    provider: Provider,
    ctx: &SigninContext,
    ui: &dyn AuthUi,
    flag: &CancelFlag,
    on_status: &mut dyn FnMut(String),
) -> Result<SignInSuccess, SigninError> {
    match provider {
        Provider::YouTube => sign_in_youtube(ctx, ui, flag, on_status),
        Provider::Twitch => sign_in_twitch(ctx, ui, flag, on_status),
        Provider::Meta => sign_in_meta(ctx, ui, flag, on_status),
        Provider::TikTok => sign_in_tiktok(ctx, ui, flag, on_status),
    }
}

// ---------------------------------------------------------------------------
// Twitch: Device Code Flow + Helix stream key
// ---------------------------------------------------------------------------

fn sign_in_twitch(
    ctx: &SigninContext,
    ui: &dyn AuthUi,
    flag: &CancelFlag,
    on_status: &mut dyn FnMut(String),
) -> Result<SignInSuccess, SigninError> {
    let client = ctx.config.twitch_client()?;
    let auth = ctx.endpoints.twitch_auth.trim_end_matches('/');
    let device_resp = http::post_form(
        &format!("{auth}/device"),
        &[],
        &[
            ("client_id", &client.client_id),
            ("scopes", TWITCH_DEVICE_SCOPE),
        ],
        20,
    )?;
    if !device_resp.ok() {
        return Err(provider_error(
            Provider::Twitch,
            &device_resp,
            "Twitch did not start sign-in",
        ));
    }
    let device = device_resp
        .json()
        .ok_or_else(|| SigninError::provider("Twitch returned an unexpected sign-in response."))?;
    let device_code = str_field(&device, "device_code")
        .ok_or_else(|| SigninError::provider("Twitch did not return a sign-in code."))?
        .to_string();
    let user_code = str_field(&device, "user_code").unwrap_or("").to_string();
    let verification_uri = str_field(&device, "verification_uri")
        .or_else(|| str_field(&device, "verification_uri_complete"))
        .unwrap_or("https://www.twitch.tv/activate")
        .to_string();
    let mut interval = device.get("interval").and_then(Value::as_u64).unwrap_or(5);
    let expires_in = device
        .get("expires_in")
        .and_then(Value::as_u64)
        .unwrap_or(1800);

    on_status(format!(
        "Go to {verification_uri} and enter code {user_code}."
    ));
    // Opening the browser is a convenience; the user can also open the page.
    let _ = ui.open_browser(&verification_uri);

    let deadline = unix_now() + expires_in as i64;
    let token = loop {
        sleep_cancel(flag, Duration::from_secs(interval))?;
        if unix_now() >= deadline {
            return Err(SigninError::provider(
                "The Twitch sign-in code expired. Try again.",
            ));
        }
        let resp = http::post_form(
            &format!("{auth}/token"),
            &[],
            &[
                ("client_id", &client.client_id),
                ("scopes", TWITCH_DEVICE_SCOPE),
                ("device_code", &device_code),
                ("grant_type", TWITCH_DEVICE_GRANT),
            ],
            20,
        )?;
        if resp.ok() {
            break resp
                .json()
                .ok_or_else(|| SigninError::provider("Twitch returned an unexpected token."))?;
        }
        let poll_error = resp
            .json()
            .and_then(|value| {
                str_field(&value, "message")
                    .or_else(|| str_field(&value, "error"))
                    .map(str::to_ascii_lowercase)
            })
            .unwrap_or_default();
        if poll_error == "authorization_pending" {
            continue;
        }
        if poll_error == "slow_down" {
            interval = interval.saturating_add(5).min(60);
            continue;
        }
        if poll_error == "expired_token" {
            return Err(SigninError::provider(
                "The Twitch sign-in code expired. Try again.",
            ));
        }
        if poll_error == "access_denied" {
            return Err(SigninError::provider(
                "Twitch sign-in was denied. Try again.",
            ));
        }
        return Err(provider_error(
            Provider::Twitch,
            &resp,
            "Twitch sign-in failed",
        ));
    };

    let access_token = str_field(&token, "access_token")
        .ok_or_else(|| SigninError::provider("Twitch did not return an access token."))?
        .to_string();
    let refresh_token = str_field(&token, "refresh_token").unwrap_or("").to_string();
    let token_expires = token.get("expires_in").and_then(Value::as_i64).unwrap_or(0);
    let mut record = AccountRecord::new(
        Provider::Twitch,
        "",
        "",
        &access_token,
        &refresh_token,
        expires_at(token_expires),
    );

    let users = twitch_api_get(ctx, client, &mut record, "/users")?;
    let user = users
        .pointer("/data/0")
        .ok_or_else(|| SigninError::provider("Twitch did not return the signed-in user."))?;
    record.account_id = str_field(user, "id").unwrap_or("").to_string();
    record.account_name = str_field(user, "display_name")
        .or_else(|| str_field(user, "login"))
        .unwrap_or("Twitch account")
        .to_string();
    if record.account_id.is_empty() {
        return Err(SigninError::provider("Twitch did not return the user ID."));
    }

    let key_path = format!(
        "/streams/key?broadcaster_id={}",
        crate::crypto::percent_encode(&record.account_id)
    );
    let keys = twitch_api_get(ctx, client, &mut record, &key_path)?;
    let stream_key = keys
        .pointer("/data/0/stream_key")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|key| !key.is_empty())
        .ok_or_else(|| {
            SigninError::provider(
                "Twitch did not return a stream key. Check that the app has the channel:read:stream_key scope.",
            )
        })?
        .to_string();

    let detail = format!(
        "Signed in as {}. The stream address and key are saved in the Keychain.",
        record.account_name
    );
    Ok(SignInSuccess {
        record,
        server_url: Some(TWITCH_SERVER_URL.into()),
        stream_key: Some(stream_key),
        detail,
    })
}

fn refresh_twitch(
    ctx: &SigninContext,
    client: &TwitchClient,
    record: &mut AccountRecord,
) -> Result<(), SigninError> {
    let auth = ctx.endpoints.twitch_auth.trim_end_matches('/');
    if record.refresh_token.is_empty() {
        return Err(SigninError::AccountExpired(
            "Your Twitch sign-in expired. Sign in again in Settings.".into(),
        ));
    }
    // Public Twitch clients refresh without a client secret. The refresh
    // token is single-use, so keep the new one that Twitch returns.
    let resp = http::post_form(
        &format!("{auth}/token"),
        &[],
        &[
            ("client_id", &client.client_id),
            ("grant_type", "refresh_token"),
            ("refresh_token", &record.refresh_token),
        ],
        20,
    )?;
    if !resp.ok() {
        return Err(SigninError::AccountExpired(
            "Your Twitch sign-in expired. Sign in again in Settings.".into(),
        ));
    }
    let token = resp
        .json()
        .ok_or_else(|| SigninError::provider("Twitch returned an unexpected token."))?;
    record.access_token = str_field(&token, "access_token")
        .ok_or_else(|| SigninError::provider("Twitch did not return an access token."))?
        .to_string();
    if let Some(refresh) = str_field(&token, "refresh_token") {
        record.refresh_token = refresh.to_string();
    }
    if let Some(expires_in) = token.get("expires_in").and_then(Value::as_i64) {
        record.expires_at = expires_at(expires_in);
    }
    Ok(())
}

fn twitch_api_get(
    ctx: &SigninContext,
    client: &TwitchClient,
    record: &mut AccountRecord,
    path: &str,
) -> Result<Value, SigninError> {
    let api = ctx.endpoints.twitch_api.trim_end_matches('/');
    let url = format!("{api}{path}");
    let mut refreshed = false;
    loop {
        if !refreshed && record.expires_at != 0 && unix_now() + 120 >= record.expires_at {
            refresh_twitch(ctx, client, record)?;
            refreshed = true;
        }
        let authorization = bearer(&record.access_token);
        let resp = http::get(
            &url,
            &[
                ("Client-Id", &client.client_id),
                ("Authorization", &authorization),
            ],
            20,
        )?;
        if resp.status == 401 && !refreshed {
            refresh_twitch(ctx, client, record)?;
            refreshed = true;
            continue;
        }
        if !resp.ok() {
            return Err(provider_error(
                Provider::Twitch,
                &resp,
                "Twitch request failed",
            ));
        }
        return resp
            .json()
            .ok_or_else(|| SigninError::provider("Twitch returned an unexpected response."));
    }
}

// ---------------------------------------------------------------------------
// Google / YouTube: loopback OAuth + YouTube Data API
// ---------------------------------------------------------------------------

fn sign_in_youtube(
    ctx: &SigninContext,
    ui: &dyn AuthUi,
    flag: &CancelFlag,
    on_status: &mut dyn FnMut(String),
) -> Result<SignInSuccess, SigninError> {
    let client = ctx.config.youtube_client()?;
    let token_url = ctx.endpoints.google_token.trim();
    let api = ctx.endpoints.youtube_api.trim_end_matches('/');
    let (verifier, challenge) = pkce_pair()?;
    let state = random_hex(16)?;
    let loopback = Loopback::start()?;
    let redirect_uri = loopback.redirect_uri();
    let auth_url = format!(
        "{}?{}",
        ctx.endpoints.google_auth.trim(),
        encode_query(&[
            ("client_id", client.client_id.as_str()),
            ("redirect_uri", redirect_uri.as_str()),
            ("response_type", "code"),
            ("scope", YOUTUBE_SCOPE),
            ("access_type", "offline"),
            ("prompt", "consent"),
            ("state", state.as_str()),
            ("code_challenge", challenge.as_str()),
            ("code_challenge_method", "S256"),
        ])
    );

    on_status("Waiting for Google sign-in in the browser.".into());
    ui.open_browser(&auth_url)
        .map_err(|error| SigninError::message(format!("Could not open the browser: {error}")))?;
    let params = loopback.wait_for_redirect(
        "/callback",
        Duration::from_secs(LOOPBACK_TIMEOUT_SECS),
        flag,
    )?;
    if let Some(error) = redirect_error(Provider::YouTube, &params) {
        return Err(error);
    }
    if param(&params, "state") != Some(state.as_str()) {
        return Err(SigninError::provider(
            "Google sign-in returned an invalid state. Try again.",
        ));
    }
    let code = param(&params, "code")
        .ok_or_else(|| SigninError::provider("Google did not return a sign-in code."))?;

    let mut form: Vec<(&str, &str)> = vec![
        ("code", code),
        ("client_id", client.client_id.as_str()),
        ("redirect_uri", redirect_uri.as_str()),
        ("grant_type", "authorization_code"),
        ("code_verifier", verifier.as_str()),
    ];
    if let Some(secret) = client.client_secret.as_deref().filter(|s| !s.is_empty()) {
        form.push(("client_secret", secret));
    }
    let token_resp = http::post_form(token_url, &[], &form, 20)?;
    if !token_resp.ok() {
        return Err(provider_error(
            Provider::YouTube,
            &token_resp,
            "Google token exchange failed",
        ));
    }
    let token = token_resp
        .json()
        .ok_or_else(|| SigninError::provider("Google returned an unexpected token."))?;
    let access_token = str_field(&token, "access_token")
        .ok_or_else(|| SigninError::provider("Google did not return an access token."))?
        .to_string();
    let refresh_token = str_field(&token, "refresh_token").unwrap_or("").to_string();
    let token_expires = token.get("expires_in").and_then(Value::as_i64).unwrap_or(0);

    let channels = google_get(
        &format!("{api}/channels?part=snippet&mine=true"),
        &access_token,
    )?;
    let channel = channels.pointer("/data/0").ok_or_else(|| {
        SigninError::provider("No YouTube channel was found for this Google account.")
    })?;
    let channel_id = str_field(channel, "id").unwrap_or("").to_string();
    let channel_title = channel
        .pointer("/snippet/title")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|title| !title.is_empty())
        .unwrap_or("YouTube channel")
        .to_string();

    let stream = ensure_youtube_stream(api, &access_token)?;
    let broadcast_id = ensure_youtube_broadcast(api, &access_token, client, &stream.id)?;

    let mut record = AccountRecord::new(
        Provider::YouTube,
        &channel_id,
        &channel_title,
        &access_token,
        &refresh_token,
        expires_at(token_expires),
    );
    record.youtube_stream_id = Some(stream.id.clone());
    record.youtube_broadcast_id = Some(broadcast_id);

    let detail = format!(
        "Signed in as {}. A YouTube live broadcast is ready; the stream address and key are saved in the Keychain.",
        record.account_name
    );
    Ok(SignInSuccess {
        record,
        server_url: Some(stream.server_url),
        stream_key: Some(stream.stream_key),
        detail,
    })
}

struct YoutubeStream {
    id: String,
    server_url: String,
    stream_key: String,
}

fn google_get(url: &str, access_token: &str) -> Result<Value, SigninError> {
    let authorization = bearer(access_token);
    let resp = http::get(url, &[("Authorization", &authorization)], 20)?;
    if resp.status == 401 {
        return Err(SigninError::provider(
            "Google rejected the sign-in token. Try again.",
        ));
    }
    if !resp.ok() {
        return Err(provider_error(
            Provider::YouTube,
            &resp,
            "YouTube request failed",
        ));
    }
    resp.json()
        .ok_or_else(|| SigninError::provider("YouTube returned an unexpected response."))
}

fn ingestion_from_stream(item: &Value) -> Option<(String, String)> {
    let info = item.pointer("/cdn/ingestionInfo")?;
    let address =
        str_field(info, "rtmpsIngestionAddress").or_else(|| str_field(info, "ingestionAddress"))?;
    if !(address.starts_with("rtmp://") || address.starts_with("rtmps://")) {
        return None;
    }
    let key = str_field(info, "streamName")?;
    Some((normalize_server_url(address), key.to_string()))
}

fn ensure_youtube_stream(api: &str, access_token: &str) -> Result<YoutubeStream, SigninError> {
    // Reuse the first "Legend" stream that is not in an error state.
    let list_url = format!("{api}/liveStreams?part=snippet,cdn,status&mine=true&maxResults=50");
    let listed = google_get(&list_url, access_token)?;
    if let Some(items) = listed.get("data").and_then(Value::as_array) {
        let mut best: Option<&Value> = None;
        for item in items {
            let title = item.pointer("/snippet/title").and_then(Value::as_str);
            if title != Some(YOUTUBE_STREAM_TITLE) {
                continue;
            }
            let status = item
                .pointer("/status/streamStatus")
                .and_then(Value::as_str)
                .unwrap_or("");
            if status.eq_ignore_ascii_case("error") {
                continue;
            }
            if let Some((_, _)) = ingestion_from_stream(item) {
                if status.eq_ignore_ascii_case("ready") || status.eq_ignore_ascii_case("created") {
                    best = Some(item);
                    break;
                }
                if best.is_none() {
                    best = Some(item);
                }
            }
        }
        if let Some(item) = best {
            if let (Some(id), Some((server_url, stream_key))) =
                (str_field(item, "id"), ingestion_from_stream(item))
            {
                return Ok(YoutubeStream {
                    id: id.to_string(),
                    server_url,
                    stream_key,
                });
            }
        }
    }

    let body = json!({
        "snippet": { "title": YOUTUBE_STREAM_TITLE },
        "cdn": {
            "frameRate": "variable",
            "resolution": "variable",
            "ingestionType": "rtmp"
        },
        "contentDetails": { "isReusable": true }
    });
    let authorization = bearer(access_token);
    let resp = http::post_json(
        &format!("{api}/liveStreams?part=snippet,cdn,contentDetails"),
        &[("Authorization", &authorization)],
        &body,
        20,
    )?;
    if !resp.ok() {
        return Err(provider_error(
            Provider::YouTube,
            &resp,
            "YouTube could not create a live stream",
        ));
    }
    let created = resp
        .json()
        .ok_or_else(|| SigninError::provider("YouTube returned an unexpected stream."))?;
    let id = str_field(&created, "id")
        .ok_or_else(|| SigninError::provider("YouTube did not return the stream ID."))?
        .to_string();
    let (server_url, stream_key) = ingestion_from_stream(&created)
        .ok_or_else(|| SigninError::provider("YouTube did not return a stream address and key."))?;
    let _ = api;
    Ok(YoutubeStream {
        id,
        server_url,
        stream_key,
    })
}

fn ensure_youtube_broadcast(
    api: &str,
    access_token: &str,
    client: &GoogleClient,
    stream_id: &str,
) -> Result<String, SigninError> {
    let list_url = format!(
        "{api}/liveBroadcasts?part=id,snippet,status,contentDetails&mine=true&broadcastStatus=upcoming&maxResults=25"
    );
    let listed = google_get(&list_url, access_token)?;
    if let Some(items) = listed.get("data").and_then(Value::as_array) {
        for item in items {
            let bound = item
                .pointer("/contentDetails/boundStreamId")
                .and_then(Value::as_str);
            let lifecycle = item
                .pointer("/status/lifeCycleStatus")
                .and_then(Value::as_str)
                .unwrap_or("");
            if bound == Some(stream_id)
                && !lifecycle.eq_ignore_ascii_case("complete")
                && !lifecycle.eq_ignore_ascii_case("revoked")
            {
                if let Some(id) = str_field(item, "id") {
                    return Ok(id.to_string());
                }
            }
        }
    }

    let start: DateTime<Utc> = Utc::now();
    let body = json!({
        "snippet": {
            "title": YOUTUBE_BROADCAST_TITLE,
            "scheduledStartTime": start.format("%Y-%m-%dT%H:%M:%SZ").to_string()
        },
        "status": {
            "privacyStatus": client.privacy_status(),
            "selfDeclaredMadeForKids": false
        },
        "contentDetails": {
            "enableAutoStart": true,
            "enableAutoStop": true,
            "enableDvr": true,
            "recordFromStart": true
        }
    });
    let authorization = bearer(access_token);
    let resp = http::post_json(
        &format!("{api}/liveBroadcasts?part=snippet,status,contentDetails"),
        &[("Authorization", &authorization)],
        &body,
        20,
    )?;
    if !resp.ok() {
        return Err(provider_error(
            Provider::YouTube,
            &resp,
            "YouTube could not create a live broadcast",
        ));
    }
    let created = resp
        .json()
        .ok_or_else(|| SigninError::provider("YouTube returned an unexpected broadcast."))?;
    let broadcast_id = str_field(&created, "id")
        .ok_or_else(|| SigninError::provider("YouTube did not return the broadcast ID."))?
        .to_string();

    let bind_url = format!(
        "{api}/liveBroadcasts/bind?{}",
        encode_query(&[
            ("id", broadcast_id.as_str()),
            ("streamId", stream_id),
            ("part", "id,contentDetails")
        ])
    );
    let bind = http::request(
        "POST",
        &bind_url,
        &[("Authorization", &authorization)],
        None,
        None,
        20,
    )?;
    if !bind.ok() {
        return Err(provider_error(
            Provider::YouTube,
            &bind,
            "YouTube could not bind the broadcast to the stream",
        ));
    }
    Ok(broadcast_id)
}

// ---------------------------------------------------------------------------
// Facebook / Instagram
// ---------------------------------------------------------------------------

fn sign_in_meta(
    ctx: &SigninContext,
    ui: &dyn AuthUi,
    flag: &CancelFlag,
    on_status: &mut dyn FnMut(String),
) -> Result<SignInSuccess, SigninError> {
    let client = ctx.config.meta_client()?;
    let graph = ctx.endpoints.meta_graph.trim_end_matches('/');
    let dialog = ctx.endpoints.meta_oauth_dialog.trim_end_matches('/');
    let state = random_hex(16)?;
    let redirect_uri = client.redirect_uri.trim().to_string();
    let auth_url = format!(
        "{dialog}?{}",
        encode_query(&[
            ("client_id", client.app_id.as_str()),
            ("redirect_uri", redirect_uri.as_str()),
            ("response_type", "token"),
            ("scope", META_SCOPES),
            ("state", state.as_str()),
        ])
    );

    on_status("Waiting for Facebook sign-in in the sign-in window.".into());
    let redirect_prefix = redirect_uri.trim_end_matches('/');
    let final_url = ui
        .web_login(&auth_url, redirect_prefix, WEB_LOGIN_TIMEOUT_SECS)
        .map_err(SigninError::message)?;
    if flag.is_cancelled() {
        return Err(SigninError::Cancelled);
    }
    let params = url_params(&final_url);
    if let Some(error) = redirect_error(Provider::Meta, &params) {
        return Err(error);
    }
    if param(&params, "state") != Some(state.as_str()) {
        return Err(SigninError::provider(
            "Facebook sign-in returned an invalid state. Try again.",
        ));
    }

    let (short_token, short_expires) = if let Some(token) = param(&params, "access_token") {
        (
            token.to_string(),
            param(&params, "expires_in").and_then(|value| value.parse::<i64>().ok()),
        )
    } else if let Some(code) = param(&params, "code") {
        let exchange_url = format!(
            "{graph}/oauth/access_token?{}",
            encode_query(&[
                ("client_id", client.app_id.as_str()),
                ("redirect_uri", redirect_uri.as_str()),
                ("client_secret", client.app_secret.as_str()),
                ("code", code),
            ])
        );
        let resp = http::get(&exchange_url, &[], 20)?;
        if !resp.ok() {
            return Err(provider_error(
                Provider::Meta,
                &resp,
                "Facebook token exchange failed",
            ));
        }
        let value = resp
            .json()
            .ok_or_else(|| SigninError::provider("Facebook returned an unexpected token."))?;
        let token = str_field(&value, "access_token")
            .ok_or_else(|| SigninError::provider("Facebook did not return an access token."))?
            .to_string();
        (token, value.get("expires_in").and_then(Value::as_i64))
    } else {
        return Err(SigninError::provider(
            "Facebook did not return a sign-in token.",
        ));
    };

    // Exchange the short-lived token for a long-lived one so the sign-in
    // lasts about 60 days. If the exchange fails, keep the short token.
    let long_url = format!(
        "{graph}/oauth/access_token?{}",
        encode_query(&[
            ("grant_type", "fb_exchange_token"),
            ("client_id", client.app_id.as_str()),
            ("client_secret", client.app_secret.as_str()),
            ("fb_exchange_token", short_token.as_str()),
        ])
    );
    let (access_token, expires_in) = match http::get(&long_url, &[], 20) {
        Ok(resp) if resp.ok() => match resp.json() {
            Some(value) => (
                str_field(&value, "access_token")
                    .unwrap_or(short_token.as_str())
                    .to_string(),
                value
                    .get("expires_in")
                    .and_then(Value::as_i64)
                    .or(short_expires),
            ),
            None => (short_token.clone(), short_expires),
        },
        _ => (short_token.clone(), short_expires),
    };
    let token_expires_at = expires_in.map(expires_at).unwrap_or(0);

    let authorization = bearer(&access_token);
    let me_resp = http::get(
        &format!("{graph}/me?fields=id,name"),
        &[("Authorization", &authorization)],
        20,
    )?;
    if !me_resp.ok() {
        return Err(provider_error(
            Provider::Meta,
            &me_resp,
            "Facebook did not return the account",
        ));
    }
    let me = me_resp
        .json()
        .ok_or_else(|| SigninError::provider("Facebook returned an unexpected profile."))?;
    let account_id = str_field(&me, "id")
        .ok_or_else(|| SigninError::provider("Facebook did not return the account ID."))?
        .to_string();
    let account_name = str_field(&me, "name")
        .unwrap_or("Facebook account")
        .to_string();

    let mut record = AccountRecord::new(
        Provider::Meta,
        &account_id,
        &account_name,
        &access_token,
        "",
        token_expires_at,
    );
    record.meta_target = Some(MetaTarget::Facebook);

    // Find a linked Instagram professional account. Failure here is not fatal:
    // the Facebook destination still works.
    let pages_url = format!(
        "{graph}/me/accounts?{}",
        encode_query(&[
            (
                "fields",
                "name,access_token,instagram_business_account{id,username}"
            ),
            ("limit", "100"),
        ])
    );
    if let Ok(resp) = http::get(&pages_url, &[("Authorization", &authorization)], 20) {
        if resp.ok() {
            if let Some(value) = resp.json() {
                if let Some(pages) = value.get("data").and_then(Value::as_array) {
                    for page in pages {
                        let Some(ig) = page
                            .get("instagram_business_account")
                            .filter(|ig| ig.get("id").and_then(Value::as_str).is_some())
                        else {
                            continue;
                        };
                        record.instagram_id = str_field(ig, "id").map(str::to_string);
                        record.instagram_name = str_field(ig, "username").map(str::to_string);
                        record.instagram_token =
                            str_field(page, "access_token").map(str::to_string);
                        break;
                    }
                }
            }
        }
    }

    let detail = match (&record.instagram_id, &record.instagram_name) {
        (Some(_), Some(name)) => format!(
            "Signed in as {}. Instagram is linked (@{name}); pick Facebook or Instagram below.",
            record.account_name
        ),
        (Some(_), None) => format!(
            "Signed in as {}. Instagram is linked; pick Facebook or Instagram below.",
            record.account_name
        ),
        _ => format!(
            "Signed in as {}. No linked Instagram professional account was found.",
            record.account_name
        ),
    };
    Ok(SignInSuccess {
        record,
        server_url: Some(MetaTarget::Facebook.server_url().into()),
        stream_key: None,
        detail,
    })
}

fn meta_ig_token(account: &AccountRecord) -> String {
    account
        .instagram_token
        .clone()
        .filter(|token| !token.is_empty())
        .unwrap_or_else(|| account.access_token.clone())
}

fn meta_check_expiry(account: &AccountRecord) -> Result<(), SigninError> {
    if account.expires_at != 0 && unix_now() + 60 >= account.expires_at {
        return Err(SigninError::AccountExpired(
            "Your Facebook sign-in expired. Sign in again in Settings.".into(),
        ));
    }
    Ok(())
}

/// Creates the Facebook live video or Instagram live broadcast for the next
/// stream. Meta stream keys are per broadcast, so this runs at Go live and
/// updates `account.live_media_id`.
pub fn prepare_meta_live(
    ctx: &SigninContext,
    account: &mut AccountRecord,
) -> Result<MetaLive, SigninError> {
    if account.provider != Provider::Meta {
        return Err(SigninError::message("This is not a Facebook sign-in."));
    }
    meta_check_expiry(account)?;
    let graph = ctx.endpoints.meta_graph.trim_end_matches('/');
    let target = account.meta_target();
    match target {
        MetaTarget::Facebook => {
            let authorization = bearer(&account.access_token);
            let url = format!(
                "{graph}/me/live_videos?{}",
                encode_query(&[("status", "LIVE_NOW")])
            );
            let resp = http::post_form(
                &url,
                &[("Authorization", &authorization)],
                &[("title", META_LIVE_TITLE)],
                20,
            )?;
            if !resp.ok() {
                return Err(provider_error(
                    Provider::Meta,
                    &resp,
                    "Facebook could not start the live video",
                ));
            }
            let value = resp.json().ok_or_else(|| {
                SigninError::provider("Facebook returned an unexpected live video.")
            })?;
            let id = str_field(&value, "id")
                .ok_or_else(|| SigninError::provider("Facebook did not return the live video ID."))?
                .to_string();
            let stream_url = str_field(&value, "secure_stream_url")
                .or_else(|| str_field(&value, "stream_url"))
                .ok_or_else(|| {
                    SigninError::provider("Facebook did not return a stream address.")
                })?;
            let (server_url, stream_key) = split_rtmp_destination(stream_url).ok_or_else(|| {
                SigninError::provider("Facebook returned an unexpected stream address.")
            })?;
            account.live_media_id = Some(id.clone());
            account.live_media_target = Some(MetaTarget::Facebook);
            Ok(MetaLive {
                target,
                live_media_id: id,
                server_url,
                stream_key,
            })
        }
        MetaTarget::Instagram => {
            let ig_id = account.instagram_id.clone().ok_or_else(|| {
                SigninError::provider(
                    "No Instagram professional account is linked. Choose Facebook or sign in again.",
                )
            })?;
            let authorization = bearer(&meta_ig_token(account));
            let resp = http::post_form(
                &format!("{graph}/{ig_id}/live_media"),
                &[("Authorization", &authorization)],
                &[("title", META_LIVE_TITLE), ("is_practice", "false")],
                20,
            )?;
            if !resp.ok() {
                return Err(provider_error(
                    Provider::Meta,
                    &resp,
                    "Instagram could not start the live broadcast",
                ));
            }
            let value = resp.json().ok_or_else(|| {
                SigninError::provider("Instagram returned an unexpected live broadcast.")
            })?;
            let id = str_field(&value, "id")
                .ok_or_else(|| SigninError::provider("Instagram did not return the broadcast ID."))?
                .to_string();
            let ingest_url = str_field(&value, "ingest_url").ok_or_else(|| {
                SigninError::provider("Instagram did not return a stream address.")
            })?;
            let ingest_key = str_field(&value, "ingest_key")
                .ok_or_else(|| SigninError::provider("Instagram did not return a stream key."))?;
            account.live_media_id = Some(id.clone());
            account.live_media_target = Some(MetaTarget::Instagram);
            Ok(MetaLive {
                target,
                live_media_id: id,
                server_url: normalize_server_url(ingest_url),
                stream_key: ingest_key.to_string(),
            })
        }
    }
}

/// Waits until Instagram has ingest video, then moves the broadcast from
/// preview to live. Cancel the flag when the stream stops.
pub fn start_instagram_live(
    ctx: &SigninContext,
    account: &AccountRecord,
    live_media_id: &str,
    flag: &CancelFlag,
) -> Result<(), SigninError> {
    let graph = ctx.endpoints.meta_graph.trim_end_matches('/');
    let authorization = bearer(&meta_ig_token(account));
    let status_url = format!(
        "{graph}/{live_media_id}?{}",
        encode_query(&[(
            "fields",
            "live_status,ingest_is_ready_to_start,ingest_state"
        )])
    );
    let deadline = std::time::Instant::now() + IG_START_TIMEOUT;
    loop {
        if flag.is_cancelled() {
            return Err(SigninError::Cancelled);
        }
        if std::time::Instant::now() >= deadline {
            return Err(SigninError::provider(
                "Instagram was not ready to start in time. Start the live from the Instagram app.",
            ));
        }
        let resp = http::get(&status_url, &[("Authorization", &authorization)], 15)?;
        if !resp.ok() {
            return Err(provider_error(
                Provider::Meta,
                &resp,
                "Instagram could not read the live broadcast",
            ));
        }
        if let Some(value) = resp.json() {
            if value
                .get("ingest_is_ready_to_start")
                .and_then(Value::as_bool)
                == Some(true)
            {
                break;
            }
            if let Some(state) = value.get("ingest_state").and_then(Value::as_str) {
                if state.eq_ignore_ascii_case("error") {
                    return Err(SigninError::provider(
                        "Instagram reported an error with the live stream.",
                    ));
                }
            }
        }
        sleep_cancel(flag, IG_START_POLL_INTERVAL)?;
    }
    let resp = http::post_form(
        &format!("{graph}/{live_media_id}"),
        &[("Authorization", &authorization)],
        &[("status", "started")],
        15,
    )?;
    if !resp.ok() {
        return Err(provider_error(
            Provider::Meta,
            &resp,
            "Instagram could not start the live broadcast",
        ));
    }
    Ok(())
}

/// Ends the Facebook live video or Instagram broadcast. Safe to call more
/// than once; Meta rejects only when the broadcast is already gone.
pub fn end_meta_live(
    ctx: &SigninContext,
    account: &AccountRecord,
    target: MetaTarget,
    live_media_id: &str,
) -> Result<(), SigninError> {
    let graph = ctx.endpoints.meta_graph.trim_end_matches('/');
    let (authorization, url, form) = match target {
        MetaTarget::Facebook => (
            bearer(&account.access_token),
            format!(
                "{graph}/{live_media_id}?{}",
                encode_query(&[("end_live_video", "true")])
            ),
            vec![],
        ),
        MetaTarget::Instagram => (
            bearer(&meta_ig_token(account)),
            format!("{graph}/{live_media_id}"),
            vec![("status", "ended")],
        ),
    };
    let resp = http::post_form(
        &url,
        &[("Authorization", &authorization)],
        if form.is_empty() { &[] } else { &form },
        15,
    )?;
    if !resp.ok() {
        return Err(provider_error(
            Provider::Meta,
            &resp,
            &format!("{} could not end the live broadcast", target.label()),
        ));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// TikTok: Login Kit (no stream key API for third-party apps)
// ---------------------------------------------------------------------------

fn sign_in_tiktok(
    ctx: &SigninContext,
    ui: &dyn AuthUi,
    flag: &CancelFlag,
    on_status: &mut dyn FnMut(String),
) -> Result<SignInSuccess, SigninError> {
    let client = ctx.config.tiktok_client()?;
    let auth_base = ctx.endpoints.tiktok_auth.trim();
    let token_url = ctx.endpoints.tiktok_token.trim();
    let api = ctx.endpoints.tiktok_api.trim_end_matches('/');
    let (verifier, challenge) = pkce_pair()?;
    let state = random_hex(16)?;
    let redirect_uri = client.redirect_uri.trim().to_string();
    let auth_url = format!(
        "{auth_base}?{}",
        encode_query(&[
            ("client_key", client.client_key.as_str()),
            ("scope", TIKTOK_SCOPE),
            ("redirect_uri", redirect_uri.as_str()),
            ("state", state.as_str()),
            ("code_challenge", challenge.as_str()),
            ("code_challenge_method", "S256"),
            ("response_type", "code"),
        ])
    );

    on_status("Waiting for TikTok sign-in in the sign-in window.".into());
    let final_url = ui
        .web_login(
            &auth_url,
            redirect_uri.trim_end_matches('/'),
            WEB_LOGIN_TIMEOUT_SECS,
        )
        .map_err(SigninError::message)?;
    if flag.is_cancelled() {
        return Err(SigninError::Cancelled);
    }
    let params = url_params(&final_url);
    if let Some(error) = redirect_error(Provider::TikTok, &params) {
        return Err(error);
    }
    if param(&params, "state") != Some(state.as_str()) {
        return Err(SigninError::provider(
            "TikTok sign-in returned an invalid state. Try again.",
        ));
    }
    let code = param(&params, "code")
        .ok_or_else(|| SigninError::provider("TikTok did not return a sign-in code."))?;

    let resp = http::post_form(
        token_url,
        &[],
        &[
            ("client_key", client.client_key.as_str()),
            ("client_secret", client.client_secret.as_str()),
            ("code", code),
            ("grant_type", "authorization_code"),
            ("redirect_uri", redirect_uri.as_str()),
            ("code_verifier", verifier.as_str()),
        ],
        20,
    )?;
    let token = resp.json().unwrap_or(Value::Null);
    let token_error = str_field(&token, "error")
        .filter(|error| !error.eq_ignore_ascii_case("ok"))
        .map(str::to_string);
    if !resp.ok() || token_error.is_some() {
        let description = str_field(&token, "error_description")
            .map(str::to_string)
            .unwrap_or_else(|| http::error_text(&resp));
        let code = format!(
            "{} {description}",
            token_error.as_deref().unwrap_or_default()
        );
        let raw = format!("TikTok sign-in failed: {description}");
        return Err(SigninError::provider(friendly::oauth_error(
            Provider::TikTok,
            &code,
            &raw,
        )));
    }
    let access_token = str_field(&token, "access_token")
        .ok_or_else(|| SigninError::provider("TikTok did not return an access token."))?
        .to_string();
    let refresh_token = str_field(&token, "refresh_token").unwrap_or("").to_string();
    let token_expires = token.get("expires_in").and_then(Value::as_i64).unwrap_or(0);
    let open_id = str_field(&token, "open_id").unwrap_or("").to_string();

    let mut record = AccountRecord::new(
        Provider::TikTok,
        &open_id,
        "",
        &access_token,
        &refresh_token,
        expires_at(token_expires),
    );

    let authorization = bearer(&access_token);
    // Only fields that the `user.info.basic` scope grants are valid here;
    // `username` needs `user.info.profile` and is not requested.
    let info_url = format!("{api}/user/info/?fields=open_id,display_name,avatar_url");
    if let Ok(info_resp) = http::get(&info_url, &[("Authorization", &authorization)], 20) {
        if info_resp.ok() {
            if let Some(value) = info_resp.json() {
                if let Some(user) = value.get("data").and_then(|data| data.get("user")) {
                    if record.account_id.is_empty() {
                        record.account_id = str_field(user, "open_id").unwrap_or("").to_string();
                    }
                    record.account_name = str_field(user, "display_name")
                        .or_else(|| str_field(user, "username"))
                        .unwrap_or("")
                        .to_string();
                }
            }
        }
    }
    if record.account_name.is_empty() {
        record.account_name = "TikTok account".into();
    }

    let detail = format!(
        "Signed in as {}. TikTok does not give stream keys to other apps. To stream, copy the key from TikTok LIVE Center once; Legend saves it in the Keychain.",
        record.account_name
    );
    Ok(SignInSuccess {
        record,
        server_url: None,
        stream_key: None,
        detail,
    })
}

/// Helper for the desktop app: the provider that owns a live server host.
pub fn provider_for_server(server_url: &str) -> Option<Provider> {
    let host = server_url
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(server_url)
        .split('/')
        .next()
        .unwrap_or("")
        .split('@')
        .next_back()
        .unwrap_or("")
        .split(':')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    let matches = |domain: &str| host == domain || host.ends_with(&format!(".{domain}"));
    if matches("youtube.com") || matches("youtu.be") || matches("googlevideo.com") {
        Some(Provider::YouTube)
    } else if matches("twitch.tv") || matches("live-video.net") {
        Some(Provider::Twitch)
    } else if matches("facebook.com") || matches("fbcdn.net") || matches("instagram.com") {
        Some(Provider::Meta)
    } else if matches("tiktok.com") || matches("tiktokv.com") || matches("tiktokcdn.com") {
        Some(Provider::TikTok)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_server_hosts_to_providers() {
        assert_eq!(
            provider_for_server("rtmps://ingest.global-contribute.live-video.net/app"),
            Some(Provider::Twitch)
        );
        assert_eq!(
            provider_for_server("rtmp://a.rtmp.youtube.com/live2"),
            Some(Provider::YouTube)
        );
        assert_eq!(
            provider_for_server("rtmps://rtmp-api.facebook.com/rtmp"),
            Some(Provider::Meta)
        );
        assert_eq!(
            provider_for_server("rtmps://live-upload.instagram.com:443/rtmp"),
            Some(Provider::Meta)
        );
        assert_eq!(
            provider_for_server("rtmp://a.rtmp.youtube.com:443/live2"),
            Some(Provider::YouTube)
        );
        assert_eq!(provider_for_server("rtmps://ingest.example.com/live"), None);
    }
}
