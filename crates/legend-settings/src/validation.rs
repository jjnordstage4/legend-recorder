use std::path::{Path, PathBuf};

use chrono::{DateTime, Local};
use fs2::available_space;
use legend_core::{
    Availability, CapabilitySnapshot, CaptureSource, DisplayInfo, HardwarePreference,
    RecordingPlan, VideoCodec,
};
use legend_live::{DestinationError, StreamDestination};
use thiserror::Error;

use crate::settings::{
    expand_path, CaptureMode, LivePreset, LiveResolution, RecordingSettings, ResolutionPreset,
    SessionMode, MAX_AUDIO_BITRATE_KBPS, MAX_COUNTDOWN_SECS, MAX_FPS, MAX_KEYFRAME_INTERVAL_SECS,
    MAX_RESOLUTION_DIMENSION, MIN_AUDIO_BITRATE_KBPS, MIN_KEYFRAME_INTERVAL_SECS,
    MIN_RESOLUTION_DIMENSION,
};

pub const MIN_FREE_SPACE_BYTES: u64 = 1_073_741_824; // 1 GiB
pub const WARN_FREE_SPACE_BYTES: u64 = 5_368_709_120; // 5 GiB

pub const LIVE_DEFAULT_AUDIO_BITRATE_KBPS: u32 = 128;
pub const LIVE_MIN_AUDIO_BITRATE_KBPS: u32 = 32;
pub const LIVE_MAX_AUDIO_BITRATE_KBPS: u32 = 320;
pub const LIVE_MAX_VIDEO_BITRATE_KBPS: u32 = 200_000;
pub const LIVE_DEFAULT_KEYFRAME_INTERVAL_SECS: u32 = 2;
pub const LIVE_MIN_KEYFRAME_INTERVAL_SECS: u32 = 1;
pub const LIVE_MAX_KEYFRAME_INTERVAL_SECS: u32 = 10;
pub const LIVE_DEFAULT_FPS: u32 = 30;
pub const LIVE_MIN_FPS: u32 = 15;
pub const LIVE_MAX_FPS: u32 = 60;
/// Automatic live video bitrate bounds. The computed rate scales with the
/// resolved live frame size and frame rate so a preset never sends recording
/// bitrates such as 40 Mbps to a platform ingest.
pub const LIVE_AUTO_MIN_BITRATE_KBPS: u32 = 1_500;
pub const LIVE_AUTO_MAX_BITRATE_KBPS: u32 = 12_000;

/// A validated live destination. The stream key stays inside `destination`,
/// whose `Debug`/`Display` never print it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LivePlan {
    pub destination: StreamDestination,
    pub preset: LivePreset,
    pub resolution: LiveResolution,
    /// Frame-rate cap for the live encoder (the recording can run faster).
    pub fps: u32,
    /// Explicit bitrate override. `None` uses the preset rate or a safe
    /// automatic rate for the resolved live size.
    pub video_bitrate_kbps: Option<u32>,
    pub audio_bitrate_kbps: u32,
    pub keyframe_interval_secs: u32,
    pub reconnect: bool,
    pub adaptive_bitrate: bool,
}

/// The resolved live encoder target. The live encoder scales and caps frames
/// to this size and rate, so a 4K or 120 FPS recording never forces the same
/// load onto the stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LiveVideoTarget {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate_bps: u32,
}

impl LivePlan {
    /// Resolve the live encoder target from the recording dimensions and FPS.
    pub fn resolve_target(
        &self,
        source_width: u32,
        source_height: u32,
        source_fps: u32,
    ) -> LiveVideoTarget {
        let (width, height) = match self.resolution {
            LiveResolution::P720 => fit_live_dimensions(source_width, source_height, 1280, 720),
            LiveResolution::P1080 => fit_live_dimensions(source_width, source_height, 1920, 1080),
            LiveResolution::MatchRecording => {
                (even(source_width.max(2)), even(source_height.max(2)))
            }
        };
        let fps = source_fps.clamp(1, MAX_FPS).min(self.fps.max(1)).max(1);
        let bitrate_bps = match self.video_bitrate_kbps {
            Some(kbps) => kbps.saturating_mul(1_000),
            None => automatic_live_bitrate_bps(width, height, fps),
        };
        LiveVideoTarget {
            width: width.clamp(16, MAX_RESOLUTION_DIMENSION),
            height: height.clamp(16, MAX_RESOLUTION_DIMENSION),
            fps,
            bitrate_bps,
        }
    }

    /// Human-readable live target summary for preflight and CLI output.
    pub fn target_summary(&self, source_width: u32, source_height: u32, source_fps: u32) -> String {
        let target = self.resolve_target(source_width, source_height, source_fps);
        format!(
            "{}×{} at {} FPS, {:.1} Mbps video",
            target.width,
            target.height,
            target.fps,
            target.bitrate_bps as f64 / 1_000_000.0
        )
    }
}

fn fit_live_dimensions(
    source_width: u32,
    source_height: u32,
    max_width: u32,
    max_height: u32,
) -> (u32, u32) {
    let source_width = source_width.max(2) as f64;
    let source_height = source_height.max(2) as f64;
    let scale = (max_width as f64 / source_width)
        .min(max_height as f64 / source_height)
        .min(1.0);
    (
        even((source_width * scale).round().max(2.0) as u32),
        even((source_height * scale).round().max(2.0) as u32),
    )
}

fn automatic_live_bitrate_bps(width: u32, height: u32, fps: u32) -> u32 {
    // Similar to a camera H.264 rate: screen text stays readable at 0.12 bits
    // per pixel while 720p30 lands near 3.3 Mbps and 1080p30 near 7.5 Mbps.
    let raw_kbps = width as f64 * height as f64 * fps as f64 * 0.12 / 1_000.0;
    let kbps =
        (raw_kbps.round() as u32).clamp(LIVE_AUTO_MIN_BITRATE_KBPS, LIVE_AUTO_MAX_BITRATE_KBPS);
    kbps.saturating_mul(1_000)
}

#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum LiveSettingsError {
    #[error("Enter the RTMP or RTMPS server address, for example rtmps://host/live.")]
    MissingServer,
    #[error("Enter the stream key for live broadcasting.")]
    MissingKey,
    #[error("The live server address is not valid: {0}")]
    ServerAddress(String),
    #[error("The live destination is not valid: {0}")]
    Destination(String),
    #[error("Live video bitrate must be between 1 and {LIVE_MAX_VIDEO_BITRATE_KBPS} kbps.")]
    InvalidVideoBitrate,
    #[error(
        "Live audio bitrate must be between {LIVE_MIN_AUDIO_BITRATE_KBPS} and {LIVE_MAX_AUDIO_BITRATE_KBPS} kbps."
    )]
    InvalidAudioBitrate,
    #[error(
        "Live keyframe interval must be between {LIVE_MIN_KEYFRAME_INTERVAL_SECS} and {LIVE_MAX_KEYFRAME_INTERVAL_SECS} seconds."
    )]
    InvalidKeyframeInterval,
    #[error("Live frame rate must be between {LIVE_MIN_FPS} and {LIVE_MAX_FPS} FPS.")]
    InvalidFps,
}

