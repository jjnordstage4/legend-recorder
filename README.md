# Legend Screen Recorder

> **Record freely. Run lightly.**

Legend is a local-first, capability-driven screen recorder for macOS. Version 0.1
is the first public release: record an entire display, a single window, or a
precise rectangular area, with system audio and a microphone, from a compact
light/dark UI, a compact recording HUD, or the headless CLI.

The recorder is free for local use: no account, watermark, recording-time limit,
upload, or paid feature gate is built into this code.

## What's new in 0.1

- **In-app updates.** Legend asks GitHub for the latest release at launch (or
  on demand in Settings), shows the release notes, downloads the DMG only when
  asked, verifies its SHA-256, and opens the installer. Automatic checks can be
  turned off.
- **Light and dark modes** with a persisted appearance switch in the new gear
  Settings panel.
- **A smaller 300×400 setup window** and a smaller 320×72 recording HUD that now
  shows elapsed time, state, FPS, frame count, dropped frames, and skipped
  frames alongside pause/resume and stop.
- **HUD privacy control.** Legend hides its own setup window and recording HUD
  from display/area capture by default; the setting can be changed explicitly.
- **Automatic hand-off after recording.** The finished MP4 is opened in the
  default player and revealed in Finder (both configurable).
- **Descriptive filenames.** The default is now `{source} {date} {time}`, so a
  window recording is named after that window instead of `Recording_…`.
- **Simpler window labels** in the picker and a **circular app icon**.
- **Maximum-quality shortcut** in Settings: 8K, 120 FPS, automatic bitrate,
  hardware preferred, with the normal preflight warning if the machine cannot
  sustain it.
- **Native interface pass.** SF Symbol toolbar controls, macOS system surfaces,
  a segmented source picker, 30/60/120 FPS presets, accessible labels, and a
  title bar that follows the in-app light/dark choice even when the system
  uses the other appearance.
- **Last-recording actions.** The Output tab can open the finished video or
  reveal it in Finder without another trip through the completion hand-off.

## Status

| Area | State |
|---|---|
| Shared Rust engine and session state machine | Working, with tests |
| Capability-driven validation and versioned profiles | Working, with tests |
| macOS screen, window, and area capture | Working (ScreenCaptureKit) |
| Native, 720p, 1080p, 1440p, 4K, 8K, and exact custom sizes | Working up to 8192×8192, with tests |
| 1–240 FPS, including 120 FPS on a 60 Hz display | Working; lower-refresh sources repeat frames |
| Automatic (up to 600 Mbps) or manual bitrate | Working |
| System audio + microphone tracks | Working on macOS 13+ |
| Pause / resume with timestamp correction | Implemented; verified by a manual probe, not headless CI |
| Compact 300×400 Slint setup window | Working; light and dark themes |
| Floating always-on-top recording HUD | Working at 320×72 with live frame stats; hidden from capture by default |
| In-app update check | Working: GitHub release check, release notes, verified DMG download |
| Headless CLI | Working on macOS |
| Custom DMG installer | Working: branded 800×508 Finder window, app + Applications target, custom icons, checksum |
| macOS CI (Intel + Apple Silicon) | Workflow added in this audit and YAML-validated locally; not executed on GitHub here, and it does not exercise TCC recording |
| Camera, screenshots, editor, hotkeys, crash recovery | Not implemented yet |

The released macOS package is **x86_64** and targets **macOS 12.3+**. It runs
natively on Intel and under Rosetta 2 on Apple Silicon. The macOS CI workflow
is configured to build and test both `macos-15-intel` and arm64 `macos-15`; it
was not run in this audit, does not produce a release artifact, and does not
exercise TCC. A native arm64 public package and
the macOS 12.0–12.2 compatibility path remain release work.

## What works

- Three capture sources: **Entire screen**, **Window**, and **Area**.
  - Window capture uses ScreenCaptureKit's independent-window filter.
  - Area capture takes physical pixel coordinates from the top-left of the
    selected display. On Retina Macs the native shim converts them to the
    display-local points that ScreenCaptureKit expects.
