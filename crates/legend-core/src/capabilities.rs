use serde::{Deserialize, Serialize};

use crate::plan::VideoCodec;

/// macOS-style permission states. Other platforms can map their own model in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionState {
    Granted,
    Denied,
    NotDetermined,
    Restricted,
    Unknown,
}

impl PermissionState {
    pub fn is_granted(self) -> bool {
        matches!(self, PermissionState::Granted)
    }
}

/// Whether a feature can be used, and if not, why.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Availability {
    Supported,
    RequiresPermission { detail: String },
    Unavailable { reason: String },
}

impl Availability {
    pub fn is_supported(&self) -> bool {
        matches!(self, Availability::Supported)
    }

    pub fn detail(&self) -> String {
        match self {
            Availability::Supported => "Available".into(),
            Availability::RequiresPermission { detail } => detail.clone(),
            Availability::Unavailable { reason } => reason.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DisplayInfo {
    pub id: u32,
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub refresh_hz: f32,
    pub scale_factor: f32,
    pub is_primary: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MicrophoneInfo {
    pub id: String,
    pub name: String,
    pub is_default: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EncoderInfo {
    pub codec: VideoCodec,
    pub name: String,
    pub hardware: bool,
}

/// A point-in-time inventory of what this machine and OS can do.
///
/// The UI and validator derive every choice from this snapshot. A saved setting
/// is never discarded just because it is unavailable right now.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CapabilitySnapshot {
    pub os_name: String,
    pub os_version: String,
    pub arch: String,
    pub capture_backend: String,
    pub screen_capture_permission: PermissionState,
    pub microphone_permission: PermissionState,
    pub system_audio: Availability,
    pub microphone_capture: Availability,
    pub displays: Vec<DisplayInfo>,
    pub microphones: Vec<MicrophoneInfo>,
    pub encoders: Vec<EncoderInfo>,
    /// Honest notes about what this build does not do yet.
    pub limitations: Vec<String>,
}

impl CapabilitySnapshot {
    pub fn display(&self, id: u32) -> Option<&DisplayInfo> {
        self.displays.iter().find(|display| display.id == id)
    }

    pub fn default_display(&self) -> Option<&DisplayInfo> {
        self.displays
            .iter()
            .find(|display| display.is_primary)
            .or_else(|| self.displays.first())
    }

    pub fn encoder_for(&self, codec: VideoCodec) -> Option<&EncoderInfo> {
        self.encoders.iter().find(|encoder| encoder.codec == codec)
    }

    pub fn hardware_encoder_for(&self, codec: VideoCodec) -> Option<&EncoderInfo> {
        self.encoders
            .iter()
            .find(|encoder| encoder.codec == codec && encoder.hardware)
    }

    pub fn has_codec(&self, codec: VideoCodec) -> bool {
        self.encoder_for(codec).is_some()
    }

    pub fn default_microphone(&self) -> Option<&MicrophoneInfo> {
        self.microphones
            .iter()
            .find(|microphone| microphone.is_default)
            .or_else(|| self.microphones.first())
    }
}
