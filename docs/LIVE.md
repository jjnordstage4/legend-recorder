# Legend Live — status

Status: **engineering implementation, unreleased**. This file records what the
current code implements from the Legend Live technical implementation plan,
how it is tested, and what is still open. Live is available in the desktop app
on the **Stream** page and through `legend-cli record --rtmp`. It
is not part of the 0.1.0 DMG yet.

## What is implemented

| Plan area | Status |
| --- | --- |
| Capture once, fan out to recording and streaming | Done. One ScreenCaptureKit session feeds the unchanged AVFoundation MP4 writer and a separate live H.264 encoder. Audio callbacks feed the unchanged MP4 audio tracks, and a native mixer/encoder builds the live program track. |
| RTMP and RTMPS publishing | Done. Pure Rust client in `legend-live`: handshake, chunk stream, AMF0 commands (`connect`, `createStream`, `publish`, `deleteStream`), window acknowledgements, ping responses, peer chunk size, extended timestamps. |
| RTMPS security | Certificate and hostname validation with rustls and the webpki root store. There is no switch to disable verification. Untrusted certificates and wrong host names are rejected as terminal errors. |
| H.264 video | Done. VideoToolbox, no B-frames, High profile auto level, configurable keyframe interval (1–10 s, default 2 s), hardware preferred/required selection, runtime creation failure reported to the caller. The live encoder has its own target size (720p/1080p/match, scaled with `VTPixelTransferSession` in a `CVPixelBufferPool`), frame-rate cap, and bitrate, separate from the MP4. Scaling and encoding run on a utility-priority serial queue (`QOS_CLASS_UTILITY`) with a newest-frame-only handoff; the live FPS gate runs before a frame is retained or dispatched, and at most 2 frames are in flight to VideoToolbox. Runtime bitrate changes use `legend_recorder_set_stream_bitrate`; runtime frame-rate cap changes use `legend_recorder_set_stream_fps`, which also updates the encoder's maximum keyframe interval so keyframes keep the configured spacing. The output callback hands VideoToolbox's block buffer directly to the non-blocking tap when it is contiguous, and only copies when the buffer is fragmented. |
| AAC audio | Done. `LegendStreamAudio` mixes the enabled system audio and microphone inputs into one AAC-LC 48 kHz stereo program track at 32–320 kbps (default 128 kbps). The AAC AudioSpecificConfig is sent once per connection before raw access units. With no recording audio enabled, the live stream is video only. |
| Session modes and local recording | Done. Capture chooses **Record**, **Stream** (live only, no file; the native recorder runs without an AVAssetWriter when `record_to_file` is false), or **Both** (MP4 and live together). In Record and Both modes the MP4 pipeline is unchanged and a network error, rejected key, or missing server never stops local recording; in Stream mode a permanent live failure stops the session. |
| Bounded queues | Done. The tap channel and media queue are bounded by bytes, media duration, and item count; media queue defaults are 2 MB, 1.2 s, and 120 units. Each RTMP message is sent as one buffered write with a 3 s write timeout and a 128 KiB `SO_SNDBUF` request; server control messages are polled at most every 50 ms while sending. The encoder thread never blocks on the network. |
| Drop policy | Done. Video congestion discards queued video as a whole and waits for a new keyframe. Audio drops oldest packets only when audio alone exceeds the limits. Audio keeps flowing while video waits for the first keyframe (or the next keyframe after congestion), so a stream never starts with a silent gap; AAC sequence headers still precede audio frames and video timestamps still wait for the keyframe. No arbitrary reference frames are dropped while continuing to send P-frames. Above the live frame-rate cap, or when VideoToolbox already has 2 frames in flight, newer frames are skipped before encoding; recording continues unchanged. |
| Reconnect | Done. Exponential backoff with jitter, retry budget, cancellation, terminal handling for rejected keys, invalid configuration, bad certificates, and protocol errors. After a published session drops, the next attempt waits at least 2 s so the platform can release the old publisher; duplicate-publisher rejection is retried up to 2 times only after the stream has published successfully. Each connection starts with the AVC sequence header and an IDR keyframe, sends the AAC sequence header before audio frames, restarts timestamps at zero, and requests a keyframe from the encoder. The desktop **Reconnect if the stream drops** switch can turn retries off; then the first failure stops the stream with a clear message. |
| Duplicate publisher prevention | Done. One worker thread owns the connection and drops the old publisher before reconnecting. Tests assert the local ingest server never sees more than one publisher at once. |
| Credential and log hygiene | Done for the desktop app and logs. Desktop keys are stored in the macOS login Keychain (service `so.legend.recorder.live`, account `live-stream-key:<profile>`) by the Swift native layer, never in `profiles.toml`; the key field is cleared after saving. The Stream page has Show/Hide and **Forget key**; saving a key replaces the old item with one owned by the running build, and Forget key also removes items saved by an older ad-hoc build (reference delete for macOS error -25244). Keys are redacted in `Display`/`Debug`, status, error messages, and logs; server error text is sanitized. CLI keys are still passed in `--rtmp` (shell history/process-list caveat). |
| Diagnostics | Partial. `LiveStatus` exposes state, generation, connection/reconnect counts, video/audio frames sent and dropped, bytes sent, drops by kind, queue bytes, current live bitrate (`bitrate_kbps`), adaptive bitrate change count, current live frame-rate cap, configured cap, frame-rate cap change count, latest local CPU busy percentage, and last error. The desktop recording view and Stream page (**Stream status**) show live state, counters, and the current bitrate. There are no persistent metrics or CPU/GPU counters yet. |
| Desktop UI and profiles | Done, unreleased. The current interface ("Legend Deck") is a **288×384** setup window (288×412 with the title bar) that follows the macOS light/dark appearance: a slim header with the app icon, name, Ready/Setup needed status, and Refresh (state and timer while recording), light flat pages, a cool blue accent, and a dark bottom icon dock with eight tabs (**Capture**, **Audio**, **Video**, **Stream**, **Output**, **Guard**, **Tools**, **System**). A bottom action bar holds the preflight summary and the main button (Record, Go live, Record + live, or Cancel during a start delay); while recording, Pause/Resume and Stop (or Stop stream in Stream mode) replace it and the dock hides. There is no floating HUD window. **Capture** has the Session segmented control (Record / Stream / Both), the source picker, Hide Legend windows, and Start delay (Off/3/5/10 s). **Stream** contains the live controls: **Live streaming** toggle (off by default; choosing Stream or Both turns it on; turning it off returns to Record), **Service** buttons (YouTube, Twitch, Facebook, Custom), live quality preset (**Recommended**, **YouTube**, **Instagram**, **TikTok**, **Custom**), custom live size (720p/1080p/match recording) and FPS cap (15–60), server address without key, stream key field with Show/Hide, **Test server**, **Forget key**, automatic live video bitrate or manual Mbps, AAC bitrate (32–320 kbps), keyframe interval (1–10 s), adaptive bitrate switch, reconnect switch, stream status, and validation messages. **Tools** has **Take screenshot** (PNG of the current source), **Show screenshot in Finder**, storage free space, and **Copy diagnostics** (no stream key). **System** holds the App switches (keep on top, open video and Show in Finder when finished), permission actions, updates, maximum-quality shortcut, hotkeys, and About (`AboutSlint` and credits). **Video** has quick presets (720p30, 1080p60, 1440p60, 4K60), resolution, frame rate, codecs (H.264, HEVC, ProRes 422 LT/422/422 HQ/4444), a recording keyframe interval (1–10 s, default 2), automatic/manual bitrate, and hardware encoder controls. **Audio** adds AAC bitrate buttons (96/128/192/256 kbps). **Output** has the auto-stop timer (0–1440 min), **Copy path when saved**, the last-recording card (Copy path, Open video, Show in Finder), and up to four recent recordings. The recording dashboard shows the timer, live status, Frame Guard strip when yielding, a 2×2 FPS/frames/dropped/skipped sheet, Stop live stream (not in Stream mode), and Pause/Stop (Stream mode has Stop stream only). Profiles are schema 6. |
| Performance and Swift native layer | Done, unreleased. The **Guard** page's Capture profile offers Balanced (constant frame rate with the duplicate-frame pacer, user-initiated capture queues) and Low impact (only screen-change frames, no pacer, utility-priority capture queues, shorter capture queue, background-friendly recording activity). `LegendNative.swift` uses Swift for Keychain access and for ProcessInfo/CoreGraphics power, thermal, Low Power Mode, display refresh, and recording-activity APIs. `scripts/build-app.sh` builds the optimized release bundle by default. Under an artificial full-CPU stress run on this 4-thread Intel Mac, the load governor lowered the live cap 30 → 24 → 19 → 15 FPS, then restored it to 19 FPS after the load stopped, with 0 dropped frames and 0 reconnects; the FLV audio started at 0 ms and keyframes stayed about 2 s apart even at 15 FPS. |
| Other platforms | Not started. Capture and the live encoder are macOS-only, like the rest of Legend. |
| Adaptive bitrate | Done, unreleased. AIMD controller in `legend-live` session: on congestion (queue span at least 500 ms, queued video drop, or a send taking at least 120 ms) it lowers the live video bitrate by 25%, at most once every 2 s, never below 25% of the target or 600 kbps; after 10 s healthy it raises 12.5% toward the target. It calls the native `legend_recorder_set_stream_bitrate`; the MP4 is unaffected. Enabled by default in the desktop app and CLI (`--no-adaptive-bitrate` opts out). |
| Load governor | Done, unreleased. `LoadGovernor` in `legend-live` reads local CPU and GPU busy fractions through `legend-sysguard::LoadSampler` (C probe in `crates/legend-sysguard/native/sysguard.c`: Mach CPU ticks, IOKit GPU `PerformanceStatistics`, memory; on this Mac only, never logged or sent; host port, memory constants, and accelerator services are resolved once, and the sampler reuses a GPU reading for 1 s while CPU and memory stay fresh). The busy fraction is the higher of CPU and GPU. When the Mac is overloaded (busy at least 80% for 1 s) or the live path is congested (dropped live video or a stalled send), it lowers the live encoder frame-rate cap by 20%, at most once every 1.5 s, down to `max(15, cap/2)`. After 8 s of calm (busy at most 60%) it raises the cap by 25% toward the configured live cap. Changes call `legend_recorder_set_stream_fps`, which updates the FPS gate and the encoder keyframe interval. The MP4 encoder and its settings are never touched. Enabled together with adaptive bitrate; `--no-adaptive-bitrate` keeps both fixed. `LiveStatus.system_gpu_percent` exposes the GPU share for the status line. |
| Streaming account sign-in | Done, unreleased. **Settings → System → Streaming accounts** signs in to Google / YouTube, Twitch, Facebook / Instagram, and TikTok through `crates/legend-signin` and saves the account and stream key in the macOS Keychain. YouTube and Twitch keys are fetched at sign-in; Meta live keys are created at Go live and the live video is ended at Stop; TikTok sign-in saves the account only because TikTok does not give stream keys to third-party apps. No client IDs or secrets are built in: each provider is configured in `signin.toml`. Mock-server tests cover every flow; real provider sign-in was not run. See [`SIGNIN.md`](SIGNIN.md). |
| SRT, WHIP/WebRTC | Not started, as planned for later releases. |
| Fuzzing, long-run and hardware-matrix benchmarks | Not started. |

