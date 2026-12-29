# Privacy and data handling

Legend Recorder is local-first. The codebase contains no account system,
telemetry, analytics, crash uploader, or cloud storage operated by Legend.
This document describes what the current code actually does; it is not a
marketing promise about future versions.

## What is captured

Depending on the source you choose, Legend reads:

- the pixels of the selected display, window, or rectangular area;
- the system output audio mix, when system audio is enabled;
- one microphone input, when a microphone is enabled.

Legend excludes its own window from **display** capture by default. The
**Hide Legend windows** switch on the Capture page controls this. Window
capture records only the selected window.

## Where data is stored

- **Recordings:** the output folder shown in the Output tab. The default is
  `~/Movies/Legend`. The final MP4 or MOV file and any partial file
  AVAssetWriter creates stay in that folder. Legend does not upload or move
  them. **Stream** mode saves no file.
- **Screenshots:** **Tools → Take screenshot** saves a PNG of the current
  source to the output folder. It uses the same screen, window, or area choice
  as a recording.
- **Clipboard:** only when you ask for it, **Copy path**, **Copy path when
  saved**, and **Copy diagnostics** put plain text on the system clipboard.
  Diagnostics contain app version, macOS version, Mac model, CPU cores,
  profile name, session mode, source summary, displays, codecs, live on/off,
  output folder, and profile path. They never include the stream key or
  recording contents.
- **Settings and profiles:** a TOML file managed by the app at
  `~/Library/Application Support/Legend/profiles.toml`.

  It stores capture mode, display/window/area selection, codec, FPS, bitrate,
  audio flags, microphone id, output folder, filename template, interface
  preferences, the low-impact performance choice, the session mode (Record,
  Stream, or Both), the start delay, the recording keyframe interval, the
  Hide Legend windows choice, Copy path when saved, and live preferences
  (whether live is on, the server address without the stream key, quality
  preset, custom live size and frame-rate cap, automatic or manual live video
  bitrate, adaptive-bitrate choice, audio bitrate, keyframe interval, and
  reconnect choice). It does not store captured pixels, audio, recording
  contents, stream keys, or Keychain data.
- **Live stream keys (desktop app):** saved in the macOS login Keychain as
  generic-password items with service `so.legend.recorder.live` and account
  `live-stream-key:<profile>`. The Keychain calls are made by the Swift native
  helper. A key is written when you enter it on the **Stream** page with
  **Live streaming** switched on and start a stream or a recording with live,
  or when you sign in to a streaming account in **Settings → System** and
  Legend fetches the key; the key field is then cleared. **Forget key** and
  **Sign out** delete the item for the active profile when that provider
  supplied the key. Keys are never written to `profiles.toml` or logs.
- **Streaming accounts (desktop app, optional):** when you sign in to Google /
  YouTube, Twitch, Facebook / Instagram, or TikTok in **Settings → System**,
  Legend stores the account record (account name and ID, OAuth tokens, expiry,
  linked Instagram IDs, and the YouTube stream/broadcast IDs) as a
  generic-password item in the macOS login Keychain with service
  `so.legend.recorder.signin` and account `signin:<provider>:<profile>`.
  **Sign out** deletes it. OAuth client IDs and secrets for your own provider
  apps are read from `~/Library/Application Support/Legend/signin.toml` or
  `LEGEND_*` environment variables; Legend does not ship any.
- **Clipboard (diagnostics):** diagnostics list the names of signed-in
  providers only, never tokens or keys.
- **Permissions:** macOS stores Screen Recording and Microphone decisions in
  TCC, outside Legend. The Repair action runs `tccutil reset ScreenCapture` for
  Legend's own bundle id and then asks macOS again.
- **Logs:** diagnostics are written to stderr only (CLI progress, and debug
  lines when `LEGEND_DEBUG` is set). There is no remote log collector.

## Network activity

Legend has no telemetry, no account service, and no Legend-operated server.
Two optional features use the network.

### In-app updates

An update check contacts
`https://api.github.com/repos/jjnordstage4/legend-recorder/releases/latest`.

- It runs at launch when **Settings → Updates → Check automatically** is on, and
  whenever the user presses **Check now**.
- The request carries the standard GitHub API headers and the app's version in
  its user agent. It sends no account, device identifier, recording, settings,
  or telemetry data.
- The response is the public release metadata: version, release notes, and
  download links. Legend shows this in Settings.
- A download starts only after the user presses **Download**. Legend saves the
  DMG to `~/Downloads`, checks it against the SHA-256 published with the
  release, and opens it only if the hash matches.
- Turning off automatic checks stops the launch request. A manual check still
  contacts GitHub when the user asks for it.

### Live streaming (Legend Live)

Live streaming is off unless the user starts it. It is available on the
desktop app's **Stream** page and in the CLI: `legend-cli record --rtmp URL`.

- Legend connects directly to the ingest address supplied by the user: plain
  RTMP (default port 1935) or RTMPS with TLS certificate and host name
  validation (default port 443). Traffic does not pass through Legend.
- Legend sends the encoded H.264 video stream and an AAC-LC 48 kHz stereo audio
  track to that destination. The audio track mixes the system audio and
  microphone inputs that are enabled for the recording; if neither is enabled,
  live is video only. The destination operator's own privacy policy applies to
  the data it receives.
