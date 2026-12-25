use std::path::{Path, PathBuf};

use legend_core::{HardwarePreference, VideoCodec};
use serde::{Deserialize, Serialize};

use crate::validation::LIVE_DEFAULT_KEYFRAME_INTERVAL_SECS;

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
/// Default AAC bitrate for each audio track written to the MP4 or MOV file.
pub const DEFAULT_AUDIO_BITRATE_KBPS: u32 = 128;
pub const MIN_AUDIO_BITRATE_KBPS: u32 = 64;
pub const MAX_AUDIO_BITRATE_KBPS: u32 = 320;
/// Longest delay before a recording or stream starts.
pub const MAX_COUNTDOWN_SECS: u32 = 10;
/// Seconds between keyframes in a recording file. H.264/HEVC only; ProRes
/// keeps constant quality and ignores the interval.
pub const DEFAULT_KEYFRAME_INTERVAL_SECS: u32 = 2;
pub const MIN_KEYFRAME_INTERVAL_SECS: u32 = 1;
pub const MAX_KEYFRAME_INTERVAL_SECS: u32 = 10;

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
    pub live: LiveSettings,
    pub performance: PerformanceSettings,
    pub session: SessionSettings,
}

/// What a session does when it starts: save a recording, broadcast live, or
/// both at once.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionMode {
    /// Save a recording file. Live streaming is ignored.
    #[default]
    Record,
    /// Broadcast live only. No file is written.
    Stream,
    /// Save a recording file and broadcast live at the same time.
    Both,
}

impl SessionMode {
    pub const ALL: [SessionMode; 3] = [SessionMode::Record, SessionMode::Stream, SessionMode::Both];

    pub fn label(self) -> &'static str {
        match self {
            SessionMode::Record => "Record",
            SessionMode::Stream => "Stream",
            SessionMode::Both => "Record + live",
        }
    }

    pub fn detail(self) -> &'static str {
        match self {
            SessionMode::Record => {
                "Saves a recording file to the output folder. Live streaming is not used."
            }
            SessionMode::Stream => {
                "Streams live only. No recording file is saved. The stream uses the live size, frame rate, and bitrate from the Stream page."
            }
            SessionMode::Both => {
                "Saves a recording file and streams live at the same time. The stream uses its own size and bitrate."
            }
        }
    }

    /// True when the session writes a recording file.
    pub fn saves_file(self) -> bool {
        matches!(self, SessionMode::Record | SessionMode::Both)
    }

    /// True when the session publishes a live stream.
    pub fn goes_live(self) -> bool {
        matches!(self, SessionMode::Stream | SessionMode::Both)
    }
}

/// Saved session choice. Older profiles default to recording only.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SessionSettings {
    pub mode: SessionMode,
}

/// Ready-made live video targets. A preset only changes the live stream; the
/// local MP4 keeps the recording size, frame rate, and bitrate.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LivePreset {
    /// 720p at up to 30 FPS with an automatic platform-safe bitrate. Works
    /// well for YouTube, Instagram, TikTok, and other RTMP/RTMPS services.
    #[default]
    Recommended,
    /// 1080p at up to 30 FPS for YouTube and other services that accept it.
    YouTube1080p,
    /// 720p at up to 30 FPS with a 3.5 Mbps video target for Instagram Live.
    Instagram720p,
    /// 720p at up to 30 FPS with a 3.0 Mbps video target for TikTok Live.
    TikTok720p,
    /// Use the saved live resolution, frame rate, and bitrate fields.
    Custom,
}

impl LivePreset {
    pub const ALL: [LivePreset; 5] = [
        LivePreset::Recommended,
        LivePreset::YouTube1080p,
        LivePreset::Instagram720p,
        LivePreset::TikTok720p,
        LivePreset::Custom,
    ];

