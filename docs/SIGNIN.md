# Streaming account sign-in

Legend can sign in to Google / YouTube, Twitch, Facebook / Instagram, and
TikTok from **Settings → System → Streaming accounts**. After sign-in, Legend
fetches the stream address and stream key (when the provider gives one) and
saves them in the macOS Keychain. You do not need to paste the key again.

Sign-in works with your own OAuth apps. Legend does not ship client IDs or
client secrets. A provider without credentials shows **Set up** in place of
"Sign in".

## Setup

**In the app (recommended):** open **Settings → System → Streaming accounts**
and click **Set up** on a provider row. The form shows the short steps for that
provider, a **Developer page** button that opens the provider's console, and the
fields to paste (client ID, secret, and redirect URI where needed). **Save**
checks the values, writes them to
`~/Library/Application Support/Legend/signin.toml` with user-only permissions
(`0600`), and reloads the config at once, so no restart is needed. Soft warnings
show when a value looks unusual. **Edit** on a configured row opens the same
form prefilled from the saved file.

**By hand:** copy `docs/signin.example.toml` to
`~/Library/Application Support/Legend/signin.toml` and fill in the values, then
click **Refresh** in Legend (or restart the app).

Environment variables override the file (useful for tests):
`LEGEND_SIGNIN_CONFIG` (path to a different file),
`LEGEND_YOUTUBE_CLIENT_ID`, `LEGEND_YOUTUBE_CLIENT_SECRET`,
`LEGEND_YOUTUBE_PRIVACY`, `LEGEND_TWITCH_CLIENT_ID`,
`LEGEND_META_APP_ID`, `LEGEND_META_APP_SECRET`, `LEGEND_META_REDIRECT_URI`,
`LEGEND_TIKTOK_CLIENT_KEY`, `LEGEND_TIKTOK_CLIENT_SECRET`,
`LEGEND_TIKTOK_REDIRECT_URI`.

`signin.toml` holds your app's client IDs and secrets in plain text. Keep it
readable only by your user account (`chmod 600`). Account tokens and stream
keys are never written to `signin.toml` or `profiles.toml`.

## Providers

### Google / YouTube (`[youtube]`)

- Create an OAuth client at <https://console.cloud.google.com/apis/credentials>
  (type **Desktop app**), enable **YouTube Data API v3**, and add your Google
  account as a test user while the app is unverified.
- Values: `client_id`, `client_secret`, `privacy` (`public`, `unlisted`, or
  `private`; default `public`).
- Flow: Legend opens Google consent in the default browser and receives the
  redirect on `http://127.0.0.1:<port>/callback` with PKCE (S256). Scope:
  `https://www.googleapis.com/auth/youtube`.
- Legend then reuses (or creates) a reusable stream titled **Legend** and a
  broadcast titled **Legend live** bound to it, with auto-start and auto-stop
  on. If an upcoming broadcast is already bound to that stream, it is reused.
- Saves: the stream address (RTMPS when YouTube provides it) and stream key.

### Twitch (`[twitch]`)

- Register an app at <https://dev.twitch.tv/console/apps> with client type
  **Public** (no client secret). Set any OAuth Redirect URL, for example
  `https://localhost`; the device code flow does not use it.
- Value: `client_id`.
- Flow: Device Code Flow. Legend shows a code and opens
  `https://www.twitch.tv/activate`; enter the code and approve access. Legend
  polls until approved, refreshes the token when it expires (public clients
  refresh without a secret and receive a new single-use refresh token), then
  reads the user and stream key from Helix.
- Scope: `channel:read:stream_key`. Server:
  `rtmps://ingest.global-contribute.live-video.net/app`.

### Facebook / Instagram (`[meta]`)

- Create an app at <https://developers.facebook.com/apps/>, add **Facebook
  Login**, and add `https://www.facebook.com/connect/login_success.html` to
  the valid OAuth redirect URIs. Add the Live Video API and Instagram
  publishing permissions. Meta requires App Review (or app roles while in
  development mode) for these permissions.