- Window inventory with application name and title (no size suffix in the
  picker), plus size and containing display for validation.
- Legend's own setup window and HUD are excluded from display/area capture by
  default. The **Hide HUD from recordings** switch in Settings controls this;
  window capture records only the chosen window.
- Display enumeration with pixel dimensions, refresh rate, scale, and primary
  display state.
- Encoder discovery by creating VideoToolbox sessions, including a real
  hardware-required probe.
- Microphone enumeration through CoreAudio, system-audio availability, and
  screen/microphone permission reporting.
- A resolution picker with Native, 720p, 1080p, 1440p, 4K, and 8K presets plus
  exact custom width and height fields. Custom sizes accept 16–8192 pixels per
  dimension, and presets upscale instead of silently recording at the source
  size.
- A free-form 1–240 FPS control with quick 30/60/120 presets. 120 FPS remains
  selectable on a 60 Hz display; validation warns that repeated frames will be
  encoded rather than hiding the choice.
- H.264 and HEVC recording to MP4, with a screen-tuned bitrate derived from
  resolution, frame rate, and codec unless overridden. Automatic bitrate rises
  to 600 Mbps, so 8K output is not starved by the old 120 Mbps ceiling.
- Optional manual bitrate (1–600 Mbps) and an include-cursor switch.
- Hardware-preferred and hardware-required modes. Hardware-required fails
  instead of silently using software.
- Independent system-audio and microphone AAC tracks.
- A frameless, rounded, always-on-top 320×72 HUD that can be dragged anywhere
  by its bar. It shows elapsed time, state, FPS, frames, dropped and skipped
  frames, with pause/resume and stop so the setup window can stay out of the way.
- A gear Settings panel with light/dark mode, HUD privacy, open-video and
  reveal-in-Finder switches, plus a one-click maximum-quality setup.
- A Settings → Updates panel that checks GitHub at launch or on demand, shows
  release notes, and downloads the DMG only on request. Automatic checks can be
  turned off; downloads are checked against the published SHA-256 before the
  installer opens.
- Settings validated against the current machine before recording: permission,
  display presence, source window/area validity, codec availability, hardware
  support, audio availability, frame rate vs. refresh rate, output folder, free
  space, and filename collisions.
- Versioned TOML profiles under
  `~/Library/Application Support/Legend/profiles.toml`; unavailable saved values
  are preserved rather than erased.
- Editable output folder and filename template in the Output tab, with
  non-overwriting output names. The default source-aware name uses `{source}`,
  `{date}`, and `{time}`; `{app}`, `{window}`, `{display}`, and `{codec}` are
  also available. Existing profiles using the old `Recording_…` default are
  migrated automatically.
- When a recording completes, the MP4 opens in the default player and Finder
  reveals the file and its folder. Both actions can be turned off in Settings.
- Pause removes paused duration from the media timeline; stop finalizes the MP4
  before the app reports success. If the encoder falls behind real time, the
  writer session is ended at the frozen wall-clock time, so the MP4 duration
  still covers the whole recording instead of stopping at the last encoded
  frame.
- A frame pacer duplicates the last complete image when ScreenCaptureKit
  coalesces idle samples, so a static screen keeps the requested cadence up to
  the rate the encoder can sustain instead of dropping to whatever SCK happens
  to deliver. The pacer never runs ahead of wall time.
- Static-screen frames are reused from the last complete image, so an area with
  no visual changes still produces a steady video timeline instead of a
  two-frame slideshow.

## Build and run

Requirements: macOS 12.3+, the Xcode Command Line Tools (or Xcode), and a Rust
toolchain (tested with 1.98.1).

From this directory:

```bash
export PATH="$HOME/.cargo/bin:$PATH"

# Run the app
cargo run -p legend-desktop

# Inspect the machine, including recordable windows
cargo run -p legend-cli -- capabilities

# Record a 10-second 1080p H.264 clip into ~/Movies/Legend
cargo run -p legend-cli -- record --seconds 10 --height 1080 --fps 60

# Record a specific window
cargo run -p legend-cli -- record --seconds 10 --window 126

# Record a 640×360 area at (0, 0)
cargo run -p legend-cli -- record --seconds 10 --area 0,0,640,360 --height 0

# Record an exact 8K frame at 120 FPS with a 200 Mbps bitrate
cargo run -p legend-cli -- record --seconds 10 --width 7680 --height 4320 \
  --fps 120 --bitrate 200

# Record 1440p at 120 FPS with automatic bitrate and no cursor
cargo run -p legend-cli -- record --seconds 10 --height 1440 --fps 120 \
  --no-cursor

# Record the system audio mix and the built-in microphone
cargo run -p legend-cli -- record --seconds 10 --system-audio \
  --mic "AppleHDAEngineInput:1B,0,1,0:1"

# Verify a finished MP4's duration, video size, and audio tracks (no ffprobe)
cargo run -p legend-cli -- inspect ~/Movies/Legend/Recording.mp4

# Build a double-clickable app bundle at dist/Legend.app
scripts/build-app.sh

# Build the branded installer at dist/Legend-Recorder-0.1.0.dmg
scripts/build-dmg.sh
```

`--window` and `--area` are mutually exclusive. Run
`cargo run -p legend-cli -- help` for the full option list.

### Permissions

The first time it captures, macOS asks for **Screen Recording** access. Grant it
in *System Settings → Privacy & Security → Screen & System Audio Recording*,
then relaunch. The microphone is requested only when you enable it.

If the app still reports **Setup needed** while Legend is already switched on,
macOS is holding a stale permission record from an older build (ad-hoc signed
builds get a new signature on every rebuild). Use **Repair** in the access
banner: it clears Legend's own Screen Recording record, asks again, and opens
the settings pane. **Fix access** re-requests the permission and opens the pane;
**Relaunch** restarts Legend so a new grant takes effect.

Set `LEGEND_SIGN_IDENTITY` when building to sign with a real Developer ID
identity, which keeps the grant stable across rebuilds:

```bash
LEGEND_SIGN_IDENTITY="Developer ID Application: Your Name (TEAMID)" scripts/build-app.sh release
```

Running the CLI from a terminal uses the terminal's permission identity. For a
Legend-specific identity, build and launch `dist/Legend.app` instead.

The helper commands can trigger the prompts directly:

```bash
cargo run -p legend-cli -- permission screen
cargo run -p legend-cli -- permission microphone
```

## macOS installer

`scripts/build-dmg.sh` builds a release app, stages a custom 800×508 Finder
window, adds the Legend icon and an `Applications` drop target, sets a custom
volume icon and DMG file icon, compresses the image as UDZO, verifies it with
`hdiutil`, and writes a SHA-256 checksum beside it.

![The Legend Recorder installer window](packaging/dmg/preview.png)

```bash
scripts/build-dmg.sh              # rebuild release app + DMG
scripts/build-dmg.sh --skip-build # repackage existing dist/Legend.app
scripts/build-dmg.sh --inspect    # leave the writable image mounted for review
```

Outputs:

- `dist/Legend-Recorder-0.1.0.dmg`
- `dist/Legend-Recorder-0.1.0.dmg.sha256`

## Versioning

Legend releases use `0.MINOR.PATCH`. Patch numbers run from 0 to 99 and then
roll over (`0.1.99` becomes `0.2.0`). Every version location is updated in one
step:

```bash
scripts/bump-version.sh          # 0.2.0 -> 0.2.1
scripts/bump-version.sh minor    # 0.2.x -> 0.3.0
scripts/bump-version.sh 0.1.7    # explicit version
```

The script updates `Cargo.toml`, `Cargo.lock`, `packaging/macos/Info.plist`
(including a monotonic `CFBundleVersion`), and the artifact names in this
README. The current app version is **0.1.0**, and **v0.1.0** is the current
public release.

