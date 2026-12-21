use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// Video codecs Legend can ask a backend to encode.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VideoCodec {
    H264,
    Hevc,
    Av1,
}

impl VideoCodec {
    pub const ALL: [VideoCodec; 3] = [VideoCodec::H264, VideoCodec::Hevc, VideoCodec::Av1];

    pub fn label(self) -> &'static str {
        match self {
            VideoCodec::H264 => "H.264",
            VideoCodec::Hevc => "HEVC",
            VideoCodec::Av1 => "AV1",
        }
    }

    /// Identifier understood by the native macOS shim.
    pub fn shim_id(self) -> &'static str {
        match self {
            VideoCodec::H264 => "h264",
            VideoCodec::Hevc => "hevc",
            VideoCodec::Av1 => "av1",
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
}

impl HardwarePreference {
    pub fn label(self) -> &'static str {
        match self {
            HardwarePreference::Auto => "Automatic",
            HardwarePreference::PreferHardware => "Hardware preferred",
            HardwarePreference::HardwareOnly => "Hardware required",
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
    pub bitrate_bps: u32,
    pub capture_system_audio: bool,
    pub microphone_uid: Option<String>,
    pub include_cursor: bool,
    /// Exclude Legend's own windows from display and area capture.
    pub exclude_legend_windows: bool,
    /// Low-impact mode: capture only frames when the screen changes, use
    /// lower-priority capture queues, and keep a shorter capture queue.
    pub low_impact: bool,
}