- Values: `app_id`, `app_secret`, optional `redirect_uri` (default
  `https://www.facebook.com/connect/login_success.html`).
- Flow: Legend opens an in-app web window for Facebook Login. The token is
  exchanged for a long-lived token. Legend reads your name and looks for a
  linked Instagram professional account on your Pages.
- Destination: the System tab shows **Go live on: Facebook | Instagram** when
  an Instagram account is linked. Facebook is the default.
- Live keys on Facebook and Instagram belong to one broadcast, so Legend
  creates the live video or live broadcast at **Go live** (new key saved in the
  Keychain) and ends it when you stop. Instagram waits for ingest video and
  then moves the broadcast from preview to live. If you type your own key on
  the Stream tab, Legend does not create a live video.
- Permissions requested: `publish_video`, `pages_show_list`,
  `pages_read_engagement`, `instagram_basic`, `instagram_content_publish`.
- Meta limits who can go live (for example, the account age and follower
  rules for Facebook). Those rules come from Meta, not Legend.

### TikTok (`[tiktok]`)

- Create a **Login Kit for Desktop** app at <https://developers.tiktok.com/>,
  add the redirect URI you will use, and wait for Login Kit approval.
- Values: `client_key`, `client_secret`, `redirect_uri` (must match the app).
- Flow: Legend opens an in-app web window for TikTok authorization with PKCE
  (S256). Scope: `user.info.basic`.
- **Stream key:** TikTok's public API does not give stream keys to third-party
  apps. Sign-in saves the account only. To stream, copy the key from TikTok
  LIVE Center once and paste it on the Stream tab. Legend saves it in the
  Keychain and reuses it.
- Signing out of TikTok keeps a key you pasted. Signing out of YouTube,
  Twitch, or Facebook removes the key Legend supplied when the active server
  belongs to that provider.

## Where data is stored

| Item | Location |
| --- | --- |
| OAuth client IDs and secrets | `~/Library/Application Support/Legend/signin.toml` or `LEGEND_*` variables |
| Account records (tokens, account name, linked Instagram IDs) | macOS Keychain, service `so.legend.recorder.signin`, account `signin:<provider>:<profile>` (JSON) |
| Stream key | macOS Keychain, service `so.legend.recorder.live`, account `live-stream-key:<profile>` (same item as a typed key) |
| Server address and live choices | `profiles.toml` (no secrets) |

Tokens are not written to `profiles.toml`, logs, error text, or **Copy
diagnostics** (which lists only signed-in provider names). Legend's HTTP calls
go through `/usr/bin/curl`; request bodies and headers are passed on stdin so
tokens and keys do not appear in the process list.

## Cancelling

While a sign-in runs, its button shows **Cancel**. Cancel stops polling,
closes the in-app sign-in window (Meta, TikTok), and returns the row to its
previous state. Only one sign-in runs at a time.

## Error messages

Sign-in errors are plain sentences that say what to fix. Common provider
answers get a specific message: a denied or cancelled consent page, a wrong
client ID or secret (`invalid client`, `Error validating client secret`), a
redirect URI that is not listed in the provider app, an expired or reused
code, a missing scope, rate limits, an expired sign-in, and a rejected API
version. Network failures are grouped by cause (host not found, connection
refused, timeout, secure connection failed) instead of showing raw curl output.
Unknown provider errors keep the provider's own message. The raw text is never
shown for a known problem, and tokens or keys are never included.

## Test status

The flows are covered by unit tests and mock-server tests in
`crates/legend-signin` (Twitch device flow and token refresh, YouTube stream
and broadcast reuse/creation, Facebook and Instagram sign-in, live creation,
start polling, end, TikTok sign-in, missing setup hints, state-mismatch
rejection, plain messages for an invalid Twitch client, a cancelled Facebook
sign-in, and a rejected Facebook app secret). Setup validation and the
`signin.toml` writer (table replacement, kept comments, `0600` mode, refusal to
write a file with a broken other table) have unit tests. Real provider sign-in
was not run in this build because no OAuth client credentials or accounts were
available.
