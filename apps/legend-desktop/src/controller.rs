use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

use chrono::Local;
use legend_capabilities as capabilities;
use legend_core::{
    Availability, BackendStatus, CapabilitySnapshot, HardwarePreference, RecordingPlan,
    SessionController, SessionState, VideoCodec,
};
use legend_platform_macos::MacRecorder as Recorder;
use legend_settings::{
    default_profile_path, expand_path, resolve_dimensions_for, validate, CaptureMode, ProfileStore,
    RecordingSettings, RegionSettings, ResolutionPreset, MAX_FPS, MAX_RESOLUTION_DIMENSION,
    MIN_RESOLUTION_DIMENSION,
};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::{HudWindow, MainWindow};

pub struct Controller {
    capabilities: CapabilitySnapshot,
    settings: RecordingSettings,
    profile_store: ProfileStore,
    profile_path: PathBuf,
    session: SessionController<Recorder>,
    resolutions: Vec<ResolutionPreset>,
    codecs: Vec<VideoCodec>,
    output_path: Option<PathBuf>,
    current_plan: Option<RecordingPlan>,
    last_frames: u64,
    last_measure: Instant,
    live_fps: f64,
    seen_state: SessionState,
    hud_visible: bool,
    closing: bool,
    launch_notice: String,
    last_permission_poll: Instant,
}

impl Controller {
    pub fn new() -> Result<Self, String> {
        let capabilities = capabilities::detect()
            .map_err(|error| format!("Could not detect capture capabilities: {error}"))?;
        let profile_path = default_profile_path();
        let (profile_store, load_notice) = match ProfileStore::load(&profile_path) {
            Ok(store) => (store, String::new()),
            Err(error) => (
                ProfileStore::default(),
                format!("Saved settings could not be loaded ({error}); defaults are in use."),
            ),
        };
        let settings = profile_store.active().clone();
        let resolutions = vec![
            ResolutionPreset::Native,
            ResolutionPreset::P720,
            ResolutionPreset::P1080,
            ResolutionPreset::P1440,
            ResolutionPreset::Uhd4k,
            ResolutionPreset::Uhd8k,
            // Placeholder dimensions; the actual custom size comes from the
            // two numeric fields and is stored in the settings as Custom.
            ResolutionPreset::Custom {
                width: 0,
                height: 0,
            },
        ];
        let codecs = Self::codecs_for(&capabilities);
        let session = SessionController::new(
            Recorder::new().map_err(|error| format!("Could not create the recorder: {error}"))?,
        );

        Ok(Self {
            capabilities,
            settings,
            profile_store,
            profile_path,
            session,
            resolutions,
            codecs,
            output_path: None,
            current_plan: None,
            last_frames: 0,
            last_measure: Instant::now(),
            live_fps: 0.0,
            seen_state: SessionState::Idle,
            hud_visible: false,
            closing: false,
            launch_notice: load_notice,
            last_permission_poll: Instant::now(),
        })
    }

