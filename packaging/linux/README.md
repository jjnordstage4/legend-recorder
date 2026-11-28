# Legend Recorder for Linux

This is the first Linux build of Legend Screen Recorder. It uses **X11** for
screen capture and the system **FFmpeg** binary for encoding, with
**PulseAudio/PipeWire** for system audio and microphone input.

The app is local-first and free: no account, watermark, recording-time limit,
or upload is built in.

## Requirements

- An **X11 session** (or XWayland). Wayland-native portal capture is not
  implemented in this build.
- `ffmpeg` with `libx264` (and `libx265` for HEVC) on `PATH`.
  Install it with your distribution, for example:
  - Debian/Ubuntu: `sudo apt install ffmpeg`
  - Fedora: `sudo dnf install ffmpeg`
- `pactl` from `pulseaudio-utils` for system audio and microphone discovery.
  PipeWire users need the PulseAudio compatibility layer.
- `wmctrl` for the window picker. Screen and area capture work without it.
- A desktop with an OpenGL-capable graphics stack for the Slint window.

The package is built on Ubuntu 22.04 x86_64, so it needs glibc 2.35 or newer.
If your distribution is older, build from source with the same Rust toolchain.

## Install

```bash
tar xzf Legend-Recorder-*-linux-x86_64.tar.gz
cd Legend-Recorder-*-linux-x86_64
./install.sh
```

This installs into `~/.local` by default. Use a different prefix with:

```bash
PREFIX="$HOME/.local" ./install.sh
```

Launch **Legend Recorder** from the application menu, or run:

```bash
legend-recorder
```

The headless CLI is installed as `legend-cli`:

```bash
legend-cli capabilities
legend-cli record --seconds 10 --height 1080 --system-audio
```

## What works

- Full X11 screen capture at the display's native size, with cursor control.
- Window capture through the window's X11 screen rectangle, and area capture in
  display pixels.
- Native, 1080p, and 720p output at 30/60/120 FPS where supported.
- H.264 through FFmpeg `libx264`; HEVC through `libx265` when present.
- System audio and a separate microphone AAC track when PulseAudio/PipeWire
  exposes the devices.
- Pause/resume through process stop/continue, and a finalizing wait before the
  app reports success.
- Per-user settings under `~/.config/legend-recorder/profiles.toml`; recordings
  default to `~/Videos/Legend`.

## Known limitations

- **X11 only.** Wayland portal capture is not implemented. Under a Wayland
  session, XWayland may only see X11 windows rather than the whole screen.
- Hardware encoding (VA-API/NVENC) is not enabled yet; FFmpeg software encoding
  is used. There is no silent hardware claim.
- Pause/resume is best-effort: the encoder process is stopped and continued, so
  a timestamp gap can occur in the MP4.
- Window capture records the window's screen rectangle; it does not follow the
  window while it moves, and partly off-screen windows are refused.
- The app records one MP4 with one video track and optional separate AAC audio
  tracks. There is no editor, camera, screenshot editor, or hotkey support yet.
- This package was built on Ubuntu 22.04 and is not a universal Linux binary.
  It is not signed through a distribution repository.

## Build from source

On Ubuntu 22.04 or a similar X11-capable distribution:

```bash
sudo apt install build-essential pkg-config ffmpeg pulseaudio-utils \
  libx11-dev libxcursor-dev libxi-dev libxrandr-dev libxinerama-dev \
  libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev libgl1-mesa-dev \
  libfontconfig1-dev libfreetype6-dev
export PATH="$HOME/.cargo/bin:$PATH"
scripts/build-linux.sh
```

The package is written to `dist/Legend-Recorder-<version>-linux-x86_64.tar.gz`
with a `.sha256` checksum beside it.