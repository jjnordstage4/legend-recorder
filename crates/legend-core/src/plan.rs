use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// Video codecs Legend can ask a backend to encode.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VideoCodec {
    H264,
    Hevc,
    Av1,
    ProRes422Lt,
    ProRes422,
    ProRes422Hq,
    ProRes4444,
}

impl VideoCodec {
    pub const ALL: [VideoCodec; 7] = [
        VideoCodec::H264,
        VideoCodec::Hevc,
        VideoCodec::Av1,
        VideoCodec::ProRes422Lt,
        VideoCodec::ProRes422,
        VideoCodec::ProRes422Hq,
        VideoCodec::ProRes4444,
    ];

    pub fn label(self) -> &'static str {
        match self {
            VideoCodec::H264 => "H.264",
            VideoCodec::Hevc => "HEVC",
            VideoCodec::Av1 => "AV1",
            VideoCodec::ProRes422Lt => "ProRes 422 LT",
            VideoCodec::ProRes422 => "ProRes 422",
            VideoCodec::ProRes422Hq => "ProRes 422 HQ",
            VideoCodec::ProRes4444 => "ProRes 4444",
        }
    }

    /// Identifier understood by the native macOS shim.
    pub fn shim_id(self) -> &'static str {
        match self {
            VideoCodec::H264 => "h264",
            VideoCodec::Hevc => "hevc",
            VideoCodec::Av1 => "av1",
            VideoCodec::ProRes422Lt => "prores422lt",
            VideoCodec::ProRes422 => "prores422",
            VideoCodec::ProRes422Hq => "prores422hq",
            VideoCodec::ProRes4444 => "prores4444",
        }
    }

    /// Apple ProRes codecs keep constant quality and use a QuickTime movie.
    pub fn is_prores(self) -> bool {
        matches!(
            self,
            VideoCodec::ProRes422Lt
                | VideoCodec::ProRes422
                | VideoCodec::ProRes422Hq
                | VideoCodec::ProRes4444
        )
    }

    /// File extension used for recordings with this codec.
    pub fn container_extension(self) -> &'static str {
        if self.is_prores() {
            "mov"
        } else {
            "mp4"
        }
    }
}

/// How strongly the user wants hardware encoding.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HardwarePreference {
    #[default]
    Auto,
    /// Ask for hardware, allow the platform to fall back to software.
    PreferHardware,
    /// Fail rather than use a software encoder.
    HardwareOnly,
    /// Use the software (CPU) encoder, never a hardware encoder.
    SoftwareOnly,
}

impl HardwarePreference {
    pub fn label(self) -> &'static str {
        match self {
            HardwarePreference::Auto => "Automatic",
            HardwarePreference::PreferHardware => "Hardware preferred",
            HardwarePreference::HardwareOnly => "Hardware required",
            HardwarePreference::SoftwareOnly => "Software only",
        }
    }
}

/// What part of the desktop a recording should capture.
///
/// Coordinates and dimensions are in physical display pixels. The macOS
/// backend converts them to points before handing them to ScreenCaptureKit.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CaptureSource {
    Display {
        display_id: u32,
    },
    Window {
        window_id: u64,
        title: String,
    },
    Region {
        display_id: u32,
        x: u32,
        y: u32,
        width: u32,
        height: u32,
    },
}

impl CaptureSource {
    pub fn kind_label(&self) -> &'static str {
        match self {
            CaptureSource::Display { .. } => "Entire screen",
            CaptureSource::Window { .. } => "Window",
            CaptureSource::Region { .. } => "Area",
        }
    }
}

/// A fully resolved request handed to a capture backend.
///
/// The settings layer produces this only after validating the user's choices
/// against a [`crate::CapabilitySnapshot`], so backends can trust its shape
/// (even dimensions, a real display, an available codec, a concrete path).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecordingPlan {
    pub output_path: PathBuf,
    /// The resolved screen, window, or region to capture.
    pub source: CaptureSource,
    /// The display containing the source, used for scale metadata.
    pub display_id: u32,
    pub display_name: String,
    /// Human-readable description of the source for status and history.
    pub source_label: String,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub codec: VideoCodec,
    pub hardware: HardwarePreference,
    /// Target video bitrate for H.264/HEVC. Zero for ProRes, which keeps
    /// constant quality and ignores a bitrate target.
    pub bitrate_bps: u32,
    pub capture_system_audio: bool,
    /// AAC bitrate for each MP4/MOV audio track, in kbps.
    pub audio_bitrate_kbps: u32,
    pub microphone_uid: Option<String>,
    pub include_cursor: bool,
    /// Exclude Legend's own windows from display and area capture.
    pub exclude_legend_windows: bool,
    /// Low-impact mode: capture only frames when the screen changes, use
    /// lower-priority capture queues, and keep a shorter capture queue.
    pub low_impact: bool,
    /// True for a recording session. False for a stream-only session: capture
    /// runs and feeds the live encoder, but no local file is created.
    pub record_to_file: bool,
    /// Seconds between keyframes in the recording file (1–10).
    pub keyframe_interval_secs: u32,
}
