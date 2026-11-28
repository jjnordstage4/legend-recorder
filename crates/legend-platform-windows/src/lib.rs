//! Windows capture backend: GDI desktop capture through FFmpeg, plus
//! DirectShow microphone discovery. FFmpeg is an explicit runtime dependency;
//! the app looks for `ffmpeg.exe` beside the executable before using PATH.
//!
//! This first Windows build does not claim WASAPI loopback or hardware
//! encoding. Those capabilities are reported as unavailable instead of being
//! silently substituted.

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
    #[error("Windows capture backend: {0}")]
    Backend(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

const STOP_GRACE: Duration = Duration::from_secs(8);

#[derive(Clone, Debug)]
struct DesktopInfo {
    x: i32,
    y: i32,
    width: u32,
    height: u32,
}

fn new_command(program: &str) -> Command {
    #[allow(unused_mut)]
    let mut command = Command::new(program);
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        // Keep PowerShell and FFmpeg from flashing console windows behind the
        // GUI. This flag is ignored by console applications run from the CLI
        // in the same way.
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    command
}

fn command_output(program: &str, args: &[&str]) -> Option<String> {
    new_command(program)
        .args(args)
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map(|output| String::from_utf8_lossy(&output.stdout).into_owned())
}

fn command_all_output(program: &str, args: &[&str]) -> Option<String> {
    let output = new_command(program).args(args).output().ok()?;
    let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&output.stderr));
    Some(text)
}

fn ffmpeg_bin() -> String {
    if let Ok(value) = env::var("FFMPEG") {
        if !value.trim().is_empty() {
            return value;
        }
    }

    if let Ok(executable) = env::current_exe() {
        if let Some(directory) = executable.parent() {
            let candidate = directory.join("ffmpeg.exe");
            if candidate.is_file() {
                return candidate.to_string_lossy().into_owned();
            }
        }
    }

    "ffmpeg".into()
}

