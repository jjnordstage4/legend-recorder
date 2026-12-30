# Legend Screen Recorder

> **Record freely. Run lightly.**

Legend is a local-first, capability-driven screen recorder for macOS. Version 0.1
is the first public release: record an entire display, a single window, or a
precise rectangular area, with system audio and a microphone, from a compact
desktop UI or the headless CLI.

The recorder is free for local use: no account, watermark, recording-time limit,
upload, or paid feature gate is built into this code.

## Live streaming (Legend Live, unreleased)

Legend Live adds opt-in live broadcasting from the same capture session. On
the Capture page, **Record** saves the local file only, **Stream** publishes
only (no file is saved), and **Both** saves the local MP4 and publishes H.264
video with an AAC-LC 48 kHz stereo audio track over RTMP or RTMPS at the same
time. It is on `main` after
the 0.1.0 release, available in the desktop app on the **Stream** page and in
`legend-cli record --rtmp`; it is not in the 0.1.0 DMG yet.

- One capture pass feeds the unchanged AVFoundation MP4 writer, a separate
  VideoToolbox H.264 live encoder, and native audio paths. Live video has its
  own capped target so the MP4 keeps full recording quality: **Recommended**
  (720p at up to 30 FPS, automatic bitrate), **YouTube** (1080p30), **Instagram**
  (720p30, 3.5 Mbps), **TikTok** (720p30, 3.0 Mbps), or **Custom** (720p/1080p/
  match recording, 15–60 FPS, optional manual bitrate). Live audio mixes the
  enabled system audio and microphone inputs into one AAC-LC program track
  (32–320 kbps, default 128). With no recording audio enabled, the live stream
  is video only. A live failure never stops local recording.
- The live encoder scales to the live target on its own utility-priority
  serial queue, keeps only the newest frame, gates frames to the live FPS cap
  before retaining them, and allows at most 2 in-flight VideoToolbox frames. A
  scaling or encoding call never blocks the capture callback or MP4 writer.
  Live audio resampling, mixing, and AAC encoding run off the capture audio
  callbacks on a utility-priority queue. Runtime cap changes refresh the
  encoder's keyframe interval, so keyframes keep the configured spacing.
- Adaptive bitrate is on by default: when the send queue, a video drop, or a
  slow send shows congestion, the live video bitrate steps down 25% (never
  below a safe floor); after 10 seconds of healthy sending it steps up 12.5%
  toward the target. The switch on the Stream page can keep a fixed bitrate
  instead. The MP4 is never affected.
- A Rust load governor keeps livestreaming polite on a busy Mac. It samples
  local CPU use from Mach tick counters (on this Mac only; never logged or
  sent). When CPU stays at 80% or more for 1 s, or the live path drops video or
  stalls a send, it lowers the live frame-rate cap by 20%, at most once every
  1.5 s, down to `max(15, cap/2)`. After 8 s at or below 60% CPU it raises the
  cap by 25% toward the configured live cap. Only the live encoder changes;
  the MP4 keeps its settings. The same switch (`--no-adaptive-bitrate` on the
  CLI) turns this and adaptive bitrate off.
- RTMP and RTMPS with certificate and host name validation (rustls with the
  webpki root store). There is no option to disable verification.
- Bounded media queue (2 MB, 1.2 s, 120 units). Each RTMP message is sent as one
  write with a 3 s write timeout and a 128 KiB socket send-buffer request;
  server control messages are polled between sends without blocking the media
  flow. Video congestion discards queued video and waits for a new keyframe;
  audio keeps flowing while video waits for a keyframe, and drops oldest
  packets only if audio alone exceeds the limits and reports dropped audio.
  The stream never silently changes resolution, and only the live frame-rate
  cap changes under load.
- Automatic reconnect with exponential backoff and jitter, a retry budget, one
  publisher at a time, and a fresh AVC sequence header + IDR keyframe + AAC
  sequence header on every connection. After a published session drops there
  is a 2 s minimum wait so the service can release the old stream; duplicate
  publisher rejections are retried briefly after a successful publish.
  Rejected keys, bad certificates, and protocol errors stop instead of
  retrying forever.
- In the desktop app the stream key is stored in the macOS login Keychain
  (per profile) when recording starts and is never written to `profiles.toml`.
  The Stream page has live **Service** buttons (YouTube, Twitch, Facebook,
  Custom) that fill the server address, a quality preset, custom live size/FPS
  fields, show/hide key switch, Forget key (also removes items saved by an older
  build, which macOS refuses to delete through the normal API), Test server
  (DNS/TCP and RTMPS TLS check without sending the key or media), automatic
  video bitrate or manual Mbps, AAC bitrate, a 1–10 s keyframe interval,
  adaptive bitrate, an auto-reconnect switch, and a Stop live stream button
  while recording. Live preferences (profile schema 6) are saved in the
  versioned profile store.
  Keys are redacted from status, logs, and errors. There is no Legend account,
  relay, or telemetry.
- Low-impact mode on the **Guard** page (Capture profile: Balanced or Low
  impact) trades the constant frame rate
  for a lighter footprint: Legend records frames only when the screen changes,
  uses utility-priority capture queues, keeps a shorter capture queue, and
  asks macOS for background-friendly activity scheduling. Balanced mode keeps
  the constant-frame-rate pacer. Neither mode changes the selected resolution,
  frame rate cap, or codec.
- The native layer uses Swift (`LegendNative.swift`) for Keychain access and
  for macOS power, thermal, Low Power Mode, display refresh, and recording
  activity APIs, alongside the Objective-C ScreenCaptureKit/VideoToolbox shim.
  The live encoder hands VideoToolbox's block buffer to the tap without an
  extra payload copy when it is contiguous. `scripts/build-app.sh` now builds
  the release (thin LTO, stripped) app bundle by default.
- The CLI takes the key in the destination URL (`--rtmp`), where it can appear
  in shell history or the process list. Live preset and custom target flags are
  `--rtmp-preset`, `--rtmp-resolution`, `--rtmp-fps`, `--rtmp-bitrate`, and
  `--no-adaptive-bitrate`. See [`docs/LIVE.md`](docs/LIVE.md) for the exact
  scope, test evidence, and open work (SRT, WHIP/WebRTC, non-macOS platforms,
  public-ingest tests).

## Compact window, Frame Guard, new UI, and new tools (unreleased)

After the 0.1.0 release, `main` also has a smaller, faster desktop shell, a
system-load guard, and a new interface round:

- **288×384 setup window** (288×412 with the title bar). The current interface
  ("Legend Deck") follows the macOS light/dark appearance and uses a cool blue
  accent, light pages, and a **dark bottom icon dock** in both themes. Eight
  tabs: **Capture, Audio, Video, Stream, Output, Guard, Tools, System**. A slim
  header holds the app icon, name, Ready/Setup needed status, and Refresh;
  while recording it shows the state and timer. A bottom action bar holds the
  preflight summary and the main start button; while recording, Pause/Resume
  and Stop take its place and the dock hides. Pages are flat and full-bleed,
  with soft-accent segmented controls, line icons, quick video preset tiles
  (**720p30, 1080p60, 1440p60, 4K60**), and custom compact number steppers with
  typed input and step arrows. **Stream** holds all live controls; **Tools**
  holds screenshots, storage, and diagnostics; **System** holds the App
  switches (keep on top, open video and Show in Finder when finished),
  permissions, updates, maximum-quality shortcut, hotkeys, and About
  (`AboutSlint` and credits). The recording dashboard shows the timer, Frame
  Guard strip, live status with Stop live stream (or Stop stream in Stream
  mode), a 2×2 FPS/Frames/Dropped/Skipped sheet, and Pause/Stop; it scrolls.
  **There is no floating HUD window**: the main window is the only Legend
  window and shows the recording state, timer, live status, and controls.
- **Session modes (Record, Stream, Both)** on the Capture page choose what the
  main button does. **Record** saves a file only and ignores live settings;
  **Stream** publishes live only, saves no file, validates the live settings
  instead of the output file, has no Pause, and uses **Stop stream** in the
  dashboard and **Go live** in the action bar; **Both** records and streams at
  the same time (**Record + live**). Choosing Stream or Both turns **Live
  streaming** (Stream page) on; turning it off returns the session to Record.
  If the live stream fails permanently in Stream mode, the session stops and
  shows the reason. Auto-stop applies to all three modes.
