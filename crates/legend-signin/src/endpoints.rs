//! Provider addresses. Tests replace these with a local mock server.

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Endpoints {
    pub google_auth: String,
    pub google_token: String,
    pub youtube_api: String,
    pub twitch_auth: String,
    pub twitch_api: String,
    pub meta_oauth_dialog: String,
    pub meta_graph: String,
    pub tiktok_auth: String,
    pub tiktok_token: String,
    pub tiktok_api: String,
}

impl Default for Endpoints {
    fn default() -> Self {
        Self {
            google_auth: "https://accounts.google.com/o/oauth2/v2/auth".into(),
            google_token: "https://oauth2.googleapis.com/token".into(),
            youtube_api: "https://www.googleapis.com/youtube/v3".into(),
            twitch_auth: "https://id.twitch.tv/oauth2".into(),
            twitch_api: "https://api.twitch.tv/helix".into(),
            meta_oauth_dialog: "https://www.facebook.com/v27.0/dialog/oauth".into(),
            meta_graph: "https://graph.facebook.com/v27.0".into(),
            tiktok_auth: "https://www.tiktok.com/v2/auth/authorize/".into(),
            tiktok_token: "https://open.tiktokapis.com/v2/oauth/token/".into(),
            tiktok_api: "https://open.tiktokapis.com/v2".into(),
        }
    }
}

impl Endpoints {
    /// All endpoints on one mock server, keeping each provider's path shape.
    pub fn for_server(base: &str) -> Self {
        let base = base.trim_end_matches('/');
        Self {
            google_auth: format!("{base}/google/auth"),
            google_token: format!("{base}/google/token"),
            youtube_api: format!("{base}/youtube/v3"),
            twitch_auth: format!("{base}/twitch/oauth2"),
            twitch_api: format!("{base}/twitch/helix"),
            meta_oauth_dialog: format!("{base}/meta/dialog/oauth"),
            meta_graph: format!("{base}/meta/graph"),
            tiktok_auth: format!("{base}/tiktok/auth/authorize/"),
            tiktok_token: format!("{base}/tiktok/oauth/token/"),
            tiktok_api: format!("{base}/tiktok/v2"),
        }
    }
}