- **Test server** in the Output tab checks the server only: DNS lookup, TCP
  connect, and for RTMPS the TLS handshake with certificate and host-name
  verification. It sends no stream key, RTMP command, or media. The stream key
  is sent only when you start a recording with live broadcasting on.
- Desktop: the stream key is read from the macOS Keychain at start. If you type
  a key in the live panel, it is saved to the Keychain when recording starts,
  cleared from the field, and reused on later recordings while the field stays
  blank. Legend does not write it to profiles, logs, status lines, or error
  messages; status output shows `***` in its place, and server error text is
  scrubbed of the key.
- CLI: the stream key is read from the `--rtmp` address at run time. Legend
  does not write it to profiles, logs, status lines, or error messages. Because
  the key is a command-line argument, it can still appear in your shell history
  or in the process list while Legend runs.
- If the network fails, Legend keeps recording locally and retries within a
  bounded retry budget.

### Streaming account sign-in (Settings → System)

Sign-in runs only when you press **Sign in** for a provider. Legend then
contacts only that provider's official servers, through `/usr/bin/curl`:

- **Google / YouTube:** accounts.google.com, oauth2.googleapis.com, and
  www.googleapis.com (YouTube Data API v3: read your channel, find or create
  the **Legend** stream and a bound broadcast, read the stream key). A local
  listener on 127.0.0.1 receives the OAuth redirect.
- **Twitch:** id.twitch.tv (device code flow and token refresh) and
  api.twitch.tv (Helix: your user and stream key).
- **Facebook / Instagram:** www.facebook.com, graph.facebook.com, and the
  Facebook login pages in an in-app window. Legend reads your name, linked
  Instagram professional account, and — when you go live — creates and ends
  the Facebook live video or Instagram live broadcast.
- **TikTok:** www.tiktok.com, open.tiktokapis.com, and the TikTok login pages
  in an in-app window. Legend reads your basic profile only; no stream key is
  requested because TikTok does not give stream keys to third-party apps.

Requests go directly to the provider; nothing passes through a Legend server.
Each provider's own privacy policy applies to what it receives. Legend sends
no telemetry about sign-in. The in-app sign-in window uses the default
WKWebView cookie store, so a provider may keep its own login cookie there.

## Local system load sampling

Legend reads local system load to drive the live load governor and Frame
Guard: aggregate CPU tick counters from the macOS kernel (Mach), GPU
utilization from the IOKit `PerformanceStatistics` registry entry, memory use,
and thermal state and Low Power Mode through the Swift helper. When live
broadcasting runs with adaptive quality (the default), the busy fraction is the
higher of CPU and GPU load. CPU and memory readings refresh every 2 s while
idle and twice a second while recording; the GPU driver reading is reused for
up to one second (fresh at least once a second while recording) and the
thermal / Low Power probe refreshes every 5 s while idle and once a second
while recording. The values are shown in the Guard tab, the meter strip, and
the recording dashboard. All readings stay in memory for the running session.
They are not written to disk, logged, or sent anywhere. The performance summary
under **Output → Performance** is also computed locally and never leaves the
Mac.

`profiles.toml` also stores the Frame Guard switch, the auto-stop time, and the
pin-window choice; it stores no readings or measurements.

## Permissions and control

- macOS asks for Screen Recording before capture and for Microphone only when
  the microphone is enabled. The app does not report either as granted until
  the OS probe says it is. If macOS denies microphone access at recording time,
  that error is surfaced instead of being reported as success.

## Retention and deletion

Legend does not delete recordings or settings automatically. To remove data:

1. Delete the recording files (MP4 or MOV) in the output folder.
2. Delete `profiles.toml` at the path above to reset settings.
3. Delete saved stream keys with **Forget key** on the Stream page, in
   Keychain Access (items labelled "Legend Live stream key", service
   `so.legend.recorder.live`), or run
   `security delete-generic-password -s so.legend.recorder.live -a live-stream-key:default`
   for the default profile.
4. Delete saved streaming sign-ins with **Sign out** in **Settings → System**,
   in Keychain Access (service `so.legend.recorder.signin`), or run
   `security delete-generic-password -s so.legend.recorder.signin -a signin:twitch:default`
   (use the provider key and profile name). Delete `signin.toml` to remove your
   OAuth app credentials.
5. On macOS, remove Screen Recording/Microphone access in System Settings.

Uninstalling the app does not remove recordings or profiles.

## Sensitive content

Screen recordings can contain passwords, messages, notifications, and other
sensitive material. Legend records exactly the selected source and does not
redact content. Live streaming sends the selected video and the enabled audio
inputs (system audio and/or microphone, mixed into one track) to the ingest
service you choose; check what is on screen and which audio inputs are enabled
before you start. Review the selected display/window/area before recording.

## Third parties

The desktop UI uses Slint; the capture backend uses Apple frameworks and the
system Swift runtime; update metadata and downloads come from GitHub; live
streaming uses rustls with the Mozilla root store (webpki-roots) and connects
only to the destination you choose. See `THIRD_PARTY_NOTICES.md` and
`LICENSING.md`. No third-party SDK in this repository is configured for
analytics or tracking.