- **More settings**: **Start delay** on the Capture page (Off, 3, 5, or 10 s;
  Cancel during the countdown; hotkeys and the button both wait); **Hide Legend
  windows** on the Capture page (keeps the Legend window out of display
  captures; replaces the HUD switches); a **keyframe interval** for the
  recording file on the Video page (1–10 s, default 2, sent to AVFoundation as
  `AVVideoMaxKeyFrameIntervalKey` with FPS × seconds); **Copy path when saved**
  on the Output page; and live **Service** buttons (YouTube, Twitch, Facebook,
  Custom) that fill the server address.
- **Tools tab**: **Take screenshot** saves a PNG of the current source (display,
  window, or area) to the output folder and **Show screenshot in Finder**
  reveals it; **Storage** shows free space at the output folder; **Copy
  diagnostics** puts app, macOS, Mac model, CPU cores, profile, mode, source,
  displays, codecs, live on/off, output folder, and profile path on the
  clipboard (no stream key or recording data).
- **New audio and video controls**: AAC bitrate buttons (**96 / 128 / 192 /
  256 kbps**, bounds 64–320; CLI `--audio-bitrate KBPS`) apply to each recorded
  track. The codec list adds **ProRes 422 LT, ProRes 422, ProRes 422 HQ, and
  ProRes 4444**: constant quality, saved as QuickTime `.mov`, with the bitrate
  section hidden and a preflight note; CLI `--codec prores-lt`, `prores`,
  `prores-hq`, or `prores4444`; `legend-cli inspect` reads ProRes tracks. The
  Output page lists up to four **Recent recordings** from the save folder;
  select one to open it. Profile schema is now 6 (v5 added the AAC bitrate
  and ProRes; v6 adds session mode, start delay, recording keyframe interval,
  excluded Legend windows, and Copy path when saved).
- **Still-true compact features**: **Copy path** on the last-recording card,
  Frame Guard, global hotkeys, the auto-stop timer, the pinned window, and the
  faster idle loop below. Earlier rounds used a light minimal layout with a green accent
  (Capture, Audio, Video, Output, Guard tabs and a Settings gear); that design
  was replaced in this round.
- **Frame Guard** (Guard tab, on by default): lowers the capture frame-rate cap
  in steps while the Mac is under load, so recording does not starve other apps
  of CPU or GPU time. A new C probe in `crates/legend-sysguard` reads aggregate
  CPU busy ticks (Mach), GPU utilization via IOKit `PerformanceStatistics`
  (`IOAccelerator` / `AGXAccelerator`), and memory use; the existing Swift
  helper adds thermal state and Low Power Mode. When CPU or GPU stays at 80%
  or more for 1.5 s, thermal pressure is serious/critical, or Low Power Mode
  is on, the capture FPS cap steps down 25% (at most once every 2 s) to no
  less than `max(5, round(target/3))`. After 6 s at or below 55% CPU and GPU,
  nominal/fair thermal, and no Low Power Mode, it steps back up by ×1.34
  toward the requested FPS. The change goes through the native
  `legend_recorder_set_capture_fps` (stream `minimumFrameInterval`, pacer, and
  frame gate), never the MP4 timeline. The dashboard and Guard tab show a
  "Frame Guard yielding" strip while the cap is reduced. The Guard tab also
  explains the policy, shows CPU/GPU/RAM/thermal gauges, and lets you turn the
  guard off.
- **Global hotkeys** (Carbon `RegisterEventHotKey`, work while another app is
  focused): **⌥⌘R** starts or stops recording or streaming and **⌥⌘P** pauses
  or resumes a recording.
  The key handler only sets an atomic flag; the UI timer runs the same
  validated start/stop paths as the buttons.
- **Auto-stop timer** (**Output**): stop and finalize a recording after 1–1440
  minutes; 0 turns it off. The completion notice says that auto-stop ended the
  recording.
- **Pin window** (**Settings**): keep the small setup window above other
  windows.
- **Faster idle loop and lighter probes**: when no recording is active and the
  session state has not changed, the desktop timer skips `session.poll()` and
  UI writes. CPU and memory meters refresh every 2 s while idle (twice a second
  while recording). The C probe resolves the host port, memory constants, and
  IOKit accelerator services once; `LoadSampler` reuses a GPU driver reading
  for up to 1 s because that property read costs about 190–460 µs while CPU
  and memory cost about 3 µs. The Swift thermal/Low Power probe (JSON) runs
  once a second while recording and every 5 s while idle, and its status line
  is cached. Meter strings and live time/FPS/frame strings are rebuilt only
  when a value changes, so the idle path does no string formatting. The
  release profile uses `panic = "abort"`. The Slint dependency enables only
  the winit backend, femtovg renderer, accessibility, and std/compat
  features, so the unused software renderer and system tray are not built.
- **Live load governor uses CPU and GPU**: `legend-live` now samples through
  `legend-sysguard::LoadSampler`, and the busy fraction is the higher of CPU
  and GPU load. The live status line also shows GPU load.
- **Languages**: Rust, Slint, Objective-C, Swift, C (the new load probe), Python
  (`scripts/doctor.py`), and shell. `python3 scripts/doctor.py` checks the
  toolchain, counts source languages, and inspects `dist/Legend.app` (version,
  size, architecture, signature).

## What's new in 0.1

- **In-app updates.** Legend asks GitHub for the latest release at launch (or
  on demand in Settings), shows the release notes, downloads the DMG only when
  asked, verifies its SHA-256, and opens the installer. Automatic checks can be
  turned off.
- **A light, clean interface.** A compact header with a status line, underline
  tabs (Capture, Audio, Video, Output, About), grouped white panels with
  hairline borders, and a fixed footer with the preflight summary and Start
  button. The interface is light only; the dark mode switch was removed.
- **A 460×740 setup window** and a light 360×72 recording HUD that shows
  elapsed time, state, FPS, frame count, dropped frames, and skipped frames
  alongside pause/resume and stop.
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
- **Native interface pass.** System surfaces, a segmented source picker,
  30/60/120 FPS presets, accessible labels, and a title bar that stays light
  even when the system uses dark mode.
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
| 288×384 Slint setup window | Working; current "Legend Deck" design with a dark bottom icon dock, eight tabs (Capture, Audio, Video, Stream, Output, Guard, Tools, System), light/dark system theme, blue accent, quick preset tiles, custom steppers, session modes (Record / Stream / Both), start delay, recording keyframe interval, Hide Legend windows, Copy path when saved, live Service buttons, and a Tools page (screenshot, storage, diagnostics); checked on the debug build in screenshots and pointer clicks (see the verification table) |
| Video codecs | H.264 (GPU hardware encoder when present), HEVC (CPU software), and ProRes 422 LT / 422 / 422 HQ / 4444 (constant quality, QuickTime .mov); AV1 stays in the enum but is not offered unless the probe reports an encoder |
| Floating HUD window | Removed: there is no separate recording HUD window. The main window shows the state, timer, live status, and Pause/Stop (or Stop stream). Verified in debug runs that only one Legend window exists while recording, including while live |
| Frame Guard (C + Rust sysguard) | Implemented: C CPU/GPU/memory probe, thermal and Low Power inputs, step-down/restore policy with unit tests; in a debug-build recording under 4-core CPU stress the capture cap stepped 60 → 20 FPS at 87% CPU and recovered 20 → 27 FPS after calm; GPU readings still depend on IOKit utilization keys |
| Global hotkeys (⌥⌘R, ⌥⌘P), auto-stop timer, pinned window | ⌥⌘R start/stop, ⌥⌘P pause/resume, and the 1-minute auto-stop were exercised by hand on the debug build; registration is unit-tested; the pinned-window toggle was not rechecked this round |
| In-app update check | Working: GitHub release check, release notes, verified DMG download |
| Live streaming (RTMP/RTMPS, H.264 + AAC, presets, adaptive bitrate, GPU-aware load governor) | Unreleased: desktop Stream page and CLI; the debug desktop build ran Stream-only, Both, and Record sessions against a local RTMP ingest, the live Service buttons, reconnect-off failure auto-stop of Stream mode, Keychain save/reuse, and Copy path; a public ingest, RTMPS from the desktop page, and release-build live audio were not tested this round |
| Low-impact performance mode + Swift native layer | Working: variable-frame-rate low-impact capture, background-friendly scheduling, Swift Keychain/power APIs; tests pass |
| Headless CLI | Working on macOS |
| Custom DMG installer | Working: branded 800×508 Finder window, app + Applications target, custom icons, checksum |
| macOS CI (Intel + Apple Silicon) | Workflow added in this audit and YAML-validated locally; not executed on GitHub here, and it does not exercise TCC recording |
| Camera, editor, crash recovery | Not implemented yet. PNG screenshots of the current source and diagnostics are on the Tools tab; the debug build saved a full-display PNG (1440×900) and copied diagnostics without the stream key |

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
- Legend's own window is excluded from display/area capture by default. The
  **Hide Legend windows** switch on the Capture page controls this; window
  capture records only the chosen window.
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
- H.264 and HEVC recording to MP4, plus ProRes 422 LT / 422 / 422 HQ / 4444
  recording to QuickTime `.mov` at constant quality. H.264 and HEVC use a
  screen-tuned bitrate derived from resolution, frame rate, and codec unless
  overridden; automatic bitrate rises to 600 Mbps, so 8K output is not starved
  by the old 120 Mbps ceiling.
