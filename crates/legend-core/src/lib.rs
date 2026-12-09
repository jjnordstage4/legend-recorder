//! Shared recording model for Legend.
//!
//! This crate must stay free of UI and platform code: it defines the
//! capability model, resolved recording plan, and the session state machine
//! that every backend implements.

pub mod capabilities;
pub mod mp4;
pub mod plan;
pub mod session;

pub use capabilities::{
    Availability, CapabilitySnapshot, DisplayInfo, EncoderInfo, MicrophoneInfo, PermissionState,
    WindowInfo,
};
pub use plan::{CaptureSource, HardwarePreference, RecordingPlan, VideoCodec};
pub use session::{BackendStatus, RecordingBackend, SessionController, SessionError, SessionState};
