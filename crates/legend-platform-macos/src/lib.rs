//! macOS capture backend: ScreenCaptureKit video/audio capture, VideoToolbox
//! hardware probing, AVFoundation MP4 encoding, and CoreAudio device inventory.
//!
//! All native ownership and C ABI boundary rules live here. The shared engine
//! only sees [`legend_core`] types. Keychain access and system power/thermal
//! state come from a Swift layer (`shim/LegendNative.swift`); capture and
//! encoding stay in the Objective-C shim (`shim/LegendMac.m`).

#![cfg(target_os = "macos")]

use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_int, c_void};
use std::path::PathBuf;
use std::sync::Arc;

use legend_core::{
    BackendStatus, CaptureSource, HardwarePreference, RecordingBackend, RecordingPlan, SessionState,
};
use legend_live::StreamTap;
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
    #[error("Live streaming could not be configured: {0}")]
    StreamSetup(String),
    #[error("Keychain: {0}")]
    Keychain(String),
}

extern "C" {
    fn legend_capabilities_json() -> *mut c_char;
    fn legend_string_free(value: *mut c_char);

    fn legend_screen_capture_permission_granted() -> c_int;
    fn legend_request_screen_capture_permission() -> c_int;
    fn legend_repair_screen_capture_permission() -> c_int;
    fn legend_open_screen_capture_settings();
    fn legend_relaunch_app() -> c_int;
    fn legend_clipboard_set(text: *const c_char);
    fn legend_request_microphone_permission() -> c_int;

    fn legend_performance_json() -> *mut c_char;
    fn legend_begin_recording_activity(low_impact: c_int) -> c_int;
    fn legend_end_recording_activity();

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
        audio_bitrate_bps: u32,
        include_cursor: c_int,
        exclude_legend_windows: c_int,
        low_impact: c_int,
        keyframe_interval_secs: u32,
    ) -> c_int;
    fn legend_recorder_set_paused(recorder: *mut c_void, paused: c_int);
    fn legend_recorder_stop(recorder: *mut c_void);
    fn legend_recorder_free(recorder: *mut c_void);
    fn legend_recorder_snapshot_json(recorder: *mut c_void) -> *mut c_char;
    fn legend_recorder_configure_stream(
        recorder: *mut c_void,
        width: u32,
        height: u32,
        fps: u32,
        bitrate_bps: u32,
        keyframe_interval_secs: u32,
        hardware_mode: c_int,
        audio_bitrate_bps: u32,
        context: *mut c_void,
        sink: unsafe extern "C" fn(*mut c_void, u32, *const u8, u32, i64, i64, c_int),
    ) -> c_int;
    fn legend_recorder_request_keyframe(recorder: *mut c_void);
    fn legend_recorder_set_stream_bitrate(recorder: *mut c_void, bitrate_bps: u32) -> c_int;
    fn legend_recorder_set_stream_fps(recorder: *mut c_void, fps: u32) -> c_int;
    fn legend_recorder_set_capture_fps(recorder: *mut c_void, fps: u32) -> c_int;
    fn legend_recorder_clear_stream(recorder: *mut c_void) -> c_int;
    fn legend_recorder_suspend_stream(recorder: *mut c_void) -> c_int;

    fn legend_hotkeys_register(handler: extern "C" fn(u32)) -> c_int;
    fn legend_hotkeys_unregister();

    fn legend_take_screenshot(
        path: *const c_char,
        display_id: u32,
        source_kind: u32,
        window_id: u64,
        region_x: u32,
        region_y: u32,
        region_width: u32,
        region_height: u32,
        include_cursor: c_int,
    ) -> c_int;

    fn legend_keychain_set(
        service: *const c_char,
        account: *const c_char,
        secret: *const c_char,
    ) -> c_int;
    fn legend_keychain_get(
        service: *const c_char,
        account: *const c_char,
        found: *mut c_int,
    ) -> *mut c_char;
    fn legend_keychain_delete(service: *const c_char, account: *const c_char) -> c_int;

    fn legend_oauth_web_login(
        url: *const c_char,
        redirect_prefix: *const c_char,
        timeout_seconds: f64,
        context: *mut c_void,
        callback: extern "C" fn(*mut c_void, *const c_char),
    );
    fn legend_oauth_web_cancel();
}

unsafe fn take_string(value: *mut c_char) -> Option<String> {
    if value.is_null() {
        return None;
    }
    let string = CStr::from_ptr(value).to_string_lossy().into_owned();
    legend_string_free(value);
    Some(string)
}