- Optional manual bitrate (1–600 Mbps) and an include-cursor switch.
- Hardware-preferred and hardware-required modes. Hardware-required fails
  instead of silently using software.
- Independent system-audio and microphone AAC tracks, with an AAC bitrate
  choice (96 / 128 / 192 / 256 kbps on the Audio page; bounds 64–320; CLI
  `--audio-bitrate KBPS`).
- A compact 288×384 layout (288×412 with the title bar): a header with icon,
  name, Ready/Setup needed status, and Refresh (state and timer while
  recording); light pages that follow the macOS light/dark appearance; a cool
  blue accent; and a dark bottom icon dock with eight tabs (Capture, Audio,
  Video, Stream, Output, Guard, Tools, System). A bottom action bar holds the
  preflight summary and the main button (**Record**, **Go live**, or **Record +
  live**, and **Cancel** during a start delay); while recording, Pause/Resume
  and Stop replace it and the dock hides. The dashboard shows the timer, live
  status, a Frame Guard strip when the guard is yielding,
  FPS/frames/dropped/skipped cells, Stop live stream (or Stop stream in Stream
  mode), and Pause/Stop; it scrolls when the content is taller than the window.
  There is no separate floating HUD window.
- **Session modes** on Capture: **Record**, **Stream**, or **Both**. Stream mode
  publishes live only, saves no file, shows "Stream only. No file is saved.",
  disables Pause, and stops the session if the stream fails for good. Choosing
  Stream or Both turns live streaming on; turning live off returns to Record.
- **Start delay** (Capture: Off / 3 / 5 / 10 s) waits before capture starts and
  shows a Cancel button; **Hide Legend windows** keeps the Legend window out of
  display captures; **Keyframe interval** (Video: 1–10 s) sets the recording
  file keyframe spacing; **Copy path when saved** (Output) puts the finished
  file path on the clipboard.
- **Tools page**: **Take screenshot** saves a PNG of the current source to the
  output folder, **Show screenshot in Finder** reveals it, **Storage** shows
  free space at the output folder, and **Copy diagnostics** copies a plain-text
  system and app report (no stream key) to the clipboard.
- A System page with the App switches (keep on top, open video when finished,
  Show in Finder), permission status and Repair/Relaunch actions, updates, a
  one-click maximum-quality setup, hotkeys, and an About section with
  `AboutSlint`.
- **Quick presets, recent files, and clipboard:** Video shows 720p30, 1080p60,
  1440p60, and 4K60 preset tiles; the Output page lists up to four recent
  recordings from the save folder and the last-recording card has **Copy path**
  on the file title row above **Open video** and **Show in Finder**.
- **Frame Guard** (Guard tab, on by default) watches CPU load, GPU utilization,
  memory, thermal state, and Low Power Mode. It steps the capture FPS cap down
  by 25% while CPU or GPU stays at 80% or more, the Mac is under serious or
  critical thermal pressure, or Low Power Mode is on, with a floor of
  `max(5, round(target/3))` and at least 2 s between steps. After 6 s calm it
  steps back up by ×1.34 toward the requested FPS. The Guard tab shows gauges,
  the current policy, live readings, and an on/off switch. The live load
  governor uses the higher of CPU and GPU load.
- **Global hotkeys:** ⌥⌘R starts or stops recording and ⌥⌘P pauses or resumes,
  from any app. No Accessibility permission is needed (Carbon hotkeys).
- **Auto-stop:** Output → Auto-stop sets a 1–1440 minute limit (0 is off).
  The recording stops and finalizes at the limit and the notice says so.
- **Pin window:** System → Keep Legend on top keeps the compact window above
  other windows.
- **Python doctor:** `python3 scripts/doctor.py` reports the host, toolchain,
  source languages and line counts, and the release bundle size, architecture,
  and signature status.
- A System → Updates section that checks GitHub at launch or on demand, shows
  release notes, and downloads the DMG only on request. Automatic checks can be
  turned off; downloads are checked against the published SHA-256 before the
  installer opens.
- **Live streaming (unreleased):** the desktop **Stream** page can record and
  publish at once (Both), publish without saving a file (Stream), or record
  only (Record); `legend-cli record --rtmp URL` records the MP4 and publishes
  H.264 video plus a mixed AAC-LC 48 kHz stereo program track over RTMP or RTMPS,
  with platform presets or a custom live size/FPS/bitrate, adaptive bitrate,
  keyframe interval, reconnect control, and a Stop live stream action. Live
  encoding runs on a utility-priority queue with at most 2 in-flight frames
  and its own capped target. A load governor lowers the live frame-rate cap
  when the Mac is busy or the stream falls behind, then restores it after the
  load clears; the MP4 is never changed. It reconnects with bounded backoff,
  keeps recording locally when the stream fails, saves desktop stream keys in
  the macOS Keychain, and never logs the key. SRT, WHIP/WebRTC, and non-macOS
  platforms are not implemented yet.
- Settings validated against the current machine before recording: permission,
  display presence, source window/area validity, codec availability, hardware
  support, audio availability, frame rate vs. refresh rate, output folder, free
  space, and filename collisions.
- Versioned TOML profiles under
  `~/Library/Application Support/Legend/profiles.toml`; unavailable saved values
  are preserved rather than erased.
- Editable output folder and filename template on the Output page, with
  non-overwriting output names. The default source-aware name uses `{source}`,
  `{date}`, and `{time}`; `{app}`, `{window}`, `{display}`, and `{codec}` are
  also available. Existing profiles using the old `Recording_…` default are
  migrated automatically.
- When a recording completes, the finished file opens in the default player
  and Finder reveals the file and its folder. Both actions can be turned off on
  the System page.
- Pause removes paused duration from the media timeline; stop finalizes the MP4
  before the app reports success. If the encoder falls behind real time, the
  writer session is ended at the frozen wall-clock time, so the MP4 duration
  still covers the whole recording instead of stopping at the last encoded
  frame.
- **Low-impact mode** (Guard page) skips the duplicate-frame pacer and appends
  only frames ScreenCaptureKit reports when the screen changes, so a static
  screen does almost no encode work. The MP4 and stream then use a variable
  frame rate; Balanced keeps the steady cadence described below.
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

# Live test: start a local ingest server in one terminal...
cargo run -p legend-live --example rtmp_ingest -- \
  --port 19350 --out /tmp/legend-ingest.flv --seconds 30

# ...then record 10 s and publish H.264 + AAC audio at the same time
cargo run -p legend-cli -- record --seconds 10 --height 720 --fps 30 \
  --bitrate 4 --system-audio --rtmp-audio-bitrate 128 \
  --rtmp rtmp://127.0.0.1:19350/live/test --out /tmp/clip.mp4

# Publish to a real RTMP/RTMPS ingest. Live defaults to Recommended (720p30,
# automatic bitrate); --rtmp-preset youtube|instagram|tiktok|custom changes it.
# --rtmp-resolution 720p|1080p|source, --rtmp-fps 15-60, and
# --rtmp-bitrate MBPS (override) apply to the stream; --no-adaptive-bitrate
# keeps it fixed. The MP4 keeps the recording flags above.
cargo run -p legend-cli -- record --seconds 30 --height 1080 --fps 60 \
  --rtmp-preset youtube --system-audio --rtmp-audio-bitrate 128 \
  --rtmp "rtmps://ingest.example.com:443/live/YOUR_STREAM_KEY"

# Record ProRes 422 HQ to a QuickTime .mov with 192 kbps AAC audio
cargo run -p legend-cli -- record --seconds 10 --height 1080 --fps 60 \
  --codec prores-hq --audio-bitrate 192 --out /tmp/clip-prores.mov

