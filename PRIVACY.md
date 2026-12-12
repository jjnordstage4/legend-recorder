# Privacy and data handling

Legend Recorder is local-first. The codebase contains no account system,
telemetry, analytics, crash uploader, or cloud storage. The only network
request is the update check described below. This document describes what the
current code actually does; it is not a marketing promise about future
versions.

## What is captured

Depending on the source you choose, Legend reads:

- the pixels of the selected display, window, or rectangular area;
- the system output audio mix, when system audio is enabled;
- one microphone input, when a microphone is enabled.

Legend excludes its own setup window and HUD from **display** capture. Window
capture records only the selected window.

## Where data is stored

- **Recordings:** the output folder shown in the Output tab. The default is
  `~/Movies/Legend`. The final MP4 and any partial file AVAssetWriter creates
  stay in that folder. Legend does not upload or move them.
- **Settings and profiles:** a TOML file managed by the app at
  `~/Library/Application Support/Legend/profiles.toml`.

  It stores capture mode, display/window/area selection, codec, FPS, bitrate,
  audio flags, microphone id, output folder, filename template, and whether to
  check for updates at launch. It does not store captured pixels, audio, or
  recording contents.
- **Permissions:** macOS stores Screen Recording and Microphone decisions in
  TCC, outside Legend. The Repair action runs `tccutil reset ScreenCapture` for
  Legend's own bundle id and then asks macOS again.
- **Logs:** diagnostics are written to stderr only (CLI progress, and debug
  lines when `LEGEND_DEBUG` is set). There is no remote log collector.

## Network activity

Legend makes one kind of network request: an update check to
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

There is no WebSocket, upload, analytics, or tracking code. If the user later
shares or syncs the output folder with another service, that is outside Legend.

## Permissions and control

- macOS asks for Screen Recording before capture and for Microphone only when
  the microphone is enabled. The app does not report either as granted until
  the OS probe says it is. If macOS denies microphone access at recording time,
  that error is surfaced instead of being reported as success.

## Retention and deletion

Legend does not delete recordings or settings automatically. To remove data:

1. Delete the MP4 files in the output folder.
2. Delete `profiles.toml` at the path above to reset settings.
3. On macOS, remove Screen Recording/Microphone access in System Settings.

Uninstalling the app does not remove recordings or profiles.

## Sensitive content

Screen recordings can contain passwords, messages, notifications, and other
sensitive material. Legend records exactly the selected source and does not
redact content. Review the selected display/window/area before recording.

## Third parties

The desktop UI uses Slint; the capture backend uses Apple frameworks; update
metadata and downloads come from GitHub. See `THIRD_PARTY_NOTICES.md` and
`LICENSING.md`. No third-party SDK in this repository is configured for
analytics or tracking.
