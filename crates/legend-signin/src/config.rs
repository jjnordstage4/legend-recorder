//! Sign-in client settings, read from `signin.toml` and environment
//! variables. No client IDs or secrets are built into Legend: each provider
//! needs an OAuth app registered by the user or the app builder. The in-app
//! Set up form validates values and writes them to `signin.toml` for the user.

use std::path::{Path, PathBuf};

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
                    "Legend could not read its sign-in settings file ({}): {error}",
                    path.display()
                )))
            }
        };
        let mut config = Self::parse(&text).map_err(|error| {
            SigninError::Config(format!(
                "The sign-in settings file ({}) has a problem: {error}",
                path.display()
            ))
        })?;
        config.apply_env();
        Ok(config)
    }

    pub fn parse(text: &str) -> Result<Self, String> {
        let raw: FileConfig = toml::from_str(text).map_err(|error| error.message().to_string())?;
        // A Google desktop client always comes with a secret; without both
        // values the token exchange cannot work, so the provider is not ready.
        let youtube = match (
            clean(raw.youtube.client_id),
            clean(raw.youtube.client_secret),
        ) {
            (Some(client_id), Some(client_secret)) => Some(GoogleClient {
                client_id,
                client_secret: Some(client_secret),
                privacy: clean(raw.youtube.privacy).unwrap_or_else(|| "public".into()),
            }),
            _ => None,
        };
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
            let youtube = self.youtube.get_or_insert(GoogleClient {
                client_id: String::new(),
                client_secret: None,
                privacy: "public".into(),
            });
            youtube.client_secret = Some(secret);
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
            let meta = self.meta.get_or_insert(MetaClient {
                app_id: String::new(),
                app_secret: String::new(),
                redirect_uri: DEFAULT_META_REDIRECT.into(),
            });
            meta.app_secret = secret;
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
            if youtube.client_id.is_empty()
                || youtube.client_secret.as_deref().is_none_or(str::is_empty)
            {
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

    /// Whether the provider has all the settings its flow needs.
    pub fn configured(&self, provider: Provider) -> bool {
        match provider {
            Provider::YouTube => self.youtube.is_some(),
            Provider::Twitch => self.twitch.is_some(),
            Provider::Meta => self.meta.is_some(),
            Provider::TikTok => self.tiktok.is_some(),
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
        if self.configured(provider) {
            return None;
        }
        Some(match provider {
            Provider::YouTube => {
                "Not set up. Click Set up to add the Google client ID and secret.".into()
            }
            Provider::Twitch => "Not set up. Click Set up to add the Twitch client ID.".into(),
            Provider::Meta => {
                "Not set up. Click Set up to add the Facebook app ID and secret.".into()
            }
            Provider::TikTok => {
                "Not set up. Click Set up to add the TikTok client key, secret, and redirect URI."
                    .into()
            }
        })
    }
}

// ---------------------------------------------------------------------------
// In-app setup: validation and safe saving of `signin.toml`
// ---------------------------------------------------------------------------

/// Checks values typed into the Set up form. `values` has one entry per
/// `Provider::setup_fields()`, in the same order. Returns the trimmed values
/// (with the default Facebook redirect filled in) or one plain sentence that
/// says what to fix.
pub fn check_setup(provider: Provider, values: &[String]) -> Result<Vec<String>, String> {
    let fields = provider.setup_fields();
    let mut cleaned = Vec::with_capacity(fields.len());
    for (index, field) in fields.iter().enumerate() {
        let raw = values.get(index).map(|value| value.trim()).unwrap_or("");
        if raw.is_empty() {
            if !field.required {
                cleaned.push(String::new());
                continue;
            }
            return Err(format!("Enter the {}.", field.label));
        }
        if raw.chars().any(|ch| ch.is_control()) {
            return Err(format!(
                "The {} contains a character that is not allowed. Paste the value again.",
                field.label
            ));
        }
        if raw.chars().any(char::is_whitespace) {
            return Err(format!(
                "The {} must not contain spaces. Paste only the value itself.",
                field.label
            ));
        }
        if raw.len() > 512 {
            return Err(format!(
                "The {} is too long. Check that you pasted only the value.",
                field.label
            ));
        }
        if !field.secret && field.key != "redirect_uri" && raw.contains("://") {
            return Err(format!(
                "The {} must be the value itself, not a web address.",
                field.label
            ));
        }
        cleaned.push(raw.to_string());
    }

    match provider {
        Provider::Meta => {
            let app_id = &cleaned[0];
            if !app_id.chars().all(|ch| ch.is_ascii_digit()) {
                return Err(
                    "The Meta App ID is a number. Copy it from the app's Basic settings.".into(),
                );
            }
            let redirect = if cleaned[2].is_empty() {
                DEFAULT_META_REDIRECT.to_string()
            } else {
                cleaned[2].clone()
            };
            if !is_web_redirect(&redirect) {
                return Err(
                    "The redirect URI must start with https:// and match one listed in your Facebook app."
                        .into(),
                );
            }
            cleaned[2] = redirect;
        }
        Provider::TikTok => {
            if !cleaned[0].chars().all(|ch| ch.is_ascii_alphanumeric()) {
                return Err(
                    "The TikTok client key must be letters and numbers only. Copy it from your TikTok app."
                        .into(),
                );
            }
            if !is_web_redirect(&cleaned[2]) {
                return Err(
                    "The TikTok redirect URI must start with https:// and match the one in your TikTok app."
                        .into(),
                );
            }
        }
        Provider::YouTube | Provider::Twitch => {}
    }
    Ok(cleaned)
}

fn is_web_redirect(value: &str) -> bool {
    value.starts_with("https://")
        || value.starts_with("http://localhost")
        || value.starts_with("http://127.0.0.1")
}

/// Soft hints for values that look unusual but may still work.
pub fn setup_warnings(provider: Provider, values: &[String]) -> Vec<String> {
    let mut warnings = Vec::new();
    match provider {
        Provider::YouTube => {
            if let Some(id) = values.first() {
                if !id.ends_with(".apps.googleusercontent.com") {
                    warnings.push(
                        "The Google client ID usually ends with .apps.googleusercontent.com."
                            .into(),
                    );
                }
            }
            if let Some(secret) = values.get(1) {
                if !secret.starts_with("GOCSPX-") {
                    warnings.push(
                        "A Google client secret usually starts with GOCSPX-. Check that you copied the whole value."
                            .into(),
                    );
                }
            }
        }
        Provider::Twitch => {
            if let Some(id) = values.first() {
                if id.len() != 30 || !id.chars().all(|ch| ch.is_ascii_alphanumeric()) {
                    warnings.push(
                        "A Twitch client ID is usually 30 letters and numbers. Check the value."
                            .into(),
                    );
                }
            }
        }
        Provider::Meta => {
            if let Some(secret) = values.get(1) {
                if secret.len() != 32 || !secret.chars().all(|ch| ch.is_ascii_hexdigit()) {
                    warnings.push(
                        "A Facebook app secret is usually 32 letters and numbers. Check the value."
                            .into(),
                    );
                }
            }
        }
        Provider::TikTok => {
            if let Some(key) = values.first() {
                if key.len() < 8 {
                    warnings.push(
                        "The TikTok client key looks short. Check that you copied the whole value."
                            .into(),
                    );
                }
            }
        }
    }
    warnings
}

fn toml_escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            other => out.push(other),
        }
    }
    out
}