# Verify a finished MP4 or MOV file's duration, video codec, size, and audio
cargo run -p legend-cli -- inspect ~/Movies/Legend/Recording.mp4

# Build a double-clickable release app bundle at dist/Legend.app
# (use scripts/build-app.sh debug for an unoptimized build)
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
the settings pane. **Settings** re-requests the permission and opens the pane;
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
with headless Chrome. Rendered assets are checked in, so Chrome is only needed
when regenerating the Finder artwork. Building the app uses the Swift compiler
from the Xcode Command Line Tools for the native helper (`LegendNative.swift`);
the first build warms a Swift module cache under `target/`. The Finder layout
step needs a logged-in macOS GUI session with Finder automation; it is not a
headless-CI step.

The installer is ad-hoc signed, not Developer ID signed or notarized. A copy
downloaded onto another Mac may need to be opened via **System Settings →
Privacy & Security → Open Anyway**. The bundled app is x86_64 in this build.
`build-app.sh` fails if code signing or verification fails; `build-dmg.sh`
preserves that signature instead of silently re-signing the staged copy ad hoc.

## Licensing and privacy

Legend's own Rust source is offered under **MIT OR Apache-2.0**
(`LICENSE-MIT`, `LICENSE-APACHE`). The desktop UI depends on **Slint**, which is
tri-licensed under GPL-3.0, the Slint Royalty-free 2.0 license, or a commercial
license. The shipped binary therefore is not simply MIT/Apache; the About
section on the System page displays Slint's required `AboutSlint` credit and the
repository includes the relevant texts under `LICENSES/`. See `LICENSING.md` and
`THIRD_PARTY_NOTICES.md` before redistributing.

`PRIVACY.md` documents the data flow: screen pixels and optional audio are
written to the chosen local MP4, settings live under
`~/Library/Application Support/Legend`, and there is no telemetry, account, or
Legend-operated server. Network activity is limited to the optional update
check to `api.github.com` and, when the user starts a live stream, the direct
RTMP/RTMPS connection to the destination the user supplies. The stream key is
not written to profiles, logs, or status output; the desktop app keeps it in
the macOS Keychain, while the CLI takes it as a command-line argument.

## Architecture

```
apps/
  legend-cli/             Headless capability and recording commands
  legend-desktop/         Slint setup window and recording view
crates/
  legend-core/            Capability model, capture source, recording plan, session state machine
  legend-settings/        Typed settings, validation, versioned TOML profiles
  legend-capabilities/    Native report -> shared CapabilitySnapshot
  legend-platform-macos/  Safe Rust wrapper + Objective-C capture shim + Swift Keychain/power helper
  legend-update/          GitHub release check, version compare, verified DMG download
  legend-live/            RTMP/RTMPS client, FLV tags, bounded queue, reconnect session, test ingest server
  legend-signin/          OAuth sign-in for YouTube, Twitch, Facebook/Instagram, TikTok + key lookup
  legend-sysguard/        C probe (Mach CPU ticks, IOKit GPU use, memory) + Rust LoadSampler and FrameGuard
packaging/macos/          Info.plist and bundle metadata
packaging/dmg/            Installer artwork sources and rendered Finder background
Resources/                App icon source, rounded master, PNG, and compiled .icns
scripts/build-app.sh      Assembles Legend.app
scripts/build-dmg.sh      Builds, lays out, signs, verifies, and checksums the DMG
scripts/doctor.py         Python stdlib report: host, toolchain, languages, bundle, signature
.github/workflows/macos.yml    Intel + Apple Silicon tests, bundle build, metadata, and signature
LICENSING.md               App and Slint licensing status
PRIVACY.md                 Verified local data-handling description
THIRD_PARTY_NOTICES.md     Generated dependency notices
LICENSES/                  Slint and Inter license texts
```

The engine never imports Slint. The UI sends a validated `RecordingPlan` to the
session controller and polls bounded status. The Objective-C shim owns native
surface lifetimes, ScreenCaptureKit callbacks, AVAssetWriter inputs, audio
tracks, low-impact scheduling, and pause timestamp correction. The Swift helper
(`shim/LegendNative.swift`) owns Keychain access and the ProcessInfo/CoreGraphics
power, thermal, display refresh, and recording-activity APIs. When live
streaming is enabled, the shim also owns a second VideoToolbox H.264 encoder
and the live AAC mixer/encoder whose output goes to a non-blocking Rust tap;
`legend-live` owns the network connection, queue, and reconnect loop. A live
failure cannot reach the MP4 writer. The desktop controller reads the stream
key from the login Keychain and wires the live session; the CLI takes the key
in `--rtmp`.

### Capture path

```
ScreenCaptureKit display/window/area + optional system audio
        │
        ├── CMSampleBuffer (IOSurface-backed BGRA, host timestamps)
        │     └── image-less samples reuse the last complete frame
        ▼
   ┌───────────────────────────────────────────────┐
   │                                               │
   ▼                                               ▼
AVAssetWriter (MP4)                       LegendStreamEncoder (live, H.264)
   ├── video input  → VideoToolbox H.264/HEVC        │  non-blocking tap
   ├── system audio → AAC track                      │
   └── microphone   → AAC track                      │
                                                      ▼
system audio + microphone ──► LegendStreamAudio → StreamTap (bounded)
   (same callbacks)      mix → AAC-LC 48 kHz stereo    │
                                                       ▼
                                            legend-live: bounded queue
                                              → RTMP/RTMPS publisher
                                              → reconnect controller
```

### Live streaming (`legend-live`)

- `legend-cli record --rtmp URL` and the desktop **Stream** page configure the
  native live encoders before the session starts, then start a `LiveSession`
  beside the recorder. In Stream mode the native recorder runs with no file
  writer (`record_to_file = false`); in Both and Record modes it writes the MP4
  as before. The Stream page also tests the server, manages the saved key,
  fills the server address from the Service buttons, controls bitrates,
  keyframe interval, and reconnect, and can stop the live stream while
  recording continues.
- Live audio mixes the enabled system audio and microphone inputs into one
  AAC-LC 48 kHz stereo track (32–320 kbps, default 128 kbps; CLI
  `--rtmp-audio-bitrate KBPS`), sent as an AAC sequence header plus raw frames.
  It follows the recording's audio switches: no audio inputs means no live audio.
- RTMP/RTMPS is implemented in Rust with rustls certificate and host name
  validation; the stream key is redacted from every status and error message.
  The desktop app stores the key in the macOS Keychain (service
  `so.legend.recorder.live`, account `live-stream-key:<profile>`); the CLI
  passes it in `--rtmp`. Saved live preferences live in the schema-6 profile
  store, without the key.
- Each publish connection sends the AVC sequence header and an IDR keyframe
  first, sends the AAC sequence header before audio frames, restarts timestamps
  at zero, and requests a keyframe from VideoToolbox. Reconnects drop the old
  connection before opening a new one.
- Queues are bounded by bytes, media duration, and item count. Overflow drops
  queued video as a whole and waits for the next keyframe; audio keeps flowing
  while video waits for a keyframe, and drops oldest packets only if audio
  alone exceeds the limits.
- `LoadGovernor` (in `legend-live`) samples local CPU and GPU busy fractions
  through `legend-sysguard::LoadSampler` (C probe: Mach CPU ticks, IOKit GPU
  `PerformanceStatistics`, memory) and uses the higher of CPU and GPU as the
  busy fraction. CPU or GPU at 80% or more for 1 s, a dropped live frame, or a
  stalled send lowers the live encoder frame-rate cap by 20% (at most once
  every 1.5 s, floor `max(15, cap/2)`) through `legend_recorder_set_stream_fps`,
  which also updates the encoder keyframe interval. After 8 s at or below 60%
  busy the cap rises by 25% toward the configured live cap. The MP4 encoder
  and all recording settings are unchanged.
- The desktop recording view and Stream page show live state (`LIVE`,
  reconnecting, failure), video/audio frame counts, bytes sent, and reconnects.
  In Record and Both modes a live failure is reported after the MP4 is saved
  and never cancels the recording; in Stream mode a permanent live failure
  stops the stream-only session and shows the reason.
