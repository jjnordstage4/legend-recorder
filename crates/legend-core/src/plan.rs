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

/// A fully resolved request handed to a capture backend.
///
/// The settings layer produces this only after validating the user's choices
/// against a [`crate::CapabilitySnapshot`], so backends can trust its shape
/// (even dimensions, a real display, an available codec, a concrete path).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecordingPlan {
    pub output_path: PathBuf,
    pub display_id: u32,
    pub display_name: String,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub codec: VideoCodec,
    pub hardware: HardwarePreference,
    pub bitrate_bps: u32,
    pub capture_system_audio: bool,
    pub microphone_uid: Option<String>,
    pub include_cursor: bool,
}