    pub fn populate_ui(&mut self, ui: &MainWindow) {
        ui.set_app_version(env!("CARGO_PKG_VERSION").into());
        if self.settings.capture.mode == CaptureMode::Window
            && self
                .settings
                .capture
                .window_id
                .is_some_and(|id| self.capabilities.window(id).is_none())
        {
            self.settings.capture.window_id = self.capabilities.windows.first().map(|w| w.id);
        }

        let display_labels: Vec<String> = self
            .capabilities
            .displays
            .iter()
            .map(|display| {
                format!(
                    "{}  ·  {}×{} @ {:.0} Hz{}",
                    display.name,
                    display.width,
                    display.height,
                    display.refresh_hz,
                    if display.is_primary {
                        "  ·  primary"
                    } else {
                        ""
                    }
                )
            })
            .collect();
        ui.set_display_options(Self::string_model(display_labels));
        ui.set_selected_display(self.display_index());

        ui.set_resolution_options(Self::string_model(
            self.resolutions
                .iter()
                .map(|resolution| match resolution {
                    ResolutionPreset::Native => "Native display".to_string(),
                    ResolutionPreset::Custom { .. } => "Custom size…".to_string(),
                    other => other.label().to_string(),
                })
                .collect(),
        ));
        ui.set_selected_resolution(self.resolution_index());
        ui.set_resolution_custom(matches!(
            self.settings.video.resolution,
            ResolutionPreset::Custom { .. }
        ));
        let (custom_width, custom_height) = self.custom_dimensions();
        ui.set_custom_width(custom_width as i32);
        ui.set_custom_height(custom_height as i32);

        ui.set_fps_value(self.settings.video.fps.clamp(1, MAX_FPS) as i32);
        let automatic_bitrate = self.settings.encoder.bitrate_kbps.is_none();
        ui.set_bitrate_auto(automatic_bitrate);
        ui.set_bitrate_mbps(
            self.settings
                .encoder
                .bitrate_kbps
                .map(|kbps| (kbps / 1_000).clamp(1, 600))
                .unwrap_or(20) as i32,
        );
        ui.set_include_cursor(self.settings.capture.include_cursor);

        let codec_labels = self
            .codecs
            .iter()
            .map(|codec| {
                let hardware = self.capabilities.hardware_encoder_for(*codec).is_some();
                format!(
                    "{}  ·  {}",
                    codec.label(),
                    if hardware { "hardware" } else { "software" }
                )
            })
            .collect();
        ui.set_codec_options(Self::string_model(codec_labels));
        ui.set_selected_codec(self.codec_index());

        let microphones: Vec<String> = self
            .capabilities
            .microphones
            .iter()
            .map(|microphone| {
                format!(
                    "{}{}",
                    microphone.name,
                    if microphone.is_default {
                        " (default)"
                    } else {
                        ""
                    }
                )
            })
            .collect();
        ui.set_mic_options(Self::string_model(microphones));
        ui.set_selected_mic(self.mic_index());

        let display = self
            .capabilities
            .displays
            .get(self.display_index().max(0) as usize);
        ui.set_display_summary(
            display
                .map(|display| format!("Entire screen · {}×{}", display.width, display.height))
                .unwrap_or_else(|| "No display detected".to_string())
                .into(),
        );

        ui.set_source_mode(Self::mode_index(self.settings.capture.mode));
        let window_labels: Vec<String> = self
            .capabilities
            .windows
            .iter()
            .map(|window| window.label())
            .collect();
        ui.set_window_options(Self::string_model(window_labels));
        ui.set_selected_window(self.window_index());
        ui.set_window_detail(
            match &self.capabilities.window_capture {
                Availability::Unavailable { reason } => reason.clone(),
                _ if self.capabilities.windows.is_empty() => {
                    "No on-screen windows were found. Open a window and press Refresh.".into()
                }
                Availability::RequiresPermission { detail } => detail.clone(),
                _ => String::new(),
            }
            .into(),
        );
        let region = self.region_for_display(self.settings.capture.display_id);
        self.apply_region_fields(ui, region);
        ui.set_source_summary(self.source_summary(ui).into());

        ui.set_system_audio(self.settings.audio.system_audio);
        ui.set_system_audio_enabled(!matches!(
            self.capabilities.system_audio,
            Availability::Unavailable { .. }
        ));
        ui.set_system_audio_detail(
            self.availability_detail(&self.capabilities.system_audio)
                .into(),
        );

        ui.set_microphone(self.settings.audio.microphone);
        let microphones_present = !self.capabilities.microphones.is_empty();
        let mic_unavailable = matches!(
            self.capabilities.microphone_capture,
            Availability::Unavailable { .. }
        );
        ui.set_mic_enabled(microphones_present && !mic_unavailable);
        ui.set_mic_permission_missing(
            microphones_present && !self.capabilities.microphone_permission.is_granted(),
        );
        ui.set_mic_detail(self.mic_detail().into());

        ui.set_hardware_preferred(!matches!(
            self.settings.encoder.hardware,
            HardwarePreference::Auto
        ));

        let permission_granted = self.capabilities.screen_capture_permission.is_granted();
        ui.set_permission_granted(permission_granted);
        ui.set_permission_detail(
            "Turn on Legend in System Settings → Privacy & Security → Screen Recording, then \
             relaunch. If it is already on, choose Repair."
                .into(),
        );
        ui.set_capture_enabled(!self.capabilities.displays.is_empty());
        ui.set_output_directory(self.settings.output.directory.clone().into());
        ui.set_filename_template(self.settings.output.filename_template.clone().into());
        ui.set_dark_mode(self.settings.ui.dark_mode);
        legend_platform_macos::apply_app_appearance(self.settings.ui.dark_mode);
        ui.set_hide_hud(self.settings.capture.hide_hud_from_capture);
        ui.set_open_video_on_finish(self.settings.ui.open_video_on_finish);
        ui.set_reveal_in_finder_on_finish(self.settings.ui.reveal_in_finder_on_finish);
        ui.set_check_updates(self.settings.ui.check_updates_on_launch);
        ui.set_status_line(self.status_line(permission_granted).into());
        self.refresh_preflight(ui);

        if !self.launch_notice.is_empty() {
            ui.set_notice_text(self.launch_notice.clone().into());
            self.launch_notice.clear();
        }
    }