## Architecture

```
ScreenCaptureKit video callback (videoQueue, QoS by performance mode)
  ├── rate cap: newest image kept; excess real frames skipped
  ├── Balanced pacer: duplicate last frame at recording FPS
  ├── AVAssetWriter pixel-buffer input → VideoToolbox → MP4        (unchanged)
  └── LegendStreamEncoder: FPS gate → newest-frame handoff → utility-QoS queue
        └── scale to live target → VideoToolbox H.264 (2 in flight max)
              └── LegendStreamSink kinds 0/1 (non-blocking C callback) ──┐
                                                                        │
ScreenCaptureKit system audio + microphone callbacks                   │
  ├── AVAssetWriter audio inputs → AAC tracks in MP4  (unchanged)      │
  └── LegendStreamAudio: retain sample → utility-QoS queue          │
        └── resample → mix → AAC-LC 48 kHz stereo                       │
              └── LegendStreamSink kinds 2/3 (ASC + raw AAC) ───────────┤
                                                                        ▼
                                                StreamTap (bounded sync channel, drops counted)
                                                                        │
                                                                        ▼
                                                         LiveSession worker thread
                                                           ├── LoadGovernor (CPU/GPU via legend-sysguard + congestion) → native set_fps_cap
                                                           ├── AdaptiveBitrate (AIMD) → native set_bitrate
                                                           ├── MediaQueue (2 MB + 1.2 s + 120 units)
                                                           ├── ReconnectPolicy (backoff, 2 s floor, budget)
                                                           └── RtmpPublisher (RTMP or RTMPS via rustls)
```

The native video encoder emits H.264 parameter sets separately from access
units. Keyframes are derived in Rust from the NAL units (IDR slice, type 5)
because VideoToolbox's `NotSync` attachment proved unreliable; the native
boolean flag is not trusted.

`VTCompressionSessionEncodeFrame` and every `VTSessionSetProperty` call
(for example `setAverageBitrate` and `setFpsCap` from adaptive bitrate and the
load governor) run under a dedicated encode lock that the output callback
never takes. The output callback takes the encoder lock only to read encoder
state and prepare the sample; it releases the lock before it calls the
non-blocking tap. The property setters first call
`VTCompressionSessionCompleteFrames` to drain in-flight frames, then change
the property, all under the encode lock.

