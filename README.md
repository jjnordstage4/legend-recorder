# Legend Screen Recorder

> **Record freely. Run lightly.**

Legend is a local-first, capability-driven screen recorder. This repository is
the **macOS, Linux, and Windows 0.1 vertical slice** of the product plan: a
shared Rust engine, a native ScreenCaptureKit pipeline on macOS, an X11 + FFmpeg
pipeline on Linux, a GDI + FFmpeg pipeline on Windows, capability-aware settings,
a headless CLI, and the compact setup window.

The recorder is free for local use: no account, watermark, recording-time limit,
upload, or paid feature gate is built into this code.

## Status

| Area | State |
|---|---|
| Shared Rust engine and session state machine | Working, with tests |
| Capability-driven validation and profiles | Working, with tests |
| macOS display capture | Working (ScreenCaptureKit) |
| Hardware-first encoding | Working (VideoToolbox via AVFoundation) |
| System audio + microphone tracks | Working on macOS 13+; Linux via PulseAudio/PipeWire |
| Pause / resume with timestamp correction | Implemented; not yet exercised end-to-end |
| Compact Slint setup window | Working |
| Headless CLI | Working on macOS and Linux; Windows CLI ships in the EXE package |
| Linux X11 capture and packaging | Working; Ubuntu 22.04 CI smoke test recorded a real H.264 clip |
| Windows desktop capture and EXE | Implemented (GDI + FFmpeg); built in Windows CI |
| Windows system audio | Not implemented (WASAPI loopback is future work) |
| Windows pause/resume | Disabled in this build |
| Custom DMG installer | Working: branded 800×508 Finder window, green icon/artwork, Applications drop target, custom volume + DMG icons, checksum |
| Window and area capture | Not implemented |
| Floating HUD | Not implemented |
| Camera capture | Not implemented |
| HUD capture exclusion | App's own windows are excluded; HUD not built |
| Wayland portal capture | Not implemented; Linux uses X11 |
| Linux hardware video encoding | Not implemented; FFmpeg software encoding |

The macOS code targets **macOS 12.3+ on Intel and Apple Silicon**. The checked-in
macOS build is x86_64: it runs natively on Intel and under Rosetta 2 on Apple
Silicon. Native arm64 packaging is still release work, as is the macOS 12.0–12.2
CoreGraphics compatibility path. The Windows build targets Windows 10/11 x64
and is an unsigned portable EXE, not an installer.

## What works

- Display enumeration with pixel dimensions, refresh rate, scale, and primary
  display state.
- Legend's own windows are excluded from capture, so the setup window does not
  appear in the recording.
- Encoder discovery by creating VideoToolbox sessions, including a real
  hardware-required probe.
- Microphone enumeration through CoreAudio, system-audio availability, and
  screen/microphone permission reporting.
- H.264 and HEVC recording to MP4, with a derived bitrate unless overridden.
- Hardware-preferred and hardware-required modes. Hardware-required fails
  instead of silently using software.
- Independent system-audio and microphone AAC tracks.
- Settings validated against the current machine before recording:
  permission, display presence, codec availability, hardware support, audio
  availability, frame rate vs. refresh rate, output folder, free space, and
  filename collisions.
- Versioned TOML profiles under
  `~/Library/Application Support/Legend/profiles.toml`; unavailable saved values
  are preserved rather than erased.
- Non-overwriting output names and `{date}`, `{time}`, `{codec}` filename tokens.
- Pause removes paused duration from the media timeline; stop finalizes the MP4
  before the app reports success.

## Build and run

Requirements: macOS 12.3+, the Xcode Command Line Tools (or Xcode), and a Rust
toolchain (tested with 1.98.1).

From this directory:

```bash
export PATH="$HOME/.cargo/bin:$PATH"

# Run the app
cargo run -p legend-desktop

# Inspect the machine
cargo run -p legend-cli -- capabilities

# Record a 10-second 1080p H.264 clip into ~/Movies/Legend
cargo run -p legend-cli -- record --seconds 10 --height 1080 --fps 60

# Record the system audio mix and the built-in microphone
cargo run -p legend-cli -- record --seconds 10 --system-audio \
  --mic "AppleHDAEngineInput:1B,0,1,0:1"

# Build a double-clickable app bundle at dist/Legend.app
scripts/build-app.sh

# Build the branded installer at dist/Legend-Recorder-0.1.0.dmg
scripts/build-dmg.sh
```

### Linux

Linux uses **X11** for screen capture and the system **FFmpeg** binary for
encoding. It needs `ffmpeg` on `PATH`, `pactl` (PulseAudio or PipeWire's pulse
compatibility layer) for audio, and an X11-capable desktop. Wayland portal
capture is not implemented yet.

