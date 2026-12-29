use thiserror::Error;

/// Errors from the streaming sign-in flows. Every message is written for the
/// person using the app: no stack traces, no tokens, no raw headers.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum SigninError {
    /// The provider has no OAuth client in `signin.toml` or the environment.
    #[error("{0}")]
    NotConfigured(String),
    /// The user cancelled the sign-in or closed the sign-in window.
    #[error("Sign-in was cancelled.")]
    Cancelled,
    /// The service rejected a request or returned unusable data.
    #[error("{0}")]
    Provider(String),
    /// The saved sign-in is no longer valid and must be renewed.
    #[error("{0}")]
    AccountExpired(String),
    /// The local config file or network call failed.
    #[error("{0}")]
    Message(String),
    #[error("{0}")]
    Config(String),
}

impl SigninError {
    pub fn message(text: impl Into<String>) -> Self {
        Self::Message(text.into())
    }

    pub fn provider(text: impl Into<String>) -> Self {
        Self::Provider(text.into())
    }
}