The livestream freeze: changing `MaxKeyFrameInterval` and `ExpectedFrameRate`
while VideoToolbox had frames in flight could lock VideoToolbox's own encoder
pipeline (its callback queue and compression queue waited on each other), and
the old `setFpsCap:` also held the encoder lock across that call. A native
stress harness that includes the shim reproduced it: with `setFpsCap:` called
every 0.8–1.5 s during encoding, the old shim stopped delivering frames after
2–3 s and never recovered; changing only the bitrate did not freeze it. The
fixed shim ran the same stress for 10–12 s (and a 3 ms property-spam run)
with all frames delivered. VideoToolbox property setters never hold the
encoder lock.

For a contiguous `CMBlockBuffer`, the output callback passes the buffer
pointer straight to the tap, which copies the payload once into its Rust
sample; only fragmented buffers take an extra native copy.

### Live load isolation

- Capture callbacks never scale, convert, or encode live media. The FPS gate
  runs before a frame is retained or dispatched: the video callback checks the
  cap first (using `0.72`–`1.15` frame intervals around the schedule, so
  non-multiple source rates such as 38→30 FPS still average near the cap
  without bursts), and only then hands the newest pixel buffer to the live
  encoder's serial queue. A newer frame replaces an undelivered one, so the
  live path cannot build a backlog of capture buffers. A keyframe request
  bypasses the FPS gate. The queue scales only when the source size differs
  from the live target and holds at most 2 in-flight VideoToolbox frames.
- The live encoder queue and the live audio queue both run at utility QoS
  (`QOS_CLASS_UTILITY`), so macOS schedules live work behind interactive apps
  and the recording path. VideoToolbox is configured for speed over quality
  and a keyframe duration limit that follows the current live FPS cap
  (`cap × keyframe interval seconds`).
- Audio callbacks only retain the sample buffer and enqueue it on the live
  audio queue, which runs resampling, mixing, and AAC encoding in order. This
  keeps the MP4 audio callbacks and the capture lock free of live work.
- The session worker waits for media and control messages with a 10 ms
  receive timeout and uses an atomic stop flag, so Stop live stream returns
  promptly without waiting behind network writes.
- `LoadGovernor` samples local CPU and GPU busy fractions through
  `legend-sysguard::LoadSampler` (C probe: Mach `host_statistics` CPU ticks,
  IOKit `PerformanceStatistics` GPU utilization, memory) and uses the higher
  of CPU and GPU as the busy fraction. If busy stays at 80% or more for 1 s,
  or the live path drops video or stalls a send, it lowers the live encoder
  frame-rate cap by 20% (at most once every 1.5 s, floor `max(15, cap/2)`).
  After 8 s of calm (busy at most 60%) it raises the cap by 25% toward the
  configured cap. The new cap goes through `legend_recorder_set_stream_fps`
  and never changes the MP4 encoder or its settings.
- The RTMP sender polls server messages only when needed (at most every 50 ms
  during sends) and writes each media message with one buffered write. The
  socket requests a 128 KiB send buffer; the queue holds 1.2 s / 2 MB / 120
  units so short network stalls do not immediately drop frames.

### Balanced vs Low impact

- **Balanced** is the default. Capture queues use user-initiated QoS, the
  capture queue is 6 frames deep at 4K and below (3 above 64 MB per frame), and
  a frame pacer duplicates the last complete image at the requested rate when
  ScreenCaptureKit has no new frame. Real content frames that arrive faster
  than the requested rate refresh the latest image but are not all encoded, so
  the MP4 and live stream keep the requested cadence instead of running at
  display refresh. The pacer fills idle gaps, including on a static screen.
- **Low impact** is an explicit opt-in on the Guard page. It skips the pacer and
  appends only frames ScreenCaptureKit reports when the screen changes, so a
  static screen does almost no encode work. Capture queues use utility QoS, the
  capture queue is 3 frames deep, and the process holds a background-friendly
  recording activity. The MP4 and stream use a variable frame rate; the writer
  session is ended at the stop-time wall clock, so the MP4 still covers the full
  recording. A static screen sends no new live video frames (audio keeps
  flowing), which some live servers do not like; choose Balanced for those.
- Low impact never silently changes the selected resolution, frame-rate cap,
  or codec. The requested FPS remains the upper bound for changed frames.

### Swift native helper

`crates/legend-platform-macos/shim/LegendNative.swift` is compiled by
`build.rs` with `swiftc -emit-object -parse-as-library -O`, archived into
`liblegend_native.a`, and linked with the system Swift runtime libraries. It
exports the C ABI functions declared in `LegendMac.h`:

- `legend_keychain_set`, `legend_keychain_get`, `legend_keychain_delete` —
  Security.framework generic-password items, update-then-add, per-profile keys.
- `legend_begin_recording_activity`, `legend_end_recording_activity` —
  `ProcessInfo.beginActivity` (user-initiated for Balanced, background-friendly
  for Low impact; both keep the Mac awake during recording).
- `legend_performance_json` — local snapshot of thermal state, Low Power Mode,
  processor count, active processors, physical memory, primary display size and
  refresh rate, and whether Legend holds a recording activity. The desktop
  shows a summary under the Guard page's Capture profile and suggests Low impact when
  Low Power Mode is on or thermal pressure is serious/critical.

The Objective-C shim keeps capture, audio/video encoding, and the frame pacer
because those are built around C callbacks and Apple block-based APIs. Build
script outputs and the final binary use Apple's system Swift runtime; there are
no new third-party dependencies.

### Live audio path

- Both recording audio inputs enter `LegendStreamAudio` on the same callbacks
  that feed the MP4 writer. The callback only retains the sample buffer and
  hands it to `LegendStreamAudio`'s serial queue, where sources are converted
  to 48 kHz stereo float32 with `AVAudioConverter` and summed in an
  absolute-frame mix buffer. The MP4 append runs on the original callback and
  never waits for the live queue.
- Emission waits for fresh frames from active sources, treats a source with no
  data for 250 ms as silent, jumps gaps longer than 100 ms, and clamps the mix
  to [-1, 1]. Blocks are 1024 samples, encoded with `AVAudioConverter` into an
  `AVAudioCompressedBuffer` (one AAC packet per block).
- The AudioSpecificConfig is fixed AAC-LC 48 kHz stereo (`11 90`). It is sent
  once per connection before any audio frame; reconnects reset the flag so the
  new connection gets the config first.
- With system audio or microphone disabled in the recording settings, the
  native live encoder is configured with `audio_bitrate_bps = 0` and sends no
  audio. The CLI flag `--rtmp-audio-bitrate KBPS` (32–320) requires `--rtmp`.

### Crates and app wiring