- Streaming accounts: **Settings → System → Streaming accounts** signs in to
  Google / YouTube (browser + loopback PKCE), Twitch (device code flow),
  Facebook / Instagram (in-app web window), and TikTok (in-app web window).
  Signed-in accounts are saved in the macOS Keychain (service
  `so.legend.recorder.signin`); YouTube and Twitch stream keys are fetched at
  sign-in and saved in the existing live Keychain item. Meta live keys belong
  to one broadcast, so Legend creates the Facebook live video or Instagram
  broadcast at Go live and ends it at Stop. TikTok sign-in saves the account
  only: TikTok does not give stream keys to third-party apps, so paste the key
  from LIVE Center once. No OAuth client IDs or secrets are built in; each
  provider reads its client settings from `signin.toml` or `LEGEND_*`
  variables. **Set up** on a row opens an in-app form with the provider steps,
  a button for the provider's developer page, and the fields to paste.
  **Save** validates the values, writes `signin.toml` with user-only
  permissions (`0600`), and reloads the config at once; **Edit** opens the same
  form prefilled. Sign-in errors are plain sentences (cancelled consent, wrong
  client ID or secret, redirect URI mismatch, expired code, missing scope,
  rate limit, network failure by cause). See [`docs/SIGNIN.md`](docs/SIGNIN.md).
- Live encoder safety: `setFpsCap:` and `setAverageBitrate:` call
  `VTCompressionSessionCompleteFrames` to drain in-flight frames, then change
  the VideoToolbox property, under the encode lock only; they never hold the
  encoder lock that the output callback takes, and the output callback calls
  the non-blocking tap after releasing the lock. This fixes a freeze while
  live when the load governor lowered the frame-rate cap during a congested
  stream. A native stress harness that includes the shim froze the old code
  within 2–3 s when `setFpsCap:` ran every 0.8–1.5 s during encoding; the
  fixed shim ran 10–12 s with all frames delivered.
- See [`docs/LIVE.md`](docs/LIVE.md) for scope, test evidence, and open work.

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
| Workspace tests | 125 passed, 1 ignored (manual pause probe) with `cargo test --workspace`; `cargo clippy --workspace --all-targets -- -D warnings` passed |
| Window + area CLI paths | Exercised end-to-end against the live machine, including native area crop and independent-window capture |
| Custom DMG installer | Built and `hdiutil verify` passed; see the release notes for the current artifact hash |
| 1080p60 with frame pacer, 3 s | 182 frames in 3.15 s, 0 dropped; 58 FPS effective |
| 1080p120 on the 60 Hz display, 3 s | 265–367 frames across runs (~85–115 FPS), 0 dropped |
| 4K60 (3456×2160), 2 s | 102–117 frames across runs (~48–58 FPS), 0 dropped |
| 8K30 (7680×4320), 2 s | 12 frames, 32 dropped, full 2.00 s MP4; the Intel encoder cannot sustain 8K real time |
| 8K60 / 8K120, 1 s | 14 / 27 frames, full-duration MP4; encoder-limited, not real time |

Live streaming (measured 2026-12-18 and 2026-12-20 on the same Intel Mac, debug
CLI build, local ingest server, and a static FFmpeg 6.1.1 build used only for
verification):