/// System power and performance state reported by the Swift native layer.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(default)]
pub struct PerformanceSnapshot {
    pub native_layer: String,
    pub thermal_state: String,
    pub low_power_mode: bool,
    pub processor_count: u32,
    pub active_processor_count: u32,
    pub physical_memory_bytes: u64,
    pub display_pixel_width: u32,
    pub display_pixel_height: u32,
    pub display_refresh_hz: f64,
    pub recording_activity: String,
}

impl Default for PerformanceSnapshot {
    fn default() -> Self {
        Self {
            native_layer: "swift".into(),
            thermal_state: "unknown".into(),
            low_power_mode: false,
            processor_count: 0,
            active_processor_count: 0,
            physical_memory_bytes: 0,
            display_pixel_width: 0,
            display_pixel_height: 0,
            display_refresh_hz: 0.0,
            recording_activity: "none".into(),
        }
    }
}

/// Read the Swift-native power and performance snapshot. This is local
/// information only: thermal pressure, Low Power Mode, CPU count, memory,
/// primary display refresh rate, and whether Legend holds a recording activity.
pub fn performance_snapshot() -> Result<PerformanceSnapshot, PlatformError> {
    let json = unsafe { take_string(legend_performance_json()) }.ok_or_else(|| {
        PlatformError::Backend("the Swift performance probe returned no data".into())
    })?;
    serde_json::from_str(&json).map_err(|error| {
        PlatformError::Backend(format!("could not read performance state: {error}"))
    })
}

/// Tell macOS the process is doing active recording work so timers and capture
/// keep running. `low_impact` uses background-friendly scheduling; balanced
/// uses user-initiated scheduling. Returns true when the request was accepted.
pub fn begin_recording_activity(low_impact: bool) -> bool {
    unsafe { legend_begin_recording_activity(low_impact as c_int) == 0 }
}

/// Release the recording activity started by [`begin_recording_activity`].
/// Safe to call when no activity is held.
pub fn end_recording_activity() {
    unsafe { legend_end_recording_activity() }
}

/// Return the native capability report as JSON. The capabilities crate maps it
/// into the shared snapshot type.
pub fn capabilities_json() -> Result<String, PlatformError> {
    let value = unsafe { take_string(legend_capabilities_json()) };
    value.ok_or_else(|| PlatformError::Backend("capability discovery returned no data".into()))
}

/// Store or replace a generic-password item in the user's login Keychain.
/// Error text never includes the secret.
pub fn keychain_set(service: &str, account: &str, secret: &str) -> Result<(), PlatformError> {
    let service = CString::new(service)?;
    let account = CString::new(account)?;
    let secret = CString::new(secret)?;
    let code = unsafe { legend_keychain_set(service.as_ptr(), account.as_ptr(), secret.as_ptr()) };
    if code == 0 {
        Ok(())
    } else {
        Err(PlatformError::Keychain(format!(
            "macOS returned Keychain error {code}."
        )))
    }
}

/// Read a generic-password item from the login Keychain. Returns `Ok(None)`
/// when no item exists for the service and account.
pub fn keychain_get(service: &str, account: &str) -> Result<Option<String>, PlatformError> {
    let service = CString::new(service)?;
    let account = CString::new(account)?;
    let mut found: c_int = 0;
    let value = unsafe { legend_keychain_get(service.as_ptr(), account.as_ptr(), &mut found) };
    if value.is_null() {
        return Ok(None);
    }
    if found == 0 {
        unsafe { legend_string_free(value) };
        return Ok(None);
    }
    Ok(unsafe { take_string(value) })
}

/// Remove a generic-password item. Removing an item that does not exist is
/// treated as success.
pub fn keychain_delete(service: &str, account: &str) -> Result<(), PlatformError> {
    let service = CString::new(service)?;
    let account = CString::new(account)?;
    let code = unsafe { legend_keychain_delete(service.as_ptr(), account.as_ptr()) };
    if code == 0 {
        Ok(())
    } else {
        Err(PlatformError::Keychain(format!(
            "macOS returned Keychain error {code}."
        )))
    }
}

struct WebLoginContext {
    sender: std::sync::mpsc::SyncSender<Option<String>>,
}

