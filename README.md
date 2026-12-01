# Legend Screen Recorder

> **Record freely. Run lightly.**

Legend is a local-first, capability-driven screen recorder. Version 0.1 is the
first usable desktop recorder milestone: record an entire display, a single
window, or a precise rectangular area, with system audio and a microphone, from
a compact light UI or the headless CLI.

The recorder is free for local use: no account, watermark, recording-time limit,
upload, or paid feature gate is built into this code.

## Status

| Area | State |
|---|---|
| Shared Rust engine and session state machine | Working, with tests |
| Capability-driven validation and versioned profiles | Working, with tests |
| macOS screen, window, and area capture | Working (ScreenCaptureKit) |
| macOS hardware-first H.264/HEVC encoding | Working (VideoToolbox via AVFoundation) |
| System audio + microphone tracks | Working on macOS 13+; Linux via PulseAudio/PipeWire |
| Pause / resume with timestamp correction (macOS/Linux) | Implemented; manual and CI checks still limited |
| Compact Slint setup window | Working |
| Floating always-on-top recording HUD | Working; excluded from display capture |
| Headless CLI | Working on macOS and Linux; Windows CLI ships in the EXE package |
| Linux X11 screen, window, and area capture | Working; packaged and CI-tested |
| Windows screen, window, and area capture | Implemented (GDI + FFmpeg); built in Windows CI |
| Windows system audio | Not implemented (WASAPI loopback is future work) |
| Windows pause/resume | Disabled in this build |
| Custom DMG installer | Working: branded 800×508 Finder window, app + Applications target, custom icons, checksum |
| Camera, screenshots, editor, hotkeys, recovery | Not implemented yet |
| Wayland portal capture | Not implemented; Linux uses X11 |
| Linux/Windows hardware video encoding | Not implemented; FFmpeg software encoding |

The macOS package in this repository is **x86_64** and targets **macOS 12.3+**.
It runs natively on Intel and under Rosetta 2 on Apple Silicon; a native
arm64/universal package is still release work, as is the macOS 12.0–12.2
compatibility path. The Windows build is an unsigned portable EXE for Windows
10/11 x64, not an installer.

## What works

- Three capture sources: **Entire screen**, **Window**, and **Area**.
  - Window capture uses ScreenCaptureKit's independent-window filter on macOS
    and the selected window's screen rectangle on Linux/Windows.
  - Area capture takes physical pixel coordinates from the top-left of the
    selected display. On Retina Macs the native shim converts them to the
    display-local points that ScreenCaptureKit expects.
- Window inventory with application name, title, size, and containing display.
- Legend's own setup window and HUD are excluded from display capture. Window
  capture records only the chosen window.
- Display enumeration with pixel dimensions, refresh rate, scale, and primary
  display state.
- Encoder discovery by creating VideoToolbox sessions, including a real
  hardware-required probe.
- Microphone enumeration through CoreAudio, system-audio availability, and
  screen/microphone permission reporting.
- H.264 and HEVC recording to MP4, with a derived bitrate unless overridden.
- Hardware-preferred and hardware-required modes. Hardware-required fails
  instead of silently using software.
- Independent system-audio and microphone AAC tracks.
- A floating always-on-top HUD with elapsed time, pause/resume, and stop, so the
  setup window can stay out of the way.
- Settings validated against the current machine before recording: permission,
  display presence, source window/area validity, codec availability, hardware
  support, audio availability, frame rate vs. refresh rate, output folder, free
  space, and filename collisions.
- Versioned TOML profiles under
  `~/Library/Application Support/Legend/profiles.toml`; unavailable saved values
  are preserved rather than erased.
- Non-overwriting output names and `{date}`, `{time}`, `{codec}` filename tokens.
- Pause removes paused duration from the media timeline; stop finalizes the MP4
  before the app reports success.
- Static-screen frames are duplicated from the last complete image, so an area
  with no visual changes still produces a steady video timeline instead of a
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

# Record the system audio mix and the built-in microphone
cargo run -p legend-cli -- record --seconds 10 --system-audio \
  --mic "AppleHDAEngineInput:1B,0,1,0:1"

# Build a double-clickable app bundle at dist/Legend.app
scripts/build-app.sh

# Build the branded installer at dist/Legend-Recorder-0.1.0.dmg
scripts/build-dmg.sh
```

`--window` and `--area` are mutually exclusive. Run
`cargo run -p legend-cli -- help` for the full option list.

### Linux

Linux uses **X11** for screen capture and the system **FFmpeg** binary for
encoding. It needs `ffmpeg` on `PATH`, `pactl` (PulseAudio or PipeWire's pulse
compatibility layer) for audio, and an X11-capable desktop. Window selection
needs `wmctrl`; screen and area capture work without it. Wayland portal capture
is not implemented yet.

```bash
# Ubuntu/Debian build dependencies
sudo apt install build-essential pkg-config ffmpeg pulseaudio-utils wmctrl \
  libx11-dev libxcursor-dev libxi-dev libxrandr-dev libxinerama-dev \
  libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev libgl1-mesa-dev \
  libfontconfig1-dev libfreetype6-dev

