# Licensing

## Legend's own source

The Rust source in this repository is offered under **MIT OR Apache-2.0**. The
full texts are in `LICENSE-MIT` and `LICENSE-APACHE`. You may choose either
license for Legend's own code.

The copyright line in `LICENSE-MIT` is intentionally generic
("Legend Recorder contributors"). The repository owner must confirm the legal
copyright holder before publishing a release; this audit did not invent an
individual or company name.

## Slint is a separate, non-MIT dependency

The desktop UI is built with **Slint 1.19.1**, which is offered under:

- `GPL-3.0-only`, or
- `LicenseRef-Slint-Royalty-free-2.0`, or
- `LicenseRef-Slint-Software-3.0` (commercial).

Slint's own README says application code can remain MIT/Apache-2.0, but the
**distributed binary still has to comply with one of Slint's three licenses**.
It is therefore inaccurate to describe the shipped executable as simply
"MIT OR Apache-2.0". The full texts are included in `LICENSES/`:

- `LICENSES/GPL-3.0-only.txt`
- `LICENSES/LicenseRef-Slint-Royalty-free-2.0.md`

This repository uses the Slint **Royalty-free 2.0** attribution route: the
desktop UI has an **About** section (Settings → About) that displays the
`AboutSlint` widget. If you
fork or redistribute the app, either keep that attribution and follow the
royalty-free terms, or choose GPL-3.0/commercial licensing for Slint and comply
with that license. This is a product/legal decision that should be confirmed
before a public release.

## Bundled assets

The Inter variable font is embedded by Slint and is licensed under the SIL Open
Font License 1.1 (`LICENSES/Inter-OFL.txt`).

`Resources/AppIcon-source.png` and the derived icon files were supplied for this
project. Their ownership has **not** been independently verified; confirm it
before distributing binaries or icons publicly.

## External tools

Legend does not bundle a media encoder. The macOS build uses Apple's
ScreenCaptureKit, AVFoundation, CoreAudio, AudioToolbox, VideoToolbox, and
Security (Keychain) frameworks, which are part of macOS and are not
redistributed here. The native helper also compiles Swift source
(`LegendNative.swift`) against Apple's Swift standard library and system
runtime; Legend does not bundle the Swift runtime itself.

## Live streaming dependencies (unreleased)

The Legend Live slice adds pure-Rust dependencies for RTMPS and testing:

- `rustls` 0.23.49 — Apache-2.0 OR ISC OR MIT
- `ring` 0.17.14 — Apache-2.0 AND ISC
- `rustls-webpki` 0.103.17 and `untrusted` 0.9.0 — ISC
- `webpki-roots` 1.0.12 — CDLA-Permissive-2.0 (embeds a root CA list)
- `subtle` 2.6.1 — BSD-3-Clause
- `zeroize` 1.9.2 — Apache-2.0 OR MIT
- `rcgen` 0.13.2 — MIT OR Apache-2.0 (test-only certificate generation)

Live audio (AVFoundation/AudioToolbox), the desktop live controls, and
Keychain storage (Security.framework) add no third-party crates; these are
macOS system APIs. Legend does not bundle FFmpeg, libav, librtmp, libsrt,
OpenSSL, or a WebRTC stack in this slice. The full transitive list and versions
are in `THIRD_PARTY_NOTICES.md`. Confirm notices, CDLA-Permissive-2.0 attribution, and
codec patent considerations before distributing binaries that include Legend
Live.

## What is not claimed

- The macOS DMG is **not notarized** and is not Developer ID signed unless the
  builder supplies `LEGEND_SIGN_IDENTITY`.
- No trademark rights or asset copyrights are granted by the MIT/Apache texts.

See `THIRD_PARTY_NOTICES.md` for the generated dependency list.
