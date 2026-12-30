//! Streaming account sign-in for Legend: Google / YouTube, Twitch,
//! Facebook / Instagram, and TikTok.
//!
//! The crate is independent of the UI. Sign-in flows call [`AuthUi`] for
//! browser and web-window actions, and the desktop app stores the returned
//! [`AccountRecord`] and stream key in the macOS Keychain.
//!
//! No OAuth client IDs or secrets are built in. Each provider is configured
//! in `signin.toml` or with `LEGEND_*` environment variables; see
//! `docs/SIGNIN.md`.

mod config;
mod crypto;
mod endpoints;
mod error;
mod flows;
mod friendly;
mod http;
mod loopback;
mod model;

pub use config::{
    check_setup, config_path, save_setup, setup_warnings, GoogleClient, MetaClient, SigninConfig,
    TikTokClient, TwitchClient, DEFAULT_META_REDIRECT,
};
pub use endpoints::Endpoints;
pub use error::SigninError;
pub use flows::{
    end_meta_live, prepare_meta_live, provider_for_server, sign_in, start_instagram_live, MetaLive,
    SigninContext, TWITCH_SERVER_URL,
};
pub use model::{
    AccountRecord, AuthUi, CancelFlag, MetaTarget, Provider, SetupField, SignInSuccess,
};
