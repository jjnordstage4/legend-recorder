//! macOS capture backend: ScreenCaptureKit video/audio capture, VideoToolbox
//! hardware probing, AVFoundation MP4 encoding, and CoreAudio device inventory.
//!
//! All Objective-C ownership and C ABI boundary rules live here. The shared
//! engine only sees [`legend_core`] types.

#![cfg(target_os = "macos")]

use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_int, c_void};
use std::path::PathBuf;

use legend_core::{
    BackendStatus, CaptureSource, HardwarePreference, RecordingBackend, RecordingPlan, SessionState,
};
use serde::Deserialize;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum PlatformError {
    #[error("The macOS capture backend reported an error: {0}")]
    Backend(String),
    #[error("Recording could not start: {message}")]
    Start { code: i32, message: String },
    #[error("A value passed to the macOS backend contained a NUL byte: {0}")]
    Nul(#[from] std::ffi::NulError),
}

extern "C" {
    fn legend_capabilities_json() -> *mut c_char;
    fn legend_string_free(value: *mut c_char);

    fn legend_screen_capture_permission_granted() -> c_int;
    fn legend_request_screen_capture_permission() -> c_int;
    fn legend_repair_screen_capture_permission() -> c_int;
    fn legend_open_screen_capture_settings();
    fn legend_relaunch_app() -> c_int;
    fn legend_apply_app_appearance(dark: c_int);
    fn legend_request_microphone_permission() -> c_int;

    fn legend_recorder_create() -> *mut c_void;
    fn legend_recorder_start(
        recorder: *mut c_void,
        path: *const c_char,
        display_id: u32,
        source_kind: u32,
        window_id: u64,
        region_x: u32,
        region_y: u32,
        region_width: u32,
        region_height: u32,
        width: u32,
        height: u32,
        fps: u32,
        codec: *const c_char,
        hardware_mode: c_int,
        capture_system_audio: c_int,
        microphone_uid: *const c_char,
        bitrate_bps: u32,
        include_cursor: c_int,
        exclude_legend_windows: c_int,
    ) -> c_int;
    fn legend_recorder_set_paused(recorder: *mut c_void, paused: c_int);
    fn legend_recorder_stop(recorder: *mut c_void);
    fn legend_recorder_free(recorder: *mut c_void);
    fn legend_recorder_snapshot_json(recorder: *mut c_void) -> *mut c_char;
}

unsafe fn take_string(value: *mut c_char) -> Option<String> {
    if value.is_null() {
        return None;
    }
    let string = CStr::from_ptr(value).to_string_lossy().into_owned();
    legend_string_free(value);
    Some(string)
}

/// Return the native capability report as JSON. The capabilities crate maps it
/// into the shared snapshot type.
pub fn capabilities_json() -> Result<String, PlatformError> {
    let value = unsafe { take_string(legend_capabilities_json()) };
    value.ok_or_else(|| PlatformError::Backend("capability discovery returned no data".into()))
}

/// Whether Screen Recording access is active for this process right now.
pub fn screen_capture_permission_granted() -> bool {
    unsafe { legend_screen_capture_permission_granted() != 0 }
}

/// Show the macOS Screen Recording permission prompt.
pub fn request_screen_capture_permission() -> bool {
    unsafe { legend_request_screen_capture_permission() != 0 }
}

/// Clear a stale Screen Recording record left by an older ad-hoc build, then
/// ask macOS for access again.
pub fn repair_screen_capture_permission() -> bool {
    unsafe { legend_repair_screen_capture_permission() != 0 }
}

/// Open System Settings directly on the Screen Recording pane.
pub fn open_screen_capture_settings() {
    unsafe { legend_open_screen_capture_settings() }
}

/// Restart Legend from its bundle so a freshly granted permission takes effect.
/// Returns true once the replacement instance has been handed to LaunchServices.
pub fn relaunch_app() -> bool {
    unsafe { legend_relaunch_app() != 0 }
}

/// Match the native window chrome to Legend's in-app theme. The interface can
/// differ from the system appearance, so the title bar must follow the app.
pub fn apply_app_appearance(dark: bool) {
    unsafe { legend_apply_app_appearance(dark as c_int) }
}

/// Ask for microphone access. The prompt is asynchronous; this returns the
/// state at call time.
pub fn request_microphone_permission() -> bool {
    unsafe { legend_request_microphone_permission() != 0 }
}

#[derive(Debug, Deserialize)]
struct NativeSnapshot {
    state: String,
    #[serde(default)]
    message: Option<String>,
    #[serde(default)]
    frames_appended: u64,
    #[serde(default)]
    frames_dropped: u64,
    #[serde(default)]
    frames_skipped: u64,
    #[serde(default)]
    audio_frames: u64,
    #[serde(default)]
    duration_ms: u64,
    #[serde(default)]
    file_bytes: u64,
    #[serde(default)]
    encoder: Option<String>,
    #[serde(default)]
    path: Option<String>,
}

impl NativeSnapshot {
    fn into_status(self) -> BackendStatus {
        let state = match self.state.as_str() {
            "idle" => SessionState::Idle,
            "preparing" => SessionState::Preparing,
            "recording" => SessionState::Recording,
            "paused" => SessionState::Paused,
            "finalizing" => SessionState::Finalizing,
            "completed" => SessionState::Completed,
            "error" => SessionState::Error,
            _ => SessionState::Error,
        };

        let message = match self.message {
            Some(message) if !message.is_empty() => Some(message),
            _ if state == SessionState::Error => {
                Some("The macOS recorder entered an unknown state.".into())
            }
            _ => None,
        };

        BackendStatus {
            state,
            message,
            frames_appended: self.frames_appended,
            frames_dropped: self.frames_dropped,
            frames_skipped: self.frames_skipped,
            audio_frames: self.audio_frames,
            duration_ms: self.duration_ms,
            file_bytes: self.file_bytes,
            encoder: self.encoder.filter(|value| !value.is_empty()),
            path: self
                .path
                .filter(|value| !value.is_empty())
                .map(PathBuf::from),
        }
    }
}

/// Owns one native recorder object. Dropping the wrapper requests a safe stop;
/// the Objective-C object stays alive until finalization completes.
pub struct MacRecorder {
    handle: *mut c_void,
}

// The native object guards its mutable state with @synchronized.
unsafe impl Send for MacRecorder {}

impl MacRecorder {
    pub fn new() -> Result<Self, PlatformError> {
        let handle = unsafe { legend_recorder_create() };
        if handle.is_null() {
            return Err(PlatformError::Backend(
                "the native recorder could not be created".into(),
            ));
        }
        Ok(Self { handle })
    }

    pub fn start(&mut self, plan: &RecordingPlan) -> Result<(), PlatformError> {
        let path = CString::new(plan.output_path.to_string_lossy().as_bytes())?;
        let codec = CString::new(plan.codec.shim_id())?;
        let microphone = plan
            .microphone_uid
            .as_deref()
            .map(|uid| CString::new(uid.as_bytes()))
            .transpose()?;

        let hardware_mode = match plan.hardware {
            HardwarePreference::Auto => 0,
            HardwarePreference::PreferHardware => 1,
            HardwarePreference::HardwareOnly => 2,
        };
        let (source_kind, window_id, region_x, region_y, region_width, region_height) =
            match &plan.source {
                CaptureSource::Display { .. } => (0, 0, 0, 0, 0, 0),
                CaptureSource::Window { window_id, .. } => (1, *window_id, 0, 0, 0, 0),
                CaptureSource::Region {
                    x,
                    y,
                    width,
                    height,
                    ..
                } => (2, 0, *x, *y, *width, *height),
            };

        let result = unsafe {
            legend_recorder_start(
                self.handle,
                path.as_ptr(),
                plan.display_id,
                source_kind,
                window_id,
                region_x,
                region_y,
                region_width,
                region_height,
                plan.width,
                plan.height,
                plan.fps,
                codec.as_ptr(),
                hardware_mode,
                plan.capture_system_audio as c_int,
                microphone
                    .as_ref()
                    .map_or(std::ptr::null(), |value| value.as_ptr()),
                plan.bitrate_bps,
                plan.include_cursor as c_int,
                plan.exclude_legend_windows as c_int,
            )
        };

        if result == 0 {
            Ok(())
        } else {
            let message = self
                .status()
                .message
                .unwrap_or_else(|| format!("native recorder returned code {result}"));
            Err(PlatformError::Start {
                code: result,
                message,
            })
        }
    }

    pub fn stop(&mut self) -> Result<(), PlatformError> {
        unsafe { legend_recorder_stop(self.handle) };
        Ok(())
    }

    pub fn set_paused(&mut self, paused: bool) -> Result<(), PlatformError> {
        unsafe { legend_recorder_set_paused(self.handle, paused as c_int) };
        Ok(())
    }

    pub fn status(&self) -> BackendStatus {
        let json = unsafe { take_string(legend_recorder_snapshot_json(self.handle)) };
        let Some(json) = json else {
            return BackendStatus {
                state: SessionState::Error,
                message: Some("The macOS recorder returned no status.".into()),
                ..BackendStatus::default()
            };
        };

        match serde_json::from_str::<NativeSnapshot>(&json) {
            Ok(snapshot) => snapshot.into_status(),
            Err(error) => BackendStatus {
                state: SessionState::Error,
                message: Some(format!("Could not read the macOS recorder status: {error}")),
                ..BackendStatus::default()
            },
        }
    }
}

impl Drop for MacRecorder {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe { legend_recorder_free(self.handle) };
        }
    }
}

impl RecordingBackend for MacRecorder {
    type Error = PlatformError;

    fn start(&mut self, plan: RecordingPlan) -> Result<(), Self::Error> {
        MacRecorder::start(self, &plan)
    }

    fn stop(&mut self) -> Result<(), Self::Error> {
        MacRecorder::stop(self)
    }

    fn set_paused(&mut self, paused: bool) -> Result<(), Self::Error> {
        MacRecorder::set_paused(self, paused)
    }

    fn status(&self) -> BackendStatus {
        MacRecorder::status(self)
    }
}