    pub fn start_from_ui(&mut self, ui: &MainWindow) -> Result<(), String> {
        let display_index = ui.get_selected_display().max(0) as usize;
        let mode = Self::mode_from_index(ui.get_source_mode());
        let display = self
            .capabilities
            .displays
            .get(display_index)
            .cloned()
            .or_else(|| self.capabilities.default_display().cloned())
            .ok_or_else(|| "No display is detected.".to_string())?;

        let resolution = self.selected_resolution(ui);
        let fps = ui.get_fps_value().clamp(1, MAX_FPS as i32) as u32;
        let codec = self
            .codecs
            .get(ui.get_selected_codec().max(0) as usize)
            .copied()
            .unwrap_or(VideoCodec::H264);

        self.settings.capture.mode = mode;
        self.settings.capture.display_id = Some(display.id);
        match mode {
            CaptureMode::Window => {
                let index = ui.get_selected_window().max(0) as usize;
                let window = self.capabilities.windows.get(index).ok_or_else(|| {
                    "Choose a window to record. Press Refresh if it was just opened.".to_string()
                })?;
                self.settings.capture.window_id = Some(window.id);
            }
            CaptureMode::Region => {
                self.settings.capture.region = Some(RegionSettings {
                    x: ui.get_area_x().max(0) as u32,
                    y: ui.get_area_y().max(0) as u32,
                    width: ui.get_area_width().max(16) as u32,
                    height: ui.get_area_height().max(16) as u32,
                });
            }
            CaptureMode::Display => {}
        }
        self.settings.video.resolution = resolution;
        self.settings.video.fps = fps;
        self.settings.video.codec = codec;
        self.settings.encoder.bitrate_kbps = if ui.get_bitrate_auto() {
            None
        } else {
            Some((ui.get_bitrate_mbps().clamp(1, 600) as u32).saturating_mul(1_000))
        };
        self.settings.capture.include_cursor = ui.get_include_cursor();
        self.settings.capture.hide_hud_from_capture = ui.get_hide_hud();
        self.settings.ui.dark_mode = ui.get_dark_mode();
        self.settings.ui.open_video_on_finish = ui.get_open_video_on_finish();
        self.settings.ui.reveal_in_finder_on_finish = ui.get_reveal_in_finder_on_finish();
        self.settings.output.directory = ui.get_output_directory().trim().to_string();
        self.settings.output.filename_template = ui.get_filename_template().trim().to_string();
        self.settings.audio.system_audio = ui.get_system_audio() && ui.get_system_audio_enabled();
        let microphone_enabled = ui.get_microphone() && ui.get_mic_enabled();
        self.settings.audio.microphone = microphone_enabled;
        if microphone_enabled {
            let mic_index = ui.get_selected_mic().max(0) as usize;
            self.settings.audio.microphone_id = self
                .capabilities
                .microphones
                .get(mic_index)
                .map(|microphone| microphone.id.clone())
                .or_else(|| self.settings.audio.microphone_id.clone());
        }
        self.settings.encoder.hardware = if ui.get_hardware_preferred() {
            HardwarePreference::PreferHardware
        } else {
            HardwarePreference::Auto
        };

        *self.profile_store.active_mut() = self.settings.clone();
        let save_warning = self
            .profile_store
            .save(&self.profile_path)
            .err()
            .map(|error| format!("Settings could not be saved: {error}"));

        let report = validate(&self.settings, &self.capabilities, Local::now());
        let mut warnings: Vec<String> = report
            .warnings()
            .iter()
            .map(|issue| issue.message.clone())
            .collect();
        if let Some(error) = report.first_error() {
            return Err(error.to_string());
        }
        let plan = report
            .plan
            .ok_or_else(|| "No valid recording configuration was produced.".to_string())?;

        self.session
            .start(plan.clone())
            .map_err(|error| format!("Recording could not start: {error}"))?;

        self.output_path = Some(plan.output_path.clone());
        self.current_plan = Some(plan.clone());
        self.last_frames = 0;
        self.last_measure = Instant::now();
        self.live_fps = 0.0;
        self.seen_state = SessionState::Preparing;

        if let Some(warning) = save_warning {
            warnings.push(warning);
        }

        ui.set_recording(true);
        ui.set_paused(false);
        ui.set_can_pause(false);
        ui.set_can_stop(true);
        ui.set_state_text("Starting…".into());
        ui.set_elapsed_text("00:00".into());
        ui.set_fps_text("0".into());
        ui.set_frames_text("0".into());
        ui.set_dropped_text("0".into());
        ui.set_skipped_text("0".into());
        ui.set_output_file(plan.output_path.display().to_string().into());
        ui.set_error_text("".into());
        ui.set_last_saved(false);
        ui.set_notice_text(warnings.join("   ·   ").into());

        Ok(())
    }

    pub fn tick(&mut self, ui: &MainWindow, hud: &HudWindow) {
        let status = self.session.poll();
        let active = status.state.is_active();

        if active != self.hud_visible {
            if active {
                let _ = hud.show();
            } else {
                let _ = hud.hide();
            }
            self.hud_visible = active;
        }

        // An idle window whose session state has not changed has nothing new
        // to draw. Skipping the property writes keeps Slint from repainting
        // on every timer tick while the app sits ready in the background.
        if !active && self.seen_state == status.state {
            return;
        }

        if active {
            hud.set_paused(status.state == SessionState::Paused);
            hud.set_state_text(Self::state_label(status.state).into());
            hud.set_elapsed_text(format_duration(status.duration_ms).into());
            hud.set_frames_text(status.frames_appended.to_string().into());
            hud.set_dropped_text(status.frames_dropped.to_string().into());
            hud.set_skipped_text(status.frames_skipped.to_string().into());
            hud.set_can_pause(matches!(
                status.state,
                SessionState::Recording | SessionState::Paused
            ));
            hud.set_can_stop(matches!(
                status.state,
                SessionState::Preparing | SessionState::Recording | SessionState::Paused
            ));
        }

        ui.set_recording(active);
        ui.set_paused(status.state == SessionState::Paused);
        ui.set_can_pause(matches!(
            status.state,
            SessionState::Recording | SessionState::Paused
        ));
        ui.set_can_stop(matches!(
            status.state,
            SessionState::Preparing | SessionState::Recording | SessionState::Paused
        ));
        ui.set_state_text(Self::state_label(status.state).into());
        ui.set_elapsed_text(format_duration(status.duration_ms).into());
        ui.set_frames_text(status.frames_appended.to_string().into());
        ui.set_dropped_text(status.frames_dropped.to_string().into());
        ui.set_skipped_text(status.frames_skipped.to_string().into());
        if let Some(path) = &status.path {
            ui.set_output_file(path.display().to_string().into());
        }

        if status.state == SessionState::Recording {
            let elapsed = self.last_measure.elapsed().as_secs_f64();
            if elapsed >= 0.2 {
                let delta = status.frames_appended.saturating_sub(self.last_frames);
                self.live_fps = delta as f64 / elapsed;
                self.last_frames = status.frames_appended;
                self.last_measure = Instant::now();
            }
        } else if status.state == SessionState::Paused {
            self.live_fps = 0.0;
        }
        ui.set_fps_text(format!("{:.0}", self.live_fps).into());
        if active {
            hud.set_fps_text(format!("{:.0}", self.live_fps).into());
        }

        if status.state == SessionState::Completed && self.seen_state != SessionState::Completed {
            ui.set_last_saved(true);
            ui.set_last_file(
                status
                    .path
                    .as_ref()
                    .and_then(|path| path.file_name())
                    .and_then(|name| name.to_str())
                    .unwrap_or("Recording")
                    .to_string()
                    .into(),
            );
            ui.set_last_summary(self.completion_summary(&status).into());
            ui.set_error_text("".into());
            ui.set_notice_text(status.message.as_deref().unwrap_or("").to_string().into());
            self.open_finished_recording(&status, ui);
        }

        if status.state == SessionState::Error && self.seen_state != SessionState::Error {
            if let Some(message) = &status.message {
                ui.set_error_text(message.clone().into());
            }
        }

        self.seen_state = status.state;
    }

