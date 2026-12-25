use std::fmt;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::plan::RecordingPlan;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionState {
    #[default]
    Idle,
    Preparing,
    Recording,
    Paused,
    Finalizing,
    Completed,
    Error,
}

impl SessionState {
    pub fn is_active(self) -> bool {
        matches!(
            self,
            SessionState::Preparing
                | SessionState::Recording
                | SessionState::Paused
                | SessionState::Finalizing
        )
    }

    pub fn label(self) -> &'static str {
        match self {
            SessionState::Idle => "Ready",
            SessionState::Preparing => "Starting",
            SessionState::Recording => "Recording",
            SessionState::Paused => "Paused",
            SessionState::Finalizing => "Saving",
            SessionState::Completed => "Saved",
            SessionState::Error => "Error",
        }
    }
}

impl fmt::Display for SessionState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

/// Live, non-authoritative view of a backend.
///
/// Backends report what they are actually doing. Counters refer to frames the
/// encoder accepted (or dropped), not frames the UI requested.
#[derive(Clone, Debug, Default)]
pub struct BackendStatus {
    pub state: SessionState,
    pub message: Option<String>,
    pub frames_appended: u64,
    /// Frames the encoder rejected (backpressure or append failure).
    pub frames_dropped: u64,
    /// Frames that never carried an image (for example ScreenCaptureKit
    /// pre-roll samples), or were otherwise not eligible to encode.
    pub frames_skipped: u64,
    pub audio_frames: u64,
    pub duration_ms: u64,
    pub file_bytes: u64,
    pub encoder: Option<String>,
    pub path: Option<PathBuf>,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum SessionError {
    #[error("Cannot {action} while the session is {from}.")]
    InvalidTransition {
        from: SessionState,
        action: &'static str,
    },
    #[error("{0}")]
    Backend(String),
}

/// The narrow contract the shared session controller needs from a platform.
pub trait RecordingBackend {
    type Error: std::error::Error + Send + Sync + 'static;

    fn start(&mut self, plan: RecordingPlan) -> Result<(), Self::Error>;
    fn stop(&mut self) -> Result<(), Self::Error>;
    fn set_paused(&mut self, paused: bool) -> Result<(), Self::Error>;
    fn status(&self) -> BackendStatus;
}

/// Owns the recording lifecycle. The UI must never call capture APIs directly.
pub struct SessionController<B: RecordingBackend> {
    backend: B,
    state: SessionState,
    output_path: Option<PathBuf>,
    last_backend_error: Option<String>,
}

impl<B: RecordingBackend> SessionController<B> {
    pub fn new(backend: B) -> Self {
        Self {
            backend,
            state: SessionState::Idle,
            output_path: None,
            last_backend_error: None,
        }
    }

    pub fn state(&self) -> SessionState {
        self.state
    }

    pub fn backend(&self) -> &B {
        &self.backend
    }

    /// Mutable access to the backend for setup that must happen before
    /// `start`, such as configuring the live stream encoder.
    pub fn backend_mut(&mut self) -> &mut B {
        &mut self.backend
    }

    pub fn start(&mut self, plan: RecordingPlan) -> Result<(), SessionError> {
        match self.state {
            SessionState::Idle | SessionState::Completed | SessionState::Error => {}
            from => {
                return Err(SessionError::InvalidTransition {
                    from,
                    action: "start recording",
                })
            }
        }

        match self.backend.start(plan.clone()) {
            Ok(()) => {
                self.state = SessionState::Preparing;
                self.output_path = Some(plan.output_path);
                self.last_backend_error = None;
                Ok(())
            }
            Err(error) => {
                let message = error.to_string();
                self.last_backend_error = Some(message.clone());
                Err(SessionError::Backend(message))
            }
        }
    }

    pub fn stop(&mut self) -> Result<(), SessionError> {
        match self.state {
            SessionState::Preparing | SessionState::Recording | SessionState::Paused => {}
            from => {
                return Err(SessionError::InvalidTransition {
                    from,
                    action: "stop recording",
                })
            }
        }

        self.backend
            .stop()
            .map_err(|error| SessionError::Backend(error.to_string()))?;
        self.state = SessionState::Finalizing;
        Ok(())
    }

    pub fn set_paused(&mut self, paused: bool) -> Result<(), SessionError> {
        if paused {
            if self.state != SessionState::Recording {
                return Err(SessionError::InvalidTransition {
                    from: self.state,
                    action: "pause",
                });
            }
        } else if self.state != SessionState::Paused {
            return Err(SessionError::InvalidTransition {
                from: self.state,
                action: "resume",
            });
        }

        self.backend
            .set_paused(paused)
            .map_err(|error| SessionError::Backend(error.to_string()))?;
        self.state = if paused {
            SessionState::Paused
        } else {
            SessionState::Recording
        };
        Ok(())
    }