| Case | Result |
| --- | --- |
| RTMP publish, 720p30, 4 Mbps H.264 + system audio, 128 kbps AAC, 3 s | 88 video tags (2 keyframes, 1 AVC sequence header) and 144 audio tags; `ffprobe`: H.264 High 1152×720 + AAC LC 48 kHz stereo; FLV decode exit 0; 5 audio frames dropped while awaiting the first keyframe; local MP4: H.264 + AAC 48 kHz stereo; stream key absent from output |
| RTMP publish with system audio + built-in microphone mixed, 720p30, 4 Mbps H.264 + 160 kbps AAC, 3 s | 94 video tags and 145 audio tags; plan printed "system audio + microphone (mixed into one program track)"; FLV H.264 High + AAC LC 48 kHz stereo; decoded 3.072 s of audio (peak 7,812, RMS 559.4); local MP4 kept two separate AAC tracks; stream key absent |
| Video-only RTMP publish, 720p30, 4 Mbps, 5 s (earlier debug run) | 153 video tags (1 AVC sequence header, 3 IDR keyframes at 0 / 1.75 / 3.5 s), 152 frames sent, 0 drops; `ffprobe`: H.264 High, level 3.1, 1152×720, yuv420p, 5.02 s; FLV decoded with exit 0; local MP4 5.08 s, 153 frames |
| Reconnect during recording, video-only, 720p30, 4 Mbps, 8 s (earlier debug run) | Ingest dropped connection 1 after 25 tags. One reconnect; connection 2 began with AVC sequence header + IDR at timestamp 0; 226 video tags across 2 connections; at most 1 publisher active; 15 frames dropped while awaiting the new keyframe; local MP4 8.1 s, 240 frames |
| RTMP publish with no server, 720p30, 2 s (earlier run) | Local MP4 saved (57 frames, 2.2 s); CLI reported that the live stream never connected and exited with code 1; the stream key did not appear in any output |
| Release CLI build, video-only, 720p30, 4 Mbps | 5 s run: 171 video tags (1 sequence header, 3 keyframes), 170 frames sent, 0 drops, 1.64 MB; local MP4 5.2 s, 171 frames. 8 s reconnect run: 1 reconnect, 16 dropped, 198 frames sent, 200 tags across 2 connections (2 sequence headers, 4 keyframes), FLV decoded to 198 frames, local MP4 8.1 s, 215 frames; stream key absent from both logs |
| Low-impact RTMP publish, 720p30, 4 Mbps H.264 + system audio, 128 kbps AAC, keyframe 1 s, 3 s (debug CLI) | 70 video tags (3 keyframes, 1 AVC sequence header) and 158 audio tags across 1 connection, 0 dropped at source; `legend-cli inspect`: 3.383 s MP4, H.264 1152×720, 70 frames, AAC 48 kHz stereo, 160 packets; ingest log confirms 3 keyframes at the 1 s interval; FFmpeg was not available in this pass |
| RTMPS trust checks | Local test certificate authority in `legend-live` tests: trusted certificate accepted, untrusted certificate and wrong host rejected |
| `legend-live` tests | 45 passed, including local RTMP/RTMPS server, certificate and wrong-host checks, rejected stream key, retry limit, bounded queue, audio flowing while video waits for a keyframe, load-governor step-down and recovery (CPU/GPU busy fraction from `legend-sysguard`), reconnect without overlapping publishers, AAC publish ordering, AAC config resend after reconnect, server probe without publishing, and no-reconnect failure after one attempt |
| `legend-sysguard` tests (new C + Rust crate) | 7 passed: live probe returns real CPU/GPU/memory values on this Mac, busy-fraction math and weight fallbacks, Frame Guard step-down, minimum FPS floor, recovery after calm, thermal/Low Power hold, and step interval |
| Swift native tests + Carbon hotkeys (`legend-platform-macos`) | 4 passed: performance snapshot has real CPU/memory values, recording activity begin/end is idempotent, Keychain round trip saves, updates, reads, and deletes an item in the login Keychain, and global hotkey register/unregister works repeatedly |
| Workspace tests and lint | `cargo test --workspace`: 125 passed, 1 ignored (manual pause probe); `cargo clippy --workspace --all-targets -- -D warnings`: passed; `cargo fmt --all` and `git diff --check` clean |
| Live load governor, 24 s, debug CLI + full CPU stress (2026-12-20) | Live cap lowered 30 → 24 → 19 → 15 FPS under load, recovered to 19 FPS after calm (4 changes), 0 dropped, 0 reconnects; FLV audio started at 0 ms (1,134 audio frames), 439 video tags with 11 keyframes about 2 s apart even at 15 FPS; MP4 24.2 s, 1,322 frames, 0 dropped, 18 skipped, 1,161,600 audio samples; ingest saw 439 video tags and 1,135 audio tags |
| Compact UI, debug build (2026-12-20) | All six tabs (Capture, Audio, Video, Output, Guard, About) and Settings inspected in screenshots at 340×588 (window with title bar, before the final height trim to 520); Capture tab and static recording dashboard (with Frame Guard strip) inspected at the final 340×548 window (340×520 content); HUD inspected at 312×58; controls not clicked through with a pointer |
| Desktop build | Debug `cargo build -p legend-desktop` passed; release app bundle rebuilt (optimized, thin LTO, stripped, ad-hoc signed; `codesign --verify --deep --strict` passed; binary 18.3 MB, x86_64) and launched. The final 340×548 window was inspected in a screenshot: Capture tab with **Setup needed**, the permission banner (Open Settings, Repair, Relaunch), live meter strip (CPU, GPU, RAM, TEMP with values), preflight footer, and disabled Start button all fit without clipping. Controls were not clicked through with a pointer |
| Python doctor | `python3 scripts/doctor.py` ran and reported the host, toolchain (cargo, rustc, clang, swiftc, python3), source language counts, and bundle metadata |
| Minimal light UI + speed round, debug build (2026-12-23) | 300×420 window (300×448 with title bar) inspected in screenshots: Capture (granted and with the permission banner), Audio (microphone picker), Video (1080p60 preset selected; custom size with manual 24 Mbps bitrate), Output (saved card with Open video, Show in Finder, and Copy path; live panel on and off, scrolled to the end), Guard (gauges and policy), Settings with the new Show floating HUD switch, About (`AboutSlint`), a static recording dashboard preview, and the 284×48 HUD (recording, paused, and live with dropped/skipped lines). The Capture page fits without scrolling; other pages scroll. Controls were not clicked through with a pointer |
| Load probe micro-benchmark (release build, 2026-12-23) | `LoadSampler::sample` cost ~190–365 µs/call on this Intel Mac; the IOKit GPU `PerformanceStatistics` read alone was ~186–457 µs, CPU ticks ~2.6–2.9 µs, memory ~1.7–3.2 µs. The probe now resolves the host port, memory constants, and accelerator services once; the sampler reuses a GPU reading for 1 s; desktop meters refresh every 2 s idle / 500 ms recording; the Swift JSON power probe runs at 1 Hz recording / 0.2 Hz idle |
| Rebuilt release bundle (2026-12-23, minimal light UI + speed round) | `scripts/build-app.sh release` finished (optimized, thin LTO, stripped, `panic = "abort"`); `codesign --verify --deep --strict` passed; binary 16,356,752 bytes (15.6 MiB, down from 19,143,232 bytes / 18.3 MiB), x86_64; bundle 17.2 MB on disk. The launched release binary showed a 300×448 window inspected in a screenshot: **Ready** status, live CPU/GPU/RAM/Temp values, Source and Shortcuts panels, preflight footer, and enabled Start button all visible without scrolling. Controls were not clicked through. Idle CPU time taps (30 s, `ps` CPU time) on this Intel Mac: new release 0.23–0.57% in quiet samples, RSS ~106–108 MB; old release 0.43–0.57% in quiet samples, RSS ~107–110 MB; samples were noisy because another app was using the CPU at times. `python3 scripts/doctor.py` reported Slint 2951 lines and a valid signature |
| Compact window round, debug build (2026-12-24) | 264×352 window (264×380 with title bar) and 264×44 HUD inspected in screenshots. With pointer clicks and wheel events: switched all five tabs and Settings; selected the Video 1080p60 preset (footer updated to 1728×1080 and stayed two lines); toggled Settings → Keep Legend on top and Guard → Yield frames under load on and off; scrolled Video, Audio, Output, Guard, and Settings to the end; clicked Copy path (the clipboard received the exact path, then was restored). No horizontal scrollbars on any page after the LineEdit `min-width` and folder-row fixes. Preview screenshots (temporary env hooks, removed before the release build): recording dashboard, recording with live status, Stop live stream and Frame Guard yielding, paused, saved card, live panel with Custom preset, and the HUD in recording, paused, and live states with dropped/skipped lines. After removing main-axis `alignment: start` from the HUD layout (the text column now stretches, Pause/Stop sit flush right; pixel scan at 264 wide: Pause 175–216, Stop 223–258), debug preview screenshots of the recording and live HUD states were rechecked. The permission banner was inspected with Screen Recording off; Start, live controls, Pause/Stop, hotkeys, auto-stop, pin floating behavior, and a real recording were not exercised in the debug build (see the desktop recording row below) |
| Desktop recording, release build (2026-12-24) | The release bundle launched with a 264×380 window; after the user repaired and turned on Screen Recording, the app picked it up as **Ready** on its 2 s poll. Real recordings with pointer clicks: (1) Start recording → dashboard showed Recording, 00:02, 40 FPS, 111 frames, 0 dropped, 1 skipped, Frame Guard off strip, Pause/Stop; the 264×44 HUD showed 00:02, Recording · 34 FPS · 91 frames, 0 dropped · 1 skipped, Pause, Stop; Stop from the main button finished a 56.425 s MP4 (H.264 1440×900, 1774 frames, AAC 48 kHz stereo, 2645 packets, 7,877,062 bytes); QuickTime Player opened it and Finder revealed it; the saved card showed title, Copy path, summary, Open video, and Show in Finder, and Copy path put the exact path on the clipboard (clipboard restored). (2) Start → HUD Pause (amber dot, Paused · 0 FPS, Resume) → HUD Resume (red dot, 60 FPS) → HUD Stop (HUD closed; 5.811 s, 349 frames, AAC 274 packets, 1,352,659 bytes). Both test MP4s were deleted, QuickTime quit, and the Finder window closed. The HUD layout was adjusted after these runs for flush-right buttons and rechecked in debug previews; the release was then rebuilt (see the next row) |
| Rebuilt release bundle (2026-12-24, compact window round) | `scripts/build-app.sh release` finished in 2m53s (optimized, thin LTO, stripped); `codesign --verify --deep --strict` passed; binary 16,377,456 bytes (15.6 MiB), x86_64; bundle 17 MB on disk; `python3 scripts/doctor.py` reported Slint 2911 lines, a valid signature, and the compact-window checklist line. The launched release binary showed a 264×380 window (264×352 content) with **Setup needed**, the permission banner, live meters, the Capture tab, and a disabled Start button, because ad-hoc re-signing reset Screen Recording after the rebuild. The user needs to click Repair and turn on Legend in System Settings → Screen Recording before a real recording on this binary; the flush-right HUD layout was checked in debug preview screenshots (recording and live states) |
| Legend Deck UI + ProRes + audio quality, debug build (2026-12-24) | 264×352 window (264×380 with title bar) and 264×44 HUD inspected in dark and light screenshots (per-app `NSRequiresAquaSystemAppearance` set, then deleted): all seven pages (Capture with banner, ready, and Screen/Window/Area; Audio with microphone on and AAC bitrate buttons; Video with 720p30/1080p60/1440p60/4K60 tiles, HEVC, and ProRes 422 HQ with bitrate hidden; Stream off/on/Custom with live preflight; Output with last-saved card and recent list; Guard with gauges; System with permissions/updates/hotkeys/About), the recording dashboard (LIVE, Frame Guard strip, Stop live stream), paused, and the HUD in dark/light recording and paused states. Adding a codec popup, clicking tiles, and typing/stepping showed no clipping after the stock SpinBox was replaced with a custom compact stepper. Pointer checks (CGEvent): dock tabs, 1080p60 and 720p30 tiles (resolution and FPS changed), FPS 120 segment, codec popup → ProRes 4444, Audio 192/256/128 kbps buttons (saved 192 and 256, restored 128), Stream broadcast switch and preset picker (saved, plus live keyframe stepper 2→3→2), Guard switch and Low impact/Balanced (saved, restored), System Keep Legend on top, Show floating HUD, Hide HUD from recordings, and Output Auto-stop stepper (saved/restored); the profile was restored from the pre-test backup. Native Swift probe on this Intel Mac: AVAssetWriter wrote 10-frame ProRes 422, 422 HQ, and 4444 QuickTime `.mov` files with AAC 192 kbps (27,167 / 27,167 / 37,407 bytes) when `AVVideoAllowFrameReorderingKey` is omitted (it is rejected for ProRes); `legend-cli inspect` reported each ProRes codec and still read an H.264 `.mp4` probe. `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace` (132 passed, 1 ignored), `cargo fmt --all`, and `git diff --check` passed. Real recording, Start/Stop, Pause/Stop, hotkeys, update download, live server test, and live streaming were not re-run in this round (Screen Recording is off for the re-signed debug app; the CLI reported no displays) |
| Rebuilt release bundle (2026-12-24, Legend Deck UI + ProRes + audio quality) | `scripts/build-app.sh release` finished in 4m45s (optimized, thin LTO, stripped); `codesign --verify --deep --strict` passed; binary 16,498,624 bytes (15.7 MiB), x86_64; bundle 17.4 MB on disk; `python3 scripts/doctor.py` reported Slint 3030 lines, a valid signature, and the new Legend Deck / ProRes / AAC checklist lines. The launched release binary showed a 264×380 window (264×352 content) with the new Capture page, the dark bottom icon dock (seven tabs), **Setup needed**, the permission banner, preflight summary, and a disabled Record button, because ad-hoc re-signing reset Screen Recording after the rebuild. A real recording on this binary was not run; the user needs to click Repair and turn on Legend in System Settings → Screen Recording before a capture. The profile was restored from the pre-test backup (schema 4) after pointer tests |
| Legend Deck real capture, hotkeys, auto-stop, Frame Guard, and local live round (debug build, 2026-12-24) | CLI (debug, terminal Screen Recording and Microphone granted): H.264 MP4 1152×720 2.2 s with system audio at 192 kbps (54 frames, AAC 48 kHz stereo, 106 packets); ProRes 422 LT / 422 / 422 HQ / 4444 QuickTime .mov files (57 / 65 / 61 frames in about 2 s; HQ with 256 kbps system audio: 4.3 MB, AAC 104 packets); ignored pause probe passed (2.505 s media, ~4.6 s wall clock). Desktop debug UI with real capture: fixed the Output page so Save folder and File name edits save immediately, refresh Recent recordings (KB labels below 1 MB), and Open folder uses the typed folder; Auto-stop accepts 0–1440 minutes with validation; the 264×44 HUD now opens above the setup window at 588,82 instead of covering the recording dashboard; the stream-key field text survives Refresh. Pointer and hotkey recordings: Record/Stop (38.303 s, 1440×900 H.264, 1872 frames, AAC 48 kHz stereo, 1795 packets, 4,044,177 bytes); ⌥⌘R start/stop; ⌥⌘P pause/resume (amber Paused, 0 FPS, Resume button); main Pause/Resume/Stop (5.926 s, 284 frames); Auto-stop 1 min stopped and saved by itself (60.200 s, 2997 frames, 6.6 MB, notice "Auto-stop ended the recording after 1 min."); Recent recordings listed the new files. Frame Guard on during 4 CPU burners: "Frame Guard ready, 60 FPS, 45% CPU, 8% GPU" → "Frame Guard yielding, 20 of 60 FPS, 87% CPU, 3% GPU" → recovered to "27 of 60 FPS, 49% CPU, 4% GPU" after the load stopped. Stream page with local ingest rtmp://127.0.0.1:19350/live: Test server reported the server reachable (plain RTMP, so no certificate check), broadcasting published H.264 + AAC (ingest saw 321 video tags, 4 keyframes, 267 audio tags), Stop live stream cleared LIVE while the MP4 kept recording, the saved Keychain key was reused silently on the next recording, and Forget key removed it. Fixed Keychain error -25244: Forget key falls back to SecKeychainItemDelete on the item reference, and saving a key deletes the old item and adds a new one owned by the running build (a key created 2026-12-18 by an older build was removed silently). `cargo test --workspace`: 134 passed, 1 ignored; `cargo clippy --workspace --all-targets -- -D warnings`, `cargo fmt --all`, and `git diff --check` passed. Profile restored from the pre-test backup; test recordings deleted |
| Rebuilt release bundle (2026-12-24, real capture, hotkeys, auto-stop, Frame Guard, and Keychain round) | `scripts/build-app.sh release` finished in 4m26s (optimized, thin LTO, stripped); `codesign --verify --deep --strict` passed ("valid on disk", "satisfies its Designated Requirement"); binary 16,515,440 bytes (15.8 MiB), x86_64; bundle 17.4 MB on disk; `python3 scripts/doctor.py` reported a valid signature and the updated AAC bitrate checklist line. The launched release bundle showed a 264×380 window (264×352 content) with the Legend Deck Capture page, seven-tab dock, **Setup needed**, the permission banner (Settings, Repair, Relaunch), preflight summary, and a disabled Record button, because ad-hoc re-signing reset Screen Recording after the rebuild. A real recording on this binary was not run; use Repair and relaunch, or enable Legend in System Settings → Screen Recording, before capturing |
| Session modes, Tools, and settings round, debug build (2026-12-24) | 264×352 window (264×380 with title bar), dark theme. Screenshots inspected: all eight tabs (Capture with Session Record/Stream/Both, Hide Legend windows, and Start delay; Video with the recording keyframe interval stepper; Stream with the live Service segmented control; Output with Copy path when saved; Tools with Take screenshot, storage free space, and diagnostics; System without HUD switches), the Stream-mode and Both-mode Capture pages, and dashboards for Stream-only, Both, Record, Paused, and countdown. With pointer clicks: all dock tabs; Session modes (footer and button changed to Go live / Record + live; the Stream summary read “live at 60 FPS, 9.3 Mbps, no file”); Service buttons filled the YouTube, Twitch, Facebook, and Custom addresses (the Twitch match uses `live-video.net`) and cleared the address for Custom; 3 s start delay saved (Cancel stopped a countdown with “Start cancelled.” and no file; a second run started after 3 s); Hide Legend windows and Copy path when saved saved (Copy path put the exact saved MP4 path on the clipboard, clipboard restored); recording keyframe stepper saved 3 and was restored to 2; live off reset Both to Record; Tools → Take screenshot saved a 1440×900 PNG (fixed after a RefCell panic: NSTask `waitUntilExit` had pumped the run loop while the controller was borrowed; now `posix_spawn` + `waitpid`), Show screenshot in Finder opened the Legend folder with the file, and Copy diagnostics copied app/macOS/Mac/cores/profile/mode/source/displays/codecs/live/output path/profile path with no stream key. Live against local `rtmp_ingest` on 127.0.0.1:19350: Stream-only published 709 video tags (6 keyframes) and 758 audio tags, saved no file, and had no Pause (Stop stream button); Both published 282 video tags / 288 audio tags and saved a 474,579-byte MP4 (later run: 68 video tags / 76 audio tags and 303,845 bytes); Record-only with Pause/Resume/Stop saved a 523,476-byte MP4; connect failure with reconnect off in Stream mode stopped the session and showed “The live stream failed: …”; the window list showed only the 264×380 main window during every recording (no HUD). QuickTime/Finder windows opened by the test profile were closed; test recordings/screenshots and the Keychain item were removed and the profile restored |
| Workspace tests and lint (2026-12-24, session modes round) | `cargo test --workspace`: 139 passed, 1 ignored (manual pause probe); new tests cover schema-5 → 6 defaults, Stream mode validation with no file checks, plan `record_to_file` and keyframe interval, and start delay bounds; `cargo clippy --workspace --all-targets -- -D warnings` and `cargo fmt --all` clean |
| Sign-in setup and window resize round, debug build (2026-12-30) | 288×384 window (288×412 with title bar) inspected in screenshots on Capture and System (streaming accounts rows and the Google / YouTube Set up form). With pointer clicks and typing: Set up / Edit opened prefilled forms, the Facebook form masked its secret and Show secrets revealed it, empty Save showed "Enter the Client ID." with no file written, and saving a fake Twitch client ID wrote `signin.toml` with mode `0600` and switched the row to Sign in. Sign in against the real Twitch API showed "Twitch did not accept the Twitch client ID. Check the values in Set up." without opening a browser; a broken `signin.toml` showed the problem on the rows and in the Set up form. Workspace tests and clippy passed; real provider sign-in and the signed-in UI were not viewed |
| Rebuilt release bundle (2026-12-24, session modes round) | `scripts/build-app.sh release` finished (exit 0, optimized, thin LTO, stripped; 8m30s on the loaded machine); `codesign --verify --deep --strict` passed; `python3 scripts/doctor.py` reported a valid ad-hoc signature, binary 16.0 MB (x86_64), bundle 17.6 MB on disk, 3166 Slint lines, and the updated Legend Deck checklist line (8 tabs, session modes, Tools). The launched release binary (window 264×380 with title bar, 264×352 content) showed the Capture tab with Session Record/Stream/Both, **Setup needed**, the permission banner, a disabled Record button, and the eight-tab dock including Tools, with no HUD window in the window list. Ad-hoc re-signing reset Screen Recording, so no recording was run on this binary. Test tooling, test recordings/screenshots, and the Keychain item were removed and the profile restored before the build |

