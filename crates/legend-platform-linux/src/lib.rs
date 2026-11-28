//! Linux capture backend: X11 screen capture and PulseAudio input through
//! FFmpeg. The shared engine only sees `legend-core` types.
//!
//! The first Linux backend deliberately targets X11. Wayland portals need a
//! separate PipeWire/portal implementation and are reported as unavailable
//! instead of being silently captured from XWayland's root window.

use std::collections::VecDeque;
use std::env;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use legend_core::{
    Availability, BackendStatus, CapabilitySnapshot, CaptureSource, DisplayInfo, EncoderInfo,
    HardwarePreference, MicrophoneInfo, PermissionState, RecordingBackend, RecordingPlan,
    SessionState, VideoCodec, WindowInfo,
};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum PlatformError {
    #[error("Linux capture backend: {0}")]
    Backend(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

const PAUSE_GRACE: Duration = Duration::from_secs(5);
const STOP_GRACE: Duration = Duration::from_secs(8);

#[derive(Clone, Debug)]
struct X11Info {
    width: u32,
    height: u32,
    refresh_hz: f32,
    name: String,
}

#[derive(Clone, Debug)]
struct X11Source {
    display: String,
    info: X11Info,
}

fn command_output(program: &str, args: &[&str]) -> Option<String> {
    Command::new(program)
        .args(args)
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map(|output| String::from_utf8_lossy(&output.stdout).into_owned())
}

fn command_all_output(program: &str, args: &[&str]) -> Option<String> {
    Command::new(program)
        .args(args)
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map(|output| {
            let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
            text.push_str(&String::from_utf8_lossy(&output.stderr));
            text
        })
}

fn ffmpeg_bin() -> String {
    env::var("FFMPEG").unwrap_or_else(|_| "ffmpeg".into())
}

fn ffmpeg_available() -> bool {
    command_output(&ffmpeg_bin(), &["-version"]).is_some()
}

fn ffmpeg_has_pulse() -> bool {
    command_all_output(&ffmpeg_bin(), &["-hide_banner", "-devices"])
        .map(|output| {
            output
                .lines()
                .any(|line| line.to_ascii_lowercase().contains("pulse"))
        })
        .unwrap_or(false)
}

fn encoders() -> Vec<EncoderInfo> {
    let Some(output) = command_all_output(&ffmpeg_bin(), &["-hide_banner", "-encoders"]) else {
        return Vec::new();
    };

    let has = |name: &str| {
        output
            .lines()
            .any(|line| line.split_whitespace().any(|token| token == name))
    };

    let mut result = Vec::new();
    if has("libx264") {
        result.push(EncoderInfo {
            codec: VideoCodec::H264,
            name: "FFmpeg libx264".into(),
            hardware: false,
        });
    }
    if has("libx265") {
        result.push(EncoderInfo {
            codec: VideoCodec::Hevc,
            name: "FFmpeg libx265".into(),
            hardware: false,
        });
    }
    result
}

fn os_release() -> (String, String) {
    let mut name = String::new();
    let mut version = String::new();

    if let Ok(contents) = std::fs::read_to_string("/etc/os-release") {
        for line in contents.lines() {
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let value = value.trim().trim_matches('"').to_string();
            match key {
                "NAME" if name.is_empty() => name = value,
                "VERSION_ID" if version.is_empty() => version = value,
                "PRETTY_NAME" if name.is_empty() => name = value,
                _ => {}
            }
        }
    }

    if name.is_empty() {
        name = "Linux".into();
    }
    if version.is_empty() {
        version = "unknown".into();
    }
    (name, version)
}

fn parse_screen_size(line: &str) -> Option<(u32, u32)> {
    let tokens: Vec<&str> = line.split_whitespace().collect();
    let index = tokens.iter().position(|token| *token == "current")?;
    let width = tokens.get(index + 1)?.trim_end_matches(',').parse().ok()?;
    let height = tokens.get(index + 3)?.trim_end_matches(',').parse().ok()?;
    Some((width, height))
}

fn parse_refresh(line: &str) -> Option<f32> {
    let token = line.split_whitespace().find(|token| {
        token.contains('*') && token.chars().next().is_some_and(|c| c.is_ascii_digit())
    })?;
    let value = token
        .trim_end_matches('*')
        .trim_end_matches('+')
        .trim_end_matches('-')
        .parse()
        .ok()?;
    // Xvfb and a few virtual X servers report 0 Hz. Keep the 60 Hz fallback
    // instead of presenting a physically impossible refresh rate to the UI.
    if value >= 1.0 {
        Some(value)
    } else {
        None
    }
}

fn x11_info() -> Option<X11Info> {
    env::var("DISPLAY").ok()?;

    if let Some(output) = command_output("xrandr", &["--current"]) {
        let mut width = 0;
        let mut height = 0;
        let mut refresh = 60.0;
        let mut first_name = None;
        let mut primary_name = None;

        for line in output.lines() {
            if let Some((w, h)) = parse_screen_size(line) {
                width = w;
                height = h;
            }

            if !line.starts_with(' ') && !line.starts_with('\t') && line.contains(" connected") {
                let name = line.split_whitespace().next().map(str::to_string);
                if first_name.is_none() {
                    first_name = name.clone();
                }
                if line.contains(" primary") || line.ends_with(" primary") {
                    primary_name = name;
                }
            }

            if line.starts_with(' ') || line.starts_with('\t') {
                if let Some(value) = parse_refresh(line) {
                    refresh = value;
                }
            }
        }

        if width > 0 && height > 0 {
            return Some(X11Info {
                width,
                height,
                refresh_hz: refresh,
                name: primary_name
                    .or(first_name)
                    .unwrap_or_else(|| "X11 display".into()),
            });
        }
    }

    // xrandr is the normal path. xdpyinfo keeps capability discovery useful on
    // minimal X11 installations where xrandr is absent.
    if let Some(output) = command_output("xdpyinfo", &[]) {
        for line in output.lines() {
            if let Some(rest) = line.trim_start().strip_prefix("dimensions:") {
                let value = rest.split_whitespace().next().unwrap_or("");
                if let Some((width, height)) = value.split_once('x') {
                    if let (Ok(width), Ok(height)) = (width.parse(), height.parse()) {
                        return Some(X11Info {
                            width,
                            height,
                            refresh_hz: 60.0,
                            name: "X11 display".into(),
                        });
                    }
                }
            }
        }
    }

    None
}

fn display_for_x11(x11: &X11Info) -> Option<X11Source> {
    let display = env::var("DISPLAY").ok()?;
    if display.trim().is_empty() {
        return None;
    }
    Some(X11Source {
        display,
        info: x11.clone(),
    })
}

fn x11_input_at(display: &str, x: u32, y: u32) -> String {
    let mut base = display.trim().to_string();
    if !base.contains('.') {
        base.push_str(".0");
    }
    format!("{base}+{x},{y}")
}

/// Parse `wmctrl -lG -p` output. The title is the remainder of the line, so
/// spaces in window titles are preserved.
fn parse_wmctrl_windows(output: &str) -> Vec<WindowInfo> {
    let mut windows = Vec::new();
    let mut process_names: std::collections::BTreeMap<u32, String> =
        std::collections::BTreeMap::new();

    for line in output.lines() {
        let mut rest = line;
        let mut fields = Vec::new();
        for _ in 0..8 {
            rest = rest.trim_start();
            if rest.is_empty() {
                break;
            }
            let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
            fields.push(&rest[..end]);
            rest = &rest[end..];
        }
        if fields.len() < 8 {
            continue;
        }

        let Ok(id) = u64::from_str_radix(fields[0].trim_start_matches("0x"), 16) else {
            continue;
        };
        let Ok(pid) = fields[2].parse::<u32>() else {
            continue;
        };
        let Ok(x) = fields[3].parse::<i32>() else {
            continue;
        };
        let Ok(y) = fields[4].parse::<i32>() else {
            continue;
        };
        let Ok(width) = fields[5].parse::<u32>() else {
            continue;
        };
        let Ok(height) = fields[6].parse::<u32>() else {
            continue;
        };
        let title = rest.trim();
        if title.is_empty() || width < 120 || height < 80 || x < 0 || y < 0 {
            continue;
        }

        let app_name = process_names
            .entry(pid)
            .or_insert_with(|| {
                command_output("ps", &["-p", &pid.to_string(), "-o", "comm="])
                    .map(|value| value.trim().to_string())
                    .filter(|value| !value.is_empty())
                    .unwrap_or_else(|| "X11 application".into())
            })
            .clone();

        windows.push(WindowInfo {
            id,
            title: title.to_string(),
            app_name,
            width,
            height,
            display_id: 0,
        });

        if windows.len() >= 60 {
            break;
        }
    }

    windows
}

/// `None` means wmctrl is unavailable; `Some(empty)` means it ran but found
/// no capturable windows.
fn windows() -> Option<Vec<WindowInfo>> {
    command_output("wmctrl", &["-lG", "-p"]).map(|output| parse_wmctrl_windows(&output))
}

fn window_geometry(id: u64) -> Option<(u32, u32, u32, u32)> {
    let output = command_output("wmctrl", &["-lG", "-p"])?;
    for line in output.lines() {
        let mut rest = line;
        let mut fields = Vec::new();
        for _ in 0..8 {
            rest = rest.trim_start();
            if rest.is_empty() {
                break;
            }
            let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
            fields.push(&rest[..end]);
            rest = &rest[end..];
        }
        if fields.len() < 8 {
            continue;
        }
        let Ok(candidate) = u64::from_str_radix(fields[0].trim_start_matches("0x"), 16) else {
            continue;
        };
        if candidate != id {
            continue;
        }
        let x = fields[3].parse::<i32>().ok()?;
        let y = fields[4].parse::<i32>().ok()?;
        let width = fields[5].parse::<u32>().ok()?;
        let height = fields[6].parse::<u32>().ok()?;
        if x < 0 || y < 0 || width == 0 || height == 0 {
            return None;
        }
        return Some((x as u32, y as u32, width, height));
    }
    None
}

fn pulse_available() -> bool {
    command_output("pactl", &["info"]).is_some()
}

fn pulse_default_sink() -> Option<String> {
    let sink = command_output("pactl", &["get-default-sink"])?;
    let sink = sink.trim();
    if sink.is_empty() {
        command_output("pactl", &["list", "short", "sinks"])?
            .lines()
            .filter_map(|line| line.split_whitespace().nth(1))
            .next()
            .map(str::to_string)
    } else {
        Some(sink.to_string())
    }
}

fn pulse_sources() -> Vec<MicrophoneInfo> {
    let Some(output) = command_output("pactl", &["list", "short", "sources"]) else {
        return Vec::new();
    };
    let default = command_output("pactl", &["get-default-source"])
        .map(|value| value.trim().to_string())
        .unwrap_or_default();
    let mut seen = std::collections::BTreeSet::new();
    let mut sources = Vec::new();

    for line in output.lines() {
        let Some(name) = line.split_whitespace().nth(1) else {
            continue;
        };
        if name.ends_with(".monitor") || !seen.insert(name.to_string()) {
            continue;
        }
        sources.push(MicrophoneInfo {
            id: name.to_string(),
            name: name.replace(['.', '_'], " "),
            is_default: name == default,
        });
    }

    if !sources.is_empty() && !sources.iter().any(|source| source.is_default) {
        if let Some(first) = sources.first_mut() {
            first.is_default = true;
        }
    }
    sources
}

fn system_audio_source() -> Option<String> {
    let sink = pulse_default_sink()?;
    Some(format!("{sink}.monitor"))
}

pub fn capabilities() -> Result<CapabilitySnapshot, PlatformError> {
    let available = ffmpeg_available();
    let pulse = available && pulse_available() && ffmpeg_has_pulse();
    let x11 = x11_info();
    let windows = if x11.is_some() { windows() } else { None };
    let window_capture = if x11.is_none() {
        Availability::Unavailable {
            reason: "Window capture requires an X11 display.".into(),
        }
    } else {
        match &windows {
            None => Availability::Unavailable {
                reason: "Install wmctrl to list recordable windows on X11.".into(),
            },
            Some(windows) if windows.is_empty() => Availability::Unavailable {
                reason: "No on-screen windows were found to record.".into(),
            },
            Some(_) => Availability::Supported,
        }
    };
    let region_capture = if x11.is_some() {
        Availability::Supported
    } else {
        Availability::Unavailable {
            reason: "Area capture requires an X11 display.".into(),
        }
    };
    let microphones = if pulse { pulse_sources() } else { Vec::new() };
    let system_audio_source = if pulse { system_audio_source() } else { None };
    let system_audio = if system_audio_source.is_some() && pulse {
        Availability::Supported
    } else if !available {
        Availability::Unavailable {
            reason: "Install ffmpeg and make sure it is on PATH.".into(),
        }
    } else if !pulse {
        Availability::Unavailable {
            reason: "A PulseAudio or PipeWire pulse server with an output sink is required.".into(),
        }
    } else {
        Availability::Unavailable {
            reason: "No PulseAudio output sink was found.".into(),
        }
    };
    let microphone_capture = if !microphones.is_empty() {
        Availability::Supported
    } else if !pulse {
        Availability::Unavailable {
            reason: "A PulseAudio or PipeWire pulse server is required for microphone capture."
                .into(),
        }
    } else {
        Availability::Unavailable {
            reason: "No PulseAudio input sources were found.".into(),
        }
    };

    let (os_name, os_version) = os_release();
    let displays = x11
        .as_ref()
        .map(|info| {
            vec![DisplayInfo {
                id: 0,
                name: format!("{} (X11)", info.name),
                width: info.width,
                height: info.height,
                refresh_hz: info.refresh_hz,
                scale_factor: 1.0,
                is_primary: true,
            }]
        })
        .unwrap_or_default();

    let mut limitations = vec![
        "Linux capture currently uses X11; Wayland portals are not implemented.".into(),
        "Hardware video encoding is not enabled in this Linux build.".into(),
        "Window capture records the window's screen rectangle; it does not follow the window while it moves.".into(),
        "Windows partly off-screen or on a display left of the X11 origin cannot be captured.".into(),
        "Pause/resume uses SIGSTOP/SIGCONT and may leave a timestamp gap.".into(),
    ];
    if !available {
        limitations.push("ffmpeg was not found on PATH.".into());
    }
    if !pulse {
        limitations.push("System audio and microphone capture require PulseAudio or PipeWire's pulse compatibility layer.".into());
    }
    if x11.is_none() {
        limitations.push(
            "No X11 display was detected. Run Legend inside an X11 session or install XWayland."
                .into(),
        );
    }

    Ok(CapabilitySnapshot {
        os_name,
        os_version,
        arch: env::consts::ARCH.into(),
        capture_backend: if available {
            if x11.is_some() {
                "X11 + FFmpeg".into()
            } else {
                "FFmpeg (X11 unavailable)".into()
            }
        } else {
            "FFmpeg unavailable".into()
        },
        // X11 does not have a macOS-style screen recording permission.
        screen_capture_permission: PermissionState::Granted,
        microphone_permission: PermissionState::Granted,
        system_audio,
        microphone_capture,
        displays,
        windows: windows.unwrap_or_default(),
        window_capture,
        region_capture,
        microphones,
        encoders: if available { encoders() } else { Vec::new() },
        limitations,
    })
}

/// Linux uses X11, where there is no OS-level screen recording permission.
pub fn request_screen_capture_permission() -> bool {
    true
}

/// Linux audio permissions are owned by the desktop/portal, not this backend.
pub fn request_microphone_permission() -> bool {
    true
}

#[derive(Default)]
struct Inner {
    child: Option<Child>,
    stdin: Option<ChildStdin>,
    status: BackendStatus,
    stderr: VecDeque<String>,
    stop_at: Option<Instant>,
    sigint_at: Option<Instant>,
}

pub struct LinuxRecorder {
    inner: Arc<Mutex<Inner>>,
}

impl LinuxRecorder {
    pub fn new() -> Result<Self, PlatformError> {
        Ok(Self {
            inner: Arc::new(Mutex::new(Inner::default())),
        })
    }

    fn start_recording(&mut self, plan: RecordingPlan) -> Result<(), PlatformError> {
        if plan.hardware == HardwarePreference::HardwareOnly {
            return Err(PlatformError::Backend(
                "Linux hardware encoding is not available in this build.".into(),
            ));
        }

        let x11 = x11_info().ok_or_else(|| {
            PlatformError::Backend(
                "No X11 display detected. Run Legend inside an X11 session.".into(),
            )
        })?;
        let source = display_for_x11(&x11)
            .ok_or_else(|| PlatformError::Backend("DISPLAY is not set.".into()))?;

        let (capture_x, capture_y, capture_width, capture_height) = match &plan.source {
            CaptureSource::Display { .. } => (0, 0, source.info.width, source.info.height),
            CaptureSource::Region {
                x,
                y,
                width,
                height,
                ..
            } => (*x, *y, *width, *height),
            CaptureSource::Window { window_id, .. } => {
                window_geometry(*window_id).ok_or_else(|| {
                    PlatformError::Backend(
                        "The selected window is no longer open or has moved off-screen.".into(),
                    )
                })?
            }
        };

        if capture_width < 16 || capture_height < 16 {
            return Err(PlatformError::Backend(
                "The selected capture area is too small.".into(),
            ));
        }

        let mut args: Vec<String> = vec![
            "-hide_banner".into(),
            "-loglevel".into(),
            "warning".into(),
            "-y".into(),
            "-f".into(),
            "x11grab".into(),
            "-framerate".into(),
            plan.fps.to_string(),
            "-draw_mouse".into(),
            if plan.include_cursor { "1" } else { "0" }.into(),
            "-video_size".into(),
            format!("{capture_width}x{capture_height}"),
            "-i".into(),
            x11_input_at(&source.display, capture_x, capture_y),
        ];

        let mut audio_inputs = Vec::new();
        let mut input_index = 1usize;
        if plan.capture_system_audio {
            let source = system_audio_source().ok_or_else(|| {
                PlatformError::Backend(
                    "System audio was requested, but no PulseAudio output sink is available."
                        .into(),
                )
            })?;
            args.extend(["-f".into(), "pulse".into(), "-i".into(), source]);
            audio_inputs.push(input_index);
            input_index += 1;
        }
        if let Some(microphone) = &plan.microphone_uid {
            args.extend(["-f".into(), "pulse".into(), "-i".into(), microphone.clone()]);
            audio_inputs.push(input_index);
        }

        if capture_width != plan.width || capture_height != plan.height {
            args.extend([
                "-vf".into(),
                format!("scale={}:{}:flags=lanczos", plan.width, plan.height),
            ]);
        }

        args.extend(["-map".into(), "0:v:0".into()]);

        let (video_codec, preset) = match plan.codec {
            VideoCodec::H264 => ("libx264", "veryfast"),
            VideoCodec::Hevc => ("libx265", "veryfast"),
            VideoCodec::Av1 => {
                return Err(PlatformError::Backend(
                    "AV1 encoding is not available in the Linux build.".into(),
                ))
            }
        };

        args.extend([
            "-c:v".into(),
            video_codec.into(),
            "-preset".into(),
            preset.into(),
            "-b:v".into(),
            plan.bitrate_bps.to_string(),
            "-maxrate".into(),
            plan.bitrate_bps.to_string(),
            "-bufsize".into(),
            plan.bitrate_bps.saturating_mul(2).to_string(),
            "-pix_fmt".into(),
            "yuv420p".into(),
        ]);
        if plan.codec == VideoCodec::Hevc {
            args.extend(["-tag:v".into(), "hvc1".into()]);
        }

        for index in &audio_inputs {
            args.extend(["-map".into(), format!("{index}:a:0")]);
        }
        if !audio_inputs.is_empty() {
            args.extend(["-c:a".into(), "aac".into(), "-b:a".into(), "192k".into()]);
        }

        args.extend([
            "-movflags".into(),
            "+faststart".into(),
            "-progress".into(),
            "pipe:1".into(),
            "-nostats".into(),
        ]);

        let mut command = Command::new(ffmpeg_bin());
        command
            .args(&args)
            .arg(&plan.output_path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        let mut child = command.spawn().map_err(|error| {
            PlatformError::Backend(format!(
                "Could not start '{}': {error}. Install ffmpeg and make sure it is on PATH.",
                ffmpeg_bin()
            ))
        })?;
        let stdin = child.stdin.take();
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| PlatformError::Backend("ffmpeg stdout was not available.".into()))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| PlatformError::Backend("ffmpeg stderr was not available.".into()))?;

        let encoder = format!("{video_codec} (software)");
        {
            let mut inner = self
                .inner
                .lock()
                .map_err(|_| PlatformError::Backend("recorder state lock was poisoned".into()))?;
            inner.child = Some(child);
            inner.stdin = stdin;
            inner.status = BackendStatus {
                state: SessionState::Recording,
                encoder: Some(encoder),
                path: Some(plan.output_path.clone()),
                ..BackendStatus::default()
            };
            inner.stderr.clear();
            inner.stop_at = None;
            inner.sigint_at = None;
        }

        spawn_progress_reader(Arc::clone(&self.inner), stdout);
        spawn_stderr_reader(Arc::clone(&self.inner), stderr);
        Ok(())
    }

    fn stop_recording(&mut self) -> Result<(), PlatformError> {
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| PlatformError::Backend("recorder state lock was poisoned".into()))?;
        if inner.child.is_none() {
            return Err(PlatformError::Backend("No recording is running.".into()));
        }

        if inner.status.state == SessionState::Paused {
            if let Some(child) = inner.child.as_ref() {
                let _ = signal_process(child.id(), "CONT");
            }
        }

        if let Some(stdin) = inner.stdin.as_mut() {
            stdin.write_all(b"q\n")?;
            stdin.flush()?;
        } else if let Some(child) = inner.child.as_ref() {
            let _ = signal_process(child.id(), "INT");
        }

        inner.status.state = SessionState::Finalizing;
        inner.stop_at = Some(Instant::now());
        Ok(())
    }

    fn set_paused_state(&mut self, paused: bool) -> Result<(), PlatformError> {
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| PlatformError::Backend("recorder state lock was poisoned".into()))?;
        let child = inner
            .child
            .as_ref()
            .ok_or_else(|| PlatformError::Backend("No recording is running.".into()))?;
        signal_process(child.id(), if paused { "STOP" } else { "CONT" })?;
        inner.status.state = if paused {
            SessionState::Paused
        } else {
            SessionState::Recording
        };
        Ok(())
    }

    fn snapshot(&self) -> BackendStatus {
        let Ok(mut inner) = self.inner.lock() else {
            return BackendStatus {
                state: SessionState::Error,
                message: Some("Recording state lock was poisoned.".into()),
                ..BackendStatus::default()
            };
        };

        let pid = inner.child.as_ref().map(Child::id);
        let exit = inner.child.as_mut().map(Child::try_wait);

        if let Some(result) = exit {
            match result {
                Ok(Some(exit)) => {
                    let output_exists = inner
                        .status
                        .path
                        .as_ref()
                        .map(|path| {
                            path.exists()
                                && std::fs::metadata(path)
                                    .map(|metadata| metadata.len() > 0)
                                    .unwrap_or(false)
                        })
                        .unwrap_or(false);
                    if let Some(path) = inner.status.path.as_ref() {
                        inner.status.file_bytes = std::fs::metadata(path)
                            .map(|metadata| metadata.len())
                            .unwrap_or(0);
                    }
                    inner.child = None;
                    inner.stdin = None;
                    inner.stop_at = None;
                    inner.sigint_at = None;
                    if exit.success() && output_exists {
                        inner.status.state = SessionState::Completed;
                        inner.status.message = None;
                    } else {
                        inner.status.state = SessionState::Error;
                        let detail = inner
                            .stderr
                            .iter()
                            .rev()
                            .take(4)
                            .cloned()
                            .collect::<Vec<_>>()
                            .into_iter()
                            .rev()
                            .collect::<Vec<_>>()
                            .join("  ");
                        inner.status.message = Some(if detail.is_empty() {
                            format!("ffmpeg exited with status {exit:?}.")
                        } else {
                            format!("ffmpeg could not finish the recording: {detail}")
                        });
                    }
                }
                Ok(None) => {
                    if let (Some(stop_at), Some(pid)) = (inner.stop_at, pid) {
                        if stop_at.elapsed() > PAUSE_GRACE && inner.sigint_at.is_none() {
                            let _ = signal_process(pid, "INT");
                            inner.sigint_at = Some(Instant::now());
                        }
                        if stop_at.elapsed() > STOP_GRACE {
                            if let Some(child) = inner.child.as_mut() {
                                let _ = child.kill();
                            }
                        }
                    }
                }
                Err(error) => {
                    inner.status.state = SessionState::Error;
                    inner.status.message = Some(format!("Could not check ffmpeg: {error}"));
                }
            }
        }

        inner.status.clone()
    }

    fn stop_for_drop(&mut self) {
        let Ok(mut inner) = self.inner.lock() else {
            return;
        };
        if let Some(stdin) = inner.stdin.as_mut() {
            let _ = stdin.write_all(b"q\n");
            let _ = stdin.flush();
        }
        if let Some(child) = inner.child.as_mut() {
            std::thread::sleep(Duration::from_millis(250));
            if child.try_wait().ok().flatten().is_none() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }
}