- `crates/legend-live` — protocol and session core with no UI or capture
  dependency:
  - `destination.rs`: `rtmp://` / `rtmps://` parsing, default ports, IPv6,
    redaction, key sanitizing.
  - `amf0.rs`: bounded AMF0 encoder/decoder.
  - `chunk.rs`: RTMP chunk writer with one buffered write per message and a
    timeout-safe reader.
  - `flv.rs`: AVCDecoderConfigurationRecord, AVC/AAC FLV tag builders.
  - `rtmp.rs`: TCP/TLS transport, handshake, command exchange, media send,
    throttled server message polling, socket send-buffer sizing, and
    `probe_destination` (DNS, TCP, and RTMPS certificate/host check without
    sending the key or media).
  - `queue.rs`: bounded media queue (2 MB, 1.2 s, 120 units) with
    keyframe-gated video recovery; audio keeps flowing while video waits for a
    keyframe.
  - `tap.rs`: non-blocking encoder hand-off and native payload decoding
    (H.264 config/access unit, AAC config/access unit).
  - `session.rs`: live state machine, reconnect loop (2 s floor after a
    published session, duplicate-publisher retry), adaptive bitrate AIMD
    controller, `LoadGovernor` for live frame-rate cap balancing, and status
    counters (including bitrate, live FPS cap, change counts, and local CPU and
    GPU busy percentages).
  - Local load sampling moved out of this crate to `legend-sysguard`
    (`load.rs` was removed); `legend-live` depends on `legend-sysguard`.
  - `examples/rtmp_ingest.rs`: local plain-RTMP ingest server that saves an
    FLV and can drop the first connection to test reconnects.
- `crates/legend-platform-macos` — `LegendStreamEncoder` and
  `LegendStreamAudio` in `LegendMac.m`, the Swift helper
  `LegendNative.swift`, and the safe Rust wrapper (`StreamEncoderConfig` with
  `keyframe_interval_secs`, `configure_stream`, `clear_stream`,
  `suspend_stream`, `keyframe_handle` with `set_bitrate` and `set_fps_cap`,
  `performance_snapshot`,
  `begin_recording_activity` / `end_recording_activity`, and `keychain_set` /
  `keychain_get` / `keychain_delete`). The Objective-C shim also adds
  `applyCaptureFps:` / `legend_recorder_set_capture_fps` (runtime capture FPS
  cap: `minimumFrameInterval` + stream configuration update, pacer and frame
  gate) and Carbon global hotkeys (`legend_hotkeys_register` /
  `legend_hotkeys_unregister` for ⌥⌘R and ⌥⌘P; the handler only sets an atomic
  bitmask).
- `crates/legend-sysguard` — new crate with a C probe
  (`native/sysguard.c`, compiled by `build.rs` with the system C compiler) and
  Rust API. The C probe reads Mach CPU tick counters, GPU utilization from the
  IOKit registry (`IOAccelerator` / `AGXAccelerator`, key
  `Device Utilization %`, with fallbacks `Device Utilization % at cur p-state`
  and `Renderer Utilization %`), and memory used/total. Rust `LoadSampler`
  turns consecutive samples into busy fractions; `FrameGuard` implements the
  capture step-down/restore policy (`FrameGuardConfig::for_target`: CPU/GPU high
  80%, resume 55%, high hold 1.5 s, calm hold 6 s, min interval 2 s, floor
  `max(5, round(target/3))`; step down ×0.75, recover ×1.34; overload includes
  serious/critical thermal pressure and Low Power Mode). It is used by the
  desktop Frame Guard and by `legend-live`'s load governor, and has 7 unit
  tests (including a live probe test on this Mac).
- `crates/legend-settings` — `LiveSettings` in profile schema 6
  (`enabled`, `server_url`, `preset` (`Recommended`, `YouTube1080p`,
  `Instagram720p`, `TikTok720p`, `Custom`), custom `resolution` (`P720`,
  `P1080`, `MatchRecording`), `fps` (15–60), optional `bitrate_kbps`,
  `adaptive_bitrate`, `audio_bitrate_kbps`, `keyframe_interval_secs`,
  `reconnect`), `PerformanceSettings` (`low_impact`, `guard_enabled`, default
  true), `OutputSettings.auto_stop_minutes` (default 0), `UiSettings.always_on_top`
  (default false), `UiSettings.copy_path_on_finish` (default false),
  `CaptureSettings.exclude_legend_windows` (default true),
  `CaptureSettings.countdown_secs` (default 0, 0–10),
  `VideoSettings.keyframe_interval_secs` (default 2, 1–10),
  `SessionSettings.mode` (`Record`, `Stream`, `Both`; default `Record`), and
  `validate_live(settings, key)`. `validate_for(settings, caps, now, mode)`
  validates Stream mode against the live settings and skips file checks;
  `RecordingPlan.record_to_file` is false and `keyframe_interval_secs` carries
  the recording keyframe spacing. Presets resolve to a separate `LiveVideoTarget`
  (Recommended: 720p30 with automatic bitrate; YouTube: 1080p30 automatic;
  Instagram: 720p30 3500 kbps; TikTok: 720p30 3000 kbps); a manual bitrate
  overrides the preset rate. Validation rejects a server address with an
  embedded key path or credentials, checks bitrate, FPS, and keyframe ranges,
  and returns a redacted `StreamDestination`; the key never enters the profile
  store. Schema-1/2/3/4 profiles load with defaults; a schema-3 profile with an
  explicit live bitrate migrates to the `Custom` preset so the old value is
  kept. Schema 5 adds the recorded AAC bitrate (default 128) and the ProRes
  codecs. Schema 6 adds the session mode, start delay, recording keyframe
  interval, Hide Legend windows, and Copy path when saved.
- `apps/legend-cli` — `record --rtmp URL [--rtmp-preset recommended|youtube|
  instagram|tiktok|custom] [--rtmp-resolution 720p|1080p|source]
  [--rtmp-fps 15-60] [--rtmp-bitrate MBPS] [--rtmp-audio-bitrate KBPS]
  [--rtmp-keyframe SECONDS] [--no-adaptive-bitrate] [--no-reconnect]` and
  `--low-impact` for any recording.
- `apps/legend-desktop` — Capture page session modes (Record / Stream / Both),
  start delay countdown, Stream page live controls and Service buttons, Guard
  page capture profile, Tools page (screenshot, storage, diagnostics), Keychain
  read/write/delete per active profile (the key is read only at Start),
  `configure_stream` → `suspend_stream`/`clear_stream` → `start` →
  `LiveSession`, background server check polled by the UI tick, Stop live
  stream during recording (Stream mode has Stop stream and no Pause), status in
  the recording view and Stream page, and live shutdown when the session
  finishes finalizing. In Record and Both modes a live failure is reported as a
  notice and the MP4 result is not rolled back; in Stream mode a permanent live
  failure stops the session.

### Timestamp rules

- The capture engine's pause-adjusted presentation time is the source clock.
- Video timestamps are milliseconds of DTS and are forced to be strictly
  increasing, because sub-millisecond capture spacing can map two frames to the
  same millisecond. The encoder has no B-frames, so composition time is zero.
  The live encoder scales before submitting, so the SPS in the AVC sequence
  header describes the live target (for example, 1152×720 for a 1728×1080
  recording with the 720p preset), not the MP4 size.
- Audio timestamps are `origin + output_frame * 1_000_000 / 48000` microseconds,
  converted to strictly increasing milliseconds per connection.