RTMPS was verified against a local test certificate authority, not a public
streaming service. Live audio was verified with the debug CLI build against the
local ingest server; a release-build audio run and public ingest remain open.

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

- **Live streaming is unreleased.** It is on `main` after 0.1.0 and not in the
  0.1.0 DMG. The debug desktop build ran Stream-only, Both, and Record sessions
  against a local RTMP ingest (Service buttons, publish, Stop live stream,
  reconnect-off failure stopping Stream mode, Keychain save/reuse, Copy path),
  but no automated test drives the desktop flow; a public RTMP/RTMPS ingest,
  RTMPS from the desktop page, release-build live audio, and long sessions were
  not tested.
- **Stream mode keeps no copy.** In Stream mode Legend saves no file; if the
  stream fails for good the session stops and the content is gone. Use Both
  when a local copy is needed. Stream mode also cannot pause.
- **Live encoding costs extra work.** Streaming runs a second H.264 encoder
  beside the recording encoder plus a native AAC mixer/encoder. Live video and
  audio work now run off the capture callbacks on separate serial queues, and
  the default live target is capped at 720p30 (1080p30 for the YouTube preset)
  even when the MP4 records 4K or 120 FPS. On the Intel test Mac, 1080p60 MP4
  recording plus a 720p30 stream was compared against the same recording alone
  with background load; release-build long-run CPU/thermal measurements, 60/120
  FPS live targets, and software-only live encoding were not benchmarked.