fn ffmpeg_available() -> bool {
    command_output(&ffmpeg_bin(), &["-version"]).is_some()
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

fn powershell(script: &str) -> Option<String> {
    for executable in ["powershell.exe", "powershell", "pwsh.exe", "pwsh"] {
        if let Some(output) = command_output(
            executable,
            &[
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-ExecutionPolicy",
                "Bypass",
                "-Command",
                script,
            ],
        ) {
            return Some(output);
        }
    }
    None
}

fn parse_desktop_output(output: &str) -> Option<DesktopInfo> {
    for line in output.lines().rev() {
        let values: Vec<i64> = line
            .split_whitespace()
            .filter_map(|value| value.parse().ok())
            .collect();
        if values.len() < 4 {
            continue;
        }
        let width = u32::try_from(values[2]).ok()?;
        let height = u32::try_from(values[3]).ok()?;
        if width > 0 && height > 0 {
            return Some(DesktopInfo {
                x: i32::try_from(values[0]).ok()?,
                y: i32::try_from(values[1]).ok()?,
                width,
                height,
            });
        }
    }
    None
}

fn desktop_info() -> Option<DesktopInfo> {
    let script = "Add-Type -AssemblyName System.Windows.Forms; $b=[System.Windows.Forms.Screen]::PrimaryScreen.Bounds; Write-Output \"$($b.X) $($b.Y) $($b.Width) $($b.Height)\"";
    let output = powershell(script)?;
    parse_desktop_output(&output)
}

fn parse_dshow_audio(output: &str) -> Vec<String> {
    let mut devices = Vec::new();
    for line in output.lines() {
        if !line.contains("(audio)") {
            continue;
        }
        let Some(start) = line.find('"') else {
            continue;
        };
        let rest = &line[start + 1..];
        let Some(end) = rest.find('"') else {
            continue;
        };
        let name = rest[..end].trim();
        if !name.is_empty() && !devices.iter().any(|device| device == name) {
            devices.push(name.to_string());
        }
    }
    devices
}

fn microphones() -> Vec<MicrophoneInfo> {
    let Some(output) = command_all_output(
        &ffmpeg_bin(),
        &[
            "-hide_banner",
            "-list_devices",
            "true",
            "-f",
            "dshow",
            "-i",
            "dummy",
        ],
    ) else {
        return Vec::new();
    };

    parse_dshow_audio(&output)
        .into_iter()
        .enumerate()
        .map(|(index, name)| MicrophoneInfo {
            id: name.clone(),
            name,
            is_default: index == 0,
        })
        .collect()
}

#[derive(Clone, Debug)]
struct WindowRecord {
    info: WindowInfo,
    x: i32,
    y: i32,
}

const WINDOW_SCRIPT: &str = r#"[Console]::OutputEncoding = [System.Text.Encoding]::UTF8; Add-Type -TypeDefinition 'using System; using System.Runtime.InteropServices; public class LegendWin32 { [DllImport("user32.dll")] public static extern bool SetProcessDPIAware(); [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr hWnd, out RECT lpRect); [StructLayout(LayoutKind.Sequential)] public struct RECT { public int Left; public int Top; public int Right; public int Bottom; } }'; [LegendWin32]::SetProcessDPIAware() | Out-Null; Get-Process | Where-Object { $_.MainWindowHandle -ne 0 -and $_.MainWindowTitle -ne '' } | ForEach-Object { $rect = [LegendWin32+RECT]::new(); if ([LegendWin32]::GetWindowRect($_.MainWindowHandle, [ref]$rect)) { $w = $rect.Right - $rect.Left; $h = $rect.Bottom - $rect.Top; Write-Output ("{0}`t{1}`t{2}`t{3}`t{4}`t{5}`t{6}" -f $_.MainWindowHandle.ToInt64(), $_.ProcessName, $_.MainWindowTitle, $rect.Left, $rect.Top, $w, $h) } }"#;

fn parse_window_output(output: &str) -> Vec<WindowRecord> {
    let mut windows = Vec::new();
    for line in output.lines() {
        let fields: Vec<&str> = line.splitn(7, '\t').collect();
        if fields.len() != 7 {
            continue;
        }
        let Ok(id) = fields[0].trim().parse::<u64>() else {
            continue;
        };
        let Ok(x) = fields[3].trim().parse::<i32>() else {
            continue;
        };
        let Ok(y) = fields[4].trim().parse::<i32>() else {
            continue;
        };
        let Ok(width) = fields[5].trim().parse::<u32>() else {
            continue;
        };
        let Ok(height) = fields[6].trim().parse::<u32>() else {
            continue;
        };
        let title = fields[2].trim();
        if id == 0 || title.is_empty() || width < 120 || height < 80 {
            continue;
        }
        windows.push(WindowRecord {
            info: WindowInfo {
                id,
                title: title.to_string(),
                app_name: fields[1].trim().to_string(),
                width,
                height,
                display_id: 0,
            },
            x,
            y,
        });
        if windows.len() >= 60 {
            break;
        }
    }
    windows
}

fn window_inventory() -> Option<Vec<WindowRecord>> {
    powershell(WINDOW_SCRIPT).map(|output| parse_window_output(&output))
}

fn window_record(id: u64) -> Option<WindowRecord> {
    window_inventory()?
        .into_iter()
        .find(|record| record.info.id == id)
}

fn os_version() -> String {
    command_output("cmd.exe", &["/C", "ver"])
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "Windows".into())
}