- Each publish connection chooses its own base timestamp, so every RTMP
  session starts near zero and stays valid for the destination.
- On reconnect the queue discards queued video and waits for a keyframe (audio
  is kept, not discarded), sends the AVC configuration record first, then the
  IDR frame; the AAC configuration record precedes the first audio frame on the
  new connection.

## Verification performed (2026-12-18; updated 2026-12-20, live presets, load balancing, light UI, and compact UI / Frame Guard rounds; updated 2026-12-23, minimal light UI and speed round; updated 2026-12-24, compact window, Legend Deck UI, ProRes, audio quality, and session modes / Tools rounds)

Machine: macOS 15.8.3, Intel x86_64, 1440×900 @ 60 Hz display, H.264 hardware
encoder available, Apple Swift 5.8.1 from the Xcode Command Line Tools. Earlier
runs used a static FFmpeg/ffprobe 6.1.1 build for verification only (not
shipped); the 2026-12-20 pass used `legend-cli inspect` and the local ingest log
because those tools were not present in `/tmp` anymore.

- `cargo test --workspace`: **125 passed, 1 ignored** (manual pause probe).
  `cargo clippy --workspace --all-targets -- -D warnings`: passed.
  `cargo fmt --all` and `git diff --check`: clean.
  - `cargo test -p legend-live`: **45 passed**. Includes destination parsing and
    redaction, AMF0, chunk framing and timeout-safe reassembly, FLV tags, queue
    limits, keyframe gating, audio flowing while video waits for a keyframe,
    load-governor step-down and calm recovery, retry backoff, RTMP publish against a local server,
    RTMPS trust and wrong-host rejection with a generated test CA, rejected
    publish and connect flows, sanitized rejection text, reconnect without
    overlapping publishers, keyframe resume with a fresh sequence header,
    retry-budget exhaustion, monotonic timestamps, AAC publish after the AAC
    sequence header, AAC sequence header/timestamp restart after reconnect,
    server probe without publishing media or key, closed-port probe redaction,
    no-reconnect failure after one attempt, adaptive bitrate step-down/recovery
    state, and the 2 s post-publish reconnect floor.
  - `cargo test -p legend-settings`: **52 passed**. Covers live validation,
    presets capping live video separately from the recording, custom preset and
    small/vertical sources, automatic/preset/override bitrate resolution, FPS
    bounds, keyframe interval and reconnect plan fields, key redaction in
    errors, schema-1/schema-2/schema-3/schema-4 migration (schema 5, including
    keeping an old explicit live bitrate in Custom), schema-5 → 6 defaults
    (session mode, start delay, recording keyframe interval, excluded Legend
    windows), ProRes MOV output and ignored bitrate, AAC bitrate bounds and
    plan, low-impact flowing into the recording plan, Stream mode validation
    with no file checks, `record_to_file` and keyframe spacing in the plan, and
    start delay bounds.
  - `cargo test -p legend-platform-macos`: **4 passed**. Swift keychain round
    trip (set, update, get, delete, delete again), Swift performance snapshot
    with real system values, recording activity begin/end idempotence, and
    global hotkey register/unregister repeated without error.
  - `cargo test -p legend-sysguard`: **7 passed**. Live C probe returns real
    CPU/GPU/memory values on this Mac; busy-fraction wrap-safe math and weight
    fallbacks; Frame Guard step-down, minimum FPS floor, calm recovery,
    thermal/Low Power hold, and step interval.
- Live preset runs (debug CLI, 2026-12-20, local ingest, system audio, 128 kbps
  AAC, keyframe 2 s). The FLV was parsed directly for AVC SPS, frame timestamps,
  keyframes, and AAC gaps:
  - 1728×1080@60 MP4 recording with `--rtmp-preset recommended`: live target
    printed as `Recommended · 720p30 · 1152×720 at 30 FPS, 3.0 Mbps; adaptive
    bitrate on`. FLV SPS parsed to 1152×720 (level 3.1); steady-state live
    deltas were 33–34 ms (about 29 frames/s over 3 s) with occasional frame
    gaps under background CPU load; keyframes at 0 ms and about 2.1–2.6 s;
    audio deltas were 21–22 ms with no gaps. CLI status showed `Live · 3.0 Mbps`
    and `adaptive bitrate: 3.0 Mbps (0 changes)` (no congestion occurred).
  - Before moving live scaling/audio off the capture callbacks, the same
    3 s test produced 118 recording frames with live versus 155 without live.
    After the offload, one matched pair produced 165 recording frames with live
    versus 155 without live; later runs under heavier background CPU load
    produced fewer frames for recording itself, and live output followed the
    available source frames. Exact CPU/energy deltas were not benchmarked.
  - 1152×720@30 MP4 recording with `--rtmp-preset tiktok`: live target printed
    as `TikTok · 720p30 · 1152×720 at 30 FPS, 3.0 Mbps`. The FLV carried 81
    video frames over 2.983 s (mostly 33–34 ms deltas, 27.2 frames/s average
    with some source gaps) and 139 AAC frames (no gap over 22 ms); 0 video
    drops, 3 audio drops at startup.
  - 1728×1080@60 MP4 recording with `--rtmp-preset custom --rtmp-resolution
    1080p --rtmp-fps 24 --rtmp-bitrate 4 --no-adaptive-bitrate`: live target
    printed as `Custom… · 1728×1080 at 24 FPS, 4.0 Mbps; ... adaptive bitrate
    off`. The FLV carried 49 video frames over 2.016 s (24.3 frames/s average,
    33/50 ms cadence) and 93 AAC frames (no gap over 22 ms); 0 video drops,
    6 audio drops at startup.
  - Startup audio drops (3–9 frames before publishing settles) were counted by
    the session and did not leave gaps in the received AAC timestamps.
- Low-impact live run (debug CLI, earlier pass): 3 s, 720p30, 4 Mbps H.264,
  system audio, 128 kbps AAC, `--rtmp-keyframe 1`, `--low-impact`, local ingest.
  Result: 70 video tags (3 keyframes, 1 AVC sequence header) and 158 audio tags
  across 1 connection, 0 dropped at source; the CLI reported "Live · ... 0
  reconnects · 0 dropped". `legend-cli inspect` on the local MP4: 3.383 s,
  H.264 1152×720, 70 frames, AAC 48 kHz stereo, 160 packets. Plan output showed
  `keyframe every 1s; ... reconnect on`; the stream key appeared only as `***`.
- Live load-balancing run (debug CLI rebuilt with the native library, 2026-12-20,
  local ingest, system audio, 128 kbps AAC, keyframe 2 s, full CPU stress
  applied during a 24 s recording):
  - The governor lowered the live cap 30 → 24 → 19 → 15 FPS under the load and
    restored it to 19 FPS after the load stopped (4 changes); 0 dropped frames,
    0 reconnects.
  - FLV: audio starts at 0 ms with 1,134 audio frames; 439 video tags with 11
    keyframes about 2 s apart, including at 15 FPS. Ingest log: 439 video tags
    (11 keyframes) and 1,135 audio tags.
  - MP4: 24.2 s, 1,322 frames, 0 dropped, 18 skipped, 1,161,600 audio samples.