    /// Persist the privacy and post-recording preferences immediately. The
    /// Dark mode switch also restyles the live window through Slint.
    pub fn on_settings_changed(&mut self, ui: &MainWindow) {
        self.settings.capture.hide_hud_from_capture = ui.get_hide_hud();
        self.settings.ui.dark_mode = ui.get_dark_mode();
        legend_platform_macos::apply_app_appearance(self.settings.ui.dark_mode);
        self.settings.ui.open_video_on_finish = ui.get_open_video_on_finish();
        self.settings.ui.reveal_in_finder_on_finish = ui.get_reveal_in_finder_on_finish();
        self.settings.ui.check_updates_on_launch = ui.get_check_updates();
        *self.profile_store.active_mut() = self.settings.clone();
        if let Err(error) = self.profile_store.save(&self.profile_path) {
            ui.set_notice_text(format!("Settings could not be saved: {error}").into());
        }
    }

    /// Persist the automatic update-check preference on its own so the
    /// Settings switch takes effect immediately.
    pub fn set_auto_update_check(&mut self, ui: &MainWindow, enabled: bool) {
        self.settings.ui.check_updates_on_launch = enabled;
        *self.profile_store.active_mut() = self.settings.clone();
        if let Err(error) = self.profile_store.save(&self.profile_path) {
            ui.set_notice_text(format!("Settings could not be saved: {error}").into());
        }
    }

    pub fn on_source_mode_changed(&mut self, ui: &MainWindow, mode: i32) {
        let mode = Self::mode_from_index(mode);
        self.settings.capture.mode = mode;
        ui.set_source_mode(Self::mode_index(mode));

        match mode {
            CaptureMode::Window => {
                if self.settings.capture.window_id.is_none() {
                    self.settings.capture.window_id =
                        self.capabilities.windows.first().map(|window| window.id);
                }
                ui.set_selected_window(self.window_index());
            }
            CaptureMode::Region => {
                let region = self.region_for_display(self.settings.capture.display_id);
                self.settings.capture.region = Some(region);
                self.apply_region_fields(ui, region);
            }
            CaptureMode::Display => {}
        }

        ui.set_source_summary(self.source_summary(ui).into());
        self.refresh_preflight(ui);
    }

    pub fn on_window_changed(&mut self, ui: &MainWindow, index: i32) {
        let index = index.max(0) as usize;
        if let Some(window) = self.capabilities.windows.get(index) {
            self.settings.capture.window_id = Some(window.id);
        }
        ui.set_selected_window(index as i32);
        ui.set_source_summary(self.source_summary(ui).into());
        self.refresh_preflight(ui);
    }

    pub fn on_area_changed(&mut self, ui: &MainWindow) {
        self.settings.capture.region = Some(RegionSettings {
            x: ui.get_area_x().max(0) as u32,
            y: ui.get_area_y().max(0) as u32,
            width: ui.get_area_width().max(16) as u32,
            height: ui.get_area_height().max(16) as u32,
        });
        ui.set_source_summary(self.source_summary(ui).into());
        self.refresh_preflight(ui);
    }

    pub fn on_resolution_changed(&mut self, ui: &MainWindow, index: i32) {
        let selected = self
            .resolutions
            .get(index.max(0) as usize)
            .copied()
            .unwrap_or(ResolutionPreset::Native);
        let custom = matches!(selected, ResolutionPreset::Custom { .. });
        ui.set_resolution_custom(custom);

        if custom {
            // Keep the values the user last entered instead of resetting them
            // to the display size when they switch back from a preset.
            let width = ui.get_custom_width().clamp(
                MIN_RESOLUTION_DIMENSION as i32,
                MAX_RESOLUTION_DIMENSION as i32,
            ) as u32;
            let height = ui.get_custom_height().clamp(
                MIN_RESOLUTION_DIMENSION as i32,
                MAX_RESOLUTION_DIMENSION as i32,
            ) as u32;
            ui.set_custom_width(width as i32);
            ui.set_custom_height(height as i32);
            self.settings.video.resolution = ResolutionPreset::Custom { width, height };
        } else {
            self.settings.video.resolution = selected;
        }

        ui.set_source_summary(self.source_summary(ui).into());
        self.refresh_preflight(ui);
    }

