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
desktop UI has an **About** tab that displays the `AboutSlint` widget. If you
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
ScreenCaptureKit, AVFoundation, CoreAudio, and VideoToolbox frameworks, which
are part of macOS and are not redistributed here.

## What is not claimed

- The macOS DMG is **not notarized** and is not Developer ID signed unless the
  builder supplies `LEGEND_SIGN_IDENTITY`.
- No trademark rights or asset copyrights are granted by the MIT/Apache texts.

See `THIRD_PARTY_NOTICES.md` for the generated dependency list.