extern "C" fn web_login_done(context: *mut c_void, final_url: *const c_char) {
    if context.is_null() {
        return;
    }
    // SAFETY: the context comes from Box::into_raw in oauth_web_login and the
    // native side calls this callback exactly once.
    let context = unsafe { Box::from_raw(context as *mut WebLoginContext) };
    let url = if final_url.is_null() {
        None
    } else {
        Some(
            unsafe { CStr::from_ptr(final_url) }
                .to_string_lossy()
                .into_owned(),
        )
    };
    let _ = context.sender.try_send(url);
}

/// Opens the native sign-in window (WKWebView) and waits for the first URL
/// that starts with `redirect_prefix`. Blocks; call it from a worker thread.
/// Returns an error when the window is closed or the timeout passes.
pub fn oauth_web_login(
    url: &str,
    redirect_prefix: &str,
    timeout_secs: u64,
) -> Result<String, String> {
    let url = CString::new(url).map_err(|_| "The sign-in address is not valid.".to_string())?;
    let prefix = CString::new(redirect_prefix)
        .map_err(|_| "The sign-in address is not valid.".to_string())?;
    let (sender, receiver) = std::sync::mpsc::sync_channel(1);
    let context = Box::into_raw(Box::new(WebLoginContext { sender }));
    unsafe {
        legend_oauth_web_login(
            url.as_ptr(),
            prefix.as_ptr(),
            timeout_secs as f64,
            context as *mut c_void,
            web_login_done,
        )
    };
    match receiver.recv_timeout(std::time::Duration::from_secs(
        timeout_secs.saturating_add(5),
    )) {
        Ok(Some(final_url)) => Ok(final_url),
        Ok(None) => Err("The sign-in window was closed before sign-in finished.".into()),
        Err(_) => {
            unsafe { legend_oauth_web_cancel() };
            Err("Sign-in timed out. Try again.".into())
        }
    }
}