```bash
# Ubuntu/Debian build dependencies
sudo apt install build-essential pkg-config ffmpeg pulseaudio-utils \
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

Windows uses **FFmpeg gdigrab** for primary-desktop capture and DirectShow for
microphone input. The portable EXE is unsigned and requires FFmpeg with
`gdigrab`/`dshow` support on `PATH` or as `ffmpeg.exe` beside the app. It does
not yet support system-audio loopback or pause/resume; both are reported as
unavailable rather than faked.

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

Run `cargo run -p legend-cli -- help` for all CLI options.

### Permissions

The first time it captures, macOS asks for **Screen Recording** access. Grant it
in *System Settings → Privacy & Security → Screen & System Audio Recording*,
then relaunch. The microphone is requested only when you enable it.

Running an unsigned CLI from a terminal uses the terminal's permission identity.
For a stable Legend-specific identity, build and launch `dist/Legend.app` instead.

The helper commands can trigger the prompts directly:

```bash
cargo run -p legend-cli -- permission screen
cargo run -p legend-cli -- permission microphone
```

## macOS installer

`scripts/build-dmg.sh` builds a release app, stages a custom 800×480 Finder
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

The DMG artwork source lives in `packaging/dmg/background.html`.
`Resources/AppIcon-source.png` is the supplied 1254×1254 raster, and
`Resources/AppIcon-rounded.png` is its transparent, rounded export with the
black outer frame removed. `scripts/make-brand-assets.sh` derives the checked-in
1024 px icon and `.icns` from the rounded export, and renders the Finder
background with headless Chrome. Rendered assets are checked in, so Chrome is
only needed when changing the background. The Finder
layout step needs a logged-in macOS GUI session with Finder automation; it is
not a headless-CI step.

The installer is ad-hoc signed, not Developer ID signed or notarized. A copy
downloaded onto another Mac may need to be opened via **System Settings →
Privacy & Security → Open Anyway**. The bundled app is also x86_64-only in this
build.

## Architecture

```
apps/
  legend-cli/            Headless capability and recording commands
  legend-desktop/        Slint setup/recording window and UI controller
crates/
  legend-core/           Capability model, recording plan, session state machine
  legend-settings/       Typed settings, validation, versioned TOML profiles
  legend-capabilities/   Native report -> shared CapabilitySnapshot (macOS/Linux)
  legend-platform-macos/ Safe Rust wrapper + Objective-C capture shim
  legend-platform-linux/ X11 + FFmpeg + PulseAudio capture backend
  legend-platform-windows/ GDI + FFmpeg capture backend and DirectShow mics
packaging/macos/         Info.plist and bundle metadata
packaging/dmg/           Installer artwork sources and rendered Finder background
packaging/linux/         Desktop entry, installer, and Linux README
packaging/windows/       Windows portable EXE README
Resources/               App icon source, rounded master, PNG, and compiled .icns
scripts/build-app.sh     Assembles Legend.app
scripts/build-dmg.sh     Builds, lays out, signs, verifies, and checksums the DMG
scripts/build-linux.sh   Packages the Linux app, CLI, desktop entry, and icon
scripts/build-windows.ps1 Packages the Windows EXE, CLI, and ZIP
.github/workflows/linux.yml    Ubuntu 22.04 tests, package, and smoke test
.github/workflows/windows.yml  Windows EXE tests, package, and artifact
```

The engine never imports Slint. The UI sends a validated `RecordingPlan` to the
session controller and polls bounded status. The Objective-C shim owns native
surface lifetimes, ScreenCaptureKit callbacks, AVAssetWriter inputs, audio
tracks, and pause timestamp correction. On Linux the backend owns an FFmpeg
child process, PulseAudio source selection, progress parsing, and SIGSTOP-based
pause/resume.

### Capture path

```
ScreenCaptureKit display + optional system audio
        │
        ├── CMSampleBuffer (IOSurface-backed BGRA, host timestamps)
        ▼
AVAssetWriter (MP4)
        ├── video input  → VideoToolbox H.264/HEVC
        ├── system audio → AAC track
        └── microphone   → AAC track
