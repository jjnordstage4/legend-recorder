//! Shared sign-in types: providers, saved accounts, and the browser UI hook.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::error::SigninError;

/// Providers that can be signed in from Settings, in display order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Provider {
    YouTube,
    Twitch,
    Meta,
    TikTok,
}

impl Provider {
    pub const ALL: [Provider; 4] = [
        Provider::YouTube,
        Provider::Twitch,
        Provider::Meta,
        Provider::TikTok,
    ];

    pub fn from_index(index: i32) -> Option<Provider> {
        usize::try_from(index)
            .ok()
            .and_then(|i| Self::ALL.get(i).copied())
    }

    pub fn index(self) -> i32 {
        Self::ALL
            .iter()
            .position(|candidate| *candidate == self)
            .unwrap_or(0) as i32
    }

    /// Row title in Settings.
    pub fn label(self) -> &'static str {
        match self {
            Provider::YouTube => "Google / YouTube",
            Provider::Twitch => "Twitch",
            Provider::Meta => "Facebook / Instagram",
            Provider::TikTok => "TikTok",
        }
    }

    /// Short name used inside sentences.
    pub fn short_name(self) -> &'static str {
        match self {
            Provider::YouTube => "Google",
            Provider::Twitch => "Twitch",
            Provider::Meta => "Facebook",
            Provider::TikTok => "TikTok",
        }
    }

    /// Keychain account suffix for the saved sign-in record.
    pub fn key(self) -> &'static str {
        match self {
            Provider::YouTube => "youtube",
            Provider::Twitch => "twitch",
            Provider::Meta => "meta",
            Provider::TikTok => "tiktok",
        }
    }

    pub fn parse_key(text: &str) -> Option<Provider> {
        Self::ALL.into_iter().find(|p| p.key() == text)
    }

    /// Developer page where the user registers the OAuth app.
    pub fn setup_url(self) -> &'static str {
        match self {
            Provider::YouTube => "https://console.cloud.google.com/apis/credentials",
            Provider::Twitch => "https://dev.twitch.tv/console/apps",
            Provider::Meta => "https://developers.facebook.com/apps/",
            Provider::TikTok => "https://developers.tiktok.com/",
        }
    }

    /// Short steps shown at the top of the in-app setup form.
    pub fn setup_steps(self) -> &'static str {
        match self {
            Provider::YouTube => {
                "Create an OAuth client of type Desktop app in Google Cloud. Enable YouTube Data API v3 and add your Google account as a test user. Then paste the client ID and secret here."
            }
            Provider::Twitch => {
                "Create an app of type Public at dev.twitch.tv. Paste its client ID here. No client secret is needed."
            }
            Provider::Meta => {
                "Create a Facebook app with Facebook Login and add https://www.facebook.com/connect/login_success.html to its valid OAuth redirect URIs. Add the Live Video and Instagram permissions. Then paste the app ID and secret here."
            }
            Provider::TikTok => {
                "Create a Login Kit for Desktop app at developers.tiktok.com. Add the redirect URI you will use here, then paste the client key, client secret, and the same redirect URI."
            }
        }
    }

    /// Fields for the in-app setup form, in form order.
    pub fn setup_fields(self) -> &'static [SetupField] {
        match self {
            Provider::YouTube => &[
                SetupField {
                    key: "client_id",
                    label: "Client ID",
                    placeholder: "…apps.googleusercontent.com",
                    secret: false,
                    required: true,
                },
                SetupField {
                    key: "client_secret",
                    label: "Client secret",
                    placeholder: "GOCSPX-…",
                    secret: true,
                    required: true,
                },
            ],
            Provider::Twitch => &[SetupField {
                key: "client_id",
                label: "Client ID",
                placeholder: "30 letters and numbers",
                secret: false,
                required: true,
            }],
            Provider::Meta => &[
                SetupField {
                    key: "app_id",
                    label: "App ID",
                    placeholder: "Numbers from Meta app settings",
                    secret: false,
                    required: true,
                },
                SetupField {
                    key: "app_secret",
                    label: "App secret",
                    placeholder: "From Meta app settings > Basic",
                    secret: true,
                    required: true,
                },
                SetupField {
                    key: "redirect_uri",
                    label: "Redirect URI",
                    placeholder: "https://www.facebook.com/connect/login_success.html",
                    secret: false,
                    required: false,
                },
            ],
            Provider::TikTok => &[
                SetupField {
                    key: "client_key",
                    label: "Client key",
                    placeholder: "From your TikTok app",
                    secret: false,
                    required: true,
                },
                SetupField {
                    key: "client_secret",
                    label: "Client secret",
                    placeholder: "From your TikTok app",
                    secret: true,
                    required: true,
                },
                SetupField {
                    key: "redirect_uri",
                    label: "Redirect URI",
                    placeholder: "https://… (must match the app)",
                    secret: false,
                    required: true,
                },
            ],
        }
    }
}