    pub fn on_custom_resolution_changed(&mut self, ui: &MainWindow) {
        let width = ui.get_custom_width().clamp(
            MIN_RESOLUTION_DIMENSION as i32,
            MAX_RESOLUTION_DIMENSION as i32,
        ) as u32;
        let height = ui.get_custom_height().clamp(
            MIN_RESOLUTION_DIMENSION as i32,
            MAX_RESOLUTION_DIMENSION as i32,
        ) as u32;
        ui.set_custom_width(width as i32);
        ui.set_custom_height(height as i32);
        self.settings.video.resolution = ResolutionPreset::Custom { width, height };
        self.refresh_preflight(ui);
    }

    /// Recompute the pre-start summary from the current UI choices.
    pub fn refresh_preflight(&self, ui: &MainWindow) {
        let size = self.selected_capture_size(ui);
        let preset = self.selected_resolution(ui);
        let dimensions = size
            .map(|(width, height)| resolve_dimensions_for(width, height, preset))
            .map(|(width, height)| format!("{width}×{height}"))
            .unwrap_or_else(|| "—".into());
        let fps = ui.get_fps_value().clamp(1, MAX_FPS as i32);
        let codec = self
            .codecs
            .get(ui.get_selected_codec().max(0) as usize)
            .copied()
            .unwrap_or(VideoCodec::H264);
        let system_audio = ui.get_system_audio() && ui.get_system_audio_enabled();
        let microphone = ui.get_microphone() && ui.get_mic_enabled();
        let audio = match (system_audio, microphone) {
            (true, true) => "system + mic",
            (true, false) => "system audio",
            (false, true) => "microphone",
            (false, false) => "no audio",
        };
        let hardware = if ui.get_hardware_preferred() {
            "hardware preferred"
        } else {
            "automatic encoder"
        };

        ui.set_preflight_summary(
            format!(
                "{}  ·  {}  ·  {} FPS  ·  {}  ·  {}  ·  {}",
                self.source_summary(ui),
                dimensions,
                fps,
                codec.label(),
                hardware,
                audio
            )
            .into(),
        );
    }

    /// True while stopping would be valid (starting, recording, or paused).
    /// Finalization is deliberately excluded: stop cannot be issued twice.
    pub fn is_recording(&self) -> bool {
        matches!(
            self.session.state(),
            SessionState::Preparing | SessionState::Recording | SessionState::Paused
        )
    }

    pub fn is_finalizing(&self) -> bool {
        self.session.state() == SessionState::Finalizing
    }

    /// Remember that the user closed the window so the event loop can exit
    /// after the MP4 is safely finalized.
    pub fn mark_closing(&mut self) {
        self.closing = true;
    }

    pub fn should_exit(&self) -> bool {
        self.closing && !self.session.state().is_active()
    }

    pub fn stop(&mut self) -> Result<(), String> {
        self.session.stop().map_err(|error| error.to_string())
    }

    pub fn toggle_pause(&mut self) -> Result<(), String> {
        let paused = self.session.state() == SessionState::Paused;
        self.session
            .set_paused(!paused)
            .map_err(|error| error.to_string())
    }

    pub fn on_display_changed(&mut self, ui: &MainWindow, index: i32) {
        let index = index.max(0) as usize;
        let Some(display) = self.capabilities.displays.get(index).cloned() else {
            return;
        };

        self.settings.capture.display_id = Some(display.id);
        ui.set_selected_display(index as i32);
        ui.set_display_summary(
            format!("Entire screen · {}×{}", display.width, display.height).into(),
        );

        if self.settings.capture.mode == CaptureMode::Region {
            let region = self.region_for_display(Some(display.id));
            let region = RegionSettings {
                x: region.x.min(display.width.saturating_sub(16)),
                y: region.y.min(display.height.saturating_sub(16)),
                width: region.width.min(display.width).max(16),
                height: region.height.min(display.height).max(16),
            };
            self.settings.capture.region = Some(region);
            self.apply_region_fields(ui, region);
        }

        if !matches!(
            self.settings.video.resolution,
            ResolutionPreset::Custom { .. }
        ) {
            ui.set_custom_width(display.width.min(MAX_RESOLUTION_DIMENSION) as i32);
            ui.set_custom_height(display.height.min(MAX_RESOLUTION_DIMENSION) as i32);
        }
        ui.set_source_summary(self.source_summary(ui).into());
        self.refresh_preflight(ui);
    }

    pub fn grant_screen_permission(&mut self, ui: &MainWindow) {
        let requested = capabilities::request_screen_capture_permission();
        let mut granted = false;
        if let Ok(capabilities) = capabilities::detect() {
            granted = capabilities.screen_capture_permission.is_granted();
            self.capabilities = capabilities;
            self.codecs = Self::codecs_for(&self.capabilities);
            self.populate_ui(ui);
        }

        ui.set_error_text("".into());
        if granted {
            ui.set_notice_text("Screen Recording access is active. Capture is ready.".into());
        } else if requested {
            ui.set_notice_text(
                "Screen Recording access was granted. Relaunch Legend to finish applying it."
                    .into(),
            );
        } else {
            ui.set_notice_text(
                "macOS did not show a permission prompt. Opening System Settings — turn on Legend. \
                 If Legend is already on, choose Repair to clear its stale permission record."
                    .into(),
            );
            capabilities::open_screen_capture_settings();
        }
    }