- Light UI round (debug build, 2026-12-20): the rebuilt light interface was
  inspected in window screenshots: Capture, Audio, Video, Output (top and
  scrolled live and performance panels), About, Settings (top and bottom), a
  static recording dashboard preview with live status, and the light HUD.
  Header status text, underline tabs, panels, toggles, segmented controls,
  preflight box, and footer were readable and unclipped. This was screenshot
  inspection only; the controls were not clicked through with a pointer.
- Compact UI / Frame Guard round (debug build, 2026-12-20): the light theme was
  rewritten for a 340×520 content area (340×548 with title bar), six tabs
  (Capture, Audio, Video, Output, Guard, About), a gear Settings panel, a live
  meter strip, a centered recording dashboard, and a 312×58 HUD. All tabs and
  Settings were inspected in screenshots at 340×588 (before the final height
  trim); the Capture tab and a static recording dashboard preview (including
  the "Frame Guard yielding · 45 of 60 FPS · 87% CPU · 72% GPU" strip) were
  inspected at the final height; the 312×58 HUD was inspected in a screenshot.
  `LEGEND_UI_*` preview hooks used for screenshots were removed before the
  final build. This was screenshot inspection only; the controls were not
  clicked through with a pointer, and the `FrameGuard` was not observed
  lowering FPS in a real overloaded recording. `python3 scripts/doctor.py` ran
  and reported host, toolchain, language counts (Rust, Slint, Objective-C,
  Swift, C, Python, shell), and the bundle metadata.
- Minimal light UI + speed round (debug build, 2026-12-23): the UI was
  rewritten as a quiet light macOS-style layout at 300×420 (300×448 with title
  bar) with five plain text tabs, a one-line CPU/GPU/RAM/Temp readout, Settings
  with a Show floating HUD switch and an About section (`AboutSlint`), quick
  Video presets (720p30, 1080p60, 4K60), and a Copy path button on the saved
  card. The HUD is a neutral dark bar at 284×48. Screenshots inspected:
  Capture (granted and with the permission banner), Audio with the microphone
  picker, Video with the 1080p60 preset selected and with custom size plus
  manual 24 Mbps bitrate, Output with the saved card (all three buttons) and
  the Live panel on, off, and scrolled to the end, Guard, Settings with the new
  switch, About, a static recording dashboard preview, and the HUD in
  recording, paused, and live states. The Capture page fits without scrolling.
  `LEGEND_UI_*` preview hooks were removed before the final build. Probe
  micro-benchmark (release build of `legend-sysguard`, this Intel Mac):
  `LoadSampler::sample` ~190–365 µs/call; GPU `PerformanceStatistics` read
  ~186–457 µs; CPU ticks ~2.6–2.9 µs; memory ~1.7–3.2 µs. The probe now
  resolves the host port, memory constants, and accelerator services once; the
  sampler reuses a GPU reading for 1 s; desktop CPU/memory meters refresh every
  2 s idle / 500 ms recording; the Swift JSON power probe runs at 1 Hz
  recording / 0.2 Hz idle; idle formatting is cached. The Slint dependency now
  enables only the winit backend, femtovg renderer, accessibility, and
  std/compat features (the software renderer and system tray are not built).
- Rebuilt release bundle (2026-12-23, minimal light UI + speed round):
  `scripts/build-app.sh release` finished (optimized, thin LTO, stripped,
  `panic = "abort"`), `codesign --verify --deep --strict` passed, binary
  16,356,752 bytes (15.6 MiB; the previous release binary was 19,143,232
  bytes / 18.3 MiB), x86_64, bundle 17.2 MB on disk. The launched release
  binary showed a 300×448 window (inspected in a screenshot): **Ready**
  status, live CPU/GPU/RAM/Temp values, Source and Shortcuts panels, preflight
  footer, and enabled Start button all visible without scrolling. Controls
  were not clicked through. Idle CPU time taps (30 s, `ps` CPU time) on this
  Intel Mac: new release 0.23–0.57% in quiet samples, RSS ~106–108 MB; old
  release 0.43–0.57% in quiet samples, RSS ~107–110 MB; samples were noisy
  while another app used the CPU. `python3 scripts/doctor.py` reported Slint
  2951 lines and a valid signature.
- Compact window round (debug build, 2026-12-24): the setup window shrank
  from 300×420 to 264×352 (264×380 with title bar) and the HUD from 284×48
  to 264×44, with tighter header, tabs, status line, panels, footer, gauges,
  and dashboard spacing. Capture shortcuts became one hint line; the Output
  folder row shows the full path with an Open folder text button (LineEdits
  got `min-width: 0px`, removing the horizontal scrollbar); Copy path moved
  to the saved file's title row above equal-width Open video and Show in
  Finder buttons; the footer summary no longer repeats the size at native
  resolution and uses shorter labels; the recording dashboard is inside a
  scroll view and its width-forcing text lines were fixed so it no longer
  scrolls sideways. Pointer checks (CGEvent clicks and wheel events on this
  Intel Mac): all five tabs and Settings, the Video 1080p60 preset (footer
  showed 1728×1080 in two lines), Settings → Keep Legend on top, Guard →
  Yield frames under load (both toggled on and off; the profile ended
  unchanged), wheel scrolling to the end of Video, Audio, Output, Guard, and
  Settings, and Copy path (clipboard read back the exact path, then
  restored). Preview screenshots (temporary `LEGEND_UI_PREVIEW` env hooks,
  removed before the release build): recording dashboard, recording with
  live status/Stop live stream/Frame Guard yielding, paused, saved card,
  live panel with Custom preset, and HUD recording, paused, and live with
  dropped/skipped lines. Removing main-axis `alignment: start` from the HUD
  layout then made the text column stretch and pinned Pause/Stop flush right
  (pixel scan at 264 wide: Pause 175–216, Stop 223–258); debug preview
  screenshots of the recording and live HUD states were rechecked. The
  permission banner was inspected with Screen Recording off; Start, live
  controls, hotkeys, auto-stop, pin floating behavior, and a real recording
  were not exercised in the debug build (real recordings were run on the
  release build; see below).