    /// Reconcile controller state with the backend and return a merged status.
    pub fn poll(&mut self) -> BackendStatus {
        let mut status = self.backend.status();

        match status.state {
            SessionState::Recording | SessionState::Paused => {
                if matches!(
                    self.state,
                    SessionState::Preparing | SessionState::Recording | SessionState::Paused
                ) {
                    self.state = status.state;
                }
            }
            SessionState::Finalizing => {
                if matches!(
                    self.state,
                    SessionState::Preparing
                        | SessionState::Recording
                        | SessionState::Paused
                        | SessionState::Finalizing
                ) {
                    self.state = SessionState::Finalizing;
                }
            }
            SessionState::Completed => {
                if self.state.is_active() {
                    self.state = SessionState::Completed;
                }
            }
            SessionState::Error => {
                if self.state != SessionState::Idle {
                    self.state = SessionState::Error;
                }
            }
            SessionState::Idle | SessionState::Preparing => {}
        }

        if matches!(self.state, SessionState::Error) {
            if let Some(error) = &self.last_backend_error {
                status.message.get_or_insert_with(|| error.clone());
            }
        }

        status.state = self.state;
        if status.path.is_none() {
            status.path = self.output_path.clone();
        }
        status
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::{HardwarePreference, VideoCodec};
    use std::path::PathBuf;

    struct FakeBackend {
        status: BackendStatus,
    }

    impl FakeBackend {
        fn new() -> Self {
            Self {
                status: BackendStatus::default(),
            }
        }
    }

    impl RecordingBackend for FakeBackend {
        type Error = std::io::Error;

        fn start(&mut self, _plan: RecordingPlan) -> Result<(), Self::Error> {
            self.status.state = SessionState::Preparing;
            Ok(())
        }

        fn stop(&mut self) -> Result<(), Self::Error> {
            self.status.state = SessionState::Finalizing;
            Ok(())
        }

        fn set_paused(&mut self, paused: bool) -> Result<(), Self::Error> {
            self.status.state = if paused {
                SessionState::Paused
            } else {
                SessionState::Recording
            };
            Ok(())
        }

        fn status(&self) -> BackendStatus {
            self.status.clone()
        }
    }

    fn plan() -> RecordingPlan {
        RecordingPlan {
            output_path: PathBuf::from("/tmp/legend-test.mp4"),
            source: crate::plan::CaptureSource::Display { display_id: 1 },
            display_id: 1,
            display_name: "Test Display".into(),
            source_label: "Entire screen · Test Display".into(),
            width: 1280,
            height: 720,
            fps: 60,
            codec: VideoCodec::H264,
            hardware: HardwarePreference::Auto,
            bitrate_bps: 8_000_000,
            capture_system_audio: false,
            audio_bitrate_kbps: 128,
            microphone_uid: None,
            include_cursor: true,
            exclude_legend_windows: true,
            low_impact: false,
            record_to_file: true,
            keyframe_interval_secs: 2,
        }
    }

    #[test]
    fn starts_into_preparing_then_adopts_recording() {
        let mut controller = SessionController::new(FakeBackend::new());
        controller.start(plan()).unwrap();
        assert_eq!(controller.state(), SessionState::Preparing);

        controller.backend.status.state = SessionState::Recording;
        let status = controller.poll();
        assert_eq!(status.state, SessionState::Recording);
        assert_eq!(controller.state(), SessionState::Recording);
    }

    #[test]
    fn pause_and_resume_require_valid_states() {
        let mut controller = SessionController::new(FakeBackend::new());
        assert!(controller.set_paused(true).is_err());

        controller.start(plan()).unwrap();
        controller.backend.status.state = SessionState::Recording;
        controller.poll();

        controller.set_paused(true).unwrap();
        assert_eq!(controller.state(), SessionState::Paused);
        controller.set_paused(false).unwrap();
        assert_eq!(controller.state(), SessionState::Recording);
    }

    #[test]
    fn stop_finalizes_and_completes() {
        let mut controller = SessionController::new(FakeBackend::new());
        controller.start(plan()).unwrap();
        controller.backend.status.state = SessionState::Recording;
        controller.poll();

        controller.stop().unwrap();
        assert_eq!(controller.state(), SessionState::Finalizing);

        controller.backend.status.state = SessionState::Completed;
        let status = controller.poll();
        assert_eq!(status.state, SessionState::Completed);
        assert_eq!(status.path, Some(PathBuf::from("/tmp/legend-test.mp4")));
    }

    #[test]
    fn rejects_a_second_stop_while_finalizing() {
        let mut controller = SessionController::new(FakeBackend::new());
        controller.start(plan()).unwrap();
        controller.backend.status.state = SessionState::Recording;
        controller.poll();
        controller.stop().unwrap();

        let error = controller.stop().unwrap_err();
        assert!(matches!(
            error,
            SessionError::InvalidTransition {
                from: SessionState::Finalizing,
                ..
            }
        ));
    }

    #[test]
    fn rejects_stop_from_idle() {
        let mut controller = SessionController::new(FakeBackend::new());
        let error = controller.stop().unwrap_err();
        assert!(matches!(error, SessionError::InvalidTransition { .. }));
    }

    #[test]
    fn backend_start_failure_stays_idle() {
        struct Failing;
        impl RecordingBackend for Failing {
            type Error = std::io::Error;
            fn start(&mut self, _plan: RecordingPlan) -> Result<(), Self::Error> {
                Err(std::io::Error::other("no permission"))
            }
            fn stop(&mut self) -> Result<(), Self::Error> {
                Ok(())
            }
            fn set_paused(&mut self, _paused: bool) -> Result<(), Self::Error> {
                Ok(())
            }
            fn status(&self) -> BackendStatus {
                BackendStatus::default()
            }
        }

        let mut controller = SessionController::new(Failing);
        assert!(controller.start(plan()).is_err());
        assert_eq!(controller.state(), SessionState::Idle);
    }
}