pub fn capabilities() -> Result<CapabilitySnapshot, PlatformError> {
    let available = ffmpeg_available();
    let desktop = desktop_info();
    let windows = if available { window_inventory() } else { None };
    let window_capture = if !available {
        Availability::Unavailable {
            reason: "Window capture requires ffmpeg. Install it or place ffmpeg.exe beside Legend-Recorder.exe.".into(),
        }
    } else {
        match &windows {
            None => Availability::Unavailable {
                reason: "Window capture could not enumerate windows with PowerShell.".into(),
            },
            Some(windows) if windows.is_empty() => Availability::Unavailable {
                reason: "No on-screen windows were found to record.".into(),
            },
            Some(_) => Availability::Supported,
        }
    };
    let region_capture = if available && desktop.is_some() {
        Availability::Supported
    } else if !available {
        Availability::Unavailable {
            reason: "Area capture requires ffmpeg. Install it or place ffmpeg.exe beside Legend-Recorder.exe.".into(),
        }
    } else {
        Availability::Unavailable {
            reason: "The primary display size could not be measured.".into(),
        }
    };
    let microphones = if available { microphones() } else { Vec::new() };
    let displays = desktop
        .as_ref()
        .map(|desktop| {
            vec![DisplayInfo {
                id: 0,
                name: "Windows desktop".into(),
                width: desktop.width,
                height: desktop.height,
                refresh_hz: 60.0,
                scale_factor: 1.0,
                is_primary: true,
            }]
        })
        .unwrap_or_default();
    let microphone_capture = if microphones.is_empty() {
        Availability::Unavailable {
            reason: if available {
                "No DirectShow microphone was found.".into()
            } else {
                "Install ffmpeg to enumerate DirectShow microphones.".into()
            },
        }
    } else {
        Availability::Supported
    };

    let mut limitations = vec![
        "Windows capture uses FFmpeg gdigrab; install ffmpeg or place ffmpeg.exe beside Legend-Recorder.exe.".into(),
        "Windows system-audio loopback is not implemented in this build.".into(),
        "Pause/resume is disabled on Windows in this build.".into(),
        "Hardware video encoding is not enabled in this build.".into(),
        "Window capture records the window's screen rectangle; it does not follow the window while it moves.".into(),
        "Area coordinates are relative to the primary display.".into(),
    ];
    if !available {
        limitations.push("ffmpeg was not found on PATH or beside the executable.".into());
    }
    if desktop.is_none() {
        limitations.push("The primary Windows desktop size could not be measured.".into());
    }

    Ok(CapabilitySnapshot {
        os_name: "Windows".into(),
        os_version: os_version(),
        arch: env::consts::ARCH.into(),
        capture_backend: if available {
            if desktop.is_some() {
                "GDI + FFmpeg".into()
            } else {
                "FFmpeg (desktop unavailable)".into()
            }
        } else {
            "FFmpeg unavailable".into()
        },
        screen_capture_permission: PermissionState::Granted,
        microphone_permission: PermissionState::Granted,
        system_audio: Availability::Unavailable {
            reason: "Windows system-audio loopback is not implemented in this build.".into(),
        },
        microphone_capture,
        displays,
        windows: windows
            .unwrap_or_default()
            .into_iter()
            .map(|record| record.info)
            .collect(),
        window_capture,
        region_capture,
        microphones,
        encoders: if available { encoders() } else { Vec::new() },
        limitations,
    })
}

pub fn request_screen_capture_permission() -> bool {
    true
}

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
}

pub struct WindowsRecorder {
    inner: Arc<Mutex<Inner>>,
}

impl WindowsRecorder {
    pub fn new() -> Result<Self, PlatformError> {
        Ok(Self {
            inner: Arc::new(Mutex::new(Inner::default())),
        })
    }