    pub fn label(self) -> &'static str {
        match self {
            LivePreset::Recommended => "Recommended · 720p30",
            LivePreset::YouTube1080p => "YouTube · 1080p30",
            LivePreset::Instagram720p => "Instagram · 720p30",
            LivePreset::TikTok720p => "TikTok · 720p30",
            LivePreset::Custom => "Custom…",
        }
    }

    pub fn detail(self) -> &'static str {
        match self {
            LivePreset::Recommended => {
                "720p at up to 30 FPS with an automatic bitrate. A safe start for YouTube, Instagram, TikTok, and more. A recording keeps its own settings."
            }
            LivePreset::YouTube1080p => {
                "1080p at up to 30 FPS with an automatic bitrate. A recording keeps its own settings."
            }
            LivePreset::Instagram720p => {
                "720p at up to 30 FPS with a 3.5 Mbps video target and adaptive bitrate. A recording keeps its own settings."
            }
            LivePreset::TikTok720p => {
                "720p at up to 30 FPS with a 3.0 Mbps video target and adaptive bitrate. A recording keeps its own settings."
            }
            LivePreset::Custom => {
                "Choose the live size, frame-rate cap, and bitrate below. A recording keeps its own settings."
            }
        }
    }

    /// Resolution, frame-rate cap, and preset bitrate for fixed presets.
    pub fn target(self) -> Option<(LiveResolution, u32, Option<u32>)> {
        match self {
            LivePreset::Recommended => Some((LiveResolution::P720, 30, None)),
            LivePreset::YouTube1080p => Some((LiveResolution::P1080, 30, None)),
            LivePreset::Instagram720p => Some((LiveResolution::P720, 30, Some(3_500))),
            LivePreset::TikTok720p => Some((LiveResolution::P720, 30, Some(3_000))),
            LivePreset::Custom => None,
        }
    }
}

/// Maximum live video size. `MatchRecording` keeps the MP4 size.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LiveResolution {
    #[default]
    P720,
    P1080,
    MatchRecording,
}

impl LiveResolution {
    pub const ALL: [LiveResolution; 3] = [
        LiveResolution::P720,
        LiveResolution::P1080,
        LiveResolution::MatchRecording,
    ];

    pub fn label(self) -> &'static str {
        match self {
            LiveResolution::P720 => "720p",
            LiveResolution::P1080 => "1080p",
            LiveResolution::MatchRecording => "Match recording",
        }
    }
}

/// Saved live-broadcast preferences. The stream key is deliberately absent:
/// on macOS it lives in the login Keychain, keyed by the profile name.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LiveSettings {
    pub enabled: bool,
    /// RTMP or RTMPS server address with the application path, for example
    /// `rtmps://ingest.example.com/live`. It must not contain the stream key.
    pub server_url: String,
    /// Platform-ready live video preset. Presets cap live video separately
    /// from the recording so 4K or 120 FPS recordings do not overload a stream.
    pub preset: LivePreset,
    /// Live size and frame-rate cap used by the `Custom` preset.
    pub resolution: LiveResolution,
    pub fps: u32,
    /// Explicit live video bitrate override. `None` uses the preset rate or a
    /// safe automatic rate for the resolved live frame size.
    pub bitrate_kbps: Option<u32>,
    /// AAC-LC live audio bitrate. `None` uses 128 kbps.
    pub audio_bitrate_kbps: Option<u32>,
    /// Seconds between H.264 keyframes. `0` is invalid; the default is 2.
    pub keyframe_interval_secs: u32,
    /// Reconnect after a dropped connection or a failed connect attempt.
    pub reconnect: bool,
    /// Lower the live video bitrate when the network falls behind, then raise
    /// it again after the connection stays healthy. The MP4 is not changed.
    pub adaptive_bitrate: bool,
}

impl Default for LiveSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            server_url: String::new(),
            preset: LivePreset::Recommended,
            resolution: LiveResolution::P720,
            fps: 30,
            bitrate_kbps: None,
            audio_bitrate_kbps: None,
            keyframe_interval_secs: LIVE_DEFAULT_KEYFRAME_INTERVAL_SECS,
            reconnect: true,
            adaptive_bitrate: true,
        }
    }
}

