# Privacy and data handling

Legend Recorder is local-first. The codebase contains no account system,
telemetry, analytics, crash uploader, cloud storage, or network client. This
document describes what the current code actually does; it is not a marketing
promise about future versions.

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
  audio flags, microphone id, output folder, and filename template. It does not
  store captured pixels, audio, or recording contents.
- **Permissions:** macOS stores Screen Recording and Microphone decisions in
  TCC, outside Legend. The Repair action runs `tccutil reset ScreenCapture` for
  Legend's own bundle id and then asks macOS again.
- **Logs:** diagnostics are written to stderr only (CLI progress, and debug
  lines when `LEGEND_DEBUG` is set). There is no remote log collector.

## Network activity

There is no HTTP, WebSocket, upload, or telemetry code in Legend's Rust or
Objective-C sources. The app does not check for updates. If the user later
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

The desktop UI uses Slint; the capture backend uses Apple frameworks. See
`THIRD_PARTY_NOTICES.md` and `LICENSING.md`. No third-party SDK in this
repository is configured for analytics or tracking.