    /// Clear the Screen Recording record left behind by an older ad-hoc build,
    /// then ask macOS for access again.
    pub fn repair_screen_permission(&mut self, ui: &MainWindow) {
        let repaired = capabilities::repair_screen_capture_permission();
        let mut granted = false;
        if let Ok(capabilities) = capabilities::detect() {
            granted = capabilities.screen_capture_permission.is_granted();
            self.capabilities = capabilities;
            self.codecs = Self::codecs_for(&self.capabilities);
            self.populate_ui(ui);
        }

        ui.set_error_text("".into());
        if granted {
            ui.set_notice_text("Screen Recording access repaired. Capture is ready.".into());
        } else if repaired {
            ui.set_notice_text(
                "Screen Recording access was granted. Relaunch Legend to finish applying it."
                    .into(),
            );
        } else {
            ui.set_notice_text(
                "Legend asked macOS to reset its permission record. Turn on Legend in System \
                 Settings, then choose Relaunch."
                    .into(),
            );
            capabilities::open_screen_capture_settings();
        }
    }

    /// Pick up a permission granted outside the app without requiring a manual
    /// refresh. Polled by the UI timer while access is missing.
    pub fn poll_screen_permission(&mut self, ui: &MainWindow) {
        if self.capabilities.screen_capture_permission.is_granted()
            || self.last_permission_poll.elapsed() < Duration::from_secs(2)
        {
            return;
        }
        self.last_permission_poll = Instant::now();
        if !capabilities::screen_capture_permission_granted() {
            return;
        }

        if let Ok(capabilities) = capabilities::detect() {
            self.capabilities = capabilities;
            self.codecs = Self::codecs_for(&self.capabilities);
            self.populate_ui(ui);
            ui.set_notice_text("Screen Recording access is active. Capture is ready.".into());
        }
    }

    pub fn relaunch(&self) -> bool {
        capabilities::relaunch_app()
    }

    pub fn grant_microphone_permission(&mut self, ui: &MainWindow) {
        let _ = capabilities::request_microphone_permission();
        if let Ok(capabilities) = capabilities::detect() {
            self.capabilities = capabilities;
            self.populate_ui(ui);
        }
        ui.set_notice_text(
            "Respond to the microphone prompt, then press Refresh to update the device list."
                .into(),
        );
    }

    pub fn refresh_capabilities(&mut self, ui: &MainWindow) {
        match capabilities::detect() {
            Ok(capabilities) => {
                self.capabilities = capabilities;
                self.codecs = Self::codecs_for(&self.capabilities);
                self.populate_ui(ui);
                ui.set_error_text("".into());
                ui.set_notice_text("Capabilities refreshed.".into());
            }
            Err(error) => {
                ui.set_error_text(format!("Could not refresh capabilities: {error}").into());
            }
        }
    }

    /// Open or reveal the most recently started/finished recording. The UI
    /// only exposes these actions after a successful completion.
    pub fn open_last_recording(&self, reveal: bool) -> Result<(), String> {
        let path = self
            .output_path
            .as_ref()
            .ok_or_else(|| "No recording has been saved yet.".to_string())?;
        if !path.exists() {
            return Err(format!(
                "The recording no longer exists at {}.",
                path.display()
            ));
        }

        let mut command = Command::new("open");
        if reveal {
            command.arg("-R");
        }
        command
            .arg(path)
            .spawn()
            .map_err(|error| format!("The recording could not be opened: {error}"))?;
        Ok(())
    }

    pub fn open_output_folder(&mut self, ui: &MainWindow) -> Result<(), String> {
        // Pick up edits made in the Output tab without requiring a recording
        // to be started first.
        self.settings.output.directory = ui.get_output_directory().trim().to_string();
        let directory = self
            .output_path
            .as_ref()
            .and_then(|path| path.parent().map(PathBuf::from))
            .unwrap_or_else(|| expand_path(&self.settings.output.directory));

        std::fs::create_dir_all(&directory)
            .map_err(|error| format!("Could not open the output folder: {error}"))?;
        Command::new("open")
            .arg(&directory)
            .spawn()
            .map_err(|error| format!("Could not open the output folder: {error}"))?;
        Ok(())
    }

    fn mode_index(mode: CaptureMode) -> i32 {
        match mode {
            CaptureMode::Display => 0,
            CaptureMode::Window => 1,
            CaptureMode::Region => 2,
        }
    }

    fn mode_from_index(index: i32) -> CaptureMode {
        match index {
            1 => CaptureMode::Window,
            2 => CaptureMode::Region,
            _ => CaptureMode::Display,
        }
    }

    fn window_index(&self) -> i32 {
        self.settings
            .capture
            .window_id
            .and_then(|id| {
                self.capabilities
                    .windows
                    .iter()
                    .position(|window| window.id == id)
            })
            .unwrap_or(0) as i32
    }