The DMG artwork source lives in `packaging/dmg/background.html`.
`Resources/AppIcon-source.png` is the supplied 1254×1254 raster, and
`Resources/AppIcon-rounded.png` is its transparent, rounded export with the
black outer frame removed. `scripts/make-circle-icon.swift` crops that export
to its opaque content and applies a true circular mask, producing
`Resources/AppIcon-circle.png`; `scripts/make-brand-assets.sh` derives the
checked-in 1024 px icon and `.icns` from it, and renders the Finder background
with headless Chrome. Rendered assets are checked in, so Chrome and Swift are
only needed when regenerating the brand artwork. The Finder layout step needs a
logged-in macOS GUI session with Finder automation; it is not a headless-CI
step.

The installer is ad-hoc signed, not Developer ID signed or notarized. A copy
downloaded onto another Mac may need to be opened via **System Settings →
Privacy & Security → Open Anyway**. The bundled app is x86_64 in this build.
`build-app.sh` fails if code signing or verification fails; `build-dmg.sh`
preserves that signature instead of silently re-signing the staged copy ad hoc.

## Licensing and privacy

Legend's own Rust source is offered under **MIT OR Apache-2.0**
(`LICENSE-MIT`, `LICENSE-APACHE`). The desktop UI depends on **Slint**, which is
tri-licensed under GPL-3.0, the Slint Royalty-free 2.0 license, or a commercial
license. The shipped binary therefore is not simply MIT/Apache; the About tab
displays Slint's required `AboutSlint` credit and the repository includes the
relevant texts under `LICENSES/`. See `LICENSING.md` and
`THIRD_PARTY_NOTICES.md` before redistributing.

`PRIVACY.md` documents the verified local-only data flow: screen pixels and
optional audio are written to the chosen local MP4, settings live under
`~/Library/Application Support/Legend`, and there is no telemetry, account, or
upload. The only network request is the optional update check to
`api.github.com`; it sends no recording, account, or device data.

## Architecture

```
apps/
  legend-cli/             Headless capability and recording commands
  legend-desktop/         Slint setup window, recording view, and HUD
crates/
  legend-core/            Capability model, capture source, recording plan, session state machine
  legend-settings/        Typed settings, validation, versioned TOML profiles
  legend-capabilities/    Native report -> shared CapabilitySnapshot
  legend-platform-macos/  Safe Rust wrapper + Objective-C ScreenCaptureKit shim
  legend-update/          GitHub release check, version compare, verified DMG download
packaging/macos/          Info.plist and bundle metadata
packaging/dmg/            Installer artwork sources and rendered Finder background
Resources/                App icon source, rounded master, PNG, and compiled .icns
scripts/build-app.sh      Assembles Legend.app
scripts/build-dmg.sh      Builds, lays out, signs, verifies, and checksums the DMG
.github/workflows/macos.yml    Intel + Apple Silicon tests, bundle build, metadata, and signature
LICENSING.md               App and Slint licensing status
PRIVACY.md                 Verified local data-handling description
THIRD_PARTY_NOTICES.md     Generated dependency notices
LICENSES/                  Slint and Inter license texts
```

The engine never imports Slint. The UI sends a validated `RecordingPlan` to the
session controller and polls bounded status. The Objective-C shim owns native
surface lifetimes, ScreenCaptureKit callbacks, AVAssetWriter inputs, audio
tracks, and pause timestamp correction.

### Capture path

```
ScreenCaptureKit display/window/area + optional system audio
        │
        ├── CMSampleBuffer (IOSurface-backed BGRA, host timestamps)
        │     └── image-less samples reuse the last complete frame
        ▼
AVAssetWriter (MP4)
        ├── video input  → VideoToolbox H.264/HEVC
        ├── system audio → AAC track
        └── microphone   → AAC track
```

Window capture uses the independent-window filter, which follows the window
while it moves and resizes.

## Verified on this machine

Measured on 2026-12-01, macOS 15.8.3, Intel x86_64, 1440×900 @ 60 Hz primary
display, ScreenCaptureKit, H.264 hardware encoder available.