/// Validate saved live settings with a stream key supplied at start time. The
/// key is never stored in settings; callers read it from the Keychain or a
/// field the user just typed. Returns `Ok(None)` when live is off.
///
/// The server address must contain only the scheme, host, optional port, and
/// one application path segment. A pasted full destination (with the key in
/// it) is rejected so the key cannot end up saved in `profiles.toml`.
pub fn validate_live(
    settings: &RecordingSettings,
    stream_key: Option<&str>,
) -> Result<Option<LivePlan>, LiveSettingsError> {
    if !settings.live.enabled {
        return Ok(None);
    }

    let server = settings.live.server_url.trim();
    if server.is_empty() {
        return Err(LiveSettingsError::MissingServer);
    }
    if server.chars().any(|c| c.is_control()) {
        return Err(LiveSettingsError::ServerAddress(
            "The server address contains control characters.".into(),
        ));
    }
    let Some((_, after_scheme)) = server.split_once("://") else {
        return Err(LiveSettingsError::ServerAddress(
            "Use rtmp:// or rtmps://, for example rtmps://ingest.example.com/live.".into(),
        ));
    };
    let path = after_scheme
        .split_once('/')
        .map(|(_, path)| path)
        .unwrap_or("");
    let segments: Vec<&str> = path
        .split('/')
        .filter(|segment| !segment.is_empty())
        .collect();
    match segments.len() {
        0 => {
            return Err(LiveSettingsError::ServerAddress(
                "Add the application path, for example rtmps://ingest.example.com/live, without the stream key."
                    .into(),
            ))
        }
        1 => {}
        _ => {
            return Err(LiveSettingsError::ServerAddress(
                "The server address must not include the stream key. Enter the address and application only, then enter the stream key separately."
                    .into(),
            ))
        }
    }

    // Probe the base address with a placeholder key so scheme, host, port,
    // credentials, and app are validated before the real key is combined.
    let probe = format!("{}/__legend_probe__", server.trim_end_matches('/'));
    StreamDestination::parse(&probe)
        .map_err(|error| LiveSettingsError::ServerAddress(live_address_message(error)))?;

    if let Some(kbps) = settings.live.bitrate_kbps {
        if kbps == 0 || kbps > LIVE_MAX_VIDEO_BITRATE_KBPS {
            return Err(LiveSettingsError::InvalidVideoBitrate);
        }
    }
    let audio_kbps = settings
        .live
        .audio_bitrate_kbps
        .unwrap_or(LIVE_DEFAULT_AUDIO_BITRATE_KBPS);
    if !(LIVE_MIN_AUDIO_BITRATE_KBPS..=LIVE_MAX_AUDIO_BITRATE_KBPS).contains(&audio_kbps) {
        return Err(LiveSettingsError::InvalidAudioBitrate);
    }
    let keyframe_interval_secs = settings.live.keyframe_interval_secs;
    if !(LIVE_MIN_KEYFRAME_INTERVAL_SECS..=LIVE_MAX_KEYFRAME_INTERVAL_SECS)
        .contains(&keyframe_interval_secs)
    {
        return Err(LiveSettingsError::InvalidKeyframeInterval);
    }

    // Presets cap the live picture and rate; Custom uses the saved live size
    // and frame-rate cap. An explicit bitrate always overrides the preset rate.
    let (resolution, fps, preset_bitrate_kbps) = match settings.live.preset.target() {
        Some((resolution, fps, bitrate_kbps)) => (resolution, fps, bitrate_kbps),
        None => {
            if !(LIVE_MIN_FPS..=LIVE_MAX_FPS).contains(&settings.live.fps) {
                return Err(LiveSettingsError::InvalidFps);
            }
            (
                settings.live.resolution,
                settings.live.fps,
                settings.live.bitrate_kbps,
            )
        }
    };
    let video_bitrate_kbps = settings.live.bitrate_kbps.or(preset_bitrate_kbps);

    let key = stream_key
        .map(str::trim)
        .filter(|key| !key.is_empty())
        .ok_or(LiveSettingsError::MissingKey)?;
    if key.chars().any(|c| c.is_control()) {
        return Err(LiveSettingsError::Destination(
            "The stream key contains control characters.".into(),
        ));
    }
    let combined = format!(
        "{}/{}",
        server.trim_end_matches('/'),
        key.trim_start_matches('/')
    );
    let destination = StreamDestination::parse(&combined)
        .map_err(|error| LiveSettingsError::Destination(live_address_message(error)))?;

    Ok(Some(LivePlan {
        destination,
        preset: settings.live.preset,
        resolution,
        fps,
        video_bitrate_kbps,
        audio_bitrate_kbps: audio_kbps,
        keyframe_interval_secs,
        reconnect: settings.live.reconnect,
        adaptive_bitrate: settings.live.adaptive_bitrate,
    }))
}