- **Low-impact mode is variable frame rate.** It skips duplicate frames on a
  static screen, so the MP4 duration is extended to the wall clock at stop and
  a live stream sends no new video frames while the screen is still (audio
  keeps going). Use Balanced with a live server that requires constant video
  frames. Low-impact speed and CPU savings were not benchmarked with a power
  meter or Activity Monitor in this pass.
- **Stream key storage differs by surface.** The desktop app stores keys in the
  macOS login Keychain per profile and clears the key field after saving.
  Saving a key removes the old item and adds a new one owned by the running
  build, so a rebuilt ad-hoc app reads its own key without a prompt; reading a
  key saved by an older build can still make macOS ask for access once until
  the key is entered again or removed. Use **Forget key** on the Stream page to
  remove the key for the active profile; it also removes items saved by an
  older build, which macOS refuses to delete through the normal API (error
  -25244). The CLI still takes the key in `--rtmp`, so it can appear in shell
  history or the process list.
- **Live reconnect limits.** Each connection is a fresh publish session with
  timestamps starting at zero and fresh AVC/AAC headers; destinations that
  reject a duplicate stream key may need time to release the old session.
  Pausing stalls the live stream. A dropped connection loses the queued video
  and waits for the next keyframe (up to the configured 1–10 s interval,
  default 2 s). Audio keeps flowing while video waits for a keyframe.
- **No extra protocols yet.** Adaptive bitrate is implemented (AIMD step-down
  and recovery, on by default), but behavior under real sustained congestion
  and slow uplinks was verified only by unit tests, not a throttled network
  run. SRT and WHIP/WebRTC are not implemented; RTMPS was verified against a
  local test certificate authority only. There are no long-run soak tests,
  fuzzers, or hardware-matrix benchmarks yet.
- Camera capture, the screenshot editor, crash recovery, and split recording
  are not implemented yet. Screenshots of the current source are saved as PNG
  on the Tools tab; the debug build tested the full display, and window/area
  screenshots use the same `/usr/sbin/screencapture` call with `-l`/`-R`. Global
  hotkeys cover start/stop (⌥⌘R) and pause/resume (⌥⌘P); custom bindings are
  not implemented yet.
- **Frame Guard and the load meters are not yet measured in a live overloaded
  recording.** The unit tests cover the step-down, floor, recovery, thermal,
  and Low Power policy, and the C probe was read on this Mac, but no recording
  was run while stressing the CPU/GPU to observe a real FPS step-down. GPU
  readings depend on the IOKit `PerformanceStatistics` keys; GPUs that do not
  publish `Device Utilization %` show `—` and Frame Guard then uses CPU,
  thermal state, and Low Power Mode only. Thermal pressure and Low Power Mode
  come from the existing Swift helper.
- Window capture on other platforms, Windows 7, and Linux capture do not exist
  because Legend is macOS-only today.
- **Containers:** MP4 for H.264 and HEVC, or QuickTime MOV for ProRes 422 LT / 422 / 422 HQ / 4444. No MKV or WebM.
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
- The HUD is always-on-top and draggable; hotkeys control recording (⌥⌘R)
  and pause/resume (⌥⌘P), but there is no HUD show/hide hotkey or custom
  binding yet.
- Closing the setup window stops an active recording, keeps the window visible
  while the MP4 is finalized, and then exits. A close request sent to the HUD
  (for example by the window manager) stops the recording and keeps the HUD
  visible until finalization completes.
- The UI is intentionally compact and not yet fully keyboard/screen-reader
  accessible. Stock combo boxes and switches are used alongside custom compact
  steppers and segmented controls (typed input, arrow keys, and step arrows);
  full keyboard focus order and VoiceOver labels for every control are not done.
- Pause/resume is wired through the engine and HUD. A manual macOS probe
  verified that 1.5 s of paused time was excluded (4.64 s wall clock produced a
  2.53 s MP4). It records the real display, so it is an ignored test rather than
  headless CI coverage.
- The 288×384 **Legend Deck** window (288×412 with the title bar), its seven
  tabs (Capture, Audio, Video, Stream, Output, Guard, System), and the 264×44
  HUD were inspected in debug builds and in the release bundle (screenshots,
  plus pointer clicks on dock tabs, video preset tiles, the FPS segment, the
  codec popup, audio bitrate buttons, steppers, Stream controls, Guard, and
  System switches). The Capture page fits without scrolling; the other pages
  scroll. Real recordings from the desktop UI were last made on the earlier
  compact build with pointer clicks: Start, Pause/Resume and Stop on the HUD,
  Stop in the main window, the dashboard and HUD stats, the saved-recording
  card, Copy path, and the QuickTime/Finder hand-off (see the verification
  table). With the Legend Deck code, the debug build made real recordings from
  the desktop UI: pointer Record/Stop, main Pause/Resume/Stop, ⌥⌘R start/stop,
  ⌥⌘P pause/resume, a 1-minute auto-stop run, Frame Guard stepping down under
  4-core CPU stress, and a Stream page test/publish/Stop live stream/Forget key
  run against a local ingest. The debug CLI also rechecked H.264 MP4 with
  system audio, ProRes 422 LT / 422 / 422 HQ / 4444 MOV files, and the manual
  pause probe. The pinned-window toggle and a public live ingest were not
  rechecked. Ad-hoc re-signing can reset Screen Recording; use Repair and
  relaunch if the app shows Setup needed.
- Ad-hoc code signing only by default; Developer ID signing and notarization are
  separate release steps that `build-app.sh`/`build-dmg.sh` do not perform unless
  an identity is supplied. The DMG is not a notarized public download.
- Update checks need internet access and use GitHub's unauthenticated API
  (60 requests per hour per IP). Legend does not install an update by itself: it
  downloads the DMG after a click, verifies the published SHA-256, and opens it.
- Licensing needs owner confirmation: Legend's own code is MIT/Apache-2.0, but
  the Slint UI is tri-licensed and the distributed binary must comply with one
  of its licenses. See `LICENSING.md`; the About section on the System page carries the
  Slint credit.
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
inventory; it does not prompt for permissions. The workspace currently has 134
passing tests (1 in `legend-capabilities`, 4 in `legend-cli`, 16 in
`legend-core`, 2 in `legend-desktop`, 45 in `legend-live`, 4 in
`legend-platform-macos`, 47 in `legend-settings`, 7 in `legend-sysguard`, and 8
in `legend-update`) plus one ignored manual pause probe.
`cargo clippy --workspace --all-targets -- -D warnings`, `cargo fmt --all`, and
`git diff --check` pass on 2026-12-24.

## Roadmap

1. Live follow-up: verify the desktop live flow and a public RTMP/RTMPS ingest,
   repeat the audio runs with a release build, add a delete-saved-key action,
   and harden reconnects with long-running tests. See `docs/LIVE.md`.
2. Screenshots and a lightweight annotation editor built on the same source
   picker.
3. More global hotkeys (HUD show/hide, custom bindings) and profile
   management UI.
4. Profile management UI backed by the existing versioned store.
5. Camera capture and picture-in-picture layout.
6. Crash-recovery journaling/checkpoints and fragmented MP4 or MKV output.
7. macOS 12.0–12.2 compatibility, native arm64/universal builds, Developer ID
   signing, and notarization.
8. SRT (caller mode first), then WHIP/WebRTC, after live is hardened;
   Windows/Linux capture adapters after that.