| Case | Result |
|---|---|
| Full display, 720p, 30 FPS, 2 s | 65 frames, **0 dropped**, 2.4 s, 0.6 MB (~27 FPS) |
| Window (Terminal), 30 FPS, 2 s | 63 frames, **0 dropped**, 2.2 s, 0.3 MB |
| Area, 320×240 at (40,30), 10 FPS, 2 s | 22 frames, 0 dropped, 0 skipped in the final rerun, 2.3 s, 33 KB |
| Full display + system audio, 10 FPS, 2 s | 22 frames, 104,640 audio samples, 0.6 MB; finalized successfully (track layout was not ffprobe-checked) |
| Full display + built-in microphone, 10 FPS, 1 s | 10 frames, 44,544 audio samples, 0.2 MB; finalized successfully (track layout was not ffprobe-checked) |
| Core/settings/capability/backend tests | 51 passed with `cargo test --workspace` (plus one ignored macOS pause probe) |
| Window + area CLI paths | Exercised end-to-end against the live machine, including native area crop and independent-window capture |
| Custom DMG installer | Built and `hdiutil verify` passed; see the release notes for the current artifact hash |
| 1080p60 with frame pacer, 3 s | 182 frames in 3.15 s, 0 dropped; 58 FPS effective |
| 1080p120 on the 60 Hz display, 3 s | 265–367 frames across runs (~85–115 FPS), 0 dropped |
| 4K60 (3456×2160), 2 s | 102–117 frames across runs (~48–58 FPS), 0 dropped |
| 8K30 (7680×4320), 2 s | 12 frames, 32 dropped, full 2.00 s MP4; the Intel encoder cannot sustain 8K real time |
| 8K60 / 8K120, 1 s | 14 / 27 frames, full-duration MP4; encoder-limited, not real time |

The earlier 17.6 FPS / 47-dropped display run was caused by cropping instead of
scaling the display to the requested output size and by dropping repeated idle
frames at the same timestamp. The current shim sets `scalesToFit` and advances
duplicated idle frames by one frame interval. The area capture still reports
pre-roll frames with no pixel buffer as **skipped** when they occur, not encoder
drops. These are
single-machine measurements, not universal performance claims. The macOS 12.3
floor, 4K/120 hardware path, and the full test matrix still need coverage.

### Media validation (2026-12-06)

`legend-cli inspect` parses the finalized MP4 directly, so these track layouts
were verified without ffprobe:

| Case | Inspected result |
|---|---|
| Display, native 1440×900, 60 FPS, 2 s | 2.166 s, H.264 1440×900, 123 frames, no audio |
| Area 640×360 at (200,100), native | 2.150 s, H.264 640×360, 96 frames, no audio |
| Window 1152×720, 720p | 2.216 s, H.264 1152×720, 98 frames, no audio |
| System audio, 720p | 2.083 s, H.264 1152×720, 119 frames, AAC 48 kHz stereo, 100 packets |
| Built-in microphone, 720p | 2.240 s, H.264 1152×720, 109 frames, AAC 48 kHz stereo, 105 packets |
| Pause probe, 30 FPS, paused 1.5 s | ~4.64 s wall clock, 2.530 s MP4, 1440×900, 75 frames |
| HEVC software fallback, 720p, 60 FPS | 2.176–2.180 s MP4, but only 7–22 encoded frames (37–57 dropped) across two runs; `--hardware-only` correctly refused |

The pause probe is checked in as an ignored manual test:
`cargo test -p legend-cli --test pause_probe -- --ignored --nocapture`.

## Current limitations (honest list)

- Camera capture, screenshots, the screenshot editor, global hotkeys, crash
  recovery, and streamed/split recording are not implemented yet.
- MP4 only. No MKV/WebM/MOV selection yet.
- 8K and 120 FPS are supported settings, not a promise that every Mac can
  encode them in real time. On this Intel Mac, 8K30 produced a valid full-length
  file with only 12 frames in 2 s, while 4K60 ranged from about 48 to 58 FPS and
  1080p120 from about 85 to 115 FPS. A slower encoder is reported through
  dropped frames and the saved file's duration, not hidden. Use HEVC or a
  faster Mac for sustained 8K.
