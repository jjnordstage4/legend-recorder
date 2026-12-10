//! Turns the native macOS capability report into the shared [`legend_core::CapabilitySnapshot`].

use legend_core::CapabilitySnapshot;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum CapabilityError {
    #[error(transparent)]
    Platform(#[from] legend_platform_macos::PlatformError),
    #[error("Could not decode the native capability report: {0}")]
    Json(#[from] serde_json::Error),
}

pub fn detect() -> Result<CapabilitySnapshot, CapabilityError> {
    let json = legend_platform_macos::capabilities_json()?;
    Ok(serde_json::from_str(&json)?)
}

pub fn request_screen_capture_permission() -> bool {
    legend_platform_macos::request_screen_capture_permission()
}

pub fn screen_capture_permission_granted() -> bool {
    legend_platform_macos::screen_capture_permission_granted()
}

pub fn repair_screen_capture_permission() -> bool {
    legend_platform_macos::repair_screen_capture_permission()
}

pub fn open_screen_capture_settings() {
    legend_platform_macos::open_screen_capture_settings()
}

pub fn relaunch_app() -> bool {
    legend_platform_macos::relaunch_app()
}

pub fn request_microphone_permission() -> bool {
    legend_platform_macos::request_microphone_permission()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_report_decodes() {
        match detect() {
            Ok(snapshot) => {
                assert!(!snapshot.os_version.is_empty());
                assert!(!snapshot.capture_backend.is_empty());
                // A machine without displays is unusual but not a decode error.
                for display in &snapshot.displays {
                    assert!(display.width > 0);
                    assert!(display.height > 0);
                }
            }
            Err(error) => panic!("capability detection failed: {error}"),
        }
    }
}
