use std::path::{Path, PathBuf};

use chrono::{DateTime, Local};
use fs2::available_space;
use legend_core::{
    Availability, CapabilitySnapshot, CaptureSource, DisplayInfo, HardwarePreference,
    RecordingPlan, VideoCodec,
};

use crate::settings::{expand_path, CaptureMode, RecordingSettings, ResolutionPreset};

pub const MIN_FREE_SPACE_BYTES: u64 = 1_073_741_824; // 1 GiB
pub const WARN_FREE_SPACE_BYTES: u64 = 5_368_709_120; // 5 GiB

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

/// Validate the complete configuration against this exact machine, then
/// produce a backend-ready plan. Nothing is silently downgraded.
pub fn validate(
    settings: &RecordingSettings,
    caps: &CapabilitySnapshot,
    now: DateTime<Local>,
) -> ValidationReport {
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

    match settings.capture.mode {
        CaptureMode::Display => {
            if let Some(selected) = display.as_ref() {
                capture_size = Some((selected.width.max(2), selected.height.max(2)));
                source = Some(CaptureSource::Display {
                    display_id: selected.id,
                });
                source_label = format!("Entire screen · {}", selected.name);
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

    let dimensions = capture_size
        .map(|(width, height)| resolve_dimensions_for(width, height, settings.video.resolution));
    if let (Some((capture_width, capture_height)), Some((width, height))) =
        (capture_size, dimensions)
    {
        if width > capture_width || height > capture_height {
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

    let fps = settings.video.fps;
    if fps == 0 || fps > 240 {
        issues.push(issue(
            "fps",
            Severity::Error,
            "Frame rate must be between 1 and 240 FPS.",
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

    let codec = settings.video.codec;
    let encoder = caps.encoder_for(codec);
    let hardware_encoder = caps.hardware_encoder_for(codec);

    if encoder.is_none() {
        issues.push(issue(
            "codec",
            Severity::Error,
            format!(
                "No {} encoder is available on this machine in this build.",
                codec.label()
            ),
        ));
    }

    match settings.encoder.hardware {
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
        if !caps.microphone_permission.is_granted() {
            issues.push(issue(
                "microphone",
                Severity::Error,
                "Microphone access is not granted. Allow Legend in System Settings → Privacy & Security → Microphone.",
            ));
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
    if directory_setting.is_empty() {
        issues.push(issue("output", Severity::Error, "Choose an output folder."));
    }
    let directory = expand_path(directory_setting);

    if !directory_setting.is_empty() {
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

    if let Some(kbps) = settings.encoder.bitrate_kbps {
        if kbps == 0 {
            issues.push(issue(
                "bitrate",
                Severity::Error,
                "Bitrate must be greater than zero, or left automatic.",
            ));
        }
    }

    let has_errors = issues.iter().any(|issue| issue.severity == Severity::Error);

    let plan = if has_errors {
        None
    } else {
        match (display, dimensions, source) {
            (Some(display), Some((width, height)), Some(source)) => {
                let bitrate_bps = resolved_bitrate(settings, codec, width, height, fps);
                let file_name = render_file_name(settings, codec, now);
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
                    hardware: settings.encoder.hardware,
                    bitrate_bps,
                    capture_system_audio: settings.audio.system_audio,
                    microphone_uid,
                    include_cursor: settings.capture.include_cursor,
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
pub fn resolve_dimensions_for(width: u32, height: u32, preset: ResolutionPreset) -> (u32, u32) {
    let native_width = even(width.max(2));
    let native_height = even(height.max(2));

    let target_height = match preset {
        ResolutionPreset::Native => return (native_width, native_height),
        ResolutionPreset::P720 => 720,
        ResolutionPreset::P1080 => 1080,
        ResolutionPreset::P1440 => 1440,
        ResolutionPreset::Uhd4k => 2160,
        ResolutionPreset::Custom { width, height } => {
            return (even(width.max(2)), even(height.max(2)))
        }
    };

    if target_height >= native_height {
        return (native_width, native_height);
    }

    let target_width =
        (target_height as f64 * native_width as f64 / native_height as f64).round() as u32;
    (even(target_width), even(target_height))
}

fn resolved_bitrate(
    settings: &RecordingSettings,
    codec: VideoCodec,
    width: u32,
    height: u32,
    fps: u32,
) -> u32 {
    if let Some(kbps) = settings.encoder.bitrate_kbps {
        return kbps.saturating_mul(1_000).clamp(500_000, 200_000_000);
    }

    let bits_per_pixel = match codec {
        VideoCodec::H264 => 0.10,
        VideoCodec::Hevc => 0.075,
        VideoCodec::Av1 => 0.060,
    };
    let raw = width as f64 * height as f64 * fps as f64 * bits_per_pixel;
    raw.clamp(2_000_000.0, 120_000_000.0) as u32
}

fn render_file_name(
    settings: &RecordingSettings,
    codec: VideoCodec,
    now: DateTime<Local>,
) -> String {
    let template = settings.output.filename_template.trim();
    let template = if template.is_empty() {
        "Recording"
    } else {
        template
    };

    let replaced = template
        .replace("{date}", &now.format("%Y-%m-%d").to_string())
        .replace("{time}", &now.format("%H-%M-%S").to_string())
        .replace("{codec}", codec.shim_id())
        .replace("{profile}", "default");

    let mut safe: String = replaced
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || "-_. ()".contains(character) {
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

    if safe.is_empty() {
        safe = "Recording".to_string();
    }

    let path = Path::new(&safe);
    let stem = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("Recording")
        .trim_end_matches('.')
        .to_string();
    let stem = if stem.is_empty() {
        "Recording".to_string()
    } else {
        stem
    };

    format!("{stem}.mp4")
}

fn unique_output_path(directory: &Path, file_name: &str) -> PathBuf {
    let candidate = directory.join(file_name);
    if !candidate.exists() {
        return candidate;
    }

    let stem = Path::new(file_name)
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("Recording");

    for suffix in 2..=999 {
        let candidate = directory.join(format!("{stem}-{suffix}.mp4"));
        if !candidate.exists() {
            return candidate;
        }
    }

    directory.join(format!("{stem}-{}.mp4", Local::now().timestamp_millis()))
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
}