```

Idle screen frames are skipped, so the output is variable frame rate when the
screen is static. The reported FPS is the rate of frames actually appended.
No live preview is rendered by the app, and the app works with its window hidden
behind other windows (closing it stops the app in this milestone).

## Verified on this machine

Measured on 2026-11-27, macOS 15.8.3, Intel x86_64, 1440×900 @ 60 Hz primary
display, ScreenCaptureKit, H.264 hardware encoder available.

| Case | Result |
|---|---|
| Screen only, 720p30, 2 s | 64 frames, 0 dropped, 509 KB; one 1152×720 video track at 29.3 FPS, no audio tracks |
| Screen + system audio + built-in mic, 720p30, 2 s | 57 frames, 2 dropped, 187,520 audio samples, 608 KB; one video track + two AAC tracks (1.99 s and 2.03 s) |
| Slint desktop app | Launched and visually reviewed in setup and recording states; compact recording HUD |
| Core/settings/capability tests | 23 passed (5 core, 11 settings, 1 native inventory, 3 Linux backend, 3 Windows backend) |
| Linux package CI | Ubuntu 22.04: formatting, 20 tests, release package, archive extraction, and a 2 s Xvfb capture; `ffprobe` confirmed H.264 1280×720 |
| Windows EXE CI | Windows Server 2022: formatting, 20 tests, release EXE/ZIP, and a packaged CLI capability probe |
| Capability inventory | 1 display, 3 microphone inputs, H.264 hardware + HEVC software encoders |
| Custom DMG installer | 800×508 window, green artwork, app + Applications target, custom volume + DMG icons, 13 MB; mount and `hdiutil verify` passed |

These are prototype measurements on one machine, not universal performance
claims. The plan's benchmark gate and the 4K/120 hardware path still need to be
exercised on the full test matrix.

## Known Linux limitations (honest list)

- **X11 only.** Wayland portal/PipeWire capture is not implemented. Under a
  Wayland session, XWayland may only expose X11 windows rather than the whole
  screen; do not treat it as native Wayland support.
- Hardware encoding (VA-API/NVENC) is not enabled. FFmpeg software encoding is
  used, so the hardware-preferred toggle cannot select hardware yet.
- Pause/resume is implemented with SIGSTOP/SIGCONT and can leave a timestamp gap
  in the MP4.
- The Linux package is built on Ubuntu 22.04 x86_64 and is not a universal
  binary. glibc 2.35 or newer is required.
- No window picker, area selection, HUD, camera, editor, or hotkeys yet.
- FFmpeg must be installed separately; it is not bundled in the tarball.

## Known Windows limitations (honest list)

- **FFmpeg is not bundled.** Install it separately or place `ffmpeg.exe` beside
  `Legend-Recorder.exe`; without it the app opens but reports no encoder.
- **No system-audio loopback.** WASAPI loopback is not implemented; the system
  audio toggle is disabled and the CLI rejects `--system-audio`.
- **Pause/resume is disabled.** The Windows UI disables the pause button.
- Software encoding only; VA-API/NVENC/Quick Sync paths are not enabled.
- Primary display only; multi-monitor selection, window capture, area capture,
  and custom DPI handling are not implemented.
- The EXE is unsigned and has no installer. SmartScreen may warn on first launch.
- Windows CI verifies compilation, tests, packaging, and CLI startup, not a
  GUI recording from an interactive desktop session.

## Current limitations (honest list)

- Display capture only; Window and Area capture are not implemented.
- MP4 only. No MKV/WebM/MOV selection yet.
- macOS 12.0–12.2 fallback capture is not implemented; this backend requires
  ScreenCaptureKit (12.3).
- Microphone is a separate AAC track in the same MP4; there is no audio-only
  workflow yet.
- Encoder choice is delegated to AVFoundation except in hardware-required mode,
  so the UI cannot always prove whether AVFoundation selected hardware or
  software. The capability probe reports what the machine supports.
- No HUD, global hotkeys, screenshots, editing, camera, or window picker yet.
  Legend's own windows are excluded from capture.
- Closing the Slint window stops the app. A recording should be stopped from the
  recording view first.
- The UI is intentionally compact and not yet fully keyboard/screen-reader
  accessible; the standard combo boxes are the current accessibility baseline.
- Pause/resume is wired through the engine and UI but was not exercised in the
  automated verification; the normal start/stop path was exercised via the CLI.
- The Slint window was visually reviewed in setup and simulated recording
  states, but Start/Stop were not clicked through end-to-end because Screen
  Recording permission is not granted in this session.
- Own-window exclusion is implemented and compiled but was not visually checked
  in captured frames.
- Ad-hoc code signing only; Developer ID signing, notarization, updates, and a
  final license review are release-time work. The DMG is a local build artifact,
  not a notarized public download.
- The packaged binary is x86_64 in this build. Apple Silicon runs it through
  Rosetta 2; a native arm64/universal build is not produced here.

## Engine tests

```bash
cargo test -p legend-core -p legend-settings -p legend-capabilities -p legend-platform-linux -p legend-platform-windows
```

`legend-capabilities` has a native integration test that reads the real machine
inventory; it does not prompt for permissions. On Linux CI the test runs without
X11 or a PulseAudio server, which verifies the unavailable paths as well as the
report shape.

## Roadmap

1. Benchmark Slint/FemtoVG/wgpu vs. the current FemtoVG/OpenGL path and freeze
   the renderer.
2. Add window and area pickers, plus a floating HUD with an explicit capture
   policy (Legend's normal windows are already excluded).
3. Expose the complete advanced settings catalogue and explicit hardware-required
   choice in the UI.
4. Add crash-recovery journaling/checkpoints and fragmented MP4 or MKV output.
5. Implement the macOS 12.0–12.2 compatibility path.
6. Add Wayland portal/PipeWire capture and VA-API hardware encoding to the
   Linux backend.
7. Add WASAPI loopback, hardware encoding, an installer, and code signing to
   the Windows backend.