# Build the portable package on Linux
scripts/build-linux.sh
# dist/Legend-Recorder-0.1.0-linux-x86_64.tar.gz + SHA-256

# Or run from source
cargo run -p legend-desktop
cargo run -p legend-cli -- record --seconds 10 --height 1080 --system-audio
```

The Linux package is built and tested by the `Linux package` GitHub Actions
workflow on Ubuntu 22.04. It includes a per-user `install.sh`, desktop entry,
icon, README, desktop app, and CLI. It is built against Ubuntu 22.04's glibc
(2.35); older distributions should build from source with the same toolchain.

Linux recordings default to `~/Videos/Legend` and profiles live under
`~/.config/legend-recorder/profiles.toml`.

### Windows

Windows uses **FFmpeg gdigrab** for primary-desktop capture, PowerShell +
`GetWindowRect` for window selection, and DirectShow for microphone input. The
portable EXE is unsigned and requires FFmpeg with `gdigrab`/`dshow` support on
`PATH` or as `ffmpeg.exe` beside the app. It does not yet support system-audio
loopback or pause/resume; both are reported as unavailable rather than faked.

```powershell
# Build on Windows 10/11 x64 with the MSVC Rust toolchain
cargo test -p legend-core -p legend-settings -p legend-capabilities -p legend-platform-windows
./scripts/build-windows.ps1
# dist/Legend-Recorder-0.1.0-windows-x86_64.exe (+ .zip and SHA-256)
```

The Windows package is built by the `Windows EXE` workflow on Windows Server
2022. Windows recordings default to `%USERPROFILE%\Videos\Legend`; profiles
live under `%APPDATA%\Legend\profiles.toml`. See
`packaging/windows/README.md` for the portable EXE requirements and known
limitations.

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
scripts/bump-version.sh          # 0.1.0 -> 0.1.1
scripts/bump-version.sh minor    # 0.1.x -> 0.2.0
scripts/bump-version.sh 0.1.7    # explicit version
```

The script updates `Cargo.toml`, `Cargo.lock`, `packaging/macos/Info.plist`
(including a monotonic `CFBundleVersion`), and the artifact names in this
README. The current release line starts at **v0.1.0**.

The DMG artwork source lives in `packaging/dmg/background.html`.
`Resources/AppIcon-source.png` is the supplied 1254×1254 raster, and
`Resources/AppIcon-rounded.png` is its transparent, rounded export with the
black outer frame removed. `scripts/make-brand-assets.sh` derives the checked-in
1024 px icon and `.icns` from the rounded export, and renders the Finder
background with headless Chrome. Rendered assets are checked in, so Chrome is
only needed when changing the background. The Finder layout step needs a
logged-in macOS GUI session with Finder automation; it is not a headless-CI
step.

The installer is ad-hoc signed, not Developer ID signed or notarized. A copy
downloaded onto another Mac may need to be opened via **System Settings →
Privacy & Security → Open Anyway**. The bundled app is x86_64 in this build.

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
  legend-platform-linux/  X11 + FFmpeg + PulseAudio capture backend
  legend-platform-windows/GDI + FFmpeg capture backend and DirectShow mics