    fn start_recording(&mut self, plan: RecordingPlan) -> Result<(), PlatformError> {
        if plan.hardware == HardwarePreference::HardwareOnly {
            return Err(PlatformError::Backend(
                "Windows hardware encoding is not available in this build.".into(),
            ));
        }
        if plan.capture_system_audio {
            return Err(PlatformError::Backend(
                "Windows system-audio loopback is not implemented in this build.".into(),
            ));
        }

        let desktop = desktop_info().ok_or_else(|| {
            PlatformError::Backend("Could not measure the primary display.".into())
        })?;

        let (capture_x, capture_y, capture_width, capture_height) = match &plan.source {
            CaptureSource::Display { .. } => (desktop.x, desktop.y, desktop.width, desktop.height),
            CaptureSource::Region {
                x,
                y,
                width,
                height,
                ..
            } => {
                if *width < 16 || *height < 16 {
                    return Err(PlatformError::Backend(
                        "The selected capture area is too small.".into(),
                    ));
                }
                (
                    desktop
                        .x
                        .saturating_add(i32::try_from(*x).unwrap_or(i32::MAX)),
                    desktop
                        .y
                        .saturating_add(i32::try_from(*y).unwrap_or(i32::MAX)),
                    *width,
                    *height,
                )
            }
            CaptureSource::Window { window_id, .. } => {
                let record = window_record(*window_id).ok_or_else(|| {
                    PlatformError::Backend("The selected window is no longer open.".into())
                })?;
                (record.x, record.y, record.info.width, record.info.height)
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
            "gdigrab".into(),
            "-framerate".into(),
            plan.fps.to_string(),
            "-draw_mouse".into(),
            if plan.include_cursor { "1" } else { "0" }.into(),
            "-offset_x".into(),
            capture_x.to_string(),
            "-offset_y".into(),
            capture_y.to_string(),
            "-video_size".into(),
            format!("{capture_width}x{capture_height}"),
            "-i".into(),
            "desktop".into(),
        ];

        let mut audio_inputs = Vec::new();
        if let Some(microphone) = &plan.microphone_uid {
            args.extend([
                "-f".into(),
                "dshow".into(),
                "-i".into(),
                format!("audio={microphone}"),
            ]);
            audio_inputs.push(1usize);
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
                    "AV1 encoding is not available in the Windows build.".into(),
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

        let mut command = new_command(&ffmpeg_bin());
        command
            .args(&args)
            .arg(&plan.output_path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        let mut child = command.spawn().map_err(|error| {
            PlatformError::Backend(format!(
                "Could not start '{}': {error}. Install ffmpeg or place ffmpeg.exe beside the app.",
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

        if let Some(stdin) = inner.stdin.as_mut() {
            stdin.write_all(b"q\n")?;
            stdin.flush()?;
        } else if let Some(child) = inner.child.as_mut() {
            let _ = child.kill();
        }

        inner.status.state = SessionState::Finalizing;
        inner.stop_at = Some(Instant::now());
        Ok(())
    }

    fn set_paused_state(&mut self, _paused: bool) -> Result<(), PlatformError> {
        Err(PlatformError::Backend(
            "Pause/resume is not implemented on Windows in this build.".into(),
        ))
    }

    fn snapshot(&self) -> BackendStatus {
        let Ok(mut inner) = self.inner.lock() else {
            return BackendStatus {
                state: SessionState::Error,
                message: Some("Recording state lock was poisoned.".into()),
                ..BackendStatus::default()
            };
        };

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
                    if let Some(stop_at) = inner.stop_at {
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
            thread::sleep(Duration::from_millis(250));
            if child.try_wait().ok().flatten().is_none() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }
}

impl Drop for WindowsRecorder {
    fn drop(&mut self) {
        self.stop_for_drop();
    }
}

impl RecordingBackend for WindowsRecorder {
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
    fn parses_powershell_desktop_bounds() {
        let desktop = parse_desktop_output("0 0 1920 1080").expect("desktop");
        assert_eq!(desktop.x, 0);
        assert_eq!(desktop.y, 0);
        assert_eq!(desktop.width, 1920);
        assert_eq!(desktop.height, 1080);
    }

    #[test]
    fn parses_dshow_audio_names() {
        let output = r#"
[dshow @ 000001] "Microphone (Realtek(R) Audio)" (audio)
[dshow @ 000001]   Alternative name "@device_cm_{...}"
[dshow @ 000001] "Stereo Mix (Realtek(R) Audio)" (audio)
"#;
        assert_eq!(
            parse_dshow_audio(output),
            vec![
                "Microphone (Realtek(R) Audio)".to_string(),
                "Stereo Mix (Realtek(R) Audio)".to_string()
            ]
        );
    }

    #[test]
    fn parses_window_inventory() {
        let output = "12345\tCode\tLegend — main.rs\t100\t50\t1280\t720\n0\tignored\tNo handle\t0\t0\t0\t0\n";
        let windows = parse_window_output(output);
        assert_eq!(windows.len(), 1);
        assert_eq!(windows[0].info.id, 12345);
        assert_eq!(windows[0].info.app_name, "Code");
        assert_eq!(windows[0].info.title, "Legend — main.rs");
        assert_eq!(windows[0].info.width, 1280);
        assert_eq!(windows[0].x, 100);
    }

    #[test]
    fn parses_progress_time() {
        assert_eq!(parse_time_ms("00:00:02.500000"), Some(2_500));
    }
}