fn live_address_message(error: DestinationError) -> String {
    match error {
        DestinationError::UnsupportedScheme => {
            "Use rtmp:// or rtmps://, for example rtmps://ingest.example.com/live.".into()
        }
        DestinationError::MissingHost => "The server address needs a host name.".into(),
        DestinationError::CredentialsInUrl => {
            "Do not put a user name or password in the server address.".into()
        }
        DestinationError::MissingStreamKey => {
            "Enter the server address and application without the stream key, then enter the stream key separately."
                .into()
        }
        DestinationError::Malformed => "The server address or port is not valid.".into(),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
    Info,
}

impl Severity {
    pub fn label(self) -> &'static str {
        match self {
            Severity::Error => "Error",
            Severity::Warning => "Warning",
            Severity::Info => "Info",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ValidationIssue {
    pub field: &'static str,
    pub severity: Severity,
    pub message: String,
}

#[derive(Clone, Debug, Default)]
pub struct ValidationReport {
    pub issues: Vec<ValidationIssue>,
    pub plan: Option<RecordingPlan>,
}

#[derive(Clone, Debug, Default)]
struct NamingContext {
    source: String,
    app: String,
    window: String,
    display: String,
}

impl ValidationReport {
    pub fn has_errors(&self) -> bool {
        self.issues
            .iter()
            .any(|issue| issue.severity == Severity::Error)
    }

    pub fn first_error(&self) -> Option<&str> {
        self.issues
            .iter()
            .find(|issue| issue.severity == Severity::Error)
            .map(|issue| issue.message.as_str())
    }

    pub fn warnings(&self) -> Vec<&ValidationIssue> {
        self.issues
            .iter()
            .filter(|issue| issue.severity == Severity::Warning)
            .collect()
    }

    pub fn can_start(&self) -> bool {
        self.plan.is_some() && !self.has_errors()
    }
}

/// Validate the complete recording configuration against this exact machine,
/// then produce a backend-ready plan. Nothing is silently downgraded.
pub fn validate(
    settings: &RecordingSettings,
    caps: &CapabilitySnapshot,
    now: DateTime<Local>,
) -> ValidationReport {
    validate_for(settings, caps, now, SessionMode::Record)
}

/// Validate the configuration for one session mode. `SessionMode::Stream`
/// validates a stream-only session: no file is written, the capture runs at
/// the live target size and frame rate, H.264 feeds the live encoder, and
/// file-only checks (output folder, free space, recording codec and filename)
/// are skipped. The live destination is checked with a placeholder key; the
/// caller checks the real key at start time.
pub fn validate_for(
    settings: &RecordingSettings,
    caps: &CapabilitySnapshot,
    now: DateTime<Local>,
    mode: SessionMode,
) -> ValidationReport {
    let stream_only = mode == SessionMode::Stream;
    let mut issues = Vec::new();

    if !caps.screen_capture_permission.is_granted() {
        issues.push(issue(
            "permission",
            Severity::Error,
            "Screen Recording permission is required. Grant it in System Settings → Privacy & Security → Screen Recording, then relaunch Legend.",
        ));
    }

    let mut display = match settings.capture.display_id {
        Some(id) => {
            let found = caps.display(id).cloned();
            if found.is_none() {
                issues.push(issue(
                    "display",
                    Severity::Error,
                    "The selected display is no longer connected. Choose another display.",
                ));
            }
            found
        }
        None => caps.default_display().cloned(),
    };

    if display.is_none() && caps.displays.is_empty() {
        issues.push(issue(
            "display",
            Severity::Error,
            "No displays were detected.",
        ));
    }

    // Resolve the source before dimensions: a window or area has its own
    // native size, which resolution presets are fitted to.
    let mut capture_size: Option<(u32, u32)> = None;
    let mut source: Option<CaptureSource> = None;
    let mut source_label = String::new();
    let mut naming = NamingContext::default();

    match settings.capture.mode {
        CaptureMode::Display => {
            if let Some(selected) = display.as_ref() {
                capture_size = Some((selected.width.max(2), selected.height.max(2)));
                source = Some(CaptureSource::Display {
                    display_id: selected.id,
                });
                source_label = format!("Entire screen · {}", selected.name);
                naming.source = selected.name.clone();
                naming.display = selected.name.clone();
            }
        }
        CaptureMode::Window => {
            if let Availability::Unavailable { reason } = &caps.window_capture {
                issues.push(issue("window", Severity::Error, reason.clone()));
            }
            match settings.capture.window_id {
                Some(id) => match caps.window(id).cloned() {
                    Some(window) => {
                        if window.width < 2 || window.height < 2 {
                            issues.push(issue(
                                "window",
                                Severity::Error,
                                "The selected window is too small to record.",
                            ));
                        } else {
                            if let Some(containing) = caps.display(window.display_id).cloned() {
                                display = Some(containing);
                            }
                            capture_size = Some((window.width, window.height));
                            source_label = window.label();
                            naming.app = window.app_name.trim().to_string();
                            naming.window = window.title.trim().to_string();
                            if let Some(containing) = caps.display(window.display_id) {
                                naming.display = containing.name.clone();
                            }
                            naming.source = match (naming.app.is_empty(), naming.window.is_empty())
                            {
                                (false, false) => {
                                    format!("{} - {}", naming.app, naming.window)
                                }
                                (false, true) => naming.app.clone(),
                                (true, false) => naming.window.clone(),
                                (true, true) => "Window".to_string(),
                            };
                            source = Some(CaptureSource::Window {
                                window_id: window.id,
                                title: window.title.clone(),
                            });
                        }
                    }
                    None => issues.push(issue(
                        "window",
                        Severity::Error,
                        "The selected window is no longer open. Choose another window.",
                    )),
                },
                None => issues.push(issue(
                    "window",
                    Severity::Error,
                    "Choose a window to record.",
                )),
            }
        }
        CaptureMode::Region => {
            if let Availability::Unavailable { reason } = &caps.region_capture {
                issues.push(issue("region", Severity::Error, reason.clone()));
            }
            match (settings.capture.region, display.as_ref()) {
                (None, _) => {
                    issues.push(issue("region", Severity::Error, "Set an area to record."))
                }
                (Some(region), Some(selected)) => {
                    let right = region.x.checked_add(region.width);
                    let bottom = region.y.checked_add(region.height);
                    if region.width < 16 || region.height < 16 {
                        issues.push(issue(
                            "region",
                            Severity::Error,
                            "The capture area must be at least 16×16 pixels.",
                        ));
                    } else if right.is_none_or(|right| right > selected.width)
                        || bottom.is_none_or(|bottom| bottom > selected.height)
                    {
                        issues.push(issue(
                            "region",
                            Severity::Error,
                            format!(
                                "The capture area extends beyond {}×{}; move or resize it.",
                                selected.width, selected.height
                            ),
                        ));
                    } else {
                        capture_size = Some((region.width, region.height));
                        source_label = format!(
                            "Area {}×{} at {},{} · {}",
                            region.width, region.height, region.x, region.y, selected.name
                        );
                        naming.source = format!("{} area", selected.name);
                        naming.display = selected.name.clone();
                        source = Some(CaptureSource::Region {
                            display_id: selected.id,
                            x: region.x,
                            y: region.y,
                            width: region.width,
                            height: region.height,
                        });
                    }
                }
                (Some(_), None) => {}
            }
        }
    }

    // A stream-only session captures at the live target size and rate. The
    // destination shape is checked with a placeholder key here; the real key
    // is checked when the session starts.
    let mut stream_target: Option<LiveVideoTarget> = None;
    if stream_only {
        if !settings.live.enabled {
            issues.push(issue(
                "live",
                Severity::Error,
                "Live streaming is off. Turn on Live streaming in the Stream tab, or choose Record mode.",
            ));
        } else {
            match validate_live(settings, Some("legend-plan-probe-key")) {
                Ok(Some(plan)) => {
                    if let Some((width, height)) = capture_size {
                        stream_target =
                            Some(plan.resolve_target(width, height, settings.video.fps));
                    }
                }
                Ok(None) => {}
                Err(error) => issues.push(issue("live", Severity::Error, error.to_string())),
            }
        }
    }

    let mut dimensions: Option<(u32, u32)> = None;
    if stream_only {
        if let Some(target) = stream_target {
            if target.width < MIN_RESOLUTION_DIMENSION || target.height < MIN_RESOLUTION_DIMENSION {
                issues.push(issue(
                    "resolution",
                    Severity::Error,
                    "The live picture is too small to capture.",
                ));
            } else if target.width > MAX_RESOLUTION_DIMENSION
                || target.height > MAX_RESOLUTION_DIMENSION
            {
                issues.push(issue(
                    "resolution",
                    Severity::Error,
                    format!(
                        "{} exceeds the {} pixel output limit.",
                        format_dimensions(target.width, target.height),
                        MAX_RESOLUTION_DIMENSION
                    ),
                ));
            } else {
                dimensions = Some((target.width, target.height));
            }
        }
    } else {
        if let ResolutionPreset::Custom { width, height } = settings.video.resolution {
            if width < MIN_RESOLUTION_DIMENSION || height < MIN_RESOLUTION_DIMENSION {
                issues.push(issue(
                    "resolution",
                    Severity::Error,
                    format!(
                        "Custom resolution must be at least {}×{} pixels.",
                        MIN_RESOLUTION_DIMENSION, MIN_RESOLUTION_DIMENSION
                    ),
                ));
            } else if width > MAX_RESOLUTION_DIMENSION || height > MAX_RESOLUTION_DIMENSION {
                issues.push(issue(
                    "resolution",
                    Severity::Error,
                    format!(
                        "Custom resolution cannot exceed {}×{}; 8K UHD is 7680×4320.",
                        MAX_RESOLUTION_DIMENSION, MAX_RESOLUTION_DIMENSION
                    ),
                ));
            }
        }

        dimensions = capture_size.map(|(width, height)| {
            resolve_dimensions_for(width, height, settings.video.resolution)
        });
        if let (Some((capture_width, capture_height)), Some((width, height))) =
            (capture_size, dimensions)
        {
            if width > MAX_RESOLUTION_DIMENSION || height > MAX_RESOLUTION_DIMENSION {
                issues.push(issue(
                    "resolution",
                    Severity::Error,
                    format!(
                        "{} exceeds the {} pixel output limit.",
                        format_dimensions(width, height),
                        MAX_RESOLUTION_DIMENSION
                    ),
                ));
            } else if width > capture_width || height > capture_height {
                issues.push(issue(
                    "resolution",
                    Severity::Warning,
                    format!(
                        "{} is larger than the {}×{} source; the capture will be upscaled.",
                        format_dimensions(width, height),
                        capture_width,
                        capture_height
                    ),
                ));
            }
        }
    }

    let fps = if stream_only {
        stream_target
            .map(|target| target.fps)
            .unwrap_or(settings.video.fps)
    } else {
        settings.video.fps
    };
    if !stream_only {
        if fps == 0 || fps > MAX_FPS {
            issues.push(issue(
                "fps",
                Severity::Error,
                format!("Frame rate must be between 1 and {MAX_FPS} FPS."),
            ));
        } else if settings.capture.mode == CaptureMode::Display {
            if let Some(display) = display.as_ref() {
                if display.refresh_hz > 0.0 && fps as f32 > display.refresh_hz * 1.05 {
                    issues.push(issue(
                        "fps",
                        Severity::Warning,
                        format!(
                            "{} FPS exceeds the display's {:.0} Hz refresh rate; repeated frames will be encoded.",
                            fps, display.refresh_hz
                        ),
                    ));
                }
            }
        }
    }

    // Stream-only captures H.264 and feeds the live encoder; the chosen
    // recording codec and hardware preference apply only to file sessions.
    let codec = if stream_only {
        VideoCodec::H264
    } else {
        settings.video.codec
    };
    let hardware = if stream_only {
        if caps.hardware_encoder_for(VideoCodec::H264).is_some() {
            HardwarePreference::HardwareOnly
        } else {
            HardwarePreference::PreferHardware
        }
    } else {
        settings.encoder.hardware
    };
    let encoder = caps.encoder_for(codec);
    let hardware_encoder = caps.hardware_encoder_for(codec);

    if encoder.is_none() {
        issues.push(issue(
            "codec",
            Severity::Error,
            if stream_only {
                "No H.264 encoder is available on this machine for live streaming.".to_string()
            } else {
                format!(
                    "No {} encoder is available on this machine in this build.",
                    codec.label()
                )
            },
        ));
    }

    match hardware {
        HardwarePreference::HardwareOnly if hardware_encoder.is_none() => {
            issues.push(issue(
                "hardware",
                Severity::Error,
                format!(
                    "{} hardware encoding is not available. Select Prefer or Automatic to allow a software encoder.",
                    codec.label()
                ),
            ));
        }
        HardwarePreference::PreferHardware if hardware_encoder.is_none() && encoder.is_some() => {
            issues.push(issue(
                "hardware",
                Severity::Warning,
                format!(
                    "No hardware {} encoder was detected; the platform will choose an encoder.",
                    codec.label()
                ),
            ));
        }
        HardwarePreference::SoftwareOnly => {}
        _ => {}
    }

    if settings.audio.system_audio {
        match &caps.system_audio {
            Availability::Supported => {}
            Availability::RequiresPermission { detail } => {
                if caps.screen_capture_permission.is_granted() {
                    issues.push(issue("system_audio", Severity::Error, detail.clone()));
                }
            }
            Availability::Unavailable { reason } => {
                issues.push(issue("system_audio", Severity::Error, reason.clone()));
            }
        }
    }

    let mut microphone_uid = None;
    if settings.audio.microphone {
        match caps.microphone_permission {
            legend_core::PermissionState::Granted => {}
            legend_core::PermissionState::Denied => issues.push(issue(
                "microphone",
                Severity::Error,
                "Microphone access is not granted. Allow Legend in System Settings → Privacy & Security → Microphone.",
            )),
            legend_core::PermissionState::Restricted => issues.push(issue(
                "microphone",
                Severity::Error,
                "Microphone access is restricted by this system's policy.",
            )),
            legend_core::PermissionState::NotDetermined => issues.push(issue(
                "microphone",
                Severity::Error,
                "Microphone access has not been requested yet. Allow Legend, then try again.",
            )),
            // Do not claim access is granted when the native probe could not
            // determine it, and do not block a recording that may work: macOS
            // reports a real access error if it denies the device.
            legend_core::PermissionState::Unknown => issues.push(issue(
                "microphone",
                Severity::Warning,
                "macOS could not confirm microphone access yet; it will confirm access when the recording starts.",
            )),
        }
        if let Availability::Unavailable { reason } = &caps.microphone_capture {
            issues.push(issue("microphone", Severity::Error, reason.clone()));
        }

        let selected = settings
            .audio
            .microphone_id
            .as_ref()
            .and_then(|id| caps.microphones.iter().find(|mic| &mic.id == id))
            .or_else(|| caps.default_microphone());

        match selected {
            Some(microphone) => microphone_uid = Some(microphone.id.clone()),
            None => issues.push(issue(
                "microphone",
                Severity::Error,
                "No microphone was found. Connect one or turn off the microphone.",
            )),
        }
    }

    let directory_setting = settings.output.directory.trim();
    if !stream_only && directory_setting.is_empty() {
        issues.push(issue("output", Severity::Error, "Choose an output folder."));
    }
    let directory = expand_path(directory_setting);

    if !stream_only && !directory_setting.is_empty() {
        if let Err(error) = std::fs::create_dir_all(&directory) {
            issues.push(issue(
                "output",
                Severity::Error,
                format!("The output folder could not be created: {error}"),
            ));
        } else {
            match available_space(&directory) {
                Ok(bytes) if bytes < MIN_FREE_SPACE_BYTES => {
                    issues.push(issue(
                        "storage",
                        Severity::Error,
                        format!(
                            "Only {:.1} GB is free at the output folder; at least 1 GB is required.",
                            bytes as f64 / 1_000_000_000.0
                        ),
                    ));
                }
                Ok(bytes) if bytes < WARN_FREE_SPACE_BYTES => {
                    issues.push(issue(
                        "storage",
                        Severity::Warning,
                        format!(
                            "Only {:.1} GB is free at the output folder. Long recordings may fill the disk.",
                            bytes as f64 / 1_000_000_000.0
                        ),
                    ));
                }
                _ => {}
            }
        }
    }

    if settings.output.auto_stop_minutes > 1440 {
        issues.push(issue(
            "auto_stop",
            Severity::Error,
            "Auto-stop must be between 0 and 1440 minutes.",
        ));
    }

    if settings.capture.countdown_secs > MAX_COUNTDOWN_SECS {
        issues.push(issue(
            "countdown",
            Severity::Error,
            format!("Start delay must be between 0 and {MAX_COUNTDOWN_SECS} seconds."),
        ));
    }

    if !stream_only
        && !(MIN_KEYFRAME_INTERVAL_SECS..=MAX_KEYFRAME_INTERVAL_SECS)
            .contains(&settings.video.keyframe_interval_secs)
    {
        issues.push(issue(
            "keyframe_interval",
            Severity::Error,
            format!(
                "Recording keyframe interval must be between {MIN_KEYFRAME_INTERVAL_SECS} and {MAX_KEYFRAME_INTERVAL_SECS} seconds."
            ),
        ));
    }

    if !stream_only
        && !(MIN_AUDIO_BITRATE_KBPS..=MAX_AUDIO_BITRATE_KBPS)
            .contains(&settings.audio.audio_bitrate_kbps)
    {
        issues.push(issue(
            "audio_bitrate",
            Severity::Error,
            format!(
                "MP4/MOV audio bitrate must be between {MIN_AUDIO_BITRATE_KBPS} and {MAX_AUDIO_BITRATE_KBPS} kbps."
            ),
        ));
    }

    if !stream_only {
        if let Some(kbps) = settings.encoder.bitrate_kbps {
            if kbps == 0 {
                issues.push(issue(
                    "bitrate",
                    Severity::Error,
                    "Bitrate must be greater than zero, or left automatic.",
                ));
            } else if codec.is_prores() {
                issues.push(issue(
                    "bitrate",
                    Severity::Warning,
                    format!(
                        "{} keeps constant quality; the manual bitrate is ignored.",
                        codec.label()
                    ),
                ));
            }
        }
    }

    let has_errors = issues.iter().any(|issue| issue.severity == Severity::Error);

    let plan = if has_errors {
        None
    } else if stream_only {
        match (display, dimensions, source, stream_target) {
            (Some(display), Some((width, height)), Some(source), Some(target)) => {
                Some(RecordingPlan {
                    output_path: PathBuf::new(),
                    source,
                    display_id: display.id,
                    display_name: display.name,
                    source_label,
                    width,
                    height,
                    fps,
                    codec,
                    hardware,
                    bitrate_bps: target.bitrate_bps,
                    capture_system_audio: settings.audio.system_audio,
                    audio_bitrate_kbps: settings.audio.audio_bitrate_kbps,
                    microphone_uid,
                    include_cursor: settings.capture.include_cursor,
                    exclude_legend_windows: settings.capture.exclude_legend_windows,
                    low_impact: settings.performance.low_impact,
                    record_to_file: false,
                    keyframe_interval_secs: 2,
                })
            }
            _ => None,
        }
    } else {
        match (display, dimensions, source) {
            (Some(display), Some((width, height)), Some(source)) => {
                let bitrate_bps = resolved_bitrate(settings, codec, width, height, fps);
                let file_name = render_file_name(settings, codec, now, &naming);
                let output_path = unique_output_path(&directory, &file_name);

                Some(RecordingPlan {
                    output_path,
                    source,
                    display_id: display.id,
                    display_name: display.name,
                    source_label,
                    width,
                    height,
                    fps,
                    codec,
                    hardware,
                    bitrate_bps,
                    capture_system_audio: settings.audio.system_audio,
                    audio_bitrate_kbps: settings.audio.audio_bitrate_kbps,
                    microphone_uid,
                    include_cursor: settings.capture.include_cursor,
                    exclude_legend_windows: settings.capture.exclude_legend_windows,
                    low_impact: settings.performance.low_impact,
                    record_to_file: true,
                    keyframe_interval_secs: settings.video.keyframe_interval_secs,
                })
            }
            _ => None,
        }
    };

    ValidationReport { issues, plan }
}

/// Fit a preset to the display's aspect ratio instead of stretching it.
pub fn resolve_dimensions(preset: ResolutionPreset, display: &DisplayInfo) -> (u32, u32) {
    resolve_dimensions_for(display.width, display.height, preset)
}

/// Fit a preset to an arbitrary source size (window or area).
///
/// A preset always produces the requested height, preserving the source aspect
/// ratio. Selecting 4K or 8K on a smaller display therefore upscales rather
/// than silently recording at the display's native size; validation reports
/// that upscale as a warning. Custom dimensions are used exactly as requested
/// and are bounds-checked by [`validate`].
pub fn resolve_dimensions_for(width: u32, height: u32, preset: ResolutionPreset) -> (u32, u32) {
    let native_width = even(width.max(2));
    let native_height = even(height.max(2));

    let target_height = match preset {
        ResolutionPreset::Native => return (native_width, native_height),
        ResolutionPreset::P720 => 720,
        ResolutionPreset::P1080 => 1080,
        ResolutionPreset::P1440 => 1440,
        ResolutionPreset::Uhd4k => 2160,
        ResolutionPreset::Uhd8k => 4320,
        ResolutionPreset::Custom { width, height } => {
            return (even(width.max(2)), even(height.max(2)))
        }
    };

    let target_width =
        (target_height as f64 * native_width as f64 / native_height as f64).round() as u32;
    fit_within_max(even(target_width), even(target_height))
}

/// Keep a preset inside the 8K output box without changing its aspect ratio.
/// An ultrawide 8K preset, for example, becomes 8192×2304 instead of a 15360
/// pixel-wide frame that no encoder would accept.
fn fit_within_max(width: u32, height: u32) -> (u32, u32) {
    if width <= MAX_RESOLUTION_DIMENSION && height <= MAX_RESOLUTION_DIMENSION {
        return (width, height);
    }

    let scale = (MAX_RESOLUTION_DIMENSION as f64 / width as f64)
        .min(MAX_RESOLUTION_DIMENSION as f64 / height as f64);
    (
        even((width as f64 * scale).round() as u32),
        even((height as f64 * scale).round() as u32),
    )
}

fn resolved_bitrate(
    settings: &RecordingSettings,
    codec: VideoCodec,
    width: u32,
    height: u32,
    fps: u32,
) -> u32 {
    // Apple ProRes keeps constant quality; a bitrate target does not apply.
    if codec.is_prores() {
        return 0;
    }
    if let Some(kbps) = settings.encoder.bitrate_kbps {
        // 600 Mbps leaves room for 8K at high frame rates while keeping a
        // manual value inside what AVFoundation and common hardware encoders
        // accept.
        return kbps.saturating_mul(1_000).clamp(500_000, 600_000_000);
    }

    // Screen recordings need more headroom than camera footage: text edges
    // show compression artifacts at camera-style bitrates, especially when a
    // hardware encoder is in use. These values keep UI text crisp at native
    // resolutions and still cap long recordings at a predictable size.
    let bits_per_pixel = match codec {
        VideoCodec::H264 => 0.15,
        VideoCodec::Hevc => 0.11,
        VideoCodec::Av1 => 0.090,
        VideoCodec::ProRes422Lt
        | VideoCodec::ProRes422
        | VideoCodec::ProRes422Hq
        | VideoCodec::ProRes4444 => 0.0,
    };
    let raw = width as f64 * height as f64 * fps as f64 * bits_per_pixel;
    // 8K60 H.264 needs roughly 300 Mbps at this screen-tuned bpp, and 8K120
    // roughly double that. The old 120 Mbps cap starved both.
    raw.clamp(6_000_000.0, 600_000_000.0) as u32
}

fn render_file_name(
    settings: &RecordingSettings,
    codec: VideoCodec,
    now: DateTime<Local>,
    naming: &NamingContext,
) -> String {
    let template = settings.output.filename_template.trim();
    let template = if template.is_empty() {
        "Recording"
    } else {
        template
    };

    let replaced = template
        .replace("{source}", &naming.source)
        .replace("{app}", &naming.app)
        .replace("{window}", &naming.window)
        .replace("{display}", &naming.display)
        .replace("{date}", &now.format("%Y-%m-%d").to_string())
        .replace("{time}", &now.format("%H-%M-%S").to_string())
        .replace("{codec}", codec.shim_id())
        .replace("{profile}", "default");

    let mut safe: String = replaced
        .chars()
        .map(|character| {
            if character.is_alphanumeric() || "-_. ()".contains(character) {
                character
            } else {
                '_'
            }
        })
        .collect();

    while safe.contains("  ") {
        safe = safe.replace("  ", " ");
    }
    safe = safe
        .trim_matches(|character: char| character == ' ' || character == '.')
        .to_string();

    // A window title can be longer than the filesystem's name limit. Keep the
    // date/time suffix useful by bounding only the source-derived stem.
    if safe.chars().count() > 180 {
        safe = safe.chars().take(180).collect();
        safe = safe.trim_end_matches([' ', '.']).to_string();
    }

    if safe.is_empty() {
        safe = "Recording".to_string();
    }

    // Strip only a real media suffix (`.mp4` or `.mov`). `Path::file_stem`
    // would also treat a dot inside a user filename (for example
    // `after-0.2-settings`) as an extension and silently truncate it.
    let lower = safe.to_ascii_lowercase();
    let stem = if lower.ends_with(".mp4") || lower.ends_with(".mov") {
        safe[..safe.len() - 4].trim_end_matches('.').to_string()
    } else {
        safe.trim_end_matches('.').to_string()
    };
    let stem = if stem.is_empty() {
        "Recording".to_string()
    } else {
        stem
    };

    format!("{stem}.{}", codec.container_extension())
}

fn unique_output_path(directory: &Path, file_name: &str) -> PathBuf {
    let candidate = directory.join(file_name);
    if !candidate.exists() {
        return candidate;
    }

    // ProRes recordings use `.mov`; H.264, HEVC, and AV1 use `.mp4`.
    let extension = Path::new(file_name)
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or("mp4");
    let stem = Path::new(file_name)
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("Recording");

    for suffix in 2..=999 {
        let candidate = directory.join(format!("{stem}-{suffix}.{extension}"));
        if !candidate.exists() {
            return candidate;
        }
    }

    directory.join(format!(
        "{stem}-{}.{extension}",
        Local::now().timestamp_millis()
    ))
}

fn even(value: u32) -> u32 {
    (value & !1).max(2)
}

fn format_dimensions(width: u32, height: u32) -> String {
    format!("{width}×{height}")
}

fn issue(field: &'static str, severity: Severity, message: impl Into<String>) -> ValidationIssue {
    ValidationIssue {
        field,
        severity,
        message: message.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::RegionSettings;
    use legend_core::{
        Availability, CapabilitySnapshot, DisplayInfo, EncoderInfo, MicrophoneInfo,
        PermissionState, WindowInfo,
    };

    fn capabilities() -> CapabilitySnapshot {
        CapabilitySnapshot {
            os_name: "macOS".into(),
            os_version: "15.0".into(),
            arch: "x86_64".into(),
            capture_backend: "ScreenCaptureKit".into(),
            screen_capture_permission: PermissionState::Granted,
            microphone_permission: PermissionState::Granted,
            system_audio: Availability::Supported,
            microphone_capture: Availability::Supported,
            displays: vec![DisplayInfo {
                id: 1,
                name: "Built-in Display".into(),
                width: 1920,
                height: 1080,
                refresh_hz: 60.0,
                scale_factor: 2.0,
                is_primary: true,
            }],
            windows: vec![WindowInfo {
                id: 77,
                title: "Example Document".into(),
                app_name: "Writer".into(),
                width: 1280,
                height: 720,
                display_id: 1,
            }],
            window_capture: Availability::Supported,
            region_capture: Availability::Supported,
            microphones: vec![MicrophoneInfo {
                id: "mic-1".into(),
                name: "Built-in Microphone".into(),
                is_default: true,
            }],
            encoders: vec![
                EncoderInfo {
                    codec: VideoCodec::H264,
                    name: "VideoToolbox H.264".into(),
                    hardware: true,
                },
                EncoderInfo {
                    codec: VideoCodec::Hevc,
                    name: "VideoToolbox HEVC".into(),
                    hardware: false,
                },
                EncoderInfo {
                    codec: VideoCodec::ProRes422,
                    name: "VideoToolbox ProRes 422".into(),
                    hardware: false,
                },
                EncoderInfo {
                    codec: VideoCodec::ProRes422Hq,
                    name: "VideoToolbox ProRes 422 HQ".into(),
                    hardware: false,
                },
                EncoderInfo {
                    codec: VideoCodec::ProRes422Lt,
                    name: "VideoToolbox ProRes 422 LT".into(),
                    hardware: false,
                },
                EncoderInfo {
                    codec: VideoCodec::ProRes4444,
                    name: "VideoToolbox ProRes 4444".into(),
                    hardware: false,
                },
            ],
            limitations: vec![],
        }
    }

    fn temp_dir(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("legend-validate-{}-{name}", std::process::id()))
    }

    fn settings_in(name: &str) -> RecordingSettings {
        let mut settings = RecordingSettings::default();
        settings.audio.system_audio = false;
        settings.output.directory = temp_dir(name).display().to_string();
        settings.output.filename_template = "Recording_{date}_{time}".into();
        settings
    }

    #[test]
    fn valid_settings_produce_a_plan() {
        let settings = settings_in("valid");
        let report = validate(&settings, &capabilities(), Local::now());
        assert!(!report.has_errors(), "{:?}", report.issues);
        let plan = report.plan.expect("plan");
        assert_eq!(plan.width, 1920);
        assert_eq!(plan.height, 1080);
        assert_eq!(plan.fps, 60);
        assert!(plan.output_path.to_string_lossy().ends_with(".mp4"));
        assert_eq!(plan.display_id, 1);
    }

    #[test]
    fn automatic_bitrate_keeps_screen_text_sharp() {
        let settings = settings_in("bitrate");
        let report = validate(&settings, &capabilities(), Local::now());
        let plan = report.plan.expect("plan");
        // 1920x1080 at 60 FPS with H.264 needs well above the old 12 Mbps
        // camera-style target so small text does not smear.
        assert!(
            (16_000_000..=22_000_000).contains(&plan.bitrate_bps),
            "unexpected automatic bitrate: {}",
            plan.bitrate_bps
        );
    }

    #[test]
    fn screen_permission_blocks_start() {
        let settings = settings_in("permission");
        let mut caps = capabilities();
        caps.screen_capture_permission = PermissionState::Denied;
        let report = validate(&settings, &caps, Local::now());
        assert!(report.has_errors());
        assert!(report.plan.is_none());
        assert!(report.first_error().unwrap().contains("Screen Recording"));
    }

    #[test]
    fn hardware_only_without_hardware_hevc_is_an_error() {
        let mut settings = settings_in("hardware");
        settings.video.codec = VideoCodec::Hevc;
        settings.encoder.hardware = HardwarePreference::HardwareOnly;
        let report = validate(&settings, &capabilities(), Local::now());
        assert!(report.has_errors());
        assert!(report.issues.iter().any(|issue| issue.field == "hardware"));
    }

    #[test]
    fn software_only_hevc_is_valid_even_without_hardware_hevc() {
        let mut settings = settings_in("software");
        settings.video.codec = VideoCodec::Hevc;
        settings.encoder.hardware = HardwarePreference::SoftwareOnly;
        let report = validate(&settings, &capabilities(), Local::now());
        assert!(!report.has_errors(), "{:?}", report.issues);
        let plan = report.plan.expect("plan");
        assert_eq!(plan.hardware, HardwarePreference::SoftwareOnly);
    }

    #[test]
    fn fps_above_refresh_warns_but_does_not_block() {
        let mut settings = settings_in("fps");
        settings.video.fps = 120;
        let report = validate(&settings, &capabilities(), Local::now());
        assert!(!report.has_errors());
        assert!(report
            .warnings()
            .iter()
            .any(|issue| issue.message.contains("refresh rate")));
        assert!(report.plan.is_some());
    }

    #[test]
    fn missing_display_is_an_error() {
        let mut settings = settings_in("display");
        settings.capture.display_id = Some(99);
        let report = validate(&settings, &capabilities(), Local::now());
        assert!(report.has_errors());
        assert!(report.plan.is_none());
    }

    #[test]
    fn microphone_requires_permission() {
        let mut settings = settings_in("mic");
        settings.audio.microphone = true;
        let mut caps = capabilities();
        caps.microphone_permission = PermissionState::Denied;
        let report = validate(&settings, &caps, Local::now());
        assert!(report.has_errors());
        assert!(report
            .issues
            .iter()
            .any(|issue| issue.field == "microphone"));
    }

    #[test]
    fn unknown_microphone_permission_warns_but_does_not_block() {
        let mut settings = settings_in("mic-unknown");
        settings.audio.microphone = true;
        let mut caps = capabilities();
        caps.microphone_permission = PermissionState::Unknown;
        let report = validate(&settings, &caps, Local::now());
        assert!(!report.has_errors(), "{:?}", report.issues);
        assert!(report.plan.is_some());
        assert!(report
            .warnings()
            .iter()
            .any(|issue| issue.message.contains("confirm microphone access")));
    }

    #[test]
    fn dots_inside_a_filename_are_preserved() {
        let mut settings = settings_in("filename-dots");
        settings.output.filename_template = "after-0.2-settings".into();
        let report = validate(&settings, &capabilities(), Local::now());
        let path = report.plan.unwrap().output_path;
        assert_eq!(path.file_name().unwrap(), "after-0.2-settings.mp4");
    }

    #[test]
    fn filename_template_expands_without_braces() {
        let mut settings = settings_in("filename");
        settings.output.filename_template = "Demo {date} {time} {codec}".into();
        let report = validate(&settings, &capabilities(), Local::now());
        let path = report.plan.unwrap().output_path;
        let name = path.file_name().unwrap().to_string_lossy();
        assert!(!name.contains('{'), "{name}");
        assert!(name.starts_with("Demo "), "{name}");
        assert!(name.ends_with(".mp4"), "{name}");
    }

    #[test]
    fn default_filename_uses_the_window_name() {
        let mut settings = settings_in("window-name");
        settings.capture.mode = CaptureMode::Window;
        settings.capture.window_id = Some(77);
        settings.output.filename_template = "{source} {date} {time}".into();
        let report = validate(&settings, &capabilities(), Local::now());
        let name = report
            .plan
            .unwrap()
            .output_path
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        assert!(name.starts_with("Writer - Example Document "), "{name}");
        assert!(!name.contains('{'), "{name}");
        assert!(name.ends_with(".mp4"), "{name}");
    }

    #[test]
    fn own_window_hiding_is_carried_into_the_plan() {
        let mut settings = settings_in("legend-windows");
        assert!(settings.capture.exclude_legend_windows);
        settings.capture.exclude_legend_windows = false;
        let plan = validate(&settings, &capabilities(), Local::now())
            .plan
            .expect("plan");
        assert!(!plan.exclude_legend_windows);

        settings.capture.exclude_legend_windows = true;
        let plan = validate(&settings, &capabilities(), Local::now())
            .plan
            .expect("plan");
        assert!(plan.exclude_legend_windows);
    }

    #[test]
    fn window_mode_uses_the_window_size_and_source() {
        let mut settings = settings_in("window");
        settings.capture.mode = CaptureMode::Window;
        settings.capture.window_id = Some(77);
        let report = validate(&settings, &capabilities(), Local::now());
        assert!(!report.has_errors(), "{:?}", report.issues);
        let plan = report.plan.expect("plan");
        assert_eq!(plan.width, 1280);
        assert_eq!(plan.height, 720);
        assert_eq!(
            plan.source,
            legend_core::CaptureSource::Window {
                window_id: 77,
                title: "Example Document".into()
            }
        );
        assert!(plan.source_label.contains("Writer"));
    }

    #[test]
    fn closed_window_is_an_error() {
        let mut settings = settings_in("window-closed");
        settings.capture.mode = CaptureMode::Window;
        settings.capture.window_id = Some(999);
        let report = validate(&settings, &capabilities(), Local::now());
        assert!(report.has_errors());
        assert!(report.first_error().unwrap().contains("no longer open"));
    }

    #[test]
    fn area_mode_produces_a_region_plan() {
        let mut settings = settings_in("area");
        settings.capture.mode = CaptureMode::Region;
        settings.capture.region = Some(RegionSettings {
            x: 100,
            y: 50,
            width: 640,
            height: 360,
        });
        let report = validate(&settings, &capabilities(), Local::now());
        assert!(!report.has_errors(), "{:?}", report.issues);
        let plan = report.plan.expect("plan");
        assert_eq!(plan.width, 640);
        assert_eq!(plan.height, 360);
        assert_eq!(
            plan.source,
            legend_core::CaptureSource::Region {
                display_id: 1,
                x: 100,
                y: 50,
                width: 640,
                height: 360
            }
        );
    }

    #[test]
    fn area_outside_the_display_is_an_error() {
        let mut settings = settings_in("area-outside");
        settings.capture.mode = CaptureMode::Region;
        settings.capture.region = Some(RegionSettings {
            x: 1800,
            y: 0,
            width: 640,
            height: 360,
        });
        let report = validate(&settings, &capabilities(), Local::now());
        assert!(report.has_errors());
        assert!(report.first_error().unwrap().contains("beyond"));
    }

    #[test]
    fn dimensions_fit_display_aspect_without_stretching() {
        let display = DisplayInfo {
            id: 1,
            name: "Ultrawide".into(),
            width: 3024,
            height: 1964,
            refresh_hz: 120.0,
            scale_factor: 2.0,
            is_primary: true,
        };
        let (width, height) = resolve_dimensions(ResolutionPreset::P1080, &display);
        assert_eq!(height, 1080);
        let expected = (1080.0_f64 * 3024.0 / 1964.0).round() as u32;
        assert_eq!(width, expected & !1);
    }

    #[test]
    fn eight_k_preset_upscales_a_smaller_source() {
        let mut settings = settings_in("8k-preset");
        settings.video.resolution = ResolutionPreset::Uhd8k;
        let report = validate(&settings, &capabilities(), Local::now());
        assert!(!report.has_errors(), "{:?}", report.issues);
        assert!(report
            .warnings()
            .iter()
            .any(|issue| issue.message.contains("upscaled")));
        let plan = report.plan.expect("plan");
        assert_eq!((plan.width, plan.height), (7680, 4320));
    }

    #[test]
    fn custom_8k_resolution_is_preserved() {
        let mut settings = settings_in("custom-8k");
        settings.video.resolution = ResolutionPreset::Custom {
            width: 7680,
            height: 4320,
        };
        let report = validate(&settings, &capabilities(), Local::now());
        assert!(!report.has_errors(), "{:?}", report.issues);
        let plan = report.plan.expect("plan");
        assert_eq!((plan.width, plan.height), (7680, 4320));
    }

    #[test]
    fn custom_resolution_above_8k_is_an_error() {
        let mut settings = settings_in("custom-too-big");
        settings.video.resolution = ResolutionPreset::Custom {
            width: 8193,
            height: 4320,
        };
        let report = validate(&settings, &capabilities(), Local::now());
        assert!(report.has_errors());
        assert!(report.plan.is_none());
        assert!(report
            .issues
            .iter()
            .any(|issue| issue.field == "resolution"));
    }

    #[test]
    fn custom_resolution_below_minimum_is_an_error() {
        let mut settings = settings_in("custom-too-small");
        settings.video.resolution = ResolutionPreset::Custom {
            width: 15,
            height: 1080,
        };
        let report = validate(&settings, &capabilities(), Local::now());
        assert!(report.has_errors());
        assert!(report.plan.is_none());
    }

    #[test]
    fn automatic_bitrate_scales_for_8k() {
        let mut settings = settings_in("8k-bitrate");
        settings.video.resolution = ResolutionPreset::Uhd8k;
        let plan = validate(&settings, &capabilities(), Local::now())
            .plan
            .expect("plan");
        assert!(
            (280_000_000..=320_000_000).contains(&plan.bitrate_bps),
            "unexpected 8K bitrate: {}",
            plan.bitrate_bps
        );
    }

    #[test]
    fn fps_up_to_240_is_accepted_and_241_is_rejected() {
        let mut settings = settings_in("fps-limit");
        settings.video.fps = 240;
        let report = validate(&settings, &capabilities(), Local::now());
        assert!(!report.has_errors(), "{:?}", report.issues);
        assert!(report.plan.is_some());

        settings.video.fps = 241;
        let report = validate(&settings, &capabilities(), Local::now());
        assert!(report.has_errors());
        assert!(report.plan.is_none());
    }

    #[test]
    fn live_is_off_by_default_and_ignores_missing_fields() {
        let settings = RecordingSettings::default();
        assert!(!settings.live.enabled);
        assert_eq!(validate_live(&settings, None), Ok(None));
    }

    #[test]
    fn live_requires_a_server_address_and_stream_key() {
        let mut settings = RecordingSettings::default();
        settings.live.enabled = true;
        assert_eq!(
            validate_live(&settings, Some("secret")),
            Err(LiveSettingsError::MissingServer)
        );
        settings.live.server_url = "rtmps://ingest.example.com/live".into();
        assert_eq!(
            validate_live(&settings, None),
            Err(LiveSettingsError::MissingKey)
        );
        assert_eq!(
            validate_live(&settings, Some("   ")),
            Err(LiveSettingsError::MissingKey)
        );
    }

    #[test]
    fn live_builds_a_redacted_destination_with_default_audio_bitrate() {
        let mut settings = RecordingSettings::default();
        settings.live.enabled = true;
        settings.live.server_url = " rtmps://ingest.example.com/live/ ".into();
        let plan = validate_live(&settings, Some(" super-secret-key "))
            .expect("valid live plan")
            .expect("live enabled");
        assert_eq!(plan.destination.stream_key, "super-secret-key");
        assert_eq!(plan.audio_bitrate_kbps, LIVE_DEFAULT_AUDIO_BITRATE_KBPS);
        assert_eq!(plan.video_bitrate_kbps, None);
        assert_eq!(plan.preset, LivePreset::Recommended);
        assert_eq!(plan.resolution, LiveResolution::P720);
        assert_eq!(plan.fps, 30);
        assert!(plan.adaptive_bitrate);
        assert_eq!(
            plan.keyframe_interval_secs,
            LIVE_DEFAULT_KEYFRAME_INTERVAL_SECS
        );
        assert!(plan.reconnect);
        assert_eq!(
            plan.destination.redacted(),
            "rtmps://ingest.example.com:443/live/***"
        );
        assert!(!format!("{plan:?}").contains("super-secret-key"));
    }

    #[test]
    fn live_presets_cap_video_separately_from_the_recording() {
        let mut settings = RecordingSettings::default();
        settings.live.enabled = true;
        settings.live.server_url = "rtmps://ingest.example.com/live".into();

        // 4K120 recording, recommended live target: scaled 720p30 with a
        // platform-safe automatic bitrate.
        let plan = validate_live(&settings, Some("key"))
            .unwrap()
            .expect("live plan");
        let target = plan.resolve_target(3840, 2160, 120);
        assert_eq!((target.width, target.height, target.fps), (1280, 720, 30));
        assert!(
            (3_200_000..=3_500_000).contains(&target.bitrate_bps),
            "unexpected automatic 720p bitrate: {}",
            target.bitrate_bps
        );

        settings.live.preset = LivePreset::YouTube1080p;
        let plan = validate_live(&settings, Some("key"))
            .unwrap()
            .expect("live plan");
        let target = plan.resolve_target(3840, 2160, 60);
        assert_eq!((target.width, target.height, target.fps), (1920, 1080, 30));
        assert!(
            (7_300_000..=7_600_000).contains(&target.bitrate_bps),
            "unexpected automatic 1080p bitrate: {}",
            target.bitrate_bps
        );

        settings.live.preset = LivePreset::Instagram720p;
        let plan = validate_live(&settings, Some("key"))
            .unwrap()
            .expect("live plan");
        assert_eq!(plan.resolve_target(1920, 1080, 60).bitrate_bps, 3_500_000);
        assert_eq!(plan.resolve_target(1920, 1080, 60).fps, 30);

        settings.live.preset = LivePreset::TikTok720p;
        let plan = validate_live(&settings, Some("key"))
            .unwrap()
            .expect("live plan");
        assert_eq!(plan.resolve_target(1920, 1080, 60).bitrate_bps, 3_000_000);

        // A manual bitrate overrides the preset rate.
        settings.live.bitrate_kbps = Some(4_200);
        let plan = validate_live(&settings, Some("key"))
            .unwrap()
            .expect("live plan");
        assert_eq!(plan.resolve_target(1920, 1080, 60).bitrate_bps, 4_200_000);
    }

    #[test]
    fn live_custom_preset_and_small_or_vertical_sources() {
        let mut settings = RecordingSettings::default();
        settings.live.enabled = true;
        settings.live.server_url = "rtmps://ingest.example.com/live".into();
        settings.live.preset = LivePreset::Custom;
        settings.live.resolution = LiveResolution::MatchRecording;
        settings.live.fps = 60;
        settings.live.bitrate_kbps = Some(8_000);
        settings.live.adaptive_bitrate = false;
        let plan = validate_live(&settings, Some("key"))
            .unwrap()
            .expect("live plan");
        let target = plan.resolve_target(2560, 1440, 120);
        assert_eq!((target.width, target.height, target.fps), (2560, 1440, 60));
        assert_eq!(target.bitrate_bps, 8_000_000);
        assert!(!plan.adaptive_bitrate);

        // Presets never upscale, and they fit wide or vertical sources inside
        // the preset box while keeping the aspect ratio.
        settings.live.preset = LivePreset::Recommended;
        settings.live.bitrate_kbps = None;
        let plan = validate_live(&settings, Some("key"))
            .unwrap()
            .expect("live plan");
        assert_eq!(plan.resolve_target(960, 540, 30).width, 960);
        assert_eq!(plan.resolve_target(960, 540, 30).height, 540);
        assert_eq!(
            (
                plan.resolve_target(1080, 1920, 60).width,
                plan.resolve_target(1080, 1920, 60).height
            ),
            (404, 720)
        );
        assert_eq!(
            (
                plan.resolve_target(3440, 1440, 60).width,
                plan.resolve_target(3440, 1440, 60).height
            ),
            (1280, 536)
        );
        assert_eq!(plan.resolve_target(1440, 900, 60).height, 720);

        settings.live.preset = LivePreset::Custom;
        settings.live.fps = 10;
        assert_eq!(
            validate_live(&settings, Some("key")),
            Err(LiveSettingsError::InvalidFps)
        );
        settings.live.preset = LivePreset::Recommended;
        assert!(validate_live(&settings, Some("key")).unwrap().is_some());
    }

    #[test]
    fn live_rejects_a_pasted_destination_with_key_and_bad_bitrates() {
        let mut settings = RecordingSettings::default();
        settings.live.enabled = true;
        settings.live.server_url = "rtmps://ingest.example.com/live/super-secret-key".into();
        match validate_live(&settings, Some("other-key")) {
            Err(LiveSettingsError::ServerAddress(message)) => {
                assert!(!message.contains("super-secret-key"), "{message}");
            }
            other => panic!("expected a server address error, got {other:?}"),
        }

        settings.live.server_url = "rtmp://127.0.0.1:1935/live".into();
        assert!(validate_live(&settings, Some("key")).unwrap().is_some());

        settings.live.bitrate_kbps = Some(0);
        assert_eq!(
            validate_live(&settings, Some("key")),
            Err(LiveSettingsError::InvalidVideoBitrate)
        );
        settings.live.bitrate_kbps = Some(1_000);
        settings.live.audio_bitrate_kbps = Some(16);
        assert_eq!(
            validate_live(&settings, Some("key")),
            Err(LiveSettingsError::InvalidAudioBitrate)
        );
        settings.live.audio_bitrate_kbps = Some(320);
        let plan = validate_live(&settings, Some("key")).unwrap().unwrap();
        assert_eq!(plan.video_bitrate_kbps, Some(1_000));
        assert_eq!(plan.audio_bitrate_kbps, 320);

        settings.live.keyframe_interval_secs = 0;
        assert_eq!(
            validate_live(&settings, Some("key")),
            Err(LiveSettingsError::InvalidKeyframeInterval)
        );
        settings.live.keyframe_interval_secs = 11;
        assert_eq!(
            validate_live(&settings, Some("key")),
            Err(LiveSettingsError::InvalidKeyframeInterval)
        );
        settings.live.keyframe_interval_secs = 10;
        settings.live.reconnect = false;
        let plan = validate_live(&settings, Some("key")).unwrap().unwrap();
        assert_eq!(plan.keyframe_interval_secs, 10);
        assert!(!plan.reconnect);
    }

    #[test]
    fn low_impact_mode_flows_into_the_recording_plan() {
        let mut settings = settings_in("low-impact");
        let report = validate(&settings, &capabilities(), Local::now());
        assert!(!report.has_errors(), "{:?}", report.issues);
        assert!(!report.plan.unwrap().low_impact);

        settings.performance.low_impact = true;
        let report = validate(&settings, &capabilities(), Local::now());
        assert!(!report.has_errors(), "{:?}", report.issues);
        assert!(report.plan.unwrap().low_impact);
    }

    #[test]
    fn prores_uses_a_mov_container_and_ignores_the_bitrate() {
        let mut settings = settings_in("prores");
        settings.video.codec = VideoCodec::ProRes422Hq;
        settings.encoder.bitrate_kbps = Some(20_000);
        let report = validate(&settings, &capabilities(), Local::now());
        assert!(!report.has_errors(), "{:?}", report.issues);
        assert!(report
            .issues
            .iter()
            .any(|issue| issue.field == "bitrate" && issue.severity == Severity::Warning));
        let plan = report.plan.expect("plan");
        assert_eq!(plan.codec, VideoCodec::ProRes422Hq);
        assert_eq!(plan.bitrate_bps, 0);
        assert!(plan.output_path.to_string_lossy().ends_with(".mov"));

        settings.output.filename_template = "Clip {codec}".into();
        let report = validate(&settings, &capabilities(), Local::now());
        let plan = report.plan.expect("plan");
        assert!(plan
            .output_path
            .to_string_lossy()
            .ends_with("Clip prores422hq.mov"));
        assert!(!plan.output_path.exists());
    }

    #[test]
    fn audio_bitrate_reaches_the_plan_and_is_bounded() {
        let mut settings = settings_in("audio-bitrate");
        settings.audio.audio_bitrate_kbps = 192;
        let report = validate(&settings, &capabilities(), Local::now());
        assert!(!report.has_errors(), "{:?}", report.issues);
        assert_eq!(report.plan.expect("plan").audio_bitrate_kbps, 192);

        settings.audio.audio_bitrate_kbps = 32;
        let report = validate(&settings, &capabilities(), Local::now());
        assert!(report.has_errors());
        assert!(report
            .issues
            .iter()
            .any(|issue| issue.field == "audio_bitrate"));
    }

    #[test]
    fn auto_stop_is_bounded_to_one_day() {
        let mut settings = settings_in("auto-stop");
        settings.output.auto_stop_minutes = 1440;
        let report = validate(&settings, &capabilities(), Local::now());
        assert!(!report.has_errors(), "{:?}", report.issues);

        settings.output.auto_stop_minutes = 1441;
        let report = validate(&settings, &capabilities(), Local::now());
        assert!(report.has_errors());
        assert!(report.issues.iter().any(|issue| issue.field == "auto_stop"));
    }

    #[test]
    fn live_requires_an_application_path_and_safe_server_url() {
        let mut settings = RecordingSettings::default();
        settings.live.enabled = true;
        settings.live.server_url = "rtmps://ingest.example.com".into();
        assert!(matches!(
            validate_live(&settings, Some("key")),
            Err(LiveSettingsError::ServerAddress(_))
        ));

        settings.live.server_url = "rtmp://user:pass@ingest.example.com/live".into();
        match validate_live(&settings, Some("key")) {
            Err(LiveSettingsError::ServerAddress(message)) => {
                assert!(message.contains("user name"), "{message}");
                assert!(!message.contains("user:pass"), "{message}");
            }
            other => panic!("unexpected {other:?}"),
        }

        settings.live.server_url = "http://ingest.example.com/live".into();
        assert!(matches!(
            validate_live(&settings, Some("key")),
            Err(LiveSettingsError::ServerAddress(_))
        ));
    }

    fn live_settings(name: &str) -> RecordingSettings {
        let mut settings = settings_in(name);
        settings.live.enabled = true;
        settings.live.server_url = "rtmps://ingest.example.com/live".into();
        settings
    }

    #[test]
    fn stream_mode_uses_the_live_target_and_writes_no_file() {
        let settings = live_settings("stream-only");
        let report = validate_for(
            &settings,
            &capabilities(),
            Local::now(),
            SessionMode::Stream,
        );
        assert!(!report.has_errors(), "{:?}", report.issues);
        let plan = report.plan.expect("plan");
        assert!(!plan.record_to_file);
        assert!(plan.output_path.as_os_str().is_empty());
        assert_eq!((plan.width, plan.height), (1280, 720));
        assert_eq!(plan.fps, 30);
        assert_eq!(plan.codec, VideoCodec::H264);
        assert!((1_500_000..=12_000_000).contains(&plan.bitrate_bps));

        // The same settings still produce a file plan for Record and Both.
        let report = validate_for(&settings, &capabilities(), Local::now(), SessionMode::Both);
        let plan = report.plan.expect("plan");
        assert!(plan.record_to_file);
        assert_eq!((plan.width, plan.height), (1920, 1080));
        assert_eq!(plan.fps, 60);
        assert_eq!(plan.keyframe_interval_secs, 2);
    }

    #[test]
    fn stream_mode_requires_live_and_skips_file_checks() {
        let mut settings = settings_in("stream-off");
        settings.live.enabled = false;
        let report = validate_for(
            &settings,
            &capabilities(),
            Local::now(),
            SessionMode::Stream,
        );
        assert!(report
            .issues
            .iter()
            .any(|issue| issue.field == "live" && issue.severity == Severity::Error));
        assert!(report.plan.is_none());

        settings.live.enabled = true;
        settings.live.server_url = "rtmps://ingest.example.com/live".into();
        settings.output.directory = String::new();
        settings.video.codec = VideoCodec::Hevc;
        settings.encoder.hardware = HardwarePreference::SoftwareOnly;
        assert!(validate(&settings, &capabilities(), Local::now()).has_errors());
        let report = validate_for(
            &settings,
            &capabilities(),
            Local::now(),
            SessionMode::Stream,
        );
        assert!(!report.has_errors(), "{:?}", report.issues);
        assert!(!report.plan.expect("plan").record_to_file);

        settings.live.server_url = "rtmps://ingest.example.com/key/extra".into();
        let report = validate_for(
            &settings,
            &capabilities(),
            Local::now(),
            SessionMode::Stream,
        );
        assert!(report
            .issues
            .iter()
            .any(|issue| issue.field == "live" && issue.severity == Severity::Error));
        assert!(report.plan.is_none());
    }

    #[test]
    fn recording_keyframe_interval_flows_into_the_plan_and_is_bounded() {
        let mut settings = settings_in("keyframes");
        settings.video.keyframe_interval_secs = 5;
        let report = validate(&settings, &capabilities(), Local::now());
        assert!(!report.has_errors(), "{:?}", report.issues);
        let plan = report.plan.expect("plan");
        assert_eq!(plan.keyframe_interval_secs, 5);
        assert!(plan.record_to_file);

        for bad in [0, 11] {
            settings.video.keyframe_interval_secs = bad;
            let report = validate(&settings, &capabilities(), Local::now());
            assert!(report
                .issues
                .iter()
                .any(|issue| issue.field == "keyframe_interval"));
        }
    }

    #[test]
    fn start_delay_is_bounded() {
        let mut settings = settings_in("countdown");
        assert_eq!(settings.capture.countdown_secs, 0);
        settings.capture.countdown_secs = 10;
        let report = validate(&settings, &capabilities(), Local::now());
        assert!(!report.has_errors(), "{:?}", report.issues);

        settings.capture.countdown_secs = 11;
        let report = validate(&settings, &capabilities(), Local::now());
        assert!(report.issues.iter().any(|issue| issue.field == "countdown"));
    }
}