/// Closes the active native sign-in window, if any.
pub fn oauth_web_cancel() {
    unsafe { legend_oauth_web_cancel() }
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

/// Replace the general pasteboard with plain text. The caller must run on the
/// main thread; off-thread calls are forwarded to the main queue by the shim.
pub fn clipboard_set(text: &str) {
    if let Ok(text) = CString::new(text) {
        unsafe { legend_clipboard_set(text.as_ptr()) }
    }
}

/// Ask for microphone access. The prompt is asynchronous; this returns the
/// state at call time.
pub fn request_microphone_permission() -> bool {
    unsafe { legend_request_microphone_permission() != 0 }
}

/// Register Legend's two global recording hotkeys: Option-Command-R toggles
/// recording and Option-Command-P pauses or resumes. Carbon hotkeys work while
/// another app is frontmost and need no Accessibility permission. The handler
/// runs on the main thread with action 1 (record) or 2 (pause). Returns true
/// when both hotkeys were registered.
pub fn register_hotkeys(handler: extern "C" fn(u32)) -> bool {
    unsafe { legend_hotkeys_register(handler) == 0 }
}

/// Release the global hotkeys registered by [`register_hotkeys`].
pub fn unregister_hotkeys() {
    unsafe { legend_hotkeys_unregister() }
}

/// Save one PNG screenshot of the selected source with the system
/// `screencapture` tool. `source_kind`: 0 = entire display, 1 = window,
/// 2 = region in physical display pixels relative to the display. Blocks until
/// the image is written. A screen shot includes whatever is on screen,
/// including Legend's own window when it overlaps the source.
#[allow(clippy::too_many_arguments)]
pub fn take_screenshot(
    path: &std::path::Path,
    display_id: u32,
    source_kind: u32,
    window_id: u64,
    region_x: u32,
    region_y: u32,
    region_width: u32,
    region_height: u32,
    include_cursor: bool,
) -> Result<(), PlatformError> {
    let path = CString::new(path.to_string_lossy().as_bytes())?;
    let code = unsafe {
        legend_take_screenshot(
            path.as_ptr(),
            display_id,
            source_kind,
            window_id,
            region_x,
            region_y,
            region_width,
            region_height,
            include_cursor as c_int,
        )
    };
    match code {
        0 => Ok(()),
        -1 => Err(PlatformError::Backend(
            "the screenshot request is not valid".into(),
        )),
        -2 => Err(PlatformError::Backend(
            "the display is not available".into(),
        )),
        -4 => Err(PlatformError::Backend(
            "the PNG file could not be written".into(),
        )),
        other => Err(PlatformError::Backend(format!(
            "the screenshot could not be captured (code {other})"
        ))),
    }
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

/// Settings for the live H.264 stream encoder that runs beside the recorder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StreamEncoderConfig {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate_bps: u32,
    pub hardware: HardwarePreference,
    /// Seconds between H.264 keyframes, 1-10.
    pub keyframe_interval_secs: u32,
    /// 0 sends video only. 32000-320000 adds a mixed AAC-LC 48 kHz stereo
    /// program track built from the recording's enabled audio inputs.
    pub audio_bitrate_bps: u32,
}

/// A raw recorder handle for keyframe requests from the live session thread.
///
/// The handle stays valid only while its [`MacRecorder`] is alive. Join the
/// live session before dropping the recorder.
#[derive(Clone, Copy)]
pub struct KeyframeHandle {
    handle: *mut c_void,
}

unsafe impl Send for KeyframeHandle {}

impl KeyframeHandle {
    pub fn request_keyframe(&self) {
        unsafe { legend_recorder_request_keyframe(self.handle) }
    }

    /// Change the live H.264 average bitrate while encoding. Returns true when
    /// the native encoder accepted the new rate; the MP4 encoder is untouched.
    pub fn set_bitrate(&self, bitrate_bps: u32) -> bool {
        unsafe { legend_recorder_set_stream_bitrate(self.handle, bitrate_bps) == 0 }
    }

    /// Change the live H.264 frame-rate cap while encoding (load balancing).
    /// Returns true when the native encoder accepted the new cap; the MP4
    /// encoder is untouched.
    pub fn set_fps_cap(&self, fps: u32) -> bool {
        unsafe { legend_recorder_set_stream_fps(self.handle, fps) == 0 }
    }
}

/// Owns one native recorder object. Dropping the wrapper requests a safe stop;
/// the Objective-C object stays alive until finalization completes.
pub struct MacRecorder {
    handle: *mut c_void,
    /// Keeps the live tap allocation alive while the native encoder holds its
    /// raw pointer. Dropped only after the native object stops calling it.
    stream_tap: Option<Arc<StreamTap>>,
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
        Ok(Self {
            handle,
            stream_tap: None,
        })
    }

    /// Attach the live stream encoder for the next recording. The native side
    /// creates a separate VideoToolbox H.264 session and calls `tap` for each
    /// encoded sample. Call while the recorder is idle.
    pub fn configure_stream(
        &mut self,
        config: &StreamEncoderConfig,
        tap: Arc<StreamTap>,
    ) -> Result<(), PlatformError> {
        let hardware_mode = match config.hardware {
            HardwarePreference::Auto => 0,
            HardwarePreference::PreferHardware => 1,
            HardwarePreference::HardwareOnly => 2,
            HardwarePreference::SoftwareOnly => 3,
        };
        let context = Arc::as_ptr(&tap) as *mut c_void;
        let code = unsafe {
            legend_recorder_configure_stream(
                self.handle,
                config.width,
                config.height,
                config.fps,
                config.bitrate_bps,
                config.keyframe_interval_secs,
                hardware_mode,
                config.audio_bitrate_bps,
                context,
                StreamTap::emit,
            )
        };
        if code == 0 {
            self.stream_tap = Some(tap);
            Ok(())
        } else {
            // Codes -2 (busy) and -4 (invalid settings) are returned before
            // the native side discards a previous stream encoder. Keep that
            // encoder's tap alive so its raw context stays valid. Codes -6
            // and -7 invalidate the old encoder first, so it can be released.
            if !matches!(code, -2 | -4) {
                self.stream_tap = None;
            }
            let message = match code {
                -2 => "a recording is already active".to_string(),
                -4 => "the live encoder settings are not valid".to_string(),
                -6 => "this Mac could not create an H.264 live encoder with these settings"
                    .to_string(),
                -7 => "this Mac could not create the AAC live audio encoder".to_string(),
                other => format!("the native live encoder returned code {other}"),
            };
            Err(PlatformError::StreamSetup(message))
        }
    }

    /// Remove any live stream encoder attached to the recorder. Call while
    /// idle, before a recording that does not broadcast, so a previously
    /// configured live encoder does not keep running for nothing.
    pub fn clear_stream(&mut self) -> Result<(), PlatformError> {
        let code = unsafe { legend_recorder_clear_stream(self.handle) };
        if code == 0 {
            self.stream_tap = None;
            Ok(())
        } else if code == -2 {
            Err(PlatformError::StreamSetup(
                "a recording is already active".into(),
            ))
        } else {
            Err(PlatformError::StreamSetup(format!(
                "the native live encoder returned code {code}"
            )))
        }
    }

    /// Stop the live encoders immediately while a local recording continues.
    /// The tap is released only after the native side has invalidated its
    /// encoders synchronously, so no sink call can run afterwards.
    pub fn suspend_stream(&mut self) -> Result<(), PlatformError> {
        let code = unsafe { legend_recorder_suspend_stream(self.handle) };
        if code == 0 {
            self.stream_tap = None;
            Ok(())
        } else {
            Err(PlatformError::StreamSetup(format!(
                "the native live encoder returned code {code}"
            )))
        }
    }

    pub fn keyframe_handle(&self) -> KeyframeHandle {
        KeyframeHandle {
            handle: self.handle,
        }
    }

    pub fn start(&mut self, plan: &RecordingPlan) -> Result<(), PlatformError> {
        // A stream-only session (record_to_file = false) passes an empty path;
        // the native recorder then captures and feeds the live encoder without
        // an AVAssetWriter or a file on disk.
        let path_bytes = if plan.record_to_file {
            plan.output_path.to_string_lossy().as_bytes().to_vec()
        } else {
            Vec::new()
        };
        let path = CString::new(path_bytes)?;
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
            HardwarePreference::SoftwareOnly => 3,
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
                plan.audio_bitrate_kbps.saturating_mul(1_000),
                plan.include_cursor as c_int,
                plan.exclude_legend_windows as c_int,
                plan.low_impact as c_int,
                plan.keyframe_interval_secs,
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

    /// Change the capture frame-rate cap while recording (Frame Guard).
    /// Returns true when the native recorder accepted the new rate.
    pub fn set_capture_fps(&self, fps: u32) -> bool {
        unsafe { legend_recorder_set_capture_fps(self.handle, fps) == 0 }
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
            // Native free invalidates the stream encoder synchronously, so no
            // sink call can run after it returns. Drop the tap afterwards.
            unsafe { legend_recorder_free(self.handle) };
        }
        self.stream_tap = None;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swift_performance_snapshot_has_real_system_values() {
        let snapshot = performance_snapshot().expect("Swift performance snapshot");
        assert_eq!(snapshot.native_layer, "swift");
        assert!(snapshot.processor_count >= 1);
        assert!(snapshot.active_processor_count >= 1);
        assert!(snapshot.physical_memory_bytes > 0);
        assert!(
            matches!(
                snapshot.thermal_state.as_str(),
                "nominal" | "fair" | "serious" | "critical" | "unknown"
            ),
            "unexpected thermal state: {}",
            snapshot.thermal_state
        );
        assert!(
            matches!(
                snapshot.recording_activity.as_str(),
                "none" | "balanced" | "low_impact"
            ),
            "unexpected recording activity: {}",
            snapshot.recording_activity
        );
    }

    #[test]
    fn recording_activity_begin_and_end_are_safe_to_repeat() {
        assert!(begin_recording_activity(true));
        let snapshot = performance_snapshot().unwrap();
        assert_eq!(snapshot.recording_activity, "low_impact");
        end_recording_activity();
        end_recording_activity();
        let snapshot = performance_snapshot().unwrap();
        assert_eq!(snapshot.recording_activity, "none");
    }

    extern "C" fn noop_hotkey(_action: u32) {}

    #[test]
    fn global_hotkeys_register_and_unregister_repeatedly() {
        // Registering twice is idempotent, and unregistering twice is safe.
        // This uses the process's Carbon application target; it does not press
        // any key or need Accessibility permission.
        assert!(register_hotkeys(noop_hotkey));
        assert!(register_hotkeys(noop_hotkey));
        unregister_hotkeys();
        unregister_hotkeys();
    }

    #[test]
    fn swift_keychain_round_trips_and_deletes_a_generic_password() {
        let service = format!("so.legend.recorder.test.{}", std::process::id());
        let account = "swift-keychain-round-trip";
        let _ = keychain_delete(&service, account);

        keychain_set(&service, account, "first-secret-value").unwrap();
        assert_eq!(
            keychain_get(&service, account).unwrap().as_deref(),
            Some("first-secret-value")
        );
        keychain_set(&service, account, "second-secret-value").unwrap();
        assert_eq!(
            keychain_get(&service, account).unwrap().as_deref(),
            Some("second-secret-value")
        );
        keychain_delete(&service, account).unwrap();
        assert_eq!(keychain_get(&service, account).unwrap(), None);
        keychain_delete(&service, account).unwrap();
    }
}