packaging/macos/          Info.plist and bundle metadata
packaging/dmg/            Installer artwork sources and rendered Finder background
packaging/linux/          Desktop entry, installer, and Linux README
packaging/windows/        Windows portable EXE README
Resources/                App icon source, rounded master, PNG, and compiled .icns
scripts/build-app.sh      Assembles Legend.app
scripts/build-dmg.sh      Builds, lays out, signs, verifies, and checksums the DMG
scripts/build-linux.sh    Packages the Linux app, CLI, desktop entry, and icon
scripts/build-windows.ps1 Packages the Windows EXE, CLI, and ZIP
.github/workflows/linux.yml    Ubuntu 22.04 tests, package, and X11 smoke test
.github/workflows/windows.yml  Windows EXE tests, package, and artifact
```

The engine never imports Slint. The UI sends a validated `RecordingPlan` to the
session controller and polls bounded status. The Objective-C shim owns native
surface lifetimes, ScreenCaptureKit callbacks, AVAssetWriter inputs, audio
tracks, and pause timestamp correction. On Linux and Windows the backends own an
FFmpeg child process, audio source selection, progress parsing, and graceful
finalization.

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

Window capture on Linux and Windows records the window's screen rectangle. It
does not follow the window while it moves or resizes, and a window partly
off-screen may be clipped. macOS uses the independent-window filter, which does
follow the window.

## Verified on this machine

Measured on 2026-11-27, macOS 15.8.3, Intel x86_64, 1440×900 @ 60 Hz primary
display, ScreenCaptureKit, H.264 hardware encoder available.

| Case | Result |
|---|---|
| Area, 640×360 at (0,0), 10 FPS, 3 s | 31 frames, 0 dropped, 3.10 s, 180 KB; video track 640×360 @ 10.0 FPS |
| Window (Terminal), 30 FPS, 2 s | 46 frames, 0 dropped, 2.23 s, 0.3 MB; video track 1424×776 @ 20.7 FPS |
| Full display, 720p, 30 FPS, 4 s | 72 frames, 47 dropped, 4.10 s, 0.7 MB; video track 1152×720 @ 17.6 FPS |
| Core/settings/capability/backend tests | 30 passed with `cargo test --workspace` |
| Window + area CLI paths | Exercised end-to-end against the live machine, including native area crop and independent-window capture |
| Custom DMG installer | Built and `hdiutil verify` passed; see the release notes for the current artifact hash |

The display-capture run dropped frames on this machine while the area and window
runs did not; that is reported rather than hidden. These are single-machine
measurements, not universal performance claims. The macOS 12.3 floor, 4K/120
hardware path, and the full test matrix still need coverage.

## Known Linux limitations

- **X11 only.** Wayland portal/PipeWire capture is not implemented. Under a
  Wayland session, XWayland may only expose X11 windows rather than the whole
  screen; do not treat it as native Wayland support.
- Window capture records the window's screen rectangle and does not follow the
  window while it moves. Windows on a display left of the X11 origin or partly
  off-screen are refused rather than captured incorrectly.
- Window listing requires `wmctrl`; screen and area capture do not.
- Hardware encoding (VA-API/NVENC) is not enabled. FFmpeg software encoding is
  used, so the hardware-preferred toggle cannot select hardware yet.
- Pause/resume is implemented with SIGSTOP/SIGCONT and can leave a timestamp gap
  in the MP4.
- The Linux package is built on Ubuntu 22.04 x86_64 and is not a universal
  binary. glibc 2.35 or newer is required.
- No camera, editor, hotkeys, or recovery yet.
- FFmpeg must be installed separately; it is not bundled in the tarball.

## Known Windows limitations

- **FFmpeg is not bundled.** Install it separately or place `ffmpeg.exe` beside
  `Legend-Recorder.exe`; without it the app opens but reports no encoder.
- **No system-audio loopback.** WASAPI loopback is not implemented; the system
  audio toggle is disabled and the CLI rejects `--system-audio`.
- **Pause/resume is disabled.** The Windows UI disables the pause button.
- Software encoding only; VA-API/NVENC/Quick Sync paths are not enabled.
- Primary display only. Area coordinates are relative to the primary display;
  window capture records the window's screen rectangle and does not follow a
  moving window. Custom per-monitor DPI scaling needs more work.
- The EXE is unsigned and has no installer. SmartScreen may warn on first launch.
- Windows CI verifies compilation, tests, packaging, and CLI startup, not a GUI
  recording from an interactive desktop session.

## Current limitations (honest list)

- Camera capture, screenshots, the screenshot editor, global hotkeys, crash
  recovery, and streamed/split recording are not implemented yet.
- MP4 only. No MKV/WebM/MOV selection yet.
- macOS 12.0–12.2 fallback capture is not implemented; this backend requires
  ScreenCaptureKit (12.3).
- Microphone is a separate AAC track in the same MP4; there is no audio-only
  workflow yet.
- Encoder choice is delegated to AVFoundation except in hardware-required mode,
  so the UI cannot always prove whether AVFoundation selected hardware or
  software. The capability probe reports what the machine supports.
- The HUD is always-on-top but is not draggable and has no global show/hide
  hotkey yet.
- Closing the setup window stops an active recording and finalizes its MP4
  before the app exits.
- The UI is intentionally compact and not yet fully keyboard/screen-reader
  accessible; the standard combo boxes and spin boxes are the current baseline.
- Pause/resume is wired through the engine and HUD but was not exercised in the
  automated macOS verification; start/stop and area/window capture were.
- The v0.2 source picker and HUD were compiled and launched, but the new layout
  was not visually reviewed in this session. The recording paths were verified
  through the CLI.
- Ad-hoc code signing only; Developer ID signing, notarization, updates, and a
  final license review are release-time work. The DMG is a local build artifact,
  not a notarized public download.
- The packaged binary is x86_64 in this build. Apple Silicon runs it through
  Rosetta 2; a native arm64/universal build is not produced here.

## Engine tests

```bash
cargo test --workspace
```

`legend-capabilities` has a native integration test that reads the real machine
inventory; it does not prompt for permissions. On Linux CI the test runs without
X11 or a PulseAudio server, which verifies the unavailable paths as well as the
report shape.

## Roadmap

1. Screenshots and a lightweight annotation editor built on the same source
   picker.
2. Global hotkeys and a draggable HUD with start/stop controls.
3. Profile management UI backed by the existing versioned store.
4. Camera capture and picture-in-picture layout.
5. Crash-recovery journaling/checkpoints and fragmented MP4 or MKV output.
6. Native capture adapters to replace the FFmpeg-subprocess paths on Linux and
   Windows, including WASAPI loopback and hardware encoders.
7. macOS 12.0–12.2 compatibility, native arm64/universal builds, Developer ID
   signing, and notarization.