    fn source_summary(&self, ui: &MainWindow) -> String {
        match Self::mode_from_index(ui.get_source_mode()) {
            CaptureMode::Display => self
                .capabilities
                .displays
                .get(ui.get_selected_display().max(0) as usize)
                .or_else(|| self.capabilities.default_display())
                .map(|display| format!("Entire screen · {}×{}", display.width, display.height))
                .unwrap_or_else(|| "No display detected".into()),
            CaptureMode::Window => self
                .capabilities
                .windows
                .get(ui.get_selected_window().max(0) as usize)
                .map(|window| format!("Window · {}", window.label()))
                .unwrap_or_else(|| "Choose a window to record".into()),
            CaptureMode::Region => format!(
                "Area · {}×{} at {},{} · {}",
                ui.get_area_width(),
                ui.get_area_height(),
                ui.get_area_x(),
                ui.get_area_y(),
                self.capabilities
                    .displays
                    .get(ui.get_selected_display().max(0) as usize)
                    .or_else(|| self.capabilities.default_display())
                    .map(|display| display.name.clone())
                    .unwrap_or_else(|| "display".into())
            ),
        }
    }

    fn selected_capture_size(&self, ui: &MainWindow) -> Option<(u32, u32)> {
        match Self::mode_from_index(ui.get_source_mode()) {
            CaptureMode::Display => self
                .capabilities
                .displays
                .get(ui.get_selected_display().max(0) as usize)
                .or_else(|| self.capabilities.default_display())
                .map(|display| (display.width, display.height)),
            CaptureMode::Window => self
                .capabilities
                .windows
                .get(ui.get_selected_window().max(0) as usize)
                .map(|window| (window.width, window.height)),
            CaptureMode::Region => Some((
                ui.get_area_width().max(16) as u32,
                ui.get_area_height().max(16) as u32,
            )),
        }
    }

    fn region_for_display(&self, display_id: Option<u32>) -> RegionSettings {
        if let Some(region) = self.settings.capture.region {
            return region;
        }
        display_id
            .and_then(|id| self.capabilities.display(id))
            .or_else(|| self.capabilities.default_display())
            .map(|display| RegionSettings {
                x: 0,
                y: 0,
                width: display.width.max(16),
                height: display.height.max(16),
            })
            .unwrap_or(RegionSettings {
                x: 0,
                y: 0,
                width: 1920,
                height: 1080,
            })
    }

    fn apply_region_fields(&self, ui: &MainWindow, region: RegionSettings) {
        let display = self
            .capabilities
            .displays
            .get(ui.get_selected_display().max(0) as usize)
            .or_else(|| self.capabilities.default_display());
        let max_width = display.map(|display| display.width).unwrap_or(16384);
        let max_height = display.map(|display| display.height).unwrap_or(16384);
        ui.set_area_max_width(max_width.min(i32::MAX as u32) as i32);
        ui.set_area_max_height(max_height.min(i32::MAX as u32) as i32);
        ui.set_area_x(region.x.min(i32::MAX as u32) as i32);
        ui.set_area_y(region.y.min(i32::MAX as u32) as i32);
        ui.set_area_width(region.width.min(i32::MAX as u32) as i32);
        ui.set_area_height(region.height.min(i32::MAX as u32) as i32);
    }

    fn display_index(&self) -> i32 {
        let target = self.settings.capture.display_id.or_else(|| {
            self.capabilities
                .default_display()
                .map(|display| display.id)
        });
        target
            .and_then(|id| {
                self.capabilities
                    .displays
                    .iter()
                    .position(|display| display.id == id)
            })
            .unwrap_or(0) as i32
    }

    fn resolution_index(&self) -> i32 {
        if matches!(
            self.settings.video.resolution,
            ResolutionPreset::Custom { .. }
        ) {
            return self
                .resolutions
                .iter()
                .position(|resolution| matches!(resolution, ResolutionPreset::Custom { .. }))
                .unwrap_or(0) as i32;
        }
        self.resolutions
            .iter()
            .position(|resolution| *resolution == self.settings.video.resolution)
            .unwrap_or(0) as i32
    }

    /// Custom fields start from the saved custom size, or from the selected
    /// display's native size when the user has only used presets so far.
    fn custom_dimensions(&self) -> (u32, u32) {
        match self.settings.video.resolution {
            ResolutionPreset::Custom { width, height } => (
                width.clamp(MIN_RESOLUTION_DIMENSION, MAX_RESOLUTION_DIMENSION),
                height.clamp(MIN_RESOLUTION_DIMENSION, MAX_RESOLUTION_DIMENSION),
            ),
            _ => {
                let (width, height) = self
                    .capabilities
                    .displays
                    .get(self.display_index().max(0) as usize)
                    .or_else(|| self.capabilities.default_display())
                    .map(|display| (display.width, display.height))
                    .unwrap_or((3840, 2160));
                (
                    width.clamp(MIN_RESOLUTION_DIMENSION, MAX_RESOLUTION_DIMENSION),
                    height.clamp(MIN_RESOLUTION_DIMENSION, MAX_RESOLUTION_DIMENSION),
                )
            }
        }
    }

    fn selected_resolution(&self, ui: &MainWindow) -> ResolutionPreset {
        let selected = self
            .resolutions
            .get(ui.get_selected_resolution().max(0) as usize)
            .copied()
            .unwrap_or(ResolutionPreset::Native);
        match selected {
            ResolutionPreset::Custom { .. } => ResolutionPreset::Custom {
                width: ui.get_custom_width().clamp(
                    MIN_RESOLUTION_DIMENSION as i32,
                    MAX_RESOLUTION_DIMENSION as i32,
                ) as u32,
                height: ui.get_custom_height().clamp(
                    MIN_RESOLUTION_DIMENSION as i32,
                    MAX_RESOLUTION_DIMENSION as i32,
                ) as u32,
            },
            preset => preset,
        }
    }

