//! Plain-English messages for common sign-in failures. Every sentence says
//! what went wrong and what the user can do next.

use crate::model::Provider;

/// Plain message for a failed `curl` call, chosen by the curl exit code.
pub(crate) fn network_failure(exit_code: i32) -> String {
    let message = match exit_code {
        5 | 6 => {
            "Could not find the sign-in service. Check your internet connection and try again."
        }
        7 => "Could not connect to the sign-in service. Check your internet connection and try again.",
        28 => "The sign-in service took too long to answer. Check your internet connection and try again.",
        35 | 51 | 53 | 54 | 58 | 59 | 60 | 66 | 77 | 80 | 83 | 90 | 91 => {
            "Could not make a secure connection to the sign-in service. Check your network or VPN and try again."
        }
        52 | 55 | 56 => "The connection to the sign-in service was interrupted. Try again.",
        47..=49 => "The sign-in service sent too many redirects. Try again.",
        _ => "Could not reach the sign-in service. Check your internet connection and try again.",
    };
    message.to_string()
}

fn credentials_label(provider: Provider) -> &'static str {
    match provider {
        Provider::YouTube => "Google client ID or client secret",
        Provider::Twitch => "Twitch client ID",
        Provider::Meta => "Facebook app ID or app secret",
        Provider::TikTok => "TikTok client key or client secret",
    }
}

/// Turns a provider error code or message into a plain sentence. `code` is
/// lowercase error codes and messages from the response; `raw` is the ready
/// sentence the caller built from the provider response, used when no known
/// problem matches.
pub(crate) fn oauth_error(provider: Provider, code: &str, raw: &str) -> String {
    let name = provider.short_name();
    let code = code.to_ascii_lowercase();
    let has = |needle: &str| code.contains(needle);
    if has("access_denied")
        || has("user_denied")
        || has("user_cancelled")
        || has("user_canceled")
        || has("authorization_denied")
    {
        return format!("{name} sign-in was cancelled or denied. Try again.");
    }
    if has("invalid_client")
        || has("invalid client")
        || has("client does not exist")
        || has("missing client")
        || has("client_id is missing")
        || has("client id is missing")
    {
        return format!(
            "{name} did not accept the {}. Check the values in Set up.",
            credentials_label(provider)
        );
    }
    if has("validating client secret") || has("client secret") || has("app secret") {
        return format!(
            "{name} did not accept the {}. Check the values in Set up.",
            credentials_label(provider)
        );
    }
    if has("validating access token")
        || has("session has expired")
        || has("access token has expired")
    {
        return format!("Your {name} sign-in expired. Sign in again in Settings.");
    }
    if has("redirect_uri_mismatch")
        || has("redirect uri mismatch")
        || has("url blocked")
        || has("redirect_uri is not whitelisted")
        || has("redirect uri is not whitelisted")
        || has("redirect_uri")
    {
        return format!(
            "{name} did not accept the redirect address. Add the redirect URI from Set up to your {name} app settings."
        );
    }
    if has("invalid_grant")
        || has("invalid grant")
        || has("code expired")
        || has("expired_token")
        || has("already been used")
    {
        return format!("The {name} sign-in code expired or was already used. Try again.");
    }
    if has("invalid_scope")
        || has("invalid scope")
        || has("unauthorized scope")
        || has("scope is invalid")
    {
        return format!(
            "{name} did not allow the permissions Legend needs. Check the app's scopes."
        );
    }
    if has("rate limit") || has("rate_limit") || has("too many requests") || has("slow_down") {
        return format!("{name} is limiting requests right now. Wait a minute and try again.");
    }
    if has("unsupported api version") || has("unsupported version") || has("invalid api version") {
        return format!("{name} rejected the API version. Update Legend and try again.");
    }
    raw.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn network_failures_are_plain_sentences() {
        assert!(network_failure(6).contains("internet connection"));
        assert!(network_failure(7).contains("Could not connect"));
        assert!(network_failure(28).contains("too long"));
        assert!(network_failure(60).contains("secure connection"));
        assert!(network_failure(99).contains("Could not reach"));
    }

    #[test]
    fn maps_common_oauth_errors() {
        for provider in Provider::ALL {
            let cancelled = oauth_error(provider, "access_denied user_denied", "raw");
            assert!(cancelled.contains("cancelled or denied"), "{cancelled}");
            let client = oauth_error(provider, "invalid_client", "raw");
            assert!(client.contains("did not accept the"), "{client}");
            assert!(client.contains("Set up"), "{client}");
            let redirect = oauth_error(provider, "redirect_uri_mismatch", "raw");
            assert!(redirect.contains("redirect address"), "{redirect}");
            let expired = oauth_error(provider, "invalid_grant", "raw");
            assert!(expired.contains("expired or was already used"), "{expired}");
        }
        assert_eq!(
            oauth_error(
                Provider::Twitch,
                "something else",
                "Twitch request failed: boom"
            ),
            "Twitch request failed: boom"
        );
    }

    #[test]
    fn twitch_invalid_client_maps_to_client_id_hint() {
        let error = oauth_error(Provider::Twitch, "invalid client", "raw");
        assert_eq!(
            error,
            "Twitch did not accept the Twitch client ID. Check the values in Set up."
        );
    }
}