/// One field in the in-app sign-in setup form.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SetupField {
    /// Key written to `signin.toml` (`client_id`, `app_secret`, ...).
    pub key: &'static str,
    /// Label shown above the field in Settings.
    pub label: &'static str,
    /// Hint shown inside an empty field.
    pub placeholder: &'static str,
    /// Hidden behind a password field unless the user reveals it.
    pub secret: bool,
    /// Required for the provider to work.
    pub required: bool,
}

/// Destination for the Meta integration. Facebook is the default; Instagram
/// is used when the Facebook account has a linked professional account and
/// the user picks it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MetaTarget {
    Facebook,
    Instagram,
}

impl MetaTarget {
    pub fn from_index(index: i32) -> Option<MetaTarget> {
        match index {
            0 => Some(MetaTarget::Facebook),
            1 => Some(MetaTarget::Instagram),
            _ => None,
        }
    }

    pub fn index(self) -> i32 {
        match self {
            MetaTarget::Facebook => 0,
            MetaTarget::Instagram => 1,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            MetaTarget::Facebook => "Facebook",
            MetaTarget::Instagram => "Instagram",
        }
    }

    /// Fixed server address for this destination, used before a live video
    /// exists. The exact address returned by Meta is used at Go live.
    pub fn server_url(self) -> &'static str {
        match self {
            MetaTarget::Facebook => "rtmps://rtmp-api.facebook.com/rtmp",
            MetaTarget::Instagram => "rtmps://live-upload.instagram.com:443/rtmp",
        }
    }
}

/// Everything saved for one signed-in provider, stored as JSON in the macOS
/// Keychain under the app's sign-in service. Tokens never go in profiles.toml.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountRecord {
    pub provider: Provider,
    pub account_id: String,
    pub account_name: String,
    #[serde(default)]
    pub access_token: String,
    #[serde(default)]
    pub refresh_token: String,
    /// Unix seconds when the access token expires; 0 when unknown.
    #[serde(default)]
    pub expires_at: i64,
    #[serde(default)]
    pub meta_target: Option<MetaTarget>,
    #[serde(default)]
    pub instagram_id: Option<String>,
    #[serde(default)]
    pub instagram_name: Option<String>,
    /// Page access token for the page linked to the Instagram account.
    #[serde(default)]
    pub instagram_token: Option<String>,
    #[serde(default)]
    pub youtube_stream_id: Option<String>,
    #[serde(default)]
    pub youtube_broadcast_id: Option<String>,
    /// Live video (Facebook) or live media (Instagram) created at Go live.
    #[serde(default)]
    pub live_media_id: Option<String>,
    #[serde(default)]
    pub live_media_target: Option<MetaTarget>,
}

impl AccountRecord {
    pub fn new(
        provider: Provider,
        account_id: &str,
        account_name: &str,
        access_token: &str,
        refresh_token: &str,
        expires_at: i64,
    ) -> Self {
        Self {
            provider,
            account_id: account_id.to_string(),
            account_name: account_name.to_string(),
            access_token: access_token.to_string(),
            refresh_token: refresh_token.to_string(),
            expires_at,
            meta_target: None,
            instagram_id: None,
            instagram_name: None,
            instagram_token: None,
            youtube_stream_id: None,
            youtube_broadcast_id: None,
            live_media_id: None,
            live_media_target: None,
        }
    }

    pub fn to_json(&self) -> Result<String, SigninError> {
        serde_json::to_string(self)
            .map_err(|error| SigninError::message(format!("Could not save the sign-in: {error}")))
    }

    pub fn from_json(text: &str) -> Result<Self, SigninError> {
        serde_json::from_str(text).map_err(|error| {
            SigninError::message(format!("The saved sign-in is not valid: {error}"))
        })
    }

    pub fn has_instagram(&self) -> bool {
        self.instagram_id.is_some()
    }

    pub fn meta_target(&self) -> MetaTarget {
        self.meta_target.unwrap_or(MetaTarget::Facebook)
    }
}

/// Result of a completed sign-in.
#[derive(Clone, Debug)]
pub struct SignInSuccess {
    pub record: AccountRecord,
    /// Server address to save in the live settings, when the provider gives one.
    pub server_url: Option<String>,
    /// Stream key to save in the Keychain, when the provider gives one.
    pub stream_key: Option<String>,
    /// Message for the Settings page.
    pub detail: String,
}

/// Native/browser actions the flows need. The desktop app implements this with
/// the system browser and the Cocoa sign-in window; tests use a fake.
pub trait AuthUi: Send + Sync {
    /// Opens a URL in the user's default browser.
    fn open_browser(&self, url: &str) -> Result<(), String>;
    /// Opens an in-app web window at `url` and returns the first URL that
    /// starts with `redirect_prefix`. Blocks until then, close, or timeout.
    fn web_login(
        &self,
        url: &str,
        redirect_prefix: &str,
        timeout_secs: u64,
    ) -> Result<String, String>;
    /// Closes the in-app sign-in window, if one is open.
    fn web_cancel(&self) {}
}

/// Shared flag that stops a running flow between network or wait steps.
#[derive(Clone, Debug, Default)]
pub struct CancelFlag {
    inner: Arc<AtomicBool>,
}

impl CancelFlag {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.inner.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.inner.load(Ordering::SeqCst)
    }
}
