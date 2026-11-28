use std::path::{Path, PathBuf};

use legend_core::{HardwarePreference, VideoCodec};
use serde::{Deserialize, Serialize};

/// User preferences for a recording. Every field has a default so older or
/// partial profile files keep loading as the schema grows.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RecordingSettings {
    pub capture: CaptureSettings,
    pub video: VideoSettings,
    pub audio: AudioSettings,
    pub encoder: EncoderSettings,
    pub output: OutputSettings,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CaptureMode {
    #[default]
    Display,
    Window,
    Region,
}

impl CaptureMode {
    pub fn label(self) -> &'static str {
        match self {
            CaptureMode::Display => "Entire screen",
            CaptureMode::Window => "Window",
            CaptureMode::Region => "Area",
        }
    }
}

/// A rectangular capture area in physical display pixels, relative to the
/// top-left corner of the selected display.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegionSettings {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CaptureSettings {
    /// `None` means "use the primary display".
    pub display_id: Option<u32>,
    pub mode: CaptureMode,
    /// Remembered window identifier for the Window source mode.
    pub window_id: Option<u64>,
    pub region: Option<RegionSettings>,
    pub include_cursor: bool,
}

impl Default for CaptureSettings {
    fn default() -> Self {
        Self {
            display_id: None,
            mode: CaptureMode::Display,
            window_id: None,
            region: None,
            include_cursor: true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResolutionPreset {
    Native,
    P720,
    P1080,
    P1440,
    Uhd4k,
    Custom { width: u32, height: u32 },
}

impl ResolutionPreset {
    pub fn label(self) -> &'static str {
        match self {
            ResolutionPreset::Native => "Native",
            ResolutionPreset::P720 => "720p",
            ResolutionPreset::P1080 => "1080p",
            ResolutionPreset::P1440 => "1440p",
            ResolutionPreset::Uhd4k => "4K",
            ResolutionPreset::Custom { .. } => "Custom",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct VideoSettings {
    pub resolution: ResolutionPreset,
    pub fps: u32,
    pub codec: VideoCodec,
}

impl Default for VideoSettings {
    fn default() -> Self {
        Self {
            resolution: ResolutionPreset::Native,
            fps: 60,
            // H.264 is the broadest-compatibility default. Users can select
            // HEVC when the capability probe reports it.
            codec: VideoCodec::H264,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AudioSettings {
    pub system_audio: bool,
    pub microphone: bool,
    pub microphone_id: Option<String>,
}

impl Default for AudioSettings {
    fn default() -> Self {
        Self {
            system_audio: true,
            microphone: false,
            microphone_id: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct EncoderSettings {
    pub hardware: HardwarePreference,
    /// `None` lets Legend derive a bitrate from dimensions and FPS.
    pub bitrate_kbps: Option<u32>,
}

impl Default for EncoderSettings {
    fn default() -> Self {
        Self {
            hardware: HardwarePreference::PreferHardware,
            bitrate_kbps: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct OutputSettings {
    pub directory: String,
    pub filename_template: String,
}

impl Default for OutputSettings {
    fn default() -> Self {
        Self {
            directory: default_recordings_dir(),
            filename_template: "Recording_{date}_{time}".into(),
        }
    }
}

pub fn home_dir() -> PathBuf {
    #[cfg(target_os = "windows")]
    let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"));
    #[cfg(not(target_os = "windows"))]
    let home = std::env::var_os("HOME");
    home.map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

pub fn default_recordings_dir() -> String {
    #[cfg(any(target_os = "linux", target_os = "windows"))]
    let directory = home_dir().join("Videos").join("Legend");
    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    let directory = home_dir().join("Movies").join("Legend");
    directory.display().to_string()
}

/// Expand a leading `~` without pulling in a directory crate.
pub fn expand_path(input: &str) -> PathBuf {
    let trimmed = input.trim();
    if trimmed == "~" {
        home_dir()
    } else if let Some(rest) = trimmed.strip_prefix("~/") {
        home_dir().join(rest)
    } else {
        PathBuf::from(trimmed)
    }
}

/// Directory for the versioned profile store.
pub fn default_profile_path() -> PathBuf {
    #[cfg(target_os = "linux")]
    {
        let config_home = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .unwrap_or_else(|| home_dir().join(".config"));
        return config_home.join("legend-recorder").join("profiles.toml");
    }
    #[cfg(target_os = "windows")]
    {
        let config_home = std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| home_dir().join("AppData").join("Roaming"));
        return config_home.join("Legend").join("profiles.toml");
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    {
        home_dir()
            .join("Library")
            .join("Application Support")
            .join("Legend")
            .join("profiles.toml")
    }
}

pub fn ensure_mp4_extension(file_name: &str) -> String {
    let path = Path::new(file_name);
    match path.extension().and_then(|extension| extension.to_str()) {
        Some(extension) if extension.eq_ignore_ascii_case("mp4") => file_name.to_string(),
        _ => format!(
            "{}.mp4",
            path.file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or(file_name)
        ),
    }
}