/// Removes the provider's table from `text` and appends `body` in its place.
/// Other tables and comments outside that table stay untouched.
fn replace_section(text: &str, section: &str, body: &str) -> String {
    let header = format!("[{section}]");
    let mut kept: Vec<&str> = Vec::new();
    let mut skipping = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            skipping = trimmed == header || trimmed.starts_with(&format!("[{section}."));
        }
        if !skipping {
            kept.push(line);
        }
    }
    while kept.last().is_some_and(|line| line.trim().is_empty()) {
        kept.pop();
    }
    let mut result = kept.join("\n");
    if !result.is_empty() {
        result.push_str("\n\n");
    }
    result.push_str(body);
    result
}

/// Writes one provider's values to `signin.toml` and reloads nothing itself:
/// callers reload the config after this returns `Ok`. The file is written
/// with user-only permissions, and only when it reads back as valid.
pub fn save_setup(provider: Provider, values: &[String]) -> Result<Vec<String>, String> {
    save_setup_to(&config_path(), provider, values)
}

fn save_setup_to(
    path: &Path,
    provider: Provider,
    values: &[String],
) -> Result<Vec<String>, String> {
    let cleaned = check_setup(provider, values)?;
    let existing = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => {
            return Err(format!(
                "Legend could not read {}: {error}. Check that you can open the file.",
                path.display()
            ))
        }
    };
    let previous = SigninConfig::parse(&existing).ok();

    let mut body = format!("[{}]\n", provider.key());
    for (field, value) in provider.setup_fields().iter().zip(cleaned.iter()) {
        if value.is_empty() {
            continue;
        }
        body.push_str(&format!("{} = \"{}\"\n", field.key, toml_escape(value)));
    }
    if provider == Provider::YouTube {
        let privacy = previous
            .as_ref()
            .and_then(|config| config.youtube.as_ref())
            .map(|youtube| youtube.privacy.clone())
            .unwrap_or_else(|| "public".into());
        body.push_str(&format!("privacy = \"{}\"\n", toml_escape(&privacy)));
    }

    let text = replace_section(&existing, provider.key(), &body);
    let parsed = SigninConfig::parse(&text).map_err(|error| {
        format!(
            "The sign-in settings would not be valid: {error}. Fix the rest of signin.toml and try again."
        )
    })?;
    if !parsed.configured(provider) {
        return Err("The values could not be saved. Check them and try again.".into());
    }
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|error| {
                format!("Legend could not create {}: {error}", parent.display())
            })?;
        }
    }
    let temp = path.with_extension("toml.tmp");
    std::fs::write(&temp, &text)
        .map_err(|error| format!("Legend could not write {}: {error}", temp.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&temp, std::fs::Permissions::from_mode(0o600));
    }
    std::fs::rename(&temp, path).map_err(|error| {
        let _ = std::fs::remove_file(&temp);
        format!("Legend could not save {}: {error}", path.display())
    })?;
    Ok(cleaned)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_config(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("legend-signin-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("signin.toml")
    }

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
        for provider in Provider::ALL {
            assert!(config.configured(provider), "{provider:?}");
        }
    }

    #[test]
    fn empty_or_partial_sections_are_not_configured() {
        let config = SigninConfig::parse(
            r#"
[youtube]
client_id = "  "
[youtube_secret_only]
client_secret = "secret"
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
    fn youtube_without_a_secret_is_not_ready() {
        let config = SigninConfig::parse(
            r#"
[youtube]
client_id = "yt-id.apps.googleusercontent.com"
"#,
        )
        .unwrap();
        assert!(!config.configured(Provider::YouTube));
        assert!(config.setup_hint(Provider::YouTube).is_some());
    }

    #[test]
    fn rejects_bad_toml() {
        assert!(SigninConfig::parse("not = [valid").is_err());
    }

    #[test]
    fn setup_validation_gives_plain_messages() {
        let err = check_setup(Provider::Twitch, &["".into()]).unwrap_err();
        assert_eq!(err, "Enter the Client ID.");
        let err = check_setup(Provider::Twitch, &["abc def".into()]).unwrap_err();
        assert!(err.contains("must not contain spaces"), "{err}");
        let err =
            check_setup(Provider::Twitch, &["https://dev.twitch.tv/apps".into()]).unwrap_err();
        assert!(err.contains("not a web address"), "{err}");
        let err = check_setup(
            Provider::Meta,
            &["not-a-number".into(), "secret".into(), "".into()],
        )
        .unwrap_err();
        assert!(err.contains("is a number"), "{err}");
        let err = check_setup(
            Provider::Meta,
            &["12345".into(), "secret".into(), "ftp://example.com".into()],
        )
        .unwrap_err();
        assert!(err.contains("https://"), "{err}");
        let err = check_setup(
            Provider::TikTok,
            &[
                "bad!key".into(),
                "secret".into(),
                "https://cb.example.com".into(),
            ],
        )
        .unwrap_err();
        assert!(err.contains("letters and numbers"), "{err}");
        let err = check_setup(
            Provider::YouTube,
            &["id.apps.googleusercontent.com".into(), "".into()],
        )
        .unwrap_err();
        assert_eq!(err, "Enter the Client secret.");
    }

    #[test]
    fn setup_fills_the_default_meta_redirect_and_warns_on_odd_values() {
        let cleaned =
            check_setup(Provider::Meta, &["12345".into(), "short".into(), "".into()]).unwrap();
        assert_eq!(cleaned[2], DEFAULT_META_REDIRECT);
        let warnings = setup_warnings(Provider::Meta, &cleaned);
        assert_eq!(warnings.len(), 1);
        assert!(
            warnings[0].contains("32 letters and numbers"),
            "{:?}",
            warnings
        );

        let warnings = setup_warnings(Provider::Twitch, &["abc".into()]);
        assert_eq!(warnings.len(), 1);
        let warnings = setup_warnings(
            Provider::YouTube,
            &["123.apps.googleusercontent.com".into(), "GOCSPX-abc".into()],
        );
        assert!(warnings.is_empty(), "{:?}", warnings);
    }

    #[test]
    fn saving_one_provider_keeps_the_other_tables_and_sets_user_only_mode() {
        let path = temp_config("save-keeps");
        std::fs::write(
            &path,
            "# My notes\n[twitch]\nclient_id = \"old-twitch\"\n\n[youtube]\nclient_id = \"yt-id\"\nclient_secret = \"yt-secret\"\nprivacy = \"unlisted\"\n",
        )
        .unwrap();
        let cleaned = save_setup_to(&path, Provider::Twitch, &["a".repeat(30)]).unwrap();
        assert_eq!(cleaned[0].len(), 30);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("# My notes"), "{text}");
        assert!(text.contains("client_secret = \"yt-secret\""), "{text}");
        assert!(text.contains("privacy = \"unlisted\""), "{text}");
        assert!(
            text.contains(&format!("client_id = \"{}\"", "a".repeat(30))),
            "{text}"
        );
        assert!(!text.contains("old-twitch"), "{text}");
        let parsed = SigninConfig::parse(&text).unwrap();
        assert!(parsed.configured(Provider::Twitch));
        assert!(parsed.configured(Provider::YouTube));
        assert_eq!(parsed.youtube.unwrap().privacy, "unlisted");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "mode {mode:o}");
        }
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn saving_tiktok_writes_all_three_values_and_replaces_the_old_table() {
        let path = temp_config("save-tiktok");
        let values = vec![
            "clientkey12345".to_string(),
            "secret-value".to_string(),
            "https://cb.example.com/callback".to_string(),
        ];
        save_setup_to(&path, Provider::TikTok, &values).unwrap();
        save_setup_to(&path, Provider::TikTok, &values).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(text.matches("[tiktok]").count(), 1, "{text}");
        assert!(text.contains("client_key = \"clientkey12345\""), "{text}");
        assert!(
            text.contains("redirect_uri = \"https://cb.example.com/callback\""),
            "{text}"
        );
        let parsed = SigninConfig::parse(&text).unwrap();
        assert!(parsed.configured(Provider::TikTok));
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn saving_refuses_a_file_with_a_broken_other_table_and_keeps_the_old_file() {
        let path = temp_config("save-broken");
        let original = "[twitch]\nclient_id = \"old\"\n\n[meta\napp_id = \"x\"\n";
        std::fs::write(&path, original).unwrap();
        let error = save_setup_to(&path, Provider::Twitch, &["a".repeat(30)]).unwrap_err();
        assert!(error.contains("would not be valid"), "{error}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn setup_fields_cover_every_provider() {
        for provider in Provider::ALL {
            assert!(!provider.setup_fields().is_empty());
            assert!(provider.setup_url().starts_with("https://"));
            assert!(!provider.setup_steps().is_empty());
        }
        let meta = Provider::Meta.setup_fields();
        assert_eq!(meta.len(), 3);
        assert_eq!(meta[2].key, "redirect_uri");
        assert!(!meta[2].required);
    }
}