- A 60 Hz display cannot provide 120 unique images per second. Legend repeats
  frames to keep the requested timeline and warns before recording.
- macOS 12.0–12.2 fallback capture is not implemented; this backend requires
  ScreenCaptureKit (12.3).
- Microphone is a separate AAC track in the same MP4; there is no audio-only
  workflow yet.
- Encoder choice is delegated to AVFoundation except in hardware-required mode,
  so the UI cannot always prove whether AVFoundation selected hardware or
  software. The capability probe reports what the machine supports. On this
  Intel Mac, software HEVC encoded only 7–22 of 59–64 frames at 720p60; H.264
  or hardware-required HEVC is the usable choice when HEVC hardware is absent.
- The HUD is always-on-top and draggable, but has no global show/hide hotkey
  yet.
- Closing the setup window stops an active recording, keeps the window visible
  while the MP4 is finalized, and then exits. A close request sent to the HUD
  (for example by the window manager) stops the recording and keeps the HUD
  visible until finalization completes.
- The UI is intentionally compact and not yet fully keyboard/screen-reader
  accessible; the standard combo boxes and spin boxes are the current baseline.
- Pause/resume is wired through the engine and HUD. A manual macOS probe
  verified that 1.5 s of paused time was excluded (4.64 s wall clock produced a
  2.53 s MP4). It records the real display, so it is an ignored test rather than
  headless CI coverage.
- The 0.1 compact setup window, Settings panel, light/dark themes, and smaller
  320×72 HUD were launched and visually inspected on this machine. The
  maximum-quality shortcut and the desktop completion hand-off were not
  exercised through a full desktop recording because the ad-hoc rebuild no
  longer held Screen Recording permission; the native recording path itself
  was verified through the CLI after the FFI change.
- Ad-hoc code signing only by default; Developer ID signing and notarization are
  separate release steps that `build-app.sh`/`build-dmg.sh` do not perform unless
  an identity is supplied. The DMG is not a notarized public download.
- Update checks need internet access and use GitHub's unauthenticated API
  (60 requests per hour per IP). Legend does not install an update by itself: it
  downloads the DMG after a click, verifies the published SHA-256, and opens it.
- Licensing needs owner confirmation: Legend's own code is MIT/Apache-2.0, but
  the Slint UI is tri-licensed and the distributed binary must comply with one
  of its licenses. See `LICENSING.md`; the About tab carries the Slint credit.
- The released binary is x86_64. Apple Silicon runs it through Rosetta 2; the
  macOS CI is configured for arm64, but it was not run here and no public arm64
  artifact is published.

## Crash recovery

Crash recovery is **not implemented**. If Legend or the OS terminates the
process during a recording, the MP4 may be incomplete and is not repaired
automatically. Normal Stop, unexpected ScreenCaptureKit/AVFoundation
termination, and the close-window flow all finalize or report an error, but a
hard crash or power loss can leave a partial file. Do not treat any recording as
safe until it has played back successfully. A journaled/fragmented-container
recovery design is roadmap item 5, not a current feature; see
`docs/CRASH-RECOVERY.md` for the P2 design and the reasons it was not
half-implemented here.

## Engine tests

```bash
cargo test --workspace
```

`legend-capabilities` has a native integration test that reads the real machine
inventory; it does not prompt for permissions. The workspace currently has 59 passing tests plus one ignored manual pause probe.

## Roadmap

1. Screenshots and a lightweight annotation editor built on the same source
   picker.
2. Global hotkeys and a draggable HUD with start/stop controls.
3. Profile management UI backed by the existing versioned store.
4. Camera capture and picture-in-picture layout.
5. Crash-recovery journaling/checkpoints and fragmented MP4 or MKV output.
6. macOS 12.0–12.2 compatibility, native arm64/universal builds, Developer ID
   signing, and notarization.
