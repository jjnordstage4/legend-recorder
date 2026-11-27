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
    default_profile_path, default_recordings_dir, expand_path, AudioSettings, CaptureSettings,
    EncoderSettings, OutputSettings, RecordingSettings, ResolutionPreset, VideoSettings,
};
pub use validation::{resolve_dimensions, validate, Severity, ValidationIssue, ValidationReport};
