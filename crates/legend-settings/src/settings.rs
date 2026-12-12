use std::path::{Path, PathBuf};

use legend_core::{HardwarePreference, VideoCodec};
use serde::{Deserialize, Serialize};

/// The largest output dimension Legend accepts. 8192 covers 8K UHD
/// (7680×4320) and DCI 8K (8192×4320), while keeping native buffer sizes and
/// encoder settings inside a range macOS can handle.
pub const MAX_RESOLUTION_DIMENSION: u32 = 8192;
/// The smallest output dimension; below this an encoder has no useful frame.
pub const MIN_RESOLUTION_DIMENSION: u32 = 16;
/// Highest frame rate the engine and native backend accept. The UI offers a
/// free-form value so 120 FPS is available even on a 60 Hz display.
pub const MAX_FPS: u32 = 240;
/// The filename template used for new and migrated profiles. `{source}` is
/// expanded to the display, window, or area being recorded.
pub const DEFAULT_FILENAME_TEMPLATE: &str = "{source} {date} {time}";
/// The template shipped before 0.2. Migrated to the source-aware default so
/// existing profiles also get descriptive names after upgrading.
pub const LEGACY_FILENAME_TEMPLATE: &str = "Recording_{date}_{time}";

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
    pub ui: UiSettings,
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
    /// Keep Legend's own windows out of display/area capture. This is the
    /// privacy default; the recording HUD remains visible to the user.
    pub hide_hud_from_capture: bool,
}

impl Default for CaptureSettings {
    fn default() -> Self {
        Self {
            display_id: None,
            mode: CaptureMode::Display,
            window_id: None,
            region: None,
            include_cursor: true,
            hide_hud_from_capture: true,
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
    Uhd8k,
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
            ResolutionPreset::Uhd8k => "8K",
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
            filename_template: DEFAULT_FILENAME_TEMPLATE.into(),
        }
    }
}

/// Preferences that affect the app interface rather than the encoded file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UiSettings {
    pub dark_mode: bool,
    /// Open the finished MP4 in the default player.
    pub open_video_on_finish: bool,
    /// Reveal the finished MP4 in Finder.
    pub reveal_in_finder_on_finish: bool,
    /// Ask GitHub for the latest release when Legend opens. The check sends
    /// no account, identifier, or recording data.
    pub check_updates_on_launch: bool,
}

impl Default for UiSettings {
    fn default() -> Self {
        Self {
            dark_mode: false,
            open_video_on_finish: true,
            reveal_in_finder_on_finish: true,
            check_updates_on_launch: true,
        }
    }
}

pub fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

pub fn default_recordings_dir() -> String {
    home_dir()
        .join("Movies")
        .join("Legend")
        .display()
        .to_string()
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
    home_dir()
        .join("Library")
        .join("Application Support")
        .join("Legend")
        .join("profiles.toml")
}

pub fn ensure_mp4_extension(file_name: &str) -> String {
    let path = Path::new(file_name);
    match path.extension().and_then(|extension| extension.to_str()) {
        Some(extension) if extension.eq_ignore_ascii_case("mp4") => file_name.to_string(),
        // Append to the whole name. Using `file_stem` here would turn
        // "Holiday.2026" into "Holiday.mp4" and silently lose part of the
        // name when the user supplied a dot without an extension.
        _ => format!("{file_name}.mp4"),
    }
}

#[cfg(test)]
mod tests {
    use super::{ensure_mp4_extension, OutputSettings, DEFAULT_FILENAME_TEMPLATE};

    #[test]
    fn mp4_extension_is_preserved_case_insensitively() {
        assert_eq!(ensure_mp4_extension("clip.mp4"), "clip.mp4");
        assert_eq!(ensure_mp4_extension("clip.MP4"), "clip.MP4");
    }

    #[test]
    fn default_filename_template_is_source_aware() {
        assert_eq!(
            OutputSettings::default().filename_template,
            DEFAULT_FILENAME_TEMPLATE
        );
        assert!(DEFAULT_FILENAME_TEMPLATE.contains("{source}"));
    }

    #[test]
    fn dotted_names_keep_every_component() {
        assert_eq!(ensure_mp4_extension("Holiday.2026"), "Holiday.2026.mp4");
        assert_eq!(ensure_mp4_extension("recording"), "recording.mp4");
    }
}