impl Drop for LinuxRecorder {
    fn drop(&mut self) {
        self.stop_for_drop();
    }
}

impl RecordingBackend for LinuxRecorder {
    type Error = PlatformError;

    fn start(&mut self, plan: RecordingPlan) -> Result<(), Self::Error> {
        self.start_recording(plan)
    }

    fn stop(&mut self) -> Result<(), Self::Error> {
        self.stop_recording()
    }

    fn set_paused(&mut self, paused: bool) -> Result<(), Self::Error> {
        self.set_paused_state(paused)
    }

    fn status(&self) -> BackendStatus {
        self.snapshot()
    }
}

fn signal_process(pid: u32, signal: &str) -> Result<(), PlatformError> {
    let status = Command::new("kill")
        .arg(format!("-{signal}"))
        .arg(pid.to_string())
        .status()?;
    if !status.success() {
        return Err(PlatformError::Backend(format!(
            "Could not send SIG{signal} to ffmpeg."
        )));
    }
    Ok(())
}

fn spawn_progress_reader(inner: Arc<Mutex<Inner>>, stdout: ChildStdout) {
    thread::spawn(move || {
        let reader = BufReader::new(stdout);
        for line in reader.lines().map_while(Result::ok) {
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let Ok(mut inner) = inner.lock() else {
                return;
            };
            if matches!(
                inner.status.state,
                SessionState::Completed | SessionState::Error
            ) {
                continue;
            }
            match key {
                "frame" => {
                    if let Ok(value) = value.parse() {
                        inner.status.frames_appended = value;
                    }
                }
                "drop_frames" => {
                    if let Ok(value) = value.parse() {
                        inner.status.frames_dropped = value;
                    }
                }
                "total_size" => {
                    if let Ok(value) = value.parse() {
                        inner.status.file_bytes = value;
                    }
                }
                "out_time_us" => {
                    if let Ok(value) = value.parse::<u64>() {
                        inner.status.duration_ms = value / 1000;
                    }
                }
                "out_time" => {
                    if let Some(value) = parse_time_ms(value) {
                        inner.status.duration_ms = value;
                    }
                }
                _ => {}
            }
        }
    });
}

