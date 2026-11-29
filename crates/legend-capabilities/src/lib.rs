//! Turns native capability reports into the shared [`legend_core::CapabilitySnapshot`].

use legend_core::CapabilitySnapshot;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum CapabilityError {
    #[error("Capability detection is not implemented for this platform.")]
    UnsupportedPlatform,
    #[cfg(target_os = "macos")]
    #[error(transparent)]
    Platform(#[from] legend_platform_macos::PlatformError),
    #[cfg(target_os = "macos")]
    #[error("Could not decode the native capability report: {0}")]
    Json(#[from] serde_json::Error),
    #[cfg(target_os = "linux")]
    #[error(transparent)]
    Platform(#[from] legend_platform_linux::PlatformError),
    #[cfg(target_os = "windows")]
    #[error(transparent)]
    Platform(#[from] legend_platform_windows::PlatformError),
}

#[cfg(target_os = "macos")]
pub fn detect() -> Result<CapabilitySnapshot, CapabilityError> {
    let json = legend_platform_macos::capabilities_json()?;
    Ok(serde_json::from_str(&json)?)
}

#[cfg(target_os = "linux")]
pub fn detect() -> Result<CapabilitySnapshot, CapabilityError> {
    Ok(legend_platform_linux::capabilities()?)
}

#[cfg(target_os = "windows")]
pub fn detect() -> Result<CapabilitySnapshot, CapabilityError> {
    Ok(legend_platform_windows::capabilities()?)
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
pub fn detect() -> Result<CapabilitySnapshot, CapabilityError> {
    Err(CapabilityError::UnsupportedPlatform)
}

/// Trigger the platform permission prompt. On Linux/X11 there is no
/// macOS-style screen recording permission, so this is a no-op.
#[cfg(target_os = "macos")]
pub fn request_screen_capture_permission() -> bool {
    legend_platform_macos::request_screen_capture_permission()
}

#[cfg(target_os = "linux")]
pub fn request_screen_capture_permission() -> bool {
    legend_platform_linux::request_screen_capture_permission()
}

#[cfg(target_os = "windows")]
pub fn request_screen_capture_permission() -> bool {
    legend_platform_windows::request_screen_capture_permission()
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
pub fn request_screen_capture_permission() -> bool {
    false
}

#[cfg(target_os = "macos")]
pub fn screen_capture_permission_granted() -> bool {
    legend_platform_macos::screen_capture_permission_granted()
}

#[cfg(not(target_os = "macos"))]
pub fn screen_capture_permission_granted() -> bool {
    true
}

#[cfg(target_os = "macos")]
pub fn repair_screen_capture_permission() -> bool {
    legend_platform_macos::repair_screen_capture_permission()
}

#[cfg(not(target_os = "macos"))]
pub fn repair_screen_capture_permission() -> bool {
    false
}

#[cfg(target_os = "macos")]
pub fn open_screen_capture_settings() {
    legend_platform_macos::open_screen_capture_settings()
}

#[cfg(not(target_os = "macos"))]
pub fn open_screen_capture_settings() {}

#[cfg(target_os = "macos")]
pub fn relaunch_app() {
    legend_platform_macos::relaunch_app()
}

#[cfg(not(target_os = "macos"))]
pub fn relaunch_app() {}

#[cfg(target_os = "macos")]
pub fn request_microphone_permission() -> bool {
    legend_platform_macos::request_microphone_permission()
}

#[cfg(target_os = "linux")]
pub fn request_microphone_permission() -> bool {
    legend_platform_linux::request_microphone_permission()
}

#[cfg(target_os = "windows")]
pub fn request_microphone_permission() -> bool {
    legend_platform_windows::request_microphone_permission()
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
pub fn request_microphone_permission() -> bool {
    false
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