/// Runtime choices that change how capture uses the machine. They never
/// change the requested resolution, frame rate, or codec.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PerformanceSettings {
    /// Low-impact mode: record only when the screen changes (variable frame
    /// rate), use lower-priority capture queues, keep a shorter capture queue,
    /// and schedule encoding as background-friendly work.
    pub low_impact: bool,
    /// Frame Guard: lower the capture frame-rate cap in steps while CPU or GPU
    /// load stays high, thermal pressure is serious, or Low Power Mode is on,
    /// then restore it after a calm stretch. The MP4 timeline stays intact.
    /// On by default; old profiles without the field also get it on.
    pub guard_enabled: bool,
}

impl Default for PerformanceSettings {
    fn default() -> Self {
        Self {
            low_impact: false,
            guard_enabled: true,
        }
    }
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
    /// Keep Legend's own windows out of display/area capture. On by default.
    pub exclude_legend_windows: bool,
    /// Seconds to wait before a recording or stream starts. Zero starts at once.
    pub countdown_secs: u32,
}

impl Default for CaptureSettings {
    fn default() -> Self {
        Self {
            display_id: None,
            mode: CaptureMode::Display,
            window_id: None,
            region: None,
            include_cursor: true,
            exclude_legend_windows: true,
            countdown_secs: 0,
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
    /// Seconds between keyframes in the recording file (1–10).
    pub keyframe_interval_secs: u32,
}

impl Default for VideoSettings {
    fn default() -> Self {
        Self {
            resolution: ResolutionPreset::Native,
            fps: 60,
            // H.264 is the broadest-compatibility default. Users can select
            // HEVC when the capability probe reports it.
            codec: VideoCodec::H264,
            keyframe_interval_secs: DEFAULT_KEYFRAME_INTERVAL_SECS,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AudioSettings {
    pub system_audio: bool,
    pub microphone: bool,
    pub microphone_id: Option<String>,
    /// AAC bitrate for each audio track in the recording, in kbps.
    pub audio_bitrate_kbps: u32,
}

impl Default for AudioSettings {
    fn default() -> Self {
        Self {
            system_audio: true,
            microphone: false,
            microphone_id: None,
            audio_bitrate_kbps: DEFAULT_AUDIO_BITRATE_KBPS,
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
    /// Stop an active recording after this many minutes. Zero means off.
    pub auto_stop_minutes: u32,
}

impl Default for OutputSettings {
    fn default() -> Self {
        Self {
            directory: default_recordings_dir(),
            filename_template: DEFAULT_FILENAME_TEMPLATE.into(),
            auto_stop_minutes: 0,
        }
    }
}

/// Preferences that affect the app interface rather than the encoded file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UiSettings {
    /// Open the finished MP4 in the default player.
    pub open_video_on_finish: bool,
    /// Reveal the finished MP4 in Finder.
    pub reveal_in_finder_on_finish: bool,
    /// Ask GitHub for the latest release when Legend opens. The check sends
    /// no account, identifier, or recording data.
    pub check_updates_on_launch: bool,
    /// Keep the small Legend window above other windows.
    pub always_on_top: bool,
    /// Put the finished recording path on the clipboard when it is saved.
    pub copy_path_on_finish: bool,
}

impl Default for UiSettings {
    fn default() -> Self {
        Self {
            open_video_on_finish: true,
            reveal_in_finder_on_finish: true,
            check_updates_on_launch: true,
            always_on_top: false,
            copy_path_on_finish: false,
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

/// Free bytes at a folder, or its nearest parent when the folder does not
/// exist yet. Returns `None` when the OS cannot report it.
pub fn free_space_bytes(path: &Path) -> Option<u64> {
    let mut probe = path.to_path_buf();
    for _ in 0..8 {
        if probe.exists() {
            return fs2::available_space(&probe).ok();
        }
        match probe.parent() {
            Some(parent) if parent != probe => probe = parent.to_path_buf(),
            _ => break,
        }
    }
    None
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