    fn codec_index(&self) -> i32 {
        self.codecs
            .iter()
            .position(|codec| *codec == self.settings.video.codec)
            .unwrap_or(0) as i32
    }

    fn mic_index(&self) -> i32 {
        self.settings
            .audio
            .microphone_id
            .as_ref()
            .and_then(|id| {
                self.capabilities
                    .microphones
                    .iter()
                    .position(|microphone| &microphone.id == id)
            })
            .or_else(|| {
                self.capabilities.default_microphone().and_then(|default| {
                    self.capabilities
                        .microphones
                        .iter()
                        .position(|microphone| microphone.id == default.id)
                })
            })
            .unwrap_or(0) as i32
    }

    fn mic_detail(&self) -> String {
        if self.capabilities.microphones.is_empty() {
            return "No microphone detected.".into();
        }
        if self.capabilities.microphone_permission == legend_core::PermissionState::Unknown {
            return "Microphone access could not be confirmed yet.".into();
        }
        if !self.capabilities.microphone_permission.is_granted() {
            return "Microphone permission is not granted.".into();
        }
        if let Some(microphone) = self.capabilities.default_microphone() {
            return format!("{} · separate AAC track", microphone.name);
        }
        "Choose a microphone.".into()
    }

    fn availability_detail(&self, availability: &Availability) -> String {
        match availability {
            Availability::Supported => "Captured from the system output mix.".into(),
            Availability::RequiresPermission { detail } => detail.clone(),
            Availability::Unavailable { reason } => reason.clone(),
        }
    }

    fn status_line(&self, permission_granted: bool) -> String {
        if !permission_granted {
            return format!("Local only · {}", self.capabilities.capture_backend);
        }
        format!("Ready · {} · Local only", self.capabilities.capture_backend)
    }

    fn open_finished_recording(&self, status: &BackendStatus, ui: &MainWindow) {
        let Some(path) = status.path.as_ref() else {
            return;
        };

        let mut failures = Vec::new();
        // Reveal first, then open the player, so the finished video is the
        // frontmost window when both actions are enabled.
        if self.settings.ui.reveal_in_finder_on_finish {
            if let Err(error) = Command::new("open").arg("-R").arg(path).spawn() {
                failures.push(format!("Finder could not show the file: {error}"));
            }
        }
        if self.settings.ui.open_video_on_finish {
            if let Err(error) = Command::new("open").arg(path).spawn() {
                failures.push(format!("the video could not be opened: {error}"));
            }
        }
        if !failures.is_empty() {
            ui.set_notice_text(format!("Recording saved, but {}.", failures.join("; ")).into());
        }
    }

    fn completion_summary(&self, status: &BackendStatus) -> String {
        let source = self
            .current_plan
            .as_ref()
            .map(|plan| plan.source_label.clone())
            .unwrap_or_else(|| "Recording".into());
        let dimensions = self
            .current_plan
            .as_ref()
            .map(|plan| format!("{}×{}", plan.width, plan.height))
            .unwrap_or_else(|| "—".into());
        let codec = self
            .current_plan
            .as_ref()
            .map(|plan| plan.codec.label())
            .unwrap_or("—");
        format!(
            "{:.1}s  ·  {}  ·  {}  ·  {}  ·  {}",
            status.duration_ms as f64 / 1000.0,
            source,
            dimensions,
            codec,
            format_bytes(status.file_bytes)
        )
    }

    fn codecs_for(capabilities: &CapabilitySnapshot) -> Vec<VideoCodec> {
        let mut codecs = Vec::new();
        for codec in [VideoCodec::H264, VideoCodec::Hevc, VideoCodec::Av1] {
            if capabilities.has_codec(codec) {
                codecs.push(codec);
            }
        }
        if codecs.is_empty() {
            codecs.push(VideoCodec::H264);
        }
        codecs
    }

    fn state_label(state: SessionState) -> &'static str {
        match state {
            SessionState::Idle => "Ready",
            SessionState::Preparing => "Starting…",
            SessionState::Recording => "Recording",
            SessionState::Paused => "Paused",
            SessionState::Finalizing => "Saving…",
            SessionState::Completed => "Saved",
            SessionState::Error => "Error",
        }
    }

    fn string_model(values: Vec<String>) -> ModelRc<SharedString> {
        let values: Vec<SharedString> = values.into_iter().map(SharedString::from).collect();
        ModelRc::new(VecModel::from(values))
    }
}

fn format_duration(duration_ms: u64) -> String {
    let total_seconds = duration_ms / 1000;
    let hours = total_seconds / 3600;
    let minutes = (total_seconds % 3600) / 60;
    let seconds = total_seconds % 60;
    if hours > 0 {
        format!("{:02}:{:02}:{:02}", hours, minutes, seconds)
    } else {
        format!("{:02}:{:02}", minutes, seconds)
    }
}

fn format_bytes(bytes: u64) -> String {
    if bytes >= 1_000_000_000 {
        format!("{:.2} GB", bytes as f64 / 1_000_000_000.0)
    } else {
        format!("{:.1} MB", bytes as f64 / 1_000_000.0)
    }
}
