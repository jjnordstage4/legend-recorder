//! Sign-in client settings, read from `signin.toml` and environment
//! variables. No client IDs or secrets are built into Legend: each provider
//! needs an OAuth app registered by the user or the app builder.

use std::path::PathBuf;

use serde::Deserialize;

use crate::error::SigninError;
use crate::model::Provider;

pub const DEFAULT_META_REDIRECT: &str = "https://www.facebook.com/connect/login_success.html";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GoogleClient {
    pub client_id: String,
    pub client_secret: Option<String>,
    /// Privacy of a new YouTube broadcast: `public`, `unlisted`, or `private`.
    pub privacy: String,
}

impl GoogleClient {
    pub fn privacy_status(&self) -> &str {
        match self.privacy.as_str() {
            "unlisted" => "unlisted",
            "private" => "private",
            _ => "public",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TwitchClient {
    pub client_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MetaClient {
    pub app_id: String,
    pub app_secret: String,
    pub redirect_uri: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TikTokClient {
    pub client_key: String,
    pub client_secret: String,
    pub redirect_uri: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SigninConfig {
    pub youtube: Option<GoogleClient>,
    pub twitch: Option<TwitchClient>,
    pub meta: Option<MetaClient>,
    pub tiktok: Option<TikTokClient>,
}

#[derive(Deserialize, Default)]
struct FileConfig {
    #[serde(default)]
    youtube: RawYoutube,
    #[serde(default)]
    twitch: RawTwitch,
    #[serde(default)]
    meta: RawMeta,
    #[serde(default)]
    tiktok: RawTikTok,
}

#[derive(Deserialize, Default)]
struct RawYoutube {
    client_id: Option<String>,
    client_secret: Option<String>,
    privacy: Option<String>,
}

#[derive(Deserialize, Default)]
struct RawTwitch {
    client_id: Option<String>,
}

#[derive(Deserialize, Default)]
struct RawMeta {
    app_id: Option<String>,
    app_secret: Option<String>,
    redirect_uri: Option<String>,
}

#[derive(Deserialize, Default)]
struct RawTikTok {
    client_key: Option<String>,
    client_secret: Option<String>,
    redirect_uri: Option<String>,
}

fn clean(value: Option<String>) -> Option<String> {
    value
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty())
}

/// Path of `signin.toml`. `LEGEND_SIGNIN_CONFIG` overrides the default
/// `~/Library/Application Support/Legend/signin.toml`.
pub fn config_path() -> PathBuf {
    if let Some(path) = std::env::var_os("LEGEND_SIGNIN_CONFIG") {
        if !path.is_empty() {
            return PathBuf::from(path);
        }
    }
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default()
        .join("Library")
        .join("Application Support")
        .join("Legend")
        .join("signin.toml")
}

impl SigninConfig {
    /// Loads the config file (if any) and applies `LEGEND_*` overrides.
    pub fn load() -> Result<Self, SigninError> {
        let path = config_path();
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(error) => {
                return Err(SigninError::Config(format!(
                    "Could not read {}: {error}",
                    path.display()
                )))
            }
        };
        let mut config = Self::parse(&text).map_err(|error| {
            SigninError::Config(format!("{} is not valid: {error}", path.display()))
        })?;
        config.apply_env();
        Ok(config)
    }

    pub fn parse(text: &str) -> Result<Self, String> {
        let raw: FileConfig = toml::from_str(text).map_err(|error| error.message().to_string())?;
        let youtube = clean(raw.youtube.client_id).map(|client_id| GoogleClient {
            client_id,
            client_secret: clean(raw.youtube.client_secret),
            privacy: clean(raw.youtube.privacy).unwrap_or_else(|| "public".into()),
        });
        let twitch = clean(raw.twitch.client_id).map(|client_id| TwitchClient { client_id });
        let meta = match (clean(raw.meta.app_id), clean(raw.meta.app_secret)) {
            (Some(app_id), Some(app_secret)) => Some(MetaClient {
                app_id,
                app_secret,
                redirect_uri: clean(raw.meta.redirect_uri)
                    .unwrap_or_else(|| DEFAULT_META_REDIRECT.into()),
            }),
            _ => None,
        };
        let tiktok = match (
            clean(raw.tiktok.client_key),
            clean(raw.tiktok.client_secret),
            clean(raw.tiktok.redirect_uri),
        ) {
            (Some(client_key), Some(client_secret), Some(redirect_uri)) => Some(TikTokClient {
                client_key,
                client_secret,
                redirect_uri,
            }),
            _ => None,
        };
        Ok(Self {
            youtube,
            twitch,
            meta,
            tiktok,
        })
    }

    fn apply_env(&mut self) {
        fn env(name: &str) -> Option<String> {
            std::env::var(name)
                .ok()
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty())
        }

        if let Some(client_id) = env("LEGEND_YOUTUBE_CLIENT_ID") {
            let youtube = self.youtube.get_or_insert(GoogleClient {
                client_id: String::new(),
                client_secret: None,
                privacy: "public".into(),
            });
            youtube.client_id = client_id;
        }
        if let Some(secret) = env("LEGEND_YOUTUBE_CLIENT_SECRET") {
            if let Some(youtube) = self.youtube.as_mut() {
                youtube.client_secret = Some(secret);
            }
        }
        if let Some(privacy) = env("LEGEND_YOUTUBE_PRIVACY") {
            if let Some(youtube) = self.youtube.as_mut() {
                youtube.privacy = privacy;
            }
        }
        if let Some(client_id) = env("LEGEND_TWITCH_CLIENT_ID") {
            self.twitch = Some(TwitchClient { client_id });
        }
        if let Some(app_id) = env("LEGEND_META_APP_ID") {
            let meta = self.meta.get_or_insert(MetaClient {
                app_id: String::new(),
                app_secret: String::new(),
                redirect_uri: DEFAULT_META_REDIRECT.into(),
            });
            meta.app_id = app_id;
        }
        if let Some(secret) = env("LEGEND_META_APP_SECRET") {
            if let Some(meta) = self.meta.as_mut() {
                meta.app_secret = secret;
            }
        }
        if let Some(redirect) = env("LEGEND_META_REDIRECT_URI") {
            if let Some(meta) = self.meta.as_mut() {
                meta.redirect_uri = redirect;
            }
        }
        if let Some(client_key) = env("LEGEND_TIKTOK_CLIENT_KEY") {
            let tiktok = self.tiktok.get_or_insert(TikTokClient {
                client_key: String::new(),
                client_secret: String::new(),
                redirect_uri: String::new(),
            });
            tiktok.client_key = client_key;
        }
        if let Some(secret) = env("LEGEND_TIKTOK_CLIENT_SECRET") {
            if let Some(tiktok) = self.tiktok.as_mut() {
                tiktok.client_secret = secret;
            }
        }
        if let Some(redirect) = env("LEGEND_TIKTOK_REDIRECT_URI") {
            if let Some(tiktok) = self.tiktok.as_mut() {
                tiktok.redirect_uri = redirect;
            }
        }
        // A section is usable only when every required value is present.
        if let Some(youtube) = &self.youtube {
            if youtube.client_id.is_empty() {
                self.youtube = None;
            }
        }
        if let Some(meta) = &self.meta {
            if meta.app_id.is_empty() || meta.app_secret.is_empty() {
                self.meta = None;
            }
        }
        if let Some(tiktok) = &self.tiktok {
            if tiktok.client_key.is_empty()
                || tiktok.client_secret.is_empty()
                || tiktok.redirect_uri.is_empty()
            {
                self.tiktok = None;
            }
        }
    }

    pub fn youtube_client(&self) -> Result<&GoogleClient, SigninError> {
        self.youtube.as_ref().ok_or_else(|| {
            SigninError::NotConfigured(format!(
                "Google sign-in is not set up. Add [youtube] with client_id and client_secret in {}.",
                config_path().display()
            ))
        })
    }

    pub fn twitch_client(&self) -> Result<&TwitchClient, SigninError> {
        self.twitch.as_ref().ok_or_else(|| {
            SigninError::NotConfigured(format!(
                "Twitch sign-in is not set up. Add [twitch] with client_id in {}.",
                config_path().display()
            ))
        })
    }

    pub fn meta_client(&self) -> Result<&MetaClient, SigninError> {
        self.meta.as_ref().ok_or_else(|| {
            SigninError::NotConfigured(format!(
                "Facebook and Instagram sign-in are not set up. Add [meta] with app_id and app_secret in {}.",
                config_path().display()
            ))
        })
    }

    pub fn tiktok_client(&self) -> Result<&TikTokClient, SigninError> {
        self.tiktok.as_ref().ok_or_else(|| {
            SigninError::NotConfigured(format!(
                "TikTok sign-in is not set up. Add [tiktok] with client_key, client_secret, and redirect_uri in {}.",
                config_path().display()
            ))
        })
    }

    /// Short setup text for the Settings page. Empty when the provider is ready.
    pub fn setup_hint(&self, provider: Provider) -> Option<String> {
        match provider {
            Provider::YouTube if self.youtube.is_none() => {
                Some("Add [youtube] client_id and client_secret to signin.toml.".into())
            }
            Provider::Twitch if self.twitch.is_none() => {
                Some("Add [twitch] client_id to signin.toml.".into())
            }
            Provider::Meta if self.meta.is_none() => {
                Some("Add [meta] app_id and app_secret to signin.toml.".into())
            }
            Provider::TikTok if self.tiktok.is_none() => Some(
                "Add [tiktok] client_key, client_secret, and redirect_uri to signin.toml.".into(),
            ),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_full_config() {
        let config = SigninConfig::parse(
            r#"
[youtube]
client_id = "yt-id"
client_secret = "yt-secret"
privacy = "unlisted"

[twitch]
client_id = "tw-id"

[meta]
app_id = "fb-app"
app_secret = "fb-secret"

[tiktok]
client_key = "tt-key"
client_secret = "tt-secret"
redirect_uri = "https://localhost:8443/callback"
"#,
        )
        .unwrap();
        assert_eq!(config.youtube.as_ref().unwrap().client_id, "yt-id");
        assert_eq!(
            config.youtube.as_ref().unwrap().privacy_status(),
            "unlisted"
        );
        assert_eq!(config.twitch.as_ref().unwrap().client_id, "tw-id");
        assert_eq!(
            config.meta.as_ref().unwrap().redirect_uri,
            DEFAULT_META_REDIRECT
        );
        assert_eq!(
            config.tiktok.as_ref().unwrap().redirect_uri,
            "https://localhost:8443/callback"
        );
    }

    #[test]
    fn empty_or_partial_sections_are_not_configured() {
        let config = SigninConfig::parse(
            r#"
[youtube]
client_id = "  "
[meta]
app_id = "only-app-id"
[tiktok]
client_key = "key"
client_secret = "secret"
"#,
        )
        .unwrap();
        assert!(config.youtube.is_none());
        assert!(config.meta.is_none());
        assert!(config.tiktok.is_none());
        assert!(config.twitch.is_none());
        assert!(matches!(
            config.twitch_client(),
            Err(SigninError::NotConfigured(_))
        ));
        assert!(config.setup_hint(Provider::Twitch).is_some());
        assert!(config.setup_hint(Provider::YouTube).is_some());
    }

    #[test]
    fn rejects_bad_toml() {
        assert!(SigninConfig::parse("not = [valid").is_err());
    }
}