fn spawn_stderr_reader(inner: Arc<Mutex<Inner>>, stderr: std::process::ChildStderr) {
    thread::spawn(move || {
        let reader = BufReader::new(stderr);
        for line in reader.lines().map_while(Result::ok) {
            if line.trim().is_empty() {
                continue;
            }
            let Ok(mut inner) = inner.lock() else {
                return;
            };
            inner.stderr.push_back(line);
            while inner.stderr.len() > 40 {
                inner.stderr.pop_front();
            }
        }
    });
}

fn parse_time_ms(value: &str) -> Option<u64> {
    let mut parts = value.split(':');
    let hours: u64 = parts.next()?.parse().ok()?;
    let minutes: u64 = parts.next()?.parse().ok()?;
    let seconds: f64 = parts.next()?.parse().ok()?;
    Some((hours * 3600 + minutes * 60) * 1000 + (seconds * 1000.0) as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn x11_input_adds_display_suffix() {
        assert_eq!(x11_input_at(":0", 0, 0), ":0.0+0,0");
        assert_eq!(x11_input_at(":0.0", 0, 0), ":0.0+0,0");
    }

    #[test]
    fn parses_ffmpeg_timestamps() {
        assert_eq!(parse_time_ms("00:01:02.500000"), Some(62_500));
        assert_eq!(parse_time_ms("01:00:00.000000"), Some(3_600_000));
    }

    #[test]
    fn parses_wmctrl_window_geometry_and_title() {
        let output = "0x03a00007  0 4242  100 50   1280 720  workstation Editor — Notes.md\n0x03a00008  1 4343  0 0 80 60 host Too small\n";
        let windows = parse_wmctrl_windows(output);
        assert_eq!(windows.len(), 1);
        assert_eq!(windows[0].id, 0x03a00007);
        assert_eq!(windows[0].width, 1280);
        assert_eq!(windows[0].height, 720);
        assert_eq!(windows[0].title, "Editor — Notes.md");
    }

    #[test]
    fn x11_input_places_the_capture_origin() {
        assert_eq!(x11_input_at(":0", 100, 50), ":0.0+100,50");
        assert_eq!(x11_input_at(":1.0", 0, 0), ":1.0+0,0");
    }

    #[test]
    fn parses_screen_line() {
        assert_eq!(
            parse_screen_size("Screen 0: minimum 8 x 8, current 1440 x 900, maximum 32767 x 32767"),
            Some((1440, 900))
        );
    }
}
