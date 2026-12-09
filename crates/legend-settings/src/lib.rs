//! Capability-driven recording settings, validation, and profile persistence.
//!
//! Saved values are never silently thrown away. Validation explains why a
//! configuration cannot run on the current machine and, where possible,
//! produces a fully resolved [`legend_core::RecordingPlan`].

pub mod profiles;
pub mod settings;
pub mod validation;

pub use profiles::{ProfileStore, SettingsError, SCHEMA_VERSION};
pub use settings::{
    default_profile_path, default_recordings_dir, expand_path, AudioSettings, CaptureMode,
    CaptureSettings, EncoderSettings, OutputSettings, RecordingSettings, RegionSettings,
    ResolutionPreset, VideoSettings, MAX_FPS, MAX_RESOLUTION_DIMENSION, MIN_RESOLUTION_DIMENSION,
};
pub use validation::{
    resolve_dimensions, resolve_dimensions_for, validate, Severity, ValidationIssue,
    ValidationReport,
};
