# Legend Recorder for Windows

This is the first Windows build of Legend Screen Recorder. It uses **FFmpeg
gdigrab** for desktop capture and **DirectShow** for microphone input. It is a
portable, unsigned EXE build: there is no installer, service, account, upload,
watermark, or recording-time limit.

## Requirements

- Windows 10 or Windows 11, x86_64.
- **FFmpeg** with `libx264` (and optionally `libx265`) available on `PATH`, or
  `ffmpeg.exe` placed beside `Legend-Recorder.exe`.
  - Install with `winget install Gyan.FFmpeg`, or download the "release full"
    build from <https://www.gyan.dev/ffmpeg/builds/> and add its `bin` folder to
    `PATH`.
  - The build must include `gdigrab` and `dshow`.
- PowerShell 5.1 or newer (included with Windows) for primary-display
  measurement. No admin rights are required.

## Run

```text
Legend-Recorder.exe
```

The app opens its setup window. The EXE is unsigned, so Windows SmartScreen can
show an "unrecognized app" warning; choose **More info → Run anyway** only if you
built or downloaded this artifact yourself.

The headless CLI is in the ZIP:

```text
legend-cli.exe capabilities
legend-cli.exe record --seconds 10 --height 1080 --fps 60
```

Recordings default to `%USERPROFILE%\Videos\Legend`, and profiles live at
`%APPDATA%\Legend\profiles.toml`.

## What works

- Primary-desktop capture through FFmpeg `gdigrab`, with cursor control.
- Native, 1080p, and 720p output at 30/60 FPS where the FFmpeg build supports it.
- H.264 through `libx264`; HEVC through `libx265` when the FFmpeg build includes
  it. Encoding is software-only in this build.
- Optional microphone capture through a DirectShow device, as a separate AAC
  track.
- Graceful stop that waits for FFmpeg to finish the MP4.
- Capability checks that report missing FFmpeg, encoders, display bounds, and
  microphone devices instead of silently pretending they work.

## Known limitations

- **FFmpeg is not bundled.** Without it the app is a setup shell and reports no
  encoder. The EXE cannot record by itself yet.
- **No system-audio loopback.** WASAPI loopback is not implemented; the system
  audio toggle is disabled and the capability is reported unavailable. Use a
  microphone or record system audio on macOS/Linux for now.
- **Pause/resume is disabled.** The Windows first build does not suspend FFmpeg;
  the pause button is disabled.
- **Software encoding only.** VA-API/NVENC/Quick Sync paths are not enabled.
- **Primary display only.** Multi-monitor selection, window capture, and area
  capture are not implemented. Display measurement uses PowerShell and can be
  affected by custom DPI scaling.
- No editor, camera, HUD, screenshots, hotkeys, or installer yet.
- The EXE is unsigned. A public release needs a code-signing certificate and
  SmartScreen reputation.
- The GitHub Actions Windows build verifies compilation, tests, packaging, and
  CLI startup. It does **not** claim a runtime desktop-capture result on a CI
  runner without an interactive desktop.

## Build from source

On Windows with Rust 1.98.1, the Visual Studio C++ build tools, and Git Bash or
PowerShell:

```powershell
cargo test -p legend-core -p legend-settings -p legend-capabilities -p legend-platform-windows
./scripts/build-windows.ps1
```

Outputs:

- `dist/Legend-Recorder-0.1.0-windows-x86_64.exe`
- `dist/Legend-Recorder-0.1.0-windows-x86_64.zip`
- SHA-256 files beside them

The ZIP contains the GUI EXE, CLI, and this README. The standalone EXE still
requires FFmpeg as described above.