- Legend Deck UI, ProRes, and audio quality round (debug build, 2026-12-24):
  the setup window stayed 264×352 (264×380 with title bar) and the HUD stayed
  264×44, but the interface was replaced with a dark bottom icon dock (seven
  tabs), flat light pages that follow the macOS appearance, a cool blue
  accent, a header status/Refresh row, and a bottom action bar (summary +
  Record; Pause/Resume + Stop while recording). Screenshots inspected in dark
  and light (per-app `NSRequiresAquaSystemAppearance` set and then deleted;
  profile restored from backup): all seven pages, Capture (banner, ready,
  Screen/Window/Area), Audio with microphone on and AAC bitrate buttons, Video
  with 720p30/1080p60/1440p60/4K60 tiles, HEVC, ProRes 422 HQ (bitrate section
  hidden), Stream off/on/Custom with live preflight, Output with last-saved
  card and recent list, Guard with gauges, System with permissions/updates/
  hotkeys/About, the recording dashboard (live, guard, Stop live stream),
  paused, and the HUD in dark/light recording and paused states. Replacing
  the stock SpinBox with a custom compact stepper removed arrow/label
  clipping. Pointer checks (CGEvent): dock tabs, 1080p60 and 720p30 tiles
  (resolution and FPS changed), FPS 120 segment, codec popup → ProRes 4444,
  Audio 192/256/128 kbps buttons (saved 192 and 256, restored 128), Stream
  broadcast switch and preset picker (saved, plus live keyframe stepper
  2→3→2), Guard switch and Low impact/Balanced (saved, restored), System Keep
  Legend on top, Show floating HUD, Hide HUD from recordings, and Output
  Auto-stop stepper (saved/restored); the profile was restored from the
  pre-test backup (schema 4 backup; app writes schema 5). Native Swift probe
  on this Intel Mac: AVAssetWriter wrote 10-frame ProRes 422, 422 HQ, and 4444
  QuickTime `.mov` files with AAC 192 kbps (27,167 / 27,167 / 37,407 bytes)
  when `AVVideoAllowFrameReorderingKey` is omitted (it is rejected for
  ProRes), and `legend-cli inspect` reported each ProRes codec.
  `cargo clippy --workspace --all-targets -- -D warnings` and
  `cargo test --workspace` passed. Real recording, Start/Stop, Pause/Stop,
  hotkeys, update download, live server test, and live streaming were not
  re-run in this round (Screen Recording is off for the re-signed debug app;
  the CLI reported no displays).
- Legend Deck real-capture and Keychain round (debug build, 2026-12-24):
  real CLI recordings with the Legend Deck code: H.264 MP4 1152×720 for 2.2 s
  with system audio at 192 kbps (54 frames, AAC 48 kHz stereo, 106 packets);
  ProRes 422 LT / 422 / 422 HQ / 4444 QuickTime `.mov` files (57 / 65 / 61
  frames in about 2 s) and ProRes 422 HQ with system audio at 256 kbps (AAC
  48 kHz stereo, 104 packets, 4.3 MB); the ignored pause probe passed (2.505 s
  media from ~4.6 s wall clock). Desktop debug UI with real capture: the
  264×44 HUD now opens above the setup window at 588,82 instead of covering
  the recording dashboard; Output page Save folder and File name edits save
  immediately, refresh Recent recordings, and Open folder uses the typed
  folder; Auto-stop accepts 0–1440 minutes. Real recordings from the UI:
  pointer Record/Stop (38.303 s, H.264 1440×900, 1872 frames, AAC 48 kHz
  stereo, 1795 packets, 4,044,177 bytes), ⌥⌘R start/stop, ⌥⌘P pause/resume
  (amber Paused, 0 FPS, Resume), main Pause/Resume/Stop (5.926 s, 284
  frames), and a 1-minute Auto-stop run that ended by itself (60.200 s, 2997
  frames, 6.6 MB, notice "Auto-stop ended the recording after 1 min.").
  Frame Guard was on for a recording while 4 CPU burners ran: the strip
  changed from "Frame Guard ready, 60 FPS, 45% CPU, 8% GPU" to "Frame Guard
  yielding, 20 of 60 FPS, 87% CPU, 3% GPU", and after the load stopped it
  recovered to "27 of 60 FPS, 49% CPU, 4% GPU". Stream page with local ingest
  `rtmp://127.0.0.1:19350/live`: Test server reported the server reachable
  (plain RTMP, so no certificate check), recording published H.264 + AAC
  (ingest saw 321 video tags, 4 keyframes, 267 audio tags), Stop live stream
  cleared LIVE while the MP4 kept recording, the saved Keychain key was reused
  silently on the next recording, and Forget key removed it. Fixed Keychain
  error -25244: `SecItemDelete` refuses items saved by another ad-hoc build,
  so Forget key now falls back to `SecKeychainItemDelete` on the item
  reference, and saving a key removes the old item and adds a new one owned by
  the running build (the item created on 2026-12-18 by an earlier build was
  removed silently by the new build). `cargo test --workspace` passed (134
  tests, 1 ignored); clippy, fmt, and `git diff --check` passed. The profile
  was restored from the pre-test backup and the test recordings were deleted.
- Rebuilt release bundle (2026-12-24, real capture, hotkeys, auto-stop, Frame
  Guard, and Keychain round): `scripts/build-app.sh release` finished in 4m26s
  (optimized, thin LTO, stripped); `codesign --verify --deep --strict` passed;
  binary 16,515,440 bytes (15.8 MiB), x86_64; bundle 17.4 MB on disk;
  `python3 scripts/doctor.py` reported a valid signature and the updated AAC
  bitrate checklist line. The launched release bundle showed a 264×380 window
  with the Legend Deck Capture page, seven-tab dock, **Setup needed**, the
  permission banner, preflight summary, and a disabled Record button; ad-hoc
  re-signing reset Screen Recording, so a real recording on this binary was not
  run.
- Rebuilt release bundle (2026-12-24, Legend Deck UI + ProRes + audio quality):
  `scripts/build-app.sh release` finished in 4m45s; `codesign --verify
  --deep --strict` passed; binary 16,498,624 bytes (15.7 MiB), x86_64; bundle
  17.4 MB on disk; `python3 scripts/doctor.py` reported Slint 3030 lines and a
  valid signature. The launched release binary showed the 264×380 window with
  the new Capture page, the dark seven-tab icon dock, **Setup needed**, the
  permission banner, preflight summary, and a disabled Record button; real
  recording on this binary was not run.
- Desktop recording, release build (2026-12-24): the release bundle launched
  with a 264×380 window. After the user repaired and turned on Screen
  Recording, the app polled it to **Ready**. Real recordings with pointer
  clicks: (1) Start recording → dashboard showed Recording, 00:02, 40 FPS,
  111 frames, 0 dropped, 1 skipped, Frame Guard off strip, Pause/Stop; the
  264×44 HUD showed 00:02, Recording · 34 FPS · 91 frames, 0 dropped ·
  1 skipped, Pause, Stop. Main Stop finished a 56.425 s MP4 (H.264 1440×900,
  1774 frames, AAC 48 kHz stereo, 2645 packets, 7,877,062 bytes); QuickTime
  Player opened it and Finder revealed it; the saved card showed title, Copy
  path, summary, Open video, and Show in Finder, and Copy path put the exact
  path on the clipboard (clipboard restored). (2) Start → HUD Pause (amber
  dot, Paused · 0 FPS, Resume) → HUD Resume (red dot, 60 FPS) → HUD Stop (HUD
  closed; 5.811 s, 349 frames, AAC 274 packets, 1,352,659 bytes). Both test
  MP4s were deleted, QuickTime quit, and the Finder window closed. The HUD
  layout was adjusted after those recordings for flush-right buttons and
  rechecked in debug previews; the release was then rebuilt (see the release
  bullet below).
