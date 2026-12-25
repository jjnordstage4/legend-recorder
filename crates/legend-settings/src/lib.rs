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
    default_profile_path, default_recordings_dir, expand_path, free_space_bytes, AudioSettings,
    CaptureMode, CaptureSettings, EncoderSettings, LivePreset, LiveResolution, LiveSettings,
    OutputSettings, PerformanceSettings, RecordingSettings, RegionSettings, ResolutionPreset,
    SessionMode, SessionSettings, VideoSettings, DEFAULT_AUDIO_BITRATE_KBPS,
    DEFAULT_KEYFRAME_INTERVAL_SECS, MAX_AUDIO_BITRATE_KBPS, MAX_COUNTDOWN_SECS, MAX_FPS,
    MAX_KEYFRAME_INTERVAL_SECS, MAX_RESOLUTION_DIMENSION, MIN_AUDIO_BITRATE_KBPS,
    MIN_KEYFRAME_INTERVAL_SECS, MIN_RESOLUTION_DIMENSION,
};
pub use validation::{
    resolve_dimensions, resolve_dimensions_for, validate, validate_for, validate_live, LivePlan,
    LiveSettingsError, LiveVideoTarget, Severity, ValidationIssue, ValidationReport,
    LIVE_AUTO_MAX_BITRATE_KBPS, LIVE_AUTO_MIN_BITRATE_KBPS, LIVE_DEFAULT_AUDIO_BITRATE_KBPS,
    LIVE_DEFAULT_FPS, LIVE_DEFAULT_KEYFRAME_INTERVAL_SECS, LIVE_MAX_AUDIO_BITRATE_KBPS,
    LIVE_MAX_FPS, LIVE_MAX_KEYFRAME_INTERVAL_SECS, LIVE_MAX_VIDEO_BITRATE_KBPS,
    LIVE_MIN_AUDIO_BITRATE_KBPS, LIVE_MIN_FPS, LIVE_MIN_KEYFRAME_INTERVAL_SECS,
};