- Rebuilt release bundle (2026-12-24, compact window round):
  `scripts/build-app.sh release` finished in 2m53s (optimized, thin LTO,
  stripped), `codesign --verify --deep --strict dist/Legend.app` passed,
  binary 16,377,456 bytes (15.6 MiB), x86_64, bundle 17 MB on disk, and
  `python3 scripts/doctor.py` reported Slint 2911 lines, a valid signature,
  and the compact-window checklist line. The launched release binary showed
  a 264×380 window (264×352 content) with **Setup needed**, the permission
  banner, live meters, the Capture tab, and a disabled Start button
  (screenshot checked). Ad-hoc re-signing reset Screen Recording after the
  rebuild; Repair plus enabling Legend is required before a real recording
  on this binary. The flush-right HUD layout change was checked in debug
  preview screenshots; real recordings were run on the earlier build of this
  round (see the desktop recording bullet above).
- Rebuilt release bundle (2026-12-20, after the compact UI and Frame Guard
  round): `scripts/build-app.sh release` finished (optimized, thin LTO,
  stripped), `codesign --verify --deep --strict dist/Legend.app` passed, and the
  app was launched. The final 340×548 window showed the Capture tab with
  **Setup needed**, the permission banner, a live meter strip with real
  CPU/GPU/RAM/TEMP values, the footer, and a disabled Start button, all without
  clipping (screenshot checked). Controls were not clicked through.
- Earlier 2026-12-18 live runs (same audio and video code, balanced mode, debug
  CLI): live video + system audio, 3 s: 88 video tags and 144 audio tags;
  `ffprobe` H.264 High 1152×720 + AAC LC 48 kHz stereo, FLV decode exit 0, 5
  audio frames dropped while awaiting the first keyframe, local MP4 with H.264
  + AAC. System audio + built-in microphone mixed, 3 s at 160 kbps: 94 video
  tags, 145 audio tags, decoded 3.072 s non-silent audio (peak 7,812, RMS
  559.4), local MP4 with two separate AAC tracks. Earlier 2 s and 5 s system
  audio runs also passed.
- Desktop: the light UI, compact UI, minimal light UI, compact-window UI, and
  Legend Deck UI were each the subject of a release rebuild. Earlier rebuild
  results are described in the bullets above; the Legend Deck rebuild
  (2026-12-24) showed the new Capture page, seven-tab dock, Setup needed
  banner, preflight summary, and a disabled Record button (ad-hoc signing
  reset Screen Recording). In the compact-window debug build and the Legend
  Deck debug build, tabs, Video presets, Settings/System and Guard switches,
  wheel scrolling, codec selection, audio bitrate, compact steppers, and Copy
  path were clicked with a pointer; in the earlier 2026-12-24 release build,
  Start recording, the main Stop button, the HUD Pause/Resume and Stop
  buttons, and Copy path were clicked in two real recordings. Real recording,
  hotkeys, auto-stop, Frame Guard step-down, and the Stream page local live
  flow were exercised on the Legend Deck debug build (see the 2026-12-24
  real-capture bullet); a real recording on the rebuilt release bundle was not
  run after ad-hoc re-signing reset Screen Recording.
- Video-only local ingest, reconnect, no-server isolation, and release CLI
  tests from the earlier slice still apply to the unchanged video path; RTMPS
  was verified against a local test certificate authority only.

- Session modes and Tools round (2026-12-24, debug desktop + local RTMP
  ingest): the desktop 264×352 window (dark theme) ran Stream-only (709 video
  tags, 6 keyframes, 758 audio tags; no file saved; Stop stream, no Pause),
  Both (282 video tags, 288 audio tags, 474,579-byte MP4; later run 68 video
  tags, 76 audio tags, 303,845 bytes), and Record-only (523,476-byte MP4 with
  Pause/Resume). The Service buttons filled the YouTube, Twitch (matched via
  `live-video.net`), Facebook, and Custom addresses; a 3 s start delay showed
  Cancel and started after 3 s (Cancel stopped a run with no file); Copy path
  when saved put the exact MP4 path on the clipboard; reconnect-off failure in
  Stream mode stopped the session and showed “The live stream failed: …”;
  live off reset Both to Record; the recording keyframe stepper saved 3 and
  was restored to 2; Tools saved a 1440×900 PNG, revealed it in Finder, showed
  storage free space, and copied diagnostics with no stream key. The window
  list showed only the main window during recordings (no HUD). Screenshot
  crash fix: `NSTask waitUntilExit` pumped the run loop while the controller
  borrow was held; the shim now uses `posix_spawn` + `waitpid`. Test files and
  the Keychain item were removed and the profile restored. `cargo test
  --workspace`: 139 passed, 1 ignored; clippy clean. The rebuilt release
  bundle (exit 0, 8m30s; `codesign --verify --deep --strict` passed; binary
  16.0 MB x86_64; `doctor.py` passed) launched with a 264×380 window (264×352
  content) showing the Capture tab (Session Record/Stream/Both, Setup needed,
  permission banner, disabled Record) and the eight-tab dock with Tools; only
  that one Legend window was listed. Re-signing reset Screen Recording, so no
  recording was run on the release binary.

Not verified: a public third-party RTMP/RTMPS ingest, RTMPS from the desktop
page, live audio in a release build, window and area screenshots, adaptive bitrate or the load governor
against a real throttled network, the pin-window floating behavior, GPU
readings on Apple Silicon or GPUs without IOKit utilization keys, reading a
Keychain key saved by an older ad-hoc build without one password prompt,
microphone-only live audio, long sessions, pause/resume during live, network
interface changes, sleep/wake, release-build long-run CPU/thermal
measurements, low-impact CPU/energy savings, SRT, WHIP/WebRTC, Windows/Linux,
and soak/fuzz/hardware-matrix benchmarks.

## Next steps

1. Release-build verification: repeat the desktop live flow, audio runs, and
   low-impact runs on the release bundle, with a public ingest where possible;
   check RTMPS from the desktop page, adaptive bitrate on a throttled network,
   and the pin-window toggle. Long-run live CPU/thermal and low-impact energy
   measurements are still open.
2. Automated interaction test for the Stream page live controls, Output page,
   and performance selector, plus profile management UI.
3. Reliability hardening: network change detection, a throttled-network test
   for adaptive bitrate, long-running soak tests, fuzzing for AMF/chunk/URL
   parsers, and benchmark scenarios from the plan (including release-build
   live CPU/thermal measurements and low-impact energy measurements).
4. SRT (caller mode first), then WHIP/WebRTC after the media core is stable.
5. Windows and Linux capture/encoder adapters. The protocol and session crates
   are platform-neutral already.
