use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use chrono::Local;
use legend_capabilities as capabilities;
use legend_core::{
    Availability, BackendStatus, CapabilitySnapshot, HardwarePreference, RecordingPlan,
    SessionController, SessionState, VideoCodec,
};
use legend_live::{
    AdaptiveBitrateConfig, EncodedSample, LiveConfig, LiveEncoderControl, LiveSession, LiveState,
    LiveStatus, LoadBalanceConfig, StreamDestination, StreamTap,
};
use legend_platform_macos::{MacRecorder as Recorder, StreamEncoderConfig};
use legend_settings::{
    default_profile_path, expand_path, free_space_bytes, resolve_dimensions_for, validate_for,
    validate_live, CaptureMode, LivePreset, LiveResolution, ProfileStore, RecordingSettings,
    RegionSettings, ResolutionPreset, SessionMode, LIVE_DEFAULT_AUDIO_BITRATE_KBPS,
    LIVE_MAX_AUDIO_BITRATE_KBPS, LIVE_MAX_FPS as LIVE_SETTINGS_MAX_FPS,
    LIVE_MAX_KEYFRAME_INTERVAL_SECS, LIVE_MIN_AUDIO_BITRATE_KBPS,
    LIVE_MIN_FPS as LIVE_SETTINGS_MIN_FPS, LIVE_MIN_KEYFRAME_INTERVAL_SECS, MAX_AUDIO_BITRATE_KBPS,
    MAX_COUNTDOWN_SECS, MAX_FPS, MAX_KEYFRAME_INTERVAL_SECS, MAX_RESOLUTION_DIMENSION,
    MIN_AUDIO_BITRATE_KBPS, MIN_KEYFRAME_INTERVAL_SECS, MIN_RESOLUTION_DIMENSION,
};
use legend_signin::{
    AccountRecord, AuthUi, CancelFlag, MetaTarget, Provider as SigninProvider, SignInSuccess,
    SigninConfig, SigninContext,
};
use legend_sysguard::{FrameGuard, FrameGuardConfig, LoadSampler, ThermalState};
use slint::{ModelRc, SharedString, VecModel};

use crate::MainWindow;

/// Keychain service for live stream keys. The account is per profile, so each
/// profile has its own stream key and no key is written to profiles.toml.
const LIVE_KEYCHAIN_SERVICE: &str = "so.legend.recorder.live";

fn live_keychain_account(profile: &str) -> String {
    format!("live-stream-key:{profile}")
}

/// Keychain service for saved streaming sign-ins (account records with
/// tokens). The account is per provider and profile. Tokens are never written
/// to profiles.toml.
const SIGNIN_KEYCHAIN_SERVICE: &str = "so.legend.recorder.signin";

fn signin_keychain_account(provider: SigninProvider, profile: &str) -> String {
    format!("signin:{}:{profile}", provider.key())
}

/// Messages from a running sign-in thread to the UI thread.
enum SigninMessage {
    Status(String),
    Done(Box<Result<SignInSuccess, String>>),
}

struct PendingSignIn {
    provider: SigninProvider,
    receiver: Receiver<SigninMessage>,
    cancel: CancelFlag,
}

/// Browser and sign-in window actions for the sign-in flows.
struct DesktopAuthUi;

impl AuthUi for DesktopAuthUi {
    fn open_browser(&self, url: &str) -> Result<(), String> {
        Command::new("/usr/bin/open")
            .arg(url)
            .spawn()
            .map(|_| ())
            .map_err(|error| format!("The browser could not be opened: {error}"))
    }

    fn web_login(
        &self,
        url: &str,
        redirect_prefix: &str,
        timeout_secs: u64,
    ) -> Result<String, String> {
        legend_platform_macos::oauth_web_login(url, redirect_prefix, timeout_secs)
    }

    fn web_cancel(&self) {
        legend_platform_macos::oauth_web_cancel();
    }
}

/// The live video (Facebook) or live media (Instagram) made at Go live.
#[derive(Clone)]
struct MetaLiveState {
    target: MetaTarget,
    live_media_id: String,
}

/// Values behind the load meters, kept as whole numbers so the UI strings are
/// formatted only when a displayed value changes.
#[derive(Clone, Copy, PartialEq)]
struct StatsKey {
    cpu: Option<u32>,
    gpu: Option<u32>,
    memory: Option<u32>,
    thermal: ThermalState,
}

/// Formatted live strings, rebuilt only when the value behind them changes.
struct LiveText {
    elapsed_secs: u64,
    elapsed: SharedString,
    fps_whole: i32,
    fps: SharedString,
    frames: u64,
    frames_text: SharedString,
    dropped: u64,
    dropped_text: SharedString,
    skipped: u64,
    skipped_text: SharedString,
}

impl LiveText {
    fn new() -> Self {
        Self {
            elapsed_secs: 0,
            elapsed: SharedString::from("00:00"),
            fps_whole: 0,
            fps: SharedString::from("0"),
            frames: 0,
            frames_text: SharedString::from("0"),
            dropped: 0,
            dropped_text: SharedString::from("0"),
            skipped: 0,
            skipped_text: SharedString::from("0"),
        }
    }

    fn reset(&mut self) {
        *self = Self::new();
    }

    fn elapsed(&mut self, duration_ms: u64) -> SharedString {
        let secs = duration_ms / 1000;
        if secs != self.elapsed_secs {
            self.elapsed_secs = secs;
            self.elapsed = format_duration(duration_ms).into();
        }
        self.elapsed.clone()
    }

    fn fps(&mut self, fps: f64) -> SharedString {
        let whole = fps.round() as i32;
        if whole != self.fps_whole {
            self.fps_whole = whole;
            self.fps = format!("{whole}").into();
        }
        self.fps.clone()
    }

    fn frames(&mut self, frames: u64) -> SharedString {
        if frames != self.frames {
            self.frames = frames;
            self.frames_text = frames.to_string().into();
        }
        self.frames_text.clone()
    }

    fn dropped(&mut self, dropped: u64) -> SharedString {
        if dropped != self.dropped {
            self.dropped = dropped;
            self.dropped_text = dropped.to_string().into();
        }
        self.dropped_text.clone()
    }

    fn skipped(&mut self, skipped: u64) -> SharedString {
        if skipped != self.skipped {
            self.skipped = skipped;
            self.skipped_text = skipped.to_string().into();
        }
        self.skipped_text.clone()
    }
}

/// Encoded samples and the live frame channel, handed to `LiveSession` only
/// after the recording session has started.
struct LiveStart {
    destination: StreamDestination,
    tap: Arc<StreamTap>,
    frames: Receiver<EncodedSample>,
    reconnect: bool,
    adaptive: Option<AdaptiveBitrateConfig>,
    fps_cap: u32,
}

pub struct Controller {
    capabilities: CapabilitySnapshot,
    settings: RecordingSettings,
    profile_store: ProfileStore,
    profile_path: PathBuf,
    // Declared before `session` so the live thread joins before the recorder,
    // and its keyframe handle, is freed when the controller is dropped.
    live: Option<LiveSession>,
    session: SessionController<Recorder>,
    resolutions: Vec<ResolutionPreset>,
    codecs: Vec<VideoCodec>,
    output_path: Option<PathBuf>,
    current_plan: Option<RecordingPlan>,
    last_frames: u64,
    last_measure: Instant,
    live_fps: f64,
    seen_state: SessionState,
    /// Mode of the session that is running (or ran last).
    active_mode: SessionMode,
    /// Deadline of a pending start delay. None when no delay is running.
    countdown_deadline: Option<Instant>,
    countdown_text: String,
    last_screenshot: Option<PathBuf>,
    closing: bool,
    launch_notice: String,
    last_permission_poll: Instant,
    live_test: Option<Receiver<Result<(), String>>>,
    load_sampler: LoadSampler,
    frame_guard: Option<FrameGuard>,
    last_stats_at: Instant,
    last_stats: Option<StatsKey>,
    last_platform_at: Instant,
    system_status_cache: String,
    performance_detail_cache: String,
    thermal_state: ThermalState,
    low_power_mode: bool,
    guard_text: String,
    last_guard_active: bool,
    live_text: LiveText,
    auto_stop_note: String,
    recent_files: Vec<PathBuf>,
    signin_context: Result<SigninContext, String>,
    signin_setup: Option<SigninProvider>,
    signin_accounts: [Option<AccountRecord>; 4],
    signin_pending: Option<PendingSignIn>,
    signin_messages: [String; 4],
    signin_status: String,
    meta_live: Option<MetaLiveState>,
    instagram_start: Option<(Receiver<Result<(), String>>, CancelFlag)>,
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
        let mut settings = profile_store.active().clone();
        if settings.session.mode.goes_live() && !settings.live.enabled {
            settings.session.mode = SessionMode::Record;
        }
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
        let signin_context = SigninContext::load().map_err(|error| error.to_string());
        let profile_name = profile_store.active_profile.clone();
        let mut signin_accounts: [Option<AccountRecord>; 4] = [None, None, None, None];
        for provider in SigninProvider::ALL {
            let account = signin_keychain_account(provider, &profile_name);
            if let Ok(Some(text)) =
                legend_platform_macos::keychain_get(SIGNIN_KEYCHAIN_SERVICE, &account)
            {
                if let Ok(record) = AccountRecord::from_json(&text) {
                    if record.provider == provider {
                        signin_accounts[provider.index() as usize] = Some(record);
                    }
                }
            }
        }

        Ok(Self {
            capabilities,
            settings,
            profile_store,
            profile_path,
            live: None,
            session,
            resolutions,
            codecs,
            output_path: None,
            current_plan: None,
            last_frames: 0,
            last_measure: Instant::now(),
            live_fps: 0.0,
            seen_state: SessionState::Idle,
            active_mode: SessionMode::Record,
            countdown_deadline: None,
            countdown_text: String::new(),
            last_screenshot: None,
            closing: false,
            launch_notice: load_notice,
            last_permission_poll: Instant::now(),
            live_test: None,
            // CPU and memory cost a few microseconds to sample, but the GPU
            // driver read costs a few hundred, so reuse it for one second.
            load_sampler: LoadSampler::with_gpu_interval(Duration::from_secs(1)),
            frame_guard: None,
            // Forces the first tick to fill the meters right away.
            last_stats_at: Instant::now()
                .checked_sub(Duration::from_secs(5))
                .unwrap_or_else(Instant::now),
            last_stats: None,
            last_platform_at: Instant::now()
                .checked_sub(Duration::from_secs(30))
                .unwrap_or_else(Instant::now),
            system_status_cache: String::new(),
            performance_detail_cache: String::new(),
            thermal_state: ThermalState::Unknown,
            low_power_mode: false,
            guard_text: String::new(),
            last_guard_active: false,
            live_text: LiveText::new(),
            auto_stop_note: String::new(),
            recent_files: Vec::new(),
            signin_context,
            signin_setup: None,
            signin_accounts,
            signin_pending: None,
            signin_messages: std::array::from_fn(|_| String::new()),
            signin_status: String::new(),
            meta_live: None,
            instagram_start: None,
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
                    "{}{}",
                    display.name,
                    if display.is_primary { " (primary)" } else { "" }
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
            .map(|codec| self.codec_option_label(*codec))
            .collect();
        ui.set_codec_options(Self::string_model(codec_labels));
        ui.set_selected_codec(self.codec_index());
        let selected_codec = self
            .codecs
            .get(self.codec_index().max(0) as usize)
            .copied()
            .unwrap_or(VideoCodec::H264);
        ui.set_codec_uses_bitrate(!selected_codec.is_prores());
        ui.set_codec_detail(self.codec_detail(selected_codec).into());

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
                .map(|display| format!("Entire screen, {}×{}", display.width, display.height))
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
        ui.set_audio_bitrate_kbps(
            self.settings
                .audio
                .audio_bitrate_kbps
                .clamp(MIN_AUDIO_BITRATE_KBPS, MAX_AUDIO_BITRATE_KBPS) as i32,
        );

        ui.set_live_preset_options(Self::string_model(
            LivePreset::ALL
                .iter()
                .map(|preset| preset.label().to_string())
                .collect(),
        ));
        ui.set_live_preset_index(Self::live_preset_index(self.settings.live.preset));
        ui.set_live_resolution_options(Self::string_model(
            LiveResolution::ALL
                .iter()
                .map(|resolution| resolution.label().to_string())
                .collect(),
        ));
        ui.set_live_resolution_index(Self::live_resolution_index(self.settings.live.resolution));
        ui.set_live_fps(
            self.settings
                .live
                .fps
                .clamp(LIVE_SETTINGS_MIN_FPS, LIVE_SETTINGS_MAX_FPS) as i32,
        );
        ui.set_live_adaptive_bitrate(self.settings.live.adaptive_bitrate);
        ui.set_live_enabled(self.settings.live.enabled);
        ui.set_live_service(Self::live_service_index(&self.settings.live.server_url));
        ui.set_live_server_url(self.settings.live.server_url.clone().into());
        // Keep whatever the user typed in the stream key field. Refresh and the
        // microphone prompt also call populate_ui; the key is cleared only after
        // it is saved to the Keychain or removed.
        ui.set_live_key_note("".into());
        ui.set_live_status_text("".into());
        ui.set_live_bitrate_auto(self.settings.live.bitrate_kbps.is_none());
        ui.set_live_bitrate_mbps(
            self.settings
                .live
                .bitrate_kbps
                .map(|kbps| ((kbps + 500) / 1_000).clamp(1, 200))
                .unwrap_or(6) as i32,
        );
        ui.set_live_audio_bitrate_kbps(
            self.settings
                .live
                .audio_bitrate_kbps
                .unwrap_or(LIVE_DEFAULT_AUDIO_BITRATE_KBPS)
                .clamp(LIVE_MIN_AUDIO_BITRATE_KBPS, LIVE_MAX_AUDIO_BITRATE_KBPS) as i32,
        );
        ui.set_live_keyframe_seconds(self.settings.live.keyframe_interval_secs.clamp(
            LIVE_MIN_KEYFRAME_INTERVAL_SECS,
            LIVE_MAX_KEYFRAME_INTERVAL_SECS,
        ) as i32);
        ui.set_live_reconnect(self.settings.live.reconnect);
        ui.set_live_key_visible(false);
        ui.set_live_test_text("".into());
        ui.set_live_test_ok(false);
        ui.set_live_test_busy(false);
        ui.set_live_active(false);
        ui.set_low_impact(self.settings.performance.low_impact);
        ui.set_guard_enabled(self.settings.performance.guard_enabled);
        ui.set_pinned(self.settings.ui.always_on_top);
        ui.set_auto_stop_minutes(self.settings.output.auto_stop_minutes.min(1440) as i32);
        ui.set_guard_active(false);
        ui.set_guard_text("".into());
        self.live_test = None;

        let permission_granted = self.capabilities.screen_capture_permission.is_granted();
        ui.set_permission_granted(permission_granted);
        ui.set_permission_detail(
            "Switch on Legend in System Settings → Screen Recording, then relaunch. If it is \
             already on, press Repair."
                .into(),
        );
        ui.set_capture_enabled(!self.capabilities.displays.is_empty());
        ui.set_output_directory(self.settings.output.directory.clone().into());
        ui.set_filename_template(self.settings.output.filename_template.clone().into());
        self.refresh_recent_files(ui);
        ui.set_session_mode(Self::session_mode_index(self.settings.session.mode));
        ui.set_mode_detail(self.settings.session.mode.detail().into());
        ui.set_exclude_legend_windows(self.settings.capture.exclude_legend_windows);
        ui.set_countdown_secs(self.settings.capture.countdown_secs.min(MAX_COUNTDOWN_SECS) as i32);
        ui.set_keyframe_seconds(
            self.settings
                .video
                .keyframe_interval_secs
                .clamp(MIN_KEYFRAME_INTERVAL_SECS, MAX_KEYFRAME_INTERVAL_SECS) as i32,
        );
        ui.set_copy_path_on_finish(self.settings.ui.copy_path_on_finish);
        ui.set_counting_down(false);
        ui.set_countdown_text("".into());
        ui.set_stream_only(false);
        ui.set_screenshot_note("".into());
        ui.set_has_screenshot(
            self.last_screenshot
                .as_ref()
                .is_some_and(|path| path.exists()),
        );
        self.countdown_deadline = None;
        self.countdown_text.clear();
        ui.set_open_video_on_finish(self.settings.ui.open_video_on_finish);
        ui.set_reveal_in_finder_on_finish(self.settings.ui.reveal_in_finder_on_finish);
        ui.set_check_updates(self.settings.ui.check_updates_on_launch);
        ui.set_status_line(self.status_line(permission_granted).into());
        ui.set_storage_text(self.storage_text(ui).into());
        self.refresh_system(ui, false, false, true);
        self.refresh_preflight(ui);
        self.refresh_signin_ui(ui);

        if !self.launch_notice.is_empty() {
            ui.set_notice_text(self.launch_notice.clone().into());
            self.launch_notice.clear();
        }
    }

    pub fn start_from_ui(&mut self, ui: &MainWindow) -> Result<(), String> {
        // A click or hotkey during the start delay cancels it.
        if self.countdown_deadline.is_some() {
            self.cancel_countdown(ui);
            return Ok(());
        }
        self.sync_settings_from_ui(ui);
        let precheck = self.precheck_from_ui(ui);
        self.refresh_preflight(ui);
        precheck?;
        let countdown = self.settings.capture.countdown_secs.min(MAX_COUNTDOWN_SECS);
        if countdown > 0 {
            self.countdown_deadline =
                Some(Instant::now() + Duration::from_secs(u64::from(countdown)));
            self.countdown_text.clear();
            ui.set_counting_down(true);
            ui.set_countdown_text(format!("Starts in {countdown} s. Press Cancel to stop.").into());
            ui.set_error_text("".into());
            ui.set_notice_text("".into());
            return Ok(());
        }
        self.start_now(ui)
    }

    /// Copy every visible control into the saved settings and write the
    /// profile. Returns the save warning, if any.
    fn sync_settings_from_ui(&mut self, ui: &MainWindow) -> Option<String> {
        let display_index = ui.get_selected_display().max(0) as usize;
        let capture_mode = Self::mode_from_index(ui.get_source_mode());
        self.settings.capture.mode = capture_mode;
        if let Some(display) = self
            .capabilities
            .displays
            .get(display_index)
            .or_else(|| self.capabilities.default_display())
        {
            self.settings.capture.display_id = Some(display.id);
        }
        match capture_mode {
            CaptureMode::Window => {
                let index = ui.get_selected_window().max(0) as usize;
                if let Some(window) = self.capabilities.windows.get(index) {
                    self.settings.capture.window_id = Some(window.id);
                }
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
        let resolution = self.selected_resolution(ui);
        let fps = ui.get_fps_value().clamp(1, MAX_FPS as i32) as u32;
        let codec = self
            .codecs
            .get(ui.get_selected_codec().max(0) as usize)
            .copied()
            .unwrap_or(VideoCodec::H264);
        self.settings.video.resolution = resolution;
        self.settings.video.fps = fps;
        self.settings.video.codec = codec;
        self.settings.video.keyframe_interval_secs = ui.get_keyframe_seconds().clamp(
            MIN_KEYFRAME_INTERVAL_SECS as i32,
            MAX_KEYFRAME_INTERVAL_SECS as i32,
        ) as u32;
        self.settings.encoder.bitrate_kbps = if ui.get_bitrate_auto() {
            None
        } else {
            Some((ui.get_bitrate_mbps().clamp(1, 600) as u32).saturating_mul(1_000))
        };
        self.settings.capture.include_cursor = ui.get_include_cursor();
        self.settings.capture.exclude_legend_windows = ui.get_exclude_legend_windows();
        self.settings.capture.countdown_secs =
            ui.get_countdown_secs().clamp(0, MAX_COUNTDOWN_SECS as i32) as u32;
        self.settings.session.mode = Self::session_mode_from_index(ui.get_session_mode());
        self.settings.ui.copy_path_on_finish = ui.get_copy_path_on_finish();
        self.settings.ui.open_video_on_finish = ui.get_open_video_on_finish();
        self.settings.ui.reveal_in_finder_on_finish = ui.get_reveal_in_finder_on_finish();
        self.settings.ui.always_on_top = ui.get_pinned();
        self.settings.output.directory = ui.get_output_directory().trim().to_string();
        self.settings.output.filename_template = ui.get_filename_template().trim().to_string();
        self.settings.output.auto_stop_minutes = ui.get_auto_stop_minutes().clamp(0, 1440) as u32;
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
        self.settings.audio.audio_bitrate_kbps = ui
            .get_audio_bitrate_kbps()
            .clamp(MIN_AUDIO_BITRATE_KBPS as i32, MAX_AUDIO_BITRATE_KBPS as i32)
            as u32;
        // H.264 encodes on the GPU when hardware H.264 exists; HEVC uses the
        // CPU software encoder; ProRes uses VideoToolbox's ProRes encoder.
        self.settings.encoder.hardware = self.encoder_preference_for(codec);
        self.settings.performance.low_impact = ui.get_low_impact();
        self.settings.performance.guard_enabled = ui.get_guard_enabled();
        self.settings.live.enabled = ui.get_live_enabled();
        self.settings.live.server_url = ui.get_live_server_url().trim().to_string();
        self.settings.live.preset = Self::live_preset_from_index(ui.get_live_preset_index());
        self.settings.live.resolution =
            Self::live_resolution_from_index(ui.get_live_resolution_index());
        self.settings.live.fps = ui
            .get_live_fps()
            .clamp(LIVE_SETTINGS_MIN_FPS as i32, LIVE_SETTINGS_MAX_FPS as i32)
            as u32;
        self.settings.live.bitrate_kbps = if ui.get_live_bitrate_auto() {
            None
        } else {
            Some((ui.get_live_bitrate_mbps().clamp(1, 200) as u32).saturating_mul(1_000))
        };
        self.settings.live.audio_bitrate_kbps = Some(ui.get_live_audio_bitrate_kbps().clamp(
            LIVE_MIN_AUDIO_BITRATE_KBPS as i32,
            LIVE_MAX_AUDIO_BITRATE_KBPS as i32,
        ) as u32);
        self.settings.live.keyframe_interval_secs = ui.get_live_keyframe_seconds().clamp(
            LIVE_MIN_KEYFRAME_INTERVAL_SECS as i32,
            LIVE_MAX_KEYFRAME_INTERVAL_SECS as i32,
        ) as u32;
        self.settings.live.reconnect = ui.get_live_reconnect();
        self.settings.live.adaptive_bitrate = ui.get_live_adaptive_bitrate();
        *self.profile_store.active_mut() = self.settings.clone();
        self.profile_store
            .save(&self.profile_path)
            .err()
            .map(|error| format!("Settings could not be saved: {error}"))
    }

    /// Cheap start check used before a start delay: validates the saved
    /// settings for the chosen mode and the live destination shape without
    /// reading the Keychain or touching the encoder.
    fn precheck_from_ui(&self, ui: &MainWindow) -> Result<(), String> {
        let mode = self.settings.session.mode;
        if mode.goes_live() && !self.settings.live.enabled {
            return Err(
                "Live streaming is off. Turn on Live streaming in the Stream tab, or choose Record mode."
                    .into(),
            );
        }
        let report = validate_for(&self.settings, &self.capabilities, Local::now(), mode);
        if let Some(error) = report.first_error() {
            return Err(error.to_string());
        }
        if mode.goes_live() {
            let typed_value = ui.get_live_stream_key();
            let typed_key = typed_value.trim();
            let key = if typed_key.is_empty() {
                "legend-probe-key"
            } else {
                typed_key
            };
            validate_live(&self.settings, Some(key)).map_err(|error| error.to_string())?;
        }
        Ok(())
    }

    fn start_now(&mut self, ui: &MainWindow) -> Result<(), String> {
        self.countdown_deadline = None;
        self.countdown_text.clear();
        ui.set_counting_down(false);
        ui.set_countdown_text("".into());
        let save_warning = self.sync_settings_from_ui(ui);
        let mode = self.settings.session.mode;
        if mode.goes_live() && !self.settings.live.enabled {
            return Err(
                "Live streaming is off. Turn on Live streaming in the Stream tab, or choose Record mode."
                    .into(),
            );
        }

        let report = validate_for(&self.settings, &self.capabilities, Local::now(), mode);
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

        // Any live thread from an earlier session has already been stopped
        // when that session completed; make sure before touching the encoder.
        if let Some(mut previous) = self.live.take() {
            previous.stop();
        }
        ui.set_live_status_text("".into());

        // Prepare live broadcasting only after the plan is valid. The stream
        // key is read from the field the user just filled or from the login
        // Keychain; it is never written to profiles.toml.
        let account = live_keychain_account(&self.profile_store.active_profile);
        let mut live_start: Option<LiveStart> = None;
        let mut meta_prepared: Option<MetaLiveState> = None;
        if mode.goes_live() {
            let typed_key = ui.get_live_stream_key().trim().to_string();
            // Meta stream keys belong to one broadcast. When signed in and the
            // active server is Meta's, make the live video now and save its
            // key. A typed key still wins, so a manual key works as before.
            let mut meta_key: Option<String> = None;
            if typed_key.is_empty()
                && legend_signin::provider_for_server(&self.settings.live.server_url)
                    == Some(SigninProvider::Meta)
            {
                if let Some(mut record) =
                    self.signin_accounts[SigninProvider::Meta.index() as usize].clone()
                {
                    let context = self.context_for_signin()?;
                    let prepared = legend_signin::prepare_meta_live(&context, &mut record)
                        .map_err(|error| error.to_string())?;
                    record.live_media_id = Some(prepared.live_media_id.clone());
                    record.live_media_target = Some(prepared.target);
                    if let Ok(text) = record.to_json() {
                        let signin_account = signin_keychain_account(
                            SigninProvider::Meta,
                            &self.profile_store.active_profile,
                        );
                        let _ = legend_platform_macos::keychain_set(
                            SIGNIN_KEYCHAIN_SERVICE,
                            &signin_account,
                            &text,
                        );
                    }
                    self.signin_accounts[SigninProvider::Meta.index() as usize] = Some(record);
                    self.settings.live.server_url = prepared.server_url.clone();
                    ui.set_live_server_url(prepared.server_url.clone().into());
                    ui.set_live_service(Self::live_service_index(&prepared.server_url));
                    if let Err(error) = self.persist_profile() {
                        warnings.push(error);
                    }
                    meta_key = Some(prepared.stream_key);
                    meta_prepared = Some(MetaLiveState {
                        target: prepared.target,
                        live_media_id: prepared.live_media_id,
                    });
                }
            }
            let from_meta = meta_key.is_some();
            let (key, typed) = if let Some(key) = meta_key {
                (key, false)
            } else if typed_key.is_empty() {
                let stored = legend_platform_macos::keychain_get(LIVE_KEYCHAIN_SERVICE, &account)
                    .map_err(|error| {
                    format!(
                        "The saved stream key could not be read from the macOS Keychain: {error}"
                    )
                })?;
                let Some(key) = stored.filter(|key| !key.trim().is_empty()) else {
                    return Err("Live streaming is on, but no stream key is saved. Enter the stream key on the Stream tab.".into());
                };
                (key, false)
            } else {
                (typed_key, true)
            };
            let live_plan = match validate_live(&self.settings, Some(&key)) {
                Ok(Some(plan)) => plan,
                Ok(None) => {
                    self.abort_meta_live(meta_prepared.take());
                    return Err("Live streaming is enabled but not configured.".to_string());
                }
                Err(error) => {
                    self.abort_meta_live(meta_prepared.take());
                    return Err(error.to_string());
                }
            };
            if typed {
                legend_platform_macos::keychain_set(LIVE_KEYCHAIN_SERVICE, &account, &key)
                    .map_err(|error| {
                        format!("The stream key could not be saved to the macOS Keychain: {error}")
                    })?;
                ui.set_live_stream_key("".into());
                ui.set_live_key_note("Stream key saved in the macOS Keychain.".into());
            } else if from_meta {
                let label = meta_prepared
                    .as_ref()
                    .map(|state| state.target.label())
                    .unwrap_or("Meta");
                ui.set_live_key_note(
                    format!("Using the stream key for your {label} live broadcast.").into(),
                );
            } else {
                ui.set_live_key_note("Using the stream key saved in the macOS Keychain.".into());
            }

            let audio_enabled = plan.capture_system_audio || plan.microphone_uid.is_some();
            let audio_bitrate_bps = if audio_enabled {
                live_plan.audio_bitrate_kbps.saturating_mul(1_000)
            } else {
                0
            };
            // Live video runs on its own capped target. A 4K or 120 FPS MP4
            // recording therefore does not force the same load onto the
            // stream or the uplink.
            let live_target = live_plan.resolve_target(plan.width, plan.height, plan.fps);
            // Live video is always H.264, so it uses the GPU when the Mac
            // has a hardware H.264 encoder.
            let live_hardware = if self
                .capabilities
                .hardware_encoder_for(VideoCodec::H264)
                .is_some()
            {
                HardwarePreference::HardwareOnly
            } else {
                HardwarePreference::PreferHardware
            };
            let adaptive = live_plan.adaptive_bitrate.then(|| AdaptiveBitrateConfig {
                initial_bps: live_target.bitrate_bps,
                min_bps: (live_target.bitrate_bps / 4)
                    .max(600_000)
                    .min(live_target.bitrate_bps),
                max_bps: live_target.bitrate_bps,
            });
            let (tap, frames) = StreamTap::channel(120);
            if let Err(error) = self.session.backend_mut().configure_stream(
                &StreamEncoderConfig {
                    width: live_target.width,
                    height: live_target.height,
                    fps: live_target.fps,
                    bitrate_bps: live_target.bitrate_bps,
                    hardware: live_hardware,
                    keyframe_interval_secs: live_plan.keyframe_interval_secs,
                    audio_bitrate_bps,
                },
                tap.clone(),
            ) {
                self.abort_meta_live(meta_prepared.take());
                return Err(format!("Live broadcasting could not start: {error}"));
            }
            live_start = Some(LiveStart {
                destination: live_plan.destination,
                tap,
                frames,
                reconnect: live_plan.reconnect,
                adaptive,
                fps_cap: live_target.fps,
            });
        } else {
            // Remove a live encoder left over from an earlier live session so
            // a local-only recording does not keep encoding a stream for nothing.
            self.session
                .backend_mut()
                .clear_stream()
                .map_err(|error| format!("Live broadcasting could not be reset: {error}"))?;
            ui.set_live_key_note("".into());
        }

        if let Err(error) = self.session.start(plan.clone()) {
            self.abort_meta_live(meta_prepared.take());
            return Err(format!("Recording could not start: {error}"));
        }

        // Frame Guard starts at the user's frame rate. The first overloaded
        // sample steps the capture rate down; a calm stretch restores it.
        self.frame_guard = if self.settings.performance.guard_enabled {
            Some(FrameGuard::new(
                FrameGuardConfig::for_target(plan.fps),
                Instant::now(),
            ))
        } else {
            None
        };
        self.auto_stop_note.clear();
        self.guard_text.clear();
        self.last_guard_active = false;
        ui.set_guard_active(false);
        ui.set_guard_text("".into());

        if let Some(live_start) = live_start {
            let keyframe = self.session.backend().keyframe_handle();
            let bitrate = self.session.backend().keyframe_handle();
            let fps_cap = self.session.backend().keyframe_handle();
            let mut config = LiveConfig::new(live_start.destination);
            if !live_start.reconnect {
                config.reconnect.max_attempts = 0;
            }
            let adaptive = live_start.adaptive;
            config.adaptive_bitrate = adaptive;
            config.load_balance = adaptive.map(|_| LoadBalanceConfig {
                fps_cap: live_start.fps_cap,
                min_fps: (live_start.fps_cap / 2).max(15).min(live_start.fps_cap),
            });
            let set_bitrate = adaptive.map(|_| {
                Box::new(move |bps: u32| {
                    let _ = bitrate.set_bitrate(bps);
                }) as Box<dyn Fn(u32) + Send>
            });
            let set_fps_cap = adaptive.map(|_| {
                Box::new(move |fps: u32| {
                    let _ = fps_cap.set_fps_cap(fps);
                }) as Box<dyn Fn(u32) + Send>
            });
            let session = LiveSession::start_with_control(
                config,
                live_start.tap,
                live_start.frames,
                LiveEncoderControl {
                    request_keyframe: Box::new(move || keyframe.request_keyframe()),
                    set_bitrate,
                    set_fps_cap,
                },
            );
            self.live = Some(session);
        }

        if let Some(state) = meta_prepared.take() {
            self.meta_live = Some(state.clone());
            if state.target == MetaTarget::Instagram {
                if let (Some(account), Ok(context)) = (
                    self.signin_accounts[SigninProvider::Meta.index() as usize].clone(),
                    self.context_for_signin(),
                ) {
                    let cancel = CancelFlag::new();
                    let thread_cancel = cancel.clone();
                    let live_id = state.live_media_id.clone();
                    let (sender, receiver) = std::sync::mpsc::channel();
                    std::thread::spawn(move || {
                        let result = legend_signin::start_instagram_live(
                            &context,
                            &account,
                            &live_id,
                            &thread_cancel,
                        )
                        .map_err(|error| error.to_string());
                        let _ = sender.send(result);
                    });
                    self.instagram_start = Some((receiver, cancel));
                }
            }
        }

        self.active_mode = mode;
        let stream_only = mode == SessionMode::Stream;
        self.output_path = if plan.record_to_file {
            Some(plan.output_path.clone())
        } else {
            None
        };
        self.current_plan = Some(plan.clone());
        self.last_frames = 0;
        self.last_measure = Instant::now();
        self.live_fps = 0.0;
        self.seen_state = SessionState::Preparing;

        if let Some(warning) = save_warning {
            warnings.push(warning);
        }

        ui.set_recording(true);
        ui.set_stream_only(stream_only);
        ui.set_paused(false);
        ui.set_can_pause(false);
        ui.set_can_stop(true);
        ui.set_state_text("Starting…".into());
        self.live_text.reset();
        ui.set_elapsed_text(self.live_text.elapsed.clone());
        ui.set_fps_text(self.live_text.fps.clone());
        ui.set_frames_text(self.live_text.frames_text.clone());
        ui.set_dropped_text(self.live_text.dropped_text.clone());
        ui.set_skipped_text(self.live_text.skipped_text.clone());
        ui.set_output_file(
            if plan.record_to_file {
                plan.output_path.display().to_string()
            } else {
                "Stream only. No file is saved.".to_string()
            }
            .into(),
        );
        ui.set_error_text("".into());
        ui.set_last_saved(false);
        ui.set_live_status_text("".into());
        ui.set_live_active(false);
        ui.set_notice_text(warnings.join(" ").into());

        Ok(())
    }

    pub fn tick(&mut self, ui: &MainWindow) {
        self.poll_live_test(ui);
        self.poll_signin(ui);
        self.tick_countdown(ui);

        // An idle window whose session state has not changed needs no native
        // status snapshot (ObjC + JSON). Refresh only the low-cost load
        // meters, then return without touching Slint. This keeps an idle
        // Legend close to zero work while it sits ready in the background.
        if !self.session.state().is_active() && self.seen_state == self.session.state() {
            self.refresh_system(ui, false, false, false);
            return;
        }

        let status = self.session.poll();
        let active = status.state.is_active();
        let stream_only = self.active_mode == SessionMode::Stream;
        let record_to_file = self
            .current_plan
            .as_ref()
            .is_none_or(|plan| plan.record_to_file);

        if !active && self.seen_state == status.state {
            self.refresh_system(ui, false, false, false);
            return;
        }

        // Load meters and Frame Guard. The guard steps the capture rate only
        // while frames are actually being recorded; a paused session holds its
        // current rate until recording resumes.
        self.refresh_system(ui, active, status.state == SessionState::Recording, false);

        let mut stop_after_failure = false;
        if active {
            if let Some(live_session) = &self.live {
                let live = live_session.status();
                ui.set_live_active(live.state.is_active());
                ui.set_live_status_text(format_live_status(&live).into());
                // A stream-only session has no file to save; when the stream
                // fails for good, stop capturing and report it.
                if stream_only
                    && live.state == LiveState::Failed
                    && matches!(status.state, SessionState::Recording | SessionState::Paused)
                {
                    stop_after_failure = true;
                }
            } else {
                ui.set_live_active(false);
            }
        }
        if stop_after_failure {
            if let Err(error) = self.stop() {
                ui.set_error_text(error.into());
            }
        }

        let paused = status.state == SessionState::Paused;
        let state_text = match (stream_only, status.state) {
            (true, SessionState::Recording) => "Live",
            (true, SessionState::Finalizing) => "Stopping…",
            _ => Self::state_label(status.state),
        };
        ui.set_recording(active);
        ui.set_stream_only(stream_only);
        ui.set_paused(paused);
        ui.set_can_pause(
            !stream_only && matches!(status.state, SessionState::Recording | SessionState::Paused),
        );
        ui.set_can_stop(matches!(
            status.state,
            SessionState::Preparing | SessionState::Recording | SessionState::Paused
        ));
        ui.set_state_text(state_text.into());
        ui.set_elapsed_text(self.live_text.elapsed(status.duration_ms));
        ui.set_frames_text(self.live_text.frames(status.frames_appended));
        ui.set_dropped_text(self.live_text.dropped(status.frames_dropped));
        ui.set_skipped_text(self.live_text.skipped(status.frames_skipped));
        if !stream_only {
            if let Some(path) = &status.path {
                ui.set_output_file(path.display().to_string().into());
            }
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
        ui.set_fps_text(self.live_text.fps(self.live_fps));

        if status.state == SessionState::Completed && self.seen_state != SessionState::Completed {
            self.frame_guard = None;
            if stream_only {
                let (live_warning, live_summary) = self.finish_live(ui, false);
                let mut notice = live_summary.unwrap_or_else(|| "Stream ended.".into());
                if let Some(warning) = live_warning {
                    // Lead with the reason so it is never cut off by the
                    // two-line footer; the counters follow it.
                    notice = format!("{warning} {notice}");
                }
                if !self.auto_stop_note.is_empty() {
                    let note = std::mem::take(&mut self.auto_stop_note);
                    notice = format!("{notice} {note}");
                }
                ui.set_last_saved(false);
                ui.set_output_file("".into());
                ui.set_error_text("".into());
                ui.set_live_active(false);
                ui.set_notice_text(notice.into());
            } else {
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
                self.refresh_recent_files(ui);
                ui.set_error_text("".into());
                ui.set_live_status_text("".into());
                let (live_warning, _) = self.finish_live(ui, true);
                ui.set_notice_text(status.message.as_deref().unwrap_or("").to_string().into());
                self.open_finished_recording(&status, ui);
                let mut extra: Vec<String> = Vec::new();
                if let Some(warning) = live_warning {
                    extra.push(warning);
                }
                if !self.auto_stop_note.is_empty() {
                    extra.push(std::mem::take(&mut self.auto_stop_note));
                }
                if record_to_file && self.settings.ui.copy_path_on_finish {
                    if let Some(path) = &status.path {
                        legend_platform_macos::clipboard_set(&path.display().to_string());
                        extra.push("Path copied to the clipboard.".into());
                    }
                }
                if !extra.is_empty() {
                    let existing = ui.get_notice_text().to_string();
                    let joined = extra.join(" ");
                    let notice = if existing.is_empty() {
                        joined
                    } else {
                        format!("{existing} {joined}")
                    };
                    ui.set_notice_text(notice.into());
                }
            }
        }

        // Auto-stop: finish cleanly once the chosen duration is reached. This
        // applies to a recording, a stream, or both.
        let auto_stop_minutes = self.settings.output.auto_stop_minutes.min(1440);
        if status.state == SessionState::Recording
            && auto_stop_minutes > 0
            && status.duration_ms >= u64::from(auto_stop_minutes) * 60_000
        {
            match self.stop() {
                Ok(()) => {
                    self.auto_stop_note = if stream_only {
                        format!("Auto-stop ended the stream after {auto_stop_minutes} min.")
                    } else {
                        format!("Auto-stop ended the recording after {auto_stop_minutes} min.")
                    };
                }
                Err(error) => ui.set_error_text(error.into()),
            }
        }

        if status.state == SessionState::Error && self.seen_state != SessionState::Error {
            self.frame_guard = None;
            if self.live.is_some() {
                let _ = self.finish_live(ui, record_to_file);
                ui.set_live_status_text("".into());
            }
            if let Some(message) = &status.message {
                ui.set_error_text(message.clone().into());
            }
        }

        self.seen_state = status.state;
    }

    fn tick_countdown(&mut self, ui: &MainWindow) {
        let Some(deadline) = self.countdown_deadline else {
            return;
        };
        let now = Instant::now();
        if now >= deadline {
            self.countdown_deadline = None;
            self.countdown_text.clear();
            ui.set_counting_down(false);
            ui.set_countdown_text("".into());
            if let Err(error) = self.start_now(ui) {
                ui.set_recording(false);
                ui.set_error_text(error.into());
            }
            return;
        }
        let remaining = (deadline - now).as_secs_f64().ceil() as u64;
        let text = format!("Starts in {remaining} s. Press Cancel to stop.");
        if text != self.countdown_text {
            self.countdown_text = text.clone();
            ui.set_countdown_text(text.into());
        }
    }

    fn cancel_countdown(&mut self, ui: &MainWindow) {
        self.countdown_deadline = None;
        self.countdown_text.clear();
        ui.set_counting_down(false);
        ui.set_countdown_text("".into());
        ui.set_notice_text("Start cancelled.".into());
    }

    fn clear_countdown(&mut self, ui: &MainWindow) {
        if self.countdown_deadline.is_some() {
            self.countdown_deadline = None;
            self.countdown_text.clear();
            ui.set_counting_down(false);
            ui.set_countdown_text("".into());
        }
    }

    /// Persist the privacy and post-recording preferences immediately.
    pub fn on_settings_changed(&mut self, ui: &MainWindow) {
        self.settings.capture.exclude_legend_windows = ui.get_exclude_legend_windows();
        self.settings.capture.countdown_secs =
            ui.get_countdown_secs().clamp(0, MAX_COUNTDOWN_SECS as i32) as u32;
        self.settings.video.keyframe_interval_secs = ui.get_keyframe_seconds().clamp(
            MIN_KEYFRAME_INTERVAL_SECS as i32,
            MAX_KEYFRAME_INTERVAL_SECS as i32,
        ) as u32;
        self.settings.ui.copy_path_on_finish = ui.get_copy_path_on_finish();
        self.settings.ui.open_video_on_finish = ui.get_open_video_on_finish();
        self.settings.ui.reveal_in_finder_on_finish = ui.get_reveal_in_finder_on_finish();
        self.settings.ui.check_updates_on_launch = ui.get_check_updates();
        self.settings.ui.always_on_top = ui.get_pinned();
        self.settings.output.auto_stop_minutes = ui.get_auto_stop_minutes().clamp(0, 1440) as u32;
        self.settings.output.directory = ui.get_output_directory().trim().to_string();
        self.settings.output.filename_template = ui.get_filename_template().trim().to_string();
        self.settings.audio.audio_bitrate_kbps = ui
            .get_audio_bitrate_kbps()
            .clamp(MIN_AUDIO_BITRATE_KBPS as i32, MAX_AUDIO_BITRATE_KBPS as i32)
            as u32;
        *self.profile_store.active_mut() = self.settings.clone();
        if let Err(error) = self.profile_store.save(&self.profile_path) {
            ui.set_notice_text(format!("Settings could not be saved: {error}").into());
        }
        self.refresh_recent_files(ui);
        ui.set_storage_text(self.storage_text(ui).into());
        self.refresh_preflight(ui);
    }

    /// Choose what the main button starts: Record, Stream, or Both. Choosing
    /// Stream or Both turns live streaming on so its fields are visible.
    pub fn on_session_mode_changed(&mut self, ui: &MainWindow, index: i32) {
        self.clear_countdown(ui);
        let mode = Self::session_mode_from_index(index);
        if mode.goes_live() && !self.settings.live.enabled {
            self.settings.live.enabled = true;
            ui.set_live_enabled(true);
        }
        self.settings.session.mode = mode;
        ui.set_session_mode(Self::session_mode_index(mode));
        ui.set_mode_detail(mode.detail().into());
        *self.profile_store.active_mut() = self.settings.clone();
        if let Err(error) = self.profile_store.save(&self.profile_path) {
            ui.set_notice_text(format!("Settings could not be saved: {error}").into());
        }
        self.refresh_preflight(ui);
    }

    /// Save live destination preferences as they are edited. The stream key is
    /// deliberately absent from this path.
    pub fn on_live_settings_changed(&mut self, ui: &MainWindow) {
        self.settings.live.enabled = ui.get_live_enabled();
        if !self.settings.live.enabled && self.settings.session.mode.goes_live() {
            // Live is off, so Stream and Both are not possible. Fall back to
            // Record and keep the stored choice consistent.
            self.settings.session.mode = SessionMode::Record;
            ui.set_session_mode(0);
            ui.set_mode_detail(SessionMode::Record.detail().into());
            self.clear_countdown(ui);
        }
        self.settings.live.server_url = ui.get_live_server_url().trim().to_string();
        ui.set_live_service(Self::live_service_index(&self.settings.live.server_url));
        self.settings.live.preset = Self::live_preset_from_index(ui.get_live_preset_index());
        self.settings.live.resolution =
            Self::live_resolution_from_index(ui.get_live_resolution_index());
        self.settings.live.fps = ui
            .get_live_fps()
            .clamp(LIVE_SETTINGS_MIN_FPS as i32, LIVE_SETTINGS_MAX_FPS as i32)
            as u32;
        self.settings.live.bitrate_kbps = if ui.get_live_bitrate_auto() {
            None
        } else {
            Some((ui.get_live_bitrate_mbps().clamp(1, 200) as u32).saturating_mul(1_000))
        };
        self.settings.live.audio_bitrate_kbps = Some(ui.get_live_audio_bitrate_kbps().clamp(
            LIVE_MIN_AUDIO_BITRATE_KBPS as i32,
            LIVE_MAX_AUDIO_BITRATE_KBPS as i32,
        ) as u32);
        self.settings.live.keyframe_interval_secs = ui.get_live_keyframe_seconds().clamp(
            LIVE_MIN_KEYFRAME_INTERVAL_SECS as i32,
            LIVE_MAX_KEYFRAME_INTERVAL_SECS as i32,
        ) as u32;
        self.settings.live.reconnect = ui.get_live_reconnect();
        self.settings.live.adaptive_bitrate = ui.get_live_adaptive_bitrate();
        self.live_test = None;
        ui.set_live_test_busy(false);
        ui.set_live_test_ok(false);
        ui.set_live_test_text("".into());
        *self.profile_store.active_mut() = self.settings.clone();
        if let Err(error) = self.profile_store.save(&self.profile_path) {
            ui.set_notice_text(format!("Settings could not be saved: {error}").into());
        }
        self.refresh_preflight(ui);
    }

    /// Save and apply the low-impact capture choice immediately.
    pub fn on_performance_changed(&mut self, ui: &MainWindow) {
        self.settings.performance.low_impact = ui.get_low_impact();
        self.settings.performance.guard_enabled = ui.get_guard_enabled();
        *self.profile_store.active_mut() = self.settings.clone();
        if let Err(error) = self.profile_store.save(&self.profile_path) {
            ui.set_notice_text(format!("Settings could not be saved: {error}").into());
        }
        self.refresh_preflight(ui);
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
        self.clear_countdown(ui);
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

    /// Recompute the pre-start summary and the start-button gate from the
    /// current UI choices.
    pub fn refresh_preflight(&mut self, ui: &MainWindow) {
        let mode = Self::session_mode_from_index(ui.get_session_mode());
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
        let codec_label = self.codec_summary_label(codec);
        ui.set_codec_uses_bitrate(!codec.is_prores());
        ui.set_codec_detail(self.codec_detail(codec).into());
        ui.set_mode_detail(mode.detail().into());

        let live_ready = self.settings.live.enabled
            && validate_live(&self.settings, Some("legend-preview-key")).is_ok();
        ui.set_live_ready(live_ready);

        let performance = match (ui.get_low_impact(), ui.get_guard_enabled()) {
            (true, true) => "low impact + guard",
            (true, false) => "low impact",
            (false, true) => "balanced + guard",
            (false, false) => "balanced",
        };

        // Keep the footer summary short: show the output size only when the
        // source summary does not already name it (native display or area
        // capture), so it fits in the compact window.
        let source = self.source_summary(ui);
        let duplicate_size = source.contains(&dimensions);
        let mut parts: Vec<String> = Vec::with_capacity(8);
        match mode {
            SessionMode::Record => {
                parts.push(source);
                if !duplicate_size {
                    parts.push(dimensions);
                }
                parts.push(format!("{fps} FPS"));
                parts.push(codec_label);
                parts.push(audio.to_string());
                parts.push(performance.to_string());
            }
            SessionMode::Stream => {
                if let Ok(Some(live)) = validate_live(&self.settings, Some("legend-preview-key")) {
                    let source_fps = ui.get_fps_value().clamp(1, MAX_FPS as i32) as u32;
                    let (width, height) = size.unwrap_or((1920, 1080));
                    let target = live.resolve_target(width, height, source_fps);
                    parts.push(source);
                    parts.push(if duplicate_size {
                        format!(
                            "live at {} FPS, {:.1} Mbps, no file",
                            target.fps,
                            target.bitrate_bps as f64 / 1_000_000.0
                        )
                    } else {
                        format!(
                            "live {}×{} at {} FPS, {:.1} Mbps, no file",
                            target.width,
                            target.height,
                            target.fps,
                            target.bitrate_bps as f64 / 1_000_000.0
                        )
                    });
                    parts.push(audio.to_string());
                    parts.push(performance.to_string());
                } else {
                    parts.push("Stream mode".into());
                    parts.push("check the live settings in the Stream tab".into());
                }
            }
            SessionMode::Both => {
                parts.push(source);
                if !duplicate_size {
                    parts.push(dimensions);
                }
                parts.push(format!("{fps} FPS"));
                parts.push(codec_label);
                parts.push(audio.to_string());
                parts.push(performance.to_string());
                parts.push(if live_ready {
                    "live on".into()
                } else {
                    "live settings need attention".into()
                });
            }
        }
        ui.set_preflight_summary(parts.join(", ").into());
        ui.set_live_preset_detail(
            Self::live_preset_from_index(ui.get_live_preset_index())
                .detail()
                .into(),
        );
        ui.set_live_preflight_text(self.live_preflight_detail(ui).into());
        let detail = self.performance_detail(ui);
        self.performance_detail_cache = detail.clone();
        ui.set_performance_detail(detail.into());
        ui.set_system_status_text(self.system_status_cache.clone().into());
    }

    /// Text shown under the live fields. It validates the destination shape
    /// with a placeholder key so drawing the UI never reads the Keychain.
    fn live_preflight_detail(&self, ui: &MainWindow) -> String {
        let mut settings = self.settings.clone();
        settings.live.enabled = ui.get_live_enabled();
        settings.live.server_url = ui.get_live_server_url().trim().to_string();
        settings.live.preset = Self::live_preset_from_index(ui.get_live_preset_index());
        settings.live.resolution = Self::live_resolution_from_index(ui.get_live_resolution_index());
        settings.live.fps = ui
            .get_live_fps()
            .clamp(LIVE_SETTINGS_MIN_FPS as i32, LIVE_SETTINGS_MAX_FPS as i32)
            as u32;
        settings.live.bitrate_kbps = if ui.get_live_bitrate_auto() {
            None
        } else {
            Some((ui.get_live_bitrate_mbps().clamp(1, 200) as u32).saturating_mul(1_000))
        };
        settings.live.adaptive_bitrate = ui.get_live_adaptive_bitrate();
        if !settings.live.enabled {
            return String::new();
        }
        let source_size = {
            let size = self.selected_capture_size(ui);
            let preset = self.selected_resolution(ui);
            size.map(|(width, height)| resolve_dimensions_for(width, height, preset))
                .unwrap_or((1920, 1080))
        };
        let source_fps = ui.get_fps_value().clamp(1, MAX_FPS as i32) as u32;
        let audio_enabled = (ui.get_system_audio() && ui.get_system_audio_enabled())
            || (ui.get_microphone() && ui.get_mic_enabled());
        match validate_live(&settings, Some("preview-key")) {
            Ok(Some(plan)) => {
                let video = plan.target_summary(source_size.0, source_size.1, source_fps);
                let audio = if audio_enabled {
                    format!("{} kbps AAC 48 kHz stereo audio", plan.audio_bitrate_kbps)
                } else {
                    "no live audio".into()
                };
                let tail = if Self::session_mode_from_index(ui.get_session_mode())
                    == SessionMode::Stream
                {
                    "The stream runs at this size and rate. No file is saved. The stream key stays in the macOS Keychain."
                } else {
                    "The recording keeps its own settings. The stream key stays in the macOS Keychain."
                };
                format!(
                    "Live: {} ({}; {}; {}). Keyframe every {}s, reconnect {}. {}",
                    plan.destination.redacted(),
                    video,
                    audio,
                    if plan.adaptive_bitrate {
                        "adaptive bitrate + load balancing on"
                    } else {
                        "adaptive bitrate off"
                    },
                    plan.keyframe_interval_secs,
                    if plan.reconnect { "on" } else { "off" },
                    tail
                )
            }
            Ok(None) => String::new(),
            Err(error) => format!("Live: {error}"),
        }
    }

    fn performance_detail(&self, ui: &MainWindow) -> String {
        let low_impact = ui.get_low_impact();
        let guard = ui.get_guard_enabled();
        let mut detail = if low_impact {
            "Low impact records only changed frames (variable frame rate), uses lower-priority capture queues, and keeps a short capture queue."
                .to_string()
        } else {
            "Balanced keeps a steady frame rate with a deeper capture queue for smooth motion."
                .to_string()
        };
        if guard {
            detail.push_str(" Frame Guard lowers the capture rate in steps when CPU or GPU load stays at 80% or more, the Mac runs hot, or Low Power Mode is on, then restores it after 6 s of calm.");
        } else {
            detail.push_str(" Frame Guard is off, so capture stays at the frame rate you set.");
        }
        if self.low_power_mode {
            detail.push_str(" Low Power Mode is on.");
        } else if self.thermal_state.is_hot() {
            detail.push_str(&format!(
                " The Mac reports {} thermal pressure.",
                self.thermal_state.label()
            ));
        }
        detail
    }

    /// Refresh thermal state and Low Power Mode from the Swift probe. That
    /// probe returns JSON, so it runs less often than the C meters: once a
    /// second while recording and once every five seconds while idle.
    /// Returns true when the status line changed.
    fn refresh_platform(&mut self, force: bool, active: bool) -> bool {
        let interval = if active {
            Duration::from_secs(1)
        } else {
            Duration::from_secs(5)
        };
        if !force && self.last_platform_at.elapsed() < interval {
            return false;
        }
        self.last_platform_at = Instant::now();
        match legend_platform_macos::performance_snapshot() {
            Ok(snapshot) => {
                let thermal = ThermalState::from_label(&snapshot.thermal_state);
                let low_power = snapshot.low_power_mode;
                if !force && thermal == self.thermal_state && low_power == self.low_power_mode {
                    return false;
                }
                self.thermal_state = thermal;
                self.low_power_mode = low_power;
                let refresh = if snapshot.display_refresh_hz > 0.0 {
                    format!("{:.0} Hz display", snapshot.display_refresh_hz)
                } else {
                    "display rate unknown".into()
                };
                let status = format!(
                    "{} cores, {}, thermal {}, Low Power Mode {}, C + Swift probes",
                    snapshot.processor_count,
                    refresh,
                    thermal.label(),
                    if low_power { "on" } else { "off" }
                );
                if status != self.system_status_cache {
                    self.system_status_cache = status;
                    return true;
                }
                false
            }
            Err(_) => {
                if self.system_status_cache.is_empty() {
                    self.system_status_cache = "System status is not available.".into();
                    return true;
                }
                false
            }
        }
    }

    /// Refresh the CPU/GPU/memory/thermal meters and run the Frame Guard.
    /// CPU and memory sample at 500 ms while recording and every 2 s while
    /// idle. The GPU read is reused for 1 s (see `LoadSampler`) and the Swift
    /// thermal probe runs once a second while recording and every 5 s while
    /// idle. Slint properties are written only when a displayed value changes.
    fn refresh_system(&mut self, ui: &MainWindow, active: bool, step_guard: bool, force: bool) {
        let interval = if active {
            Duration::from_millis(500)
        } else {
            Duration::from_secs(2)
        };
        if !force && self.last_stats_at.elapsed() < interval {
            return;
        }
        self.last_stats_at = Instant::now();

        if self.refresh_platform(force, active) {
            ui.set_system_status_text(self.system_status_cache.clone().into());
            let detail = self.performance_detail(ui);
            if detail != self.performance_detail_cache {
                self.performance_detail_cache = detail.clone();
                ui.set_performance_detail(detail.into());
            }
        }

        let sample = self.load_sampler.sample();

        // Frame Guard policy: lower the capture FPS cap under sustained load,
        // then raise it after a calm stretch. Only the live capture is
        // touched; no part of the MP4 timeline changes.
        let mut new_capture_fps = None;
        if let Some(guard) = self.frame_guard.as_mut() {
            if step_guard {
                new_capture_fps = guard.observe(
                    Instant::now(),
                    &sample,
                    self.thermal_state,
                    self.low_power_mode,
                );
            }
        }
        if let Some(fps) = new_capture_fps {
            let _ = self.session.backend().set_capture_fps(fps);
        }

        let cpu_whole = sample.cpu_whole();
        let gpu_whole = sample.gpu_whole();
        let memory_whole = sample.memory_whole();
        let key = StatsKey {
            cpu: cpu_whole,
            gpu: gpu_whole,
            memory: memory_whole,
            thermal: self.thermal_state,
        };
        if force || self.last_stats != Some(key) {
            self.last_stats = Some(key);
            let thermal_text = match self.thermal_state {
                ThermalState::Nominal => "Nominal",
                ThermalState::Fair => "Fair",
                ThermalState::Serious => "Serious",
                ThermalState::Critical => "Critical",
                ThermalState::Unknown => "—",
            };
            ui.set_cpu_text(
                cpu_whole
                    .map(|v| format!("{v}%"))
                    .unwrap_or_else(|| "—".into())
                    .into(),
            );
            ui.set_gpu_text(
                gpu_whole
                    .map(|v| format!("{v}%"))
                    .unwrap_or_else(|| "—".into())
                    .into(),
            );
            ui.set_memory_text(
                memory_whole
                    .map(|v| format!("{v}%"))
                    .unwrap_or_else(|| "—".into())
                    .into(),
            );
            ui.set_thermal_text(thermal_text.into());
            ui.set_cpu_level(cpu_whole.unwrap_or(0) as f32 / 100.0);
            ui.set_gpu_level(gpu_whole.unwrap_or(0) as f32 / 100.0);
            ui.set_memory_level(memory_whole.unwrap_or(0) as f32 / 100.0);
            ui.set_thermal_level(match self.thermal_state {
                ThermalState::Nominal => 0.15,
                ThermalState::Fair => 0.45,
                ThermalState::Serious => 0.8,
                ThermalState::Critical => 1.0,
                ThermalState::Unknown => 0.0,
            });
            ui.set_thermal_warn(self.thermal_state.is_hot());
        }

        // Recording dashboard line: shows the guard decision and the current
        // CPU/GPU load. Cleared when no session is active.
        let guard_text = if active {
            let cpu = cpu_whole
                .map(|v| format!("{v}% CPU"))
                .unwrap_or_else(|| "CPU —".into());
            let gpu = gpu_whole
                .map(|v| format!("{v}% GPU"))
                .unwrap_or_else(|| "GPU —".into());
            match self.frame_guard.as_ref() {
                Some(guard) => {
                    let target = guard.config().target_fps;
                    if guard.is_yielding() {
                        format!(
                            "Frame Guard yielding, {} of {} FPS, {}, {}",
                            guard.current_fps(),
                            target,
                            cpu,
                            gpu
                        )
                    } else {
                        format!(
                            "Frame Guard ready, {} FPS, {}, {}",
                            guard.current_fps(),
                            cpu,
                            gpu
                        )
                    }
                }
                None => format!("Frame Guard off, {}, {}", cpu, gpu),
            }
        } else {
            String::new()
        };
        let guard_yielding = active
            && self
                .frame_guard
                .as_ref()
                .is_some_and(FrameGuard::is_yielding);
        if guard_text != self.guard_text || guard_yielding != self.last_guard_active {
            self.guard_text = guard_text;
            self.last_guard_active = guard_yielding;
            ui.set_guard_text(self.guard_text.clone().into());
            ui.set_guard_active(guard_yielding);
        }
    }

    /// True while pause or resume is a valid action. A stream-only session
    /// cannot pause because viewers would see a frozen picture.
    pub fn can_toggle_pause(&self) -> bool {
        self.active_mode != SessionMode::Stream
            && matches!(
                self.session.state(),
                SessionState::Recording | SessionState::Paused
            )
    }

    /// Check that the configured server answers without sending the stream key
    /// or any media. The result is collected by `tick` on the UI thread.
    pub fn test_live_connection(&mut self, ui: &MainWindow) {
        let mut settings = self.settings.clone();
        settings.live.enabled = true;
        settings.live.server_url = ui.get_live_server_url().trim().to_string();
        let plan = match validate_live(&settings, Some("legend-probe-key")) {
            Ok(Some(plan)) => plan,
            Ok(None) => {
                ui.set_live_test_busy(false);
                ui.set_live_test_ok(false);
                ui.set_live_test_text("Turn on live broadcasting to check the server.".into());
                return;
            }
            Err(error) => {
                ui.set_live_test_busy(false);
                ui.set_live_test_ok(false);
                ui.set_live_test_text(format!("Server check: {error}").into());
                return;
            }
        };
        let destination = plan.destination;
        let (sender, receiver) = std::sync::mpsc::channel();
        self.live_test = Some(receiver);
        ui.set_live_test_busy(true);
        ui.set_live_test_ok(false);
        ui.set_live_test_text(format!("Checking {}…", destination.redacted()).into());
        let _ = std::thread::Builder::new()
            .name("legend-live-probe".into())
            .spawn(move || {
                let result = legend_live::probe_destination(
                    &destination,
                    legend_live::RtmpTimeouts::default(),
                )
                .map_err(|error| destination.sanitize(&error.to_string()));
                let _ = sender.send(result);
            });
    }

    /// Remove the saved stream key for the active profile from the Keychain.
    pub fn forget_live_key(&mut self, ui: &MainWindow) {
        let account = live_keychain_account(&self.profile_store.active_profile);
        match legend_platform_macos::keychain_delete(LIVE_KEYCHAIN_SERVICE, &account) {
            Ok(()) => {
                ui.set_live_stream_key("".into());
                ui.set_live_key_note(
                    "Saved stream key removed from the macOS Keychain for this profile.".into(),
                );
            }
            Err(error) => {
                ui.set_live_key_note("".into());
                ui.set_notice_text(
                    format!("The saved stream key could not be removed: {error}").into(),
                );
            }
        }
    }

    /// Stop the live stream while a local recording keeps running. The native
    /// live encoders are invalidated so no extra encode work continues. In a
    /// stream-only session there is nothing to keep, so the session stops.
    pub fn stop_live(&mut self, ui: &MainWindow) -> Result<(), String> {
        if self.active_mode == SessionMode::Stream {
            return self.stop();
        }
        ui.set_live_active(false);
        let Some(mut session) = self.live.take() else {
            return Ok(());
        };
        session.stop();
        self.end_active_meta_live();
        let status = session.status();
        ui.set_live_status_text(
            format!(
                "Live: stopped manually. {} video frames, {} audio frames, {:.2} MB sent, {} reconnects. Recording continues.",
                status.frames_sent,
                status.audio_frames_sent,
                status.bytes_sent as f64 / 1_000_000.0,
                status.reconnects
            )
            .into(),
        );
        ui.set_live_test_ok(false);
        self.session
            .backend_mut()
            .suspend_stream()
            .map_err(|error| {
                format!("Live stream stopped, but its encoder could not be released: {error}")
            })
    }

    fn poll_live_test(&mut self, ui: &MainWindow) {
        let Some(receiver) = &self.live_test else {
            return;
        };
        match receiver.try_recv() {
            Ok(Ok(())) => {
                self.live_test = None;
                ui.set_live_test_busy(false);
                ui.set_live_test_ok(true);
                let rtmps = ui
                    .get_live_server_url()
                    .trim()
                    .to_ascii_lowercase()
                    .starts_with("rtmps://");
                let message = if rtmps {
                    "Server reachable. RTMPS certificates and host names are verified. The stream key is checked when you go live."
                } else {
                    "Server reachable. Plain RTMP has no certificate check. The stream key is checked when you go live."
                };
                ui.set_live_test_text(message.into());
            }
            Ok(Err(message)) => {
                self.live_test = None;
                ui.set_live_test_busy(false);
                ui.set_live_test_ok(false);
                ui.set_live_test_text(format!("Server check failed: {message}").into());
            }
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => {
                self.live_test = None;
                ui.set_live_test_busy(false);
                ui.set_live_test_ok(false);
                ui.set_live_test_text("Server check stopped without a result.".into());
            }
        }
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

    /// Stop the live session (if any) and report its outcome. Returns the
    /// warning (if any) and the summary line. A live failure never rolls back
    /// a local recording.
    fn finish_live(
        &mut self,
        ui: &MainWindow,
        record_to_file: bool,
    ) -> (Option<String>, Option<String>) {
        ui.set_live_active(false);
        let Some(mut session) = self.live.take() else {
            return (None, None);
        };
        session.stop();
        self.end_active_meta_live();
        let status = session.status();
        let summary = format!(
            "Live stream {}: {} video frames, {} audio frames, {:.2} MB sent, {} reconnects",
            status.state.label(),
            status.frames_sent,
            status.audio_frames_sent,
            status.bytes_sent as f64 / 1_000_000.0,
            status.reconnects
        );
        ui.set_live_status_text(summary.clone().into());
        let saved = if record_to_file {
            "Recording saved, but the live stream"
        } else {
            "The live stream"
        };
        if status.state == LiveState::Failed {
            let error = status
                .message
                .clone()
                .or_else(|| status.last_error.clone())
                .unwrap_or_else(|| "unknown live stream error".into());
            return (Some(format!("{saved} failed: {error}")), Some(summary));
        }
        if status.connections == 0 {
            if let Some(error) = status.last_error.clone() {
                return (
                    Some(format!("{saved} never connected: {error}")),
                    Some(summary),
                );
            }
        }
        (None, Some(summary))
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
            format!("Entire screen, {}×{}", display.width, display.height).into(),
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
                self.reload_signin_config();
                self.populate_ui(ui);
                ui.set_error_text("".into());
                let notice = match &self.signin_context {
                    Ok(_) => "Capabilities refreshed.".to_string(),
                    Err(error) => format!("Capabilities refreshed. {error}"),
                };
                ui.set_notice_text(notice.into());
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

    /// Copy the path of the most recent recording to the clipboard.
    pub fn copy_last_path(&self, ui: &MainWindow) {
        let Some(path) = self.output_path.as_ref() else {
            ui.set_error_text("No recording has been saved yet.".into());
            return;
        };
        legend_platform_macos::clipboard_set(&path.display().to_string());
        ui.set_error_text("".into());
        ui.set_notice_text("Recording path copied to the clipboard.".into());
    }

    pub fn open_output_folder(&mut self, ui: &MainWindow) -> Result<(), String> {
        // Pick up edits made on the Output page without requiring a recording
        // to be started first. Use the folder shown in the field even when an
        // earlier recording was saved somewhere else.
        let typed = ui.get_output_directory().trim().to_string();
        self.settings.output.directory = typed.clone();
        let directory = if !typed.is_empty() {
            expand_path(&typed)
        } else {
            self.output_path
                .as_ref()
                .and_then(|path| path.parent().map(PathBuf::from))
                .unwrap_or_else(|| expand_path(&self.settings.output.directory))
        };

        std::fs::create_dir_all(&directory)
            .map_err(|error| format!("Could not open the output folder: {error}"))?;
        Command::new("open")
            .arg(&directory)
            .spawn()
            .map_err(|error| format!("Could not open the output folder: {error}"))?;
        Ok(())
    }

    /// Which live service button matches a server address: 0 YouTube,
    /// 1 Twitch, 2 Facebook, 3 Custom.
    fn live_service_index(url: &str) -> i32 {
        let lower = url.to_ascii_lowercase();
        if lower.is_empty() {
            3
        } else if lower.contains("youtube.com") {
            0
        } else if lower.contains("twitch.tv") || lower.contains("live-video.net") {
            1
        } else if lower.contains("facebook.com") || lower.contains("instagram.com") {
            2
        } else {
            3
        }
    }

    fn session_mode_index(mode: SessionMode) -> i32 {
        match mode {
            SessionMode::Record => 0,
            SessionMode::Stream => 1,
            SessionMode::Both => 2,
        }
    }

    fn session_mode_from_index(index: i32) -> SessionMode {
        match index {
            1 => SessionMode::Stream,
            2 => SessionMode::Both,
            _ => SessionMode::Record,
        }
    }

    fn storage_text(&self, ui: &MainWindow) -> String {
        let typed_value = ui.get_output_directory();
        let typed = typed_value.trim();
        let directory = if typed.is_empty() {
            expand_path(&self.settings.output.directory)
        } else {
            expand_path(typed)
        };
        match free_space_bytes(&directory) {
            Some(bytes) => format!("{} free at the output folder.", format_bytes(bytes)),
            None => "Free space could not be read for the output folder.".into(),
        }
    }

    /// Save a PNG of the selected source to the output folder.
    pub fn take_screenshot(&mut self, ui: &MainWindow) -> Result<(), String> {
        let capture_mode = Self::mode_from_index(ui.get_source_mode());
        let display = self
            .capabilities
            .displays
            .get(ui.get_selected_display().max(0) as usize)
            .or_else(|| self.capabilities.default_display())
            .cloned()
            .ok_or_else(|| "No display is detected.".to_string())?;
        let (source_kind, window_id, region_x, region_y, region_w, region_h, source_name) =
            match capture_mode {
                CaptureMode::Display => (0u32, 0u64, 0u32, 0u32, 0u32, 0u32, display.name.clone()),
                CaptureMode::Window => {
                    let index = ui.get_selected_window().max(0) as usize;
                    let window = self.capabilities.windows.get(index).ok_or_else(|| {
                        "Choose a window first. Press Refresh if it was just opened.".to_string()
                    })?;
                    (1u32, window.id, 0, 0, 0, 0, window.label())
                }
                CaptureMode::Region => (
                    2u32,
                    0u64,
                    ui.get_area_x().max(0) as u32,
                    ui.get_area_y().max(0) as u32,
                    ui.get_area_width().max(16) as u32,
                    ui.get_area_height().max(16) as u32,
                    format!("{} area", display.name),
                ),
            };
        let typed_value = ui.get_output_directory();
        let typed = typed_value.trim();
        let directory = if typed.is_empty() {
            expand_path(&self.settings.output.directory)
        } else {
            expand_path(typed)
        };
        std::fs::create_dir_all(&directory)
            .map_err(|error| format!("The output folder could not be created: {error}"))?;
        let stamp = Local::now().format("%Y-%m-%d %H-%M-%S");
        let stem = format!("{} {stamp}", sanitize_file_component(&source_name));
        let path = unique_png_path(&directory, &stem);
        legend_platform_macos::take_screenshot(
            &path,
            display.id,
            source_kind,
            window_id,
            region_x,
            region_y,
            region_w,
            region_h,
            ui.get_include_cursor(),
        )
        .map_err(|error| format!("The screenshot could not be saved: {error}"))?;
        self.last_screenshot = Some(path.clone());
        let name = path
            .file_name()
            .and_then(|value| value.to_str())
            .unwrap_or("Screenshot.png");
        ui.set_screenshot_note(format!("Saved {name}.").into());
        ui.set_has_screenshot(true);
        ui.set_error_text("".into());
        ui.set_notice_text("Screenshot saved.".into());
        ui.set_storage_text(self.storage_text(ui).into());
        Ok(())
    }

    /// Show the most recent screenshot in Finder.
    pub fn reveal_screenshot(&self, ui: &MainWindow) {
        let Some(path) = self.last_screenshot.as_ref() else {
            ui.set_error_text("No screenshot has been saved yet.".into());
            return;
        };
        if !path.exists() {
            ui.set_error_text(
                format!("The screenshot no longer exists at {}.", path.display()).into(),
            );
            return;
        }
        if let Err(error) = Command::new("open").arg("-R").arg(path).spawn() {
            ui.set_error_text(format!("Finder could not show the screenshot: {error}").into());
        }
    }

    /// Put a plain-text system and app report on the clipboard. Never includes
    /// stream keys or recording contents.
    pub fn copy_diagnostics(&mut self, ui: &MainWindow) {
        let os = Command::new("sw_vers")
            .arg("-productVersion")
            .output()
            .ok()
            .filter(|output| output.status.success())
            .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string())
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| "unknown".into());
        let model = Command::new("sysctl")
            .args(["-n", "machdep.cpu.brand_string"])
            .output()
            .ok()
            .filter(|output| output.status.success())
            .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string())
            .filter(|value| !value.is_empty())
            .or_else(|| {
                Command::new("sysctl")
                    .args(["-n", "hw.model"])
                    .output()
                    .ok()
                    .filter(|output| output.status.success())
                    .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string())
                    .filter(|value| !value.is_empty())
            })
            .unwrap_or_else(|| "unknown".into());
        let cores = std::thread::available_parallelism()
            .map(|value| value.get())
            .unwrap_or(0);
        let displays: Vec<String> = self
            .capabilities
            .displays
            .iter()
            .map(|display| format!("{} {}×{}", display.name, display.width, display.height))
            .collect();
        let codecs: Vec<String> = self
            .codecs
            .iter()
            .map(|codec| codec.label().to_string())
            .collect();
        let mode = Self::session_mode_from_index(ui.get_session_mode());
        let typed_value = ui.get_output_directory();
        let typed = typed_value.trim();
        let output_directory = if typed.is_empty() {
            expand_path(&self.settings.output.directory)
        } else {
            expand_path(typed)
        };
        let accounts: Vec<String> = SigninProvider::ALL
            .iter()
            .filter_map(|provider| {
                self.signin_accounts[provider.index() as usize]
                    .as_ref()
                    .map(|record| format!("{} ({})", provider.short_name(), record.account_name))
            })
            .collect();
        let report = format!(
            "Legend {}\nmacOS {}\nMac: {}\nCPU cores: {}\nProfile: {}\nSession mode: {}\nSource: {}\nDisplays: {}\nCodecs: {}\nLive streaming: {}\nAccounts: {}\nOutput folder: {}\nProfile file: {}",
            env!("CARGO_PKG_VERSION"),
            os,
            model,
            cores,
            self.profile_store.active_profile,
            mode.label(),
            self.source_summary(ui),
            if displays.is_empty() {
                "none".to_string()
            } else {
                displays.join("; ")
            },
            codecs.join(", "),
            if self.settings.live.enabled { "on" } else { "off" },
            if accounts.is_empty() { "none".to_string() } else { accounts.join(", ") },
            output_directory.display(),
            self.profile_path.display(),
        );
        legend_platform_macos::clipboard_set(&report);
        ui.set_notice_text(
            "Diagnostics copied to the clipboard. No stream key is included.".into(),
        );
    }

    // ------------------------------------------------------------------
    // Streaming account sign-in
    // ------------------------------------------------------------------

    /// Reads `signin.toml` again so a saved setup form or an edit made in a
    /// text editor applies without a restart.
    fn reload_signin_config(&mut self) {
        self.signin_context = SigninContext::load().map_err(|error| error.to_string());
    }

    fn context_for_signin(&self) -> Result<SigninContext, String> {
        self.signin_context.clone().map_err(|error| error.clone())
    }

    /// Values that prefill the Set up form for one provider.
    fn setup_values(provider: SigninProvider, config: Option<&SigninConfig>) -> Vec<String> {
        let (one, two, three) = match (provider, config) {
            (SigninProvider::YouTube, Some(config)) => config
                .youtube
                .as_ref()
                .map(|youtube| {
                    (
                        youtube.client_id.clone(),
                        youtube.client_secret.clone().unwrap_or_default(),
                        String::new(),
                    )
                })
                .unwrap_or_default(),
            (SigninProvider::Twitch, Some(config)) => config
                .twitch
                .as_ref()
                .map(|twitch| (twitch.client_id.clone(), String::new(), String::new()))
                .unwrap_or_default(),
            (SigninProvider::Meta, Some(config)) => config
                .meta
                .as_ref()
                .map(|meta| {
                    (
                        meta.app_id.clone(),
                        meta.app_secret.clone(),
                        meta.redirect_uri.clone(),
                    )
                })
                .unwrap_or_else(|| {
                    (
                        String::new(),
                        String::new(),
                        legend_signin::DEFAULT_META_REDIRECT.to_string(),
                    )
                }),
            (SigninProvider::TikTok, Some(config)) => config
                .tiktok
                .as_ref()
                .map(|tiktok| {
                    (
                        tiktok.client_key.clone(),
                        tiktok.client_secret.clone(),
                        tiktok.redirect_uri.clone(),
                    )
                })
                .unwrap_or_default(),
            _ => (String::new(), String::new(), String::new()),
        };
        vec![one, two, three]
    }

    /// Push the saved sign-in state and any running flow status to Settings.
    fn refresh_signin_ui(&self, ui: &MainWindow) {
        let busy_provider = self.signin_pending.as_ref().map(|pending| pending.provider);
        let config = self
            .signin_context
            .as_ref()
            .ok()
            .map(|context| &context.config);
        for provider in SigninProvider::ALL {
            let index = provider.index() as usize;
            let connected = self.signin_accounts[index].is_some();
            let busy = busy_provider == Some(provider);
            let configured = config.is_some_and(|config| config.configured(provider));
            let detail = if busy {
                if self.signin_status.is_empty() {
                    format!("Waiting for {} sign-in.", provider.short_name())
                } else {
                    self.signin_status.clone()
                }
            } else if !self.signin_messages[index].is_empty() {
                self.signin_messages[index].clone()
            } else if let Some(record) = &self.signin_accounts[index] {
                Self::account_detail(provider, record)
            } else if self.signin_context.is_err() {
                "Sign-in settings need a fix. Click Set up to see the problem.".to_string()
            } else {
                match config.and_then(|config| config.setup_hint(provider)) {
                    Some(hint) => hint,
                    None => "Not signed in.".to_string(),
                }
            };
            let detail: SharedString = detail.into();
            match provider {
                SigninProvider::YouTube => {
                    ui.set_signin_youtube_detail(detail);
                    ui.set_signin_youtube_connected(connected);
                    ui.set_signin_youtube_busy(busy);
                    ui.set_signin_youtube_configured(configured);
                }
                SigninProvider::Twitch => {
                    ui.set_signin_twitch_detail(detail);
                    ui.set_signin_twitch_connected(connected);
                    ui.set_signin_twitch_busy(busy);
                    ui.set_signin_twitch_configured(configured);
                }
                SigninProvider::Meta => {
                    ui.set_signin_meta_detail(detail);
                    ui.set_signin_meta_connected(connected);
                    ui.set_signin_meta_busy(busy);
                    ui.set_signin_meta_configured(configured);
                }
                SigninProvider::TikTok => {
                    ui.set_signin_tiktok_detail(detail);
                    ui.set_signin_tiktok_connected(connected);
                    ui.set_signin_tiktok_busy(busy);
                    ui.set_signin_tiktok_configured(configured);
                }
            }
        }
        let meta = self.signin_accounts[SigninProvider::Meta.index() as usize].as_ref();
        ui.set_signin_meta_target(meta.map(|record| record.meta_target().index()).unwrap_or(0));
        ui.set_signin_meta_has_instagram(meta.is_some_and(AccountRecord::has_instagram));
        let instagram_name = meta
            .and_then(|record| record.instagram_name.as_deref())
            .map(|name| format!("@{name}"))
            .unwrap_or_default();
        ui.set_signin_meta_instagram_name(instagram_name.into());
    }

    fn account_detail(provider: SigninProvider, record: &AccountRecord) -> String {
        match provider {
            SigninProvider::YouTube | SigninProvider::Twitch => format!(
                "Signed in as {}. Stream key saved in the Keychain.",
                record.account_name
            ),
            SigninProvider::Meta => {
                if record.has_instagram() {
                    match record.instagram_name.as_deref() {
                        Some(name) => format!(
                            "Signed in as {}. Instagram linked (@{name}).",
                            record.account_name
                        ),
                        None => format!("Signed in as {}. Instagram linked.", record.account_name),
                    }
                } else {
                    format!(
                        "Signed in as {}. No linked Instagram account.",
                        record.account_name
                    )
                }
            }
            SigninProvider::TikTok => format!(
                "Signed in as {}. TikTok does not give stream keys. Copy your key from TikTok LIVE Center once; the Keychain saves it.",
                record.account_name
            ),
        }
    }

    fn persist_profile(&mut self) -> Result<(), String> {
        *self.profile_store.active_mut() = self.settings.clone();
        self.profile_store
            .save(&self.profile_path)
            .map_err(|error| format!("Settings could not be saved: {error}"))
    }

    /// Settings buttons: sign in, or cancel a running sign-in for the same
    /// provider.
    pub fn signin_requested(&mut self, ui: &MainWindow, provider_index: i32) {
        let Some(provider) = SigninProvider::from_index(provider_index) else {
            return;
        };
        if let Some(pending) = &self.signin_pending {
            if pending.provider == provider {
                pending.cancel.cancel();
                legend_platform_macos::oauth_web_cancel();
                self.signin_pending = None;
                self.signin_status.clear();
                ui.set_notice_text(format!("{} sign-in cancelled.", provider.short_name()).into());
                self.refresh_signin_ui(ui);
            } else {
                ui.set_notice_text(
                    format!(
                        "Finish or cancel the {} sign-in first.",
                        pending.provider.short_name()
                    )
                    .into(),
                );
            }
            return;
        }
        if self.is_recording() || self.is_finalizing() {
            ui.set_notice_text("Stop the session before you sign in.".into());
            return;
        }
        // Pick up edits to signin.toml, and open Set up when the provider has
        // no usable client settings yet.
        self.reload_signin_config();
        if !matches!(
            &self.signin_context,
            Ok(context) if context.config.configured(provider)
        ) {
            self.signin_setup_requested(ui, provider_index);
            return;
        }
        let context = match self.context_for_signin() {
            Ok(context) => context,
            Err(error) => {
                ui.set_notice_text(error.into());
                return;
            }
        };
        let index = provider.index() as usize;
        self.signin_messages[index].clear();
        self.signin_status.clear();
        let (sender, receiver) = std::sync::mpsc::channel::<SigninMessage>();
        let cancel = CancelFlag::new();
        let status_sender = sender.clone();
        let thread_cancel = cancel.clone();
        std::thread::spawn(move || {
            let auth_ui = DesktopAuthUi;
            let mut on_status = |text: String| {
                let _ = status_sender.send(SigninMessage::Status(text));
            };
            let result = legend_signin::sign_in(
                provider,
                &context,
                &auth_ui,
                &thread_cancel,
                &mut on_status,
            );
            let _ = sender.send(SigninMessage::Done(Box::new(
                result.map_err(|error| error.to_string()),
            )));
        });
        self.signin_pending = Some(PendingSignIn {
            provider,
            receiver,
            cancel,
        });
        self.refresh_signin_ui(ui);
    }

    /// Opens the in-app Set up form for one provider, prefilled from
    /// signin.toml when the provider is already configured.
    pub fn signin_setup_requested(&mut self, ui: &MainWindow, provider_index: i32) {
        let Some(provider) = SigninProvider::from_index(provider_index) else {
            return;
        };
        if self.is_recording() || self.is_finalizing() {
            ui.set_notice_text("Stop the session before you change sign-in settings.".into());
            return;
        }
        if let Some(pending) = &self.signin_pending {
            ui.set_notice_text(
                format!(
                    "Finish or cancel the {} sign-in first.",
                    pending.provider.short_name()
                )
                .into(),
            );
            return;
        }
        self.reload_signin_config();
        let config = self
            .signin_context
            .as_ref()
            .ok()
            .map(|context| &context.config);
        let values = Self::setup_values(provider, config);
        let fields = provider.setup_fields();
        ui.set_signin_setup_provider(provider.index());
        ui.set_signin_setup_title(format!("Set up {}", provider.label()).into());
        ui.set_signin_setup_steps(provider.setup_steps().into());
        let message: SharedString = match &self.signin_context {
            Ok(_) => SharedString::new(),
            Err(error) => error.clone().into(),
        };
        ui.set_signin_setup_message(message);
        ui.set_signin_setup_field_count(fields.len() as i32);
        ui.set_signin_setup_labels(Self::string_model(
            fields.iter().map(|field| field.label.to_string()).collect(),
        ));
        ui.set_signin_setup_placeholders(Self::string_model(
            fields
                .iter()
                .map(|field| field.placeholder.to_string())
                .collect(),
        ));
        ui.set_signin_setup_secret(Self::bool_model(
            fields.iter().map(|field| field.secret).collect(),
        ));
        ui.set_signin_setup_has_secret(fields.iter().any(|field| field.secret));
        ui.set_signin_setup_show_secrets(false);
        ui.set_signin_setup_value_1(values.first().cloned().unwrap_or_default().into());
        ui.set_signin_setup_value_2(values.get(1).cloned().unwrap_or_default().into());
        ui.set_signin_setup_value_3(values.get(2).cloned().unwrap_or_default().into());
        self.signin_setup = Some(provider);
    }

    /// Closes the Set up form without saving.
    pub fn signin_setup_cancelled(&mut self, ui: &MainWindow) {
        self.signin_setup = None;
        ui.set_signin_setup_provider(-1);
        ui.set_signin_setup_message(SharedString::new());
        self.refresh_signin_ui(ui);
    }

    /// Validates the Set up form, writes signin.toml, and reloads the config.
    pub fn signin_setup_saved(&mut self, ui: &MainWindow) {
        let Some(provider) = self.signin_setup else {
            return;
        };
        let values = [
            ui.get_signin_setup_value_1().trim().to_string(),
            ui.get_signin_setup_value_2().trim().to_string(),
            ui.get_signin_setup_value_3().trim().to_string(),
        ];
        let count = provider.setup_fields().len().min(values.len());
        let cleaned = match legend_signin::save_setup(provider, &values[..count]) {
            Ok(cleaned) => cleaned,
            Err(message) => {
                ui.set_signin_setup_message(message.into());
                return;
            }
        };
        let warnings = legend_signin::setup_warnings(provider, &cleaned);
        self.signin_setup = None;
        ui.set_signin_setup_provider(-1);
        ui.set_signin_setup_message(SharedString::new());
        self.reload_signin_config();
        let index = provider.index() as usize;
        let mut message = match &self.signin_context {
            Ok(_) => format!("{} sign-in is ready. Click Sign in.", provider.short_name()),
            Err(error) => format!("Saved, but the sign-in settings still have a problem. {error}"),
        };
        for warning in warnings {
            message.push(' ');
            message.push_str(&warning);
        }
        ui.set_notice_text(message.clone().into());
        self.signin_messages[index] = message;
        self.refresh_signin_ui(ui);
    }

    /// Opens the provider's developer page in the default browser.
    pub fn signin_setup_open_url(&mut self, ui: &MainWindow, provider_index: i32) {
        let Some(provider) = SigninProvider::from_index(provider_index) else {
            return;
        };
        match Command::new("/usr/bin/open")
            .arg(provider.setup_url())
            .spawn()
        {
            Ok(_) => ui.set_notice_text(
                format!(
                    "Opened the {} developer page in your browser.",
                    provider.short_name()
                )
                .into(),
            ),
            Err(error) => ui.set_signin_setup_message(
                format!("The browser could not be opened: {error}").into(),
            ),
        }
    }

    /// Settings buttons: remove a saved sign-in and the key it supplied.
    pub fn signout_requested(&mut self, ui: &MainWindow, provider_index: i32) {
        let Some(provider) = SigninProvider::from_index(provider_index) else {
            return;
        };
        if self.is_recording() || self.is_finalizing() {
            ui.set_notice_text("Stop the session before you sign out.".into());
            return;
        }
        let index = provider.index() as usize;
        if self.signin_accounts[index].is_none() {
            self.refresh_signin_ui(ui);
            return;
        }
        // Remove the live key only when this provider supplied it. A key the
        // user pasted for TikTok or Custom stays in the Keychain.
        if matches!(
            provider,
            SigninProvider::YouTube | SigninProvider::Twitch | SigninProvider::Meta
        ) && legend_signin::provider_for_server(&self.settings.live.server_url) == Some(provider)
        {
            let live_account = live_keychain_account(&self.profile_store.active_profile);
            let _ = legend_platform_macos::keychain_delete(LIVE_KEYCHAIN_SERVICE, &live_account);
            ui.set_live_key_note("Stream key removed. Sign in or enter a key to go live.".into());
        }
        let account = signin_keychain_account(provider, &self.profile_store.active_profile);
        let notice = match legend_platform_macos::keychain_delete(SIGNIN_KEYCHAIN_SERVICE, &account)
        {
            Ok(()) => format!("Signed out of {}.", provider.label()),
            Err(error) => format!(
                "The {} sign-in could not be removed: {error}",
                provider.short_name()
            ),
        };
        self.signin_accounts[index] = None;
        self.signin_messages[index].clear();
        if provider == SigninProvider::Meta {
            if let Some((_, cancel)) = self.instagram_start.take() {
                cancel.cancel();
            }
            self.meta_live = None;
        }
        ui.set_notice_text(notice.into());
        self.refresh_signin_ui(ui);
        self.refresh_preflight(ui);
    }

    /// Pick Facebook or a linked Instagram account as the Meta destination.
    pub fn meta_target_changed(&mut self, ui: &MainWindow, target_index: i32) {
        let Some(target) = MetaTarget::from_index(target_index) else {
            return;
        };
        if self.is_recording() || self.is_finalizing() {
            self.refresh_signin_ui(ui);
            return;
        }
        let index = SigninProvider::Meta.index() as usize;
        let Some(mut record) = self.signin_accounts[index].clone() else {
            self.refresh_signin_ui(ui);
            return;
        };
        if target == MetaTarget::Instagram && !record.has_instagram() {
            self.refresh_signin_ui(ui);
            return;
        }
        record.meta_target = Some(target);
        if let Ok(text) = record.to_json() {
            let account =
                signin_keychain_account(SigninProvider::Meta, &self.profile_store.active_profile);
            if let Err(error) =
                legend_platform_macos::keychain_set(SIGNIN_KEYCHAIN_SERVICE, &account, &text)
            {
                ui.set_notice_text(
                    format!("The Facebook sign-in could not be saved: {error}").into(),
                );
                self.refresh_signin_ui(ui);
                return;
            }
        }
        self.signin_accounts[index] = Some(record);
        self.settings.live.server_url = target.server_url().to_string();
        self.settings.live.enabled = true;
        ui.set_live_server_url(target.server_url().to_string().into());
        ui.set_live_service(Self::live_service_index(target.server_url()));
        ui.set_live_enabled(true);
        // The other destination's key does not work here. A new key is made
        // when you go live.
        let live_account = live_keychain_account(&self.profile_store.active_profile);
        let _ = legend_platform_macos::keychain_delete(LIVE_KEYCHAIN_SERVICE, &live_account);
        ui.set_live_key_note("A new stream key is made when you go live.".into());
        let mut message = format!("Live destination set to {}.", target.label());
        if let Err(error) = self.persist_profile() {
            message = format!("{message} {error}");
        }
        self.signin_messages[index] = message.clone();
        ui.set_notice_text(message.into());
        self.refresh_signin_ui(ui);
        self.refresh_preflight(ui);
    }

    fn poll_signin(&mut self, ui: &MainWindow) {
        self.poll_instagram_start(ui);
        let Some(pending) = self.signin_pending.take() else {
            return;
        };
        let mut keep = true;
        let mut done: Option<Result<SignInSuccess, String>> = None;
        let mut status_changed = false;
        loop {
            match pending.receiver.try_recv() {
                Ok(SigninMessage::Status(text)) => {
                    if self.signin_status != text {
                        self.signin_status = text;
                        status_changed = true;
                    }
                }
                Ok(SigninMessage::Done(result)) => {
                    done = Some(*result);
                    keep = false;
                    break;
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    done = Some(Err("Sign-in stopped without a result.".into()));
                    keep = false;
                    break;
                }
            }
        }
        if keep {
            self.signin_pending = Some(pending);
            if status_changed {
                self.refresh_signin_ui(ui);
            }
            return;
        }
        self.signin_status.clear();
        let provider = pending.provider;
        match done {
            Some(Ok(success)) => self.apply_sign_in(ui, provider, success),
            Some(Err(message)) => {
                let index = provider.index() as usize;
                self.signin_messages[index] = message.clone();
                ui.set_notice_text(message.into());
                self.refresh_signin_ui(ui);
            }
            None => {}
        }
    }

    fn apply_sign_in(&mut self, ui: &MainWindow, provider: SigninProvider, success: SignInSuccess) {
        let index = provider.index() as usize;
        let account_name = signin_keychain_account(provider, &self.profile_store.active_profile);
        let mut record = success.record;
        let record_text = match record.to_json() {
            Ok(text) => text,
            Err(error) => {
                let message = error.to_string();
                self.signin_messages[index] = message.clone();
                ui.set_notice_text(message.into());
                self.refresh_signin_ui(ui);
                return;
            }
        };
        let mut message = success.detail.clone();
        if let Err(error) = legend_platform_macos::keychain_set(
            SIGNIN_KEYCHAIN_SERVICE,
            &account_name,
            &record_text,
        ) {
            message = format!("The sign-in could not be saved to the macOS Keychain: {error}");
            self.signin_messages[index] = message.clone();
            ui.set_notice_text(message.into());
            self.refresh_signin_ui(ui);
            return;
        }
        if let Some(key) = success.stream_key.as_deref() {
            let live_account = live_keychain_account(&self.profile_store.active_profile);
            match legend_platform_macos::keychain_set(LIVE_KEYCHAIN_SERVICE, &live_account, key) {
                Ok(()) => {
                    ui.set_live_key_note("Stream key saved in the macOS Keychain.".into());
                }
                Err(error) => {
                    message = format!(
                        "Signed in, but the stream key could not be saved to the macOS Keychain: {error}"
                    );
                }
            }
        }
        if let Some(server) = &success.server_url {
            self.settings.live.server_url = server.clone();
            self.settings.live.enabled = true;
            ui.set_live_server_url(server.clone().into());
            ui.set_live_service(Self::live_service_index(server));
            ui.set_live_enabled(true);
            if let Err(error) = self.persist_profile() {
                message = format!("{message} {error}");
            }
        }
        // A stored Meta live id belongs to the previous broadcast.
        if provider == SigninProvider::Meta {
            record.live_media_id = None;
            record.live_media_target = None;
        }
        self.signin_accounts[index] = Some(record);
        self.signin_messages[index] = message.clone();
        ui.set_notice_text(message.into());
        self.refresh_signin_ui(ui);
        self.refresh_preflight(ui);
    }

    fn poll_instagram_start(&mut self, ui: &MainWindow) {
        let Some((receiver, cancel)) = self.instagram_start.take() else {
            return;
        };
        match receiver.try_recv() {
            Ok(Ok(())) => {
                ui.set_notice_text("Instagram live broadcast started.".into());
            }
            Ok(Err(message)) => {
                ui.set_notice_text(message.into());
            }
            Err(TryRecvError::Empty) => {
                self.instagram_start = Some((receiver, cancel));
            }
            Err(TryRecvError::Disconnected) => {}
        }
    }

    /// End the Meta live video or Instagram broadcast when a stream stops.
    fn end_active_meta_live(&mut self) {
        if let Some((_, cancel)) = self.instagram_start.take() {
            cancel.cancel();
        }
        if let Some(live) = self.meta_live.take() {
            self.end_meta_live_async(live.target, live.live_media_id);
        }
        let index = SigninProvider::Meta.index() as usize;
        if let Some(record) = self.signin_accounts[index].as_mut() {
            if record.live_media_id.is_some() || record.live_media_target.is_some() {
                record.live_media_id = None;
                record.live_media_target = None;
                if let Ok(text) = record.to_json() {
                    let account = signin_keychain_account(
                        SigninProvider::Meta,
                        &self.profile_store.active_profile,
                    );
                    let _ = legend_platform_macos::keychain_set(
                        SIGNIN_KEYCHAIN_SERVICE,
                        &account,
                        &text,
                    );
                }
            }
        }
    }

    fn abort_meta_live(&mut self, state: Option<MetaLiveState>) {
        if let Some(state) = state {
            self.end_meta_live_async(state.target, state.live_media_id);
        }
    }

    fn end_meta_live_async(&self, target: MetaTarget, live_media_id: String) {
        let Some(account) = self.signin_accounts[SigninProvider::Meta.index() as usize].clone()
        else {
            return;
        };
        let Ok(context) = self.context_for_signin() else {
            return;
        };
        std::thread::spawn(move || {
            let _ = legend_signin::end_meta_live(&context, &account, target, &live_media_id);
        });
    }

    fn live_preset_index(preset: LivePreset) -> i32 {
        LivePreset::ALL
            .iter()
            .position(|candidate| *candidate == preset)
            .unwrap_or(0) as i32
    }

    fn live_preset_from_index(index: i32) -> LivePreset {
        LivePreset::ALL
            .get(index.max(0) as usize)
            .copied()
            .unwrap_or(LivePreset::Recommended)
    }

    fn live_resolution_index(resolution: LiveResolution) -> i32 {
        LiveResolution::ALL
            .iter()
            .position(|candidate| *candidate == resolution)
            .unwrap_or(0) as i32
    }

    fn live_resolution_from_index(index: i32) -> LiveResolution {
        LiveResolution::ALL
            .get(index.max(0) as usize)
            .copied()
            .unwrap_or(LiveResolution::P720)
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
                .map(|display| format!("Entire screen, {}×{}", display.width, display.height))
                .unwrap_or_else(|| "No display detected".into()),
            CaptureMode::Window => self
                .capabilities
                .windows
                .get(ui.get_selected_window().max(0) as usize)
                .map(|window| format!("Window: {}", window.label()))
                .unwrap_or_else(|| "Choose a window to record".into()),
            CaptureMode::Region => format!(
                "Area: {}×{} at {}, {} on {}",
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

    /// Engine used for a codec: H.264 runs on the GPU when hardware H.264 is
    /// available; HEVC and AV1 run on the CPU; ProRes lets VideoToolbox pick
    /// its constant-quality ProRes encoder.
    fn encoder_preference_for(&self, codec: VideoCodec) -> HardwarePreference {
        match codec {
            VideoCodec::H264
                if self
                    .capabilities
                    .hardware_encoder_for(VideoCodec::H264)
                    .is_some() =>
            {
                HardwarePreference::HardwareOnly
            }
            VideoCodec::H264 => HardwarePreference::PreferHardware,
            VideoCodec::Hevc | VideoCodec::Av1 => HardwarePreference::SoftwareOnly,
            VideoCodec::ProRes422Lt
            | VideoCodec::ProRes422
            | VideoCodec::ProRes422Hq
            | VideoCodec::ProRes4444 => HardwarePreference::Auto,
        }
    }

    fn encoder_engine_label(&self, codec: VideoCodec) -> &'static str {
        if codec.is_prores() {
            return "";
        }
        match self.encoder_preference_for(codec) {
            HardwarePreference::HardwareOnly => "GPU",
            HardwarePreference::SoftwareOnly => "CPU",
            _ => "software",
        }
    }

    /// Codec list entry shown in the Video picker, for example "H.264 (GPU)".
    fn codec_option_label(&self, codec: VideoCodec) -> String {
        let engine = self.encoder_engine_label(codec);
        if engine.is_empty() {
            codec.label().to_string()
        } else {
            format!("{} ({})", codec.label(), engine)
        }
    }

    /// Compact codec text for the footer summary and saved card.
    fn codec_summary_label(&self, codec: VideoCodec) -> String {
        let engine = self.encoder_engine_label(codec);
        if engine.is_empty() {
            codec.label().to_string()
        } else {
            format!("{} {engine}", codec.label())
        }
    }

    /// One-line container and engine note under the Video codec picker.
    fn codec_detail(&self, codec: VideoCodec) -> String {
        if codec.is_prores() {
            format!(
                "QuickTime .mov file. {} keeps constant quality; bitrate controls do not apply.",
                codec.label()
            )
        } else {
            format!(
                "MP4 file. {}",
                match codec {
                    VideoCodec::H264 =>
                        "H.264 encodes on the GPU hardware encoder when one is present.",
                    VideoCodec::Hevc => "HEVC encodes on the CPU software encoder.",
                    _ => "This Mac reports a software encoder for this codec.",
                }
            )
        }
    }

    /// Re-read the output folder and show its newest recordings on the Output
    /// page. Missing folders simply show an empty list.
    fn refresh_recent_files(&mut self, ui: &MainWindow) {
        let typed = ui.get_output_directory().trim().to_string();
        let directory = if typed.is_empty() {
            expand_path(&self.settings.output.directory)
        } else {
            expand_path(&typed)
        };
        let recent = recent_recordings(&directory, 4);
        self.recent_files = recent.iter().map(|item| item.path.clone()).collect();
        let labels: Vec<String> = recent.into_iter().map(|item| item.label).collect();
        ui.set_recent_options(Self::string_model(labels));
    }

    /// Open one of the recent recordings shown on the Output page.
    pub fn open_recent(&self, ui: &MainWindow, index: i32) {
        let Some(path) = self.recent_files.get(index.max(0) as usize) else {
            ui.set_error_text("That recording is no longer in the folder.".into());
            return;
        };
        if !path.exists() {
            ui.set_error_text(
                format!("The recording no longer exists at {}.", path.display()).into(),
            );
            return;
        }
        if let Err(error) = Command::new("open").arg(path).spawn() {
            ui.set_error_text(format!("The recording could not be opened: {error}").into());
        }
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
            return format!("{} (separate AAC track)", microphone.name);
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
            return format!("Local only, {}.", self.capabilities.capture_backend);
        }
        format!("Ready. Local only, {}.", self.capabilities.capture_backend)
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
            .map(|plan| self.codec_summary_label(plan.codec))
            .unwrap_or_else(|| "—".into());
        format!(
            "{:.1}s, {}, {}, {}, {}",
            status.duration_ms as f64 / 1000.0,
            source,
            dimensions,
            codec,
            format_bytes(status.file_bytes)
        )
    }

    fn codecs_for(capabilities: &CapabilitySnapshot) -> Vec<VideoCodec> {
        let mut codecs = Vec::new();
        for codec in VideoCodec::ALL {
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

    fn bool_model(values: Vec<bool>) -> ModelRc<bool> {
        ModelRc::new(VecModel::from(values))
    }
}

struct RecentRecording {
    path: PathBuf,
    label: String,
}

/// Newest MP4 and MOV files in the output folder. Used by the Output page; a
/// missing folder, unreadable entries, and other file types are skipped.
fn recent_recordings(directory: &Path, limit: usize) -> Vec<RecentRecording> {
    let Ok(entries) = std::fs::read_dir(directory) else {
        return Vec::new();
    };
    let mut files: Vec<(SystemTime, PathBuf, u64)> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let extension = path
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if extension != "mp4" && extension != "mov" {
            continue;
        }
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        let modified = metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH);
        files.push((modified, path, metadata.len()));
    }
    files.sort_by(|left, right| right.0.cmp(&left.0).then_with(|| left.1.cmp(&right.1)));
    files.truncate(limit);
    files
        .into_iter()
        .map(|(modified, path, bytes)| {
            let name = path
                .file_name()
                .and_then(|value| value.to_str())
                .unwrap_or("Recording")
                .to_string();
            let stamp: chrono::DateTime<Local> = modified.into();
            RecentRecording {
                path,
                label: format!(
                    "{}, {}, {}",
                    name,
                    format_bytes(bytes),
                    stamp.format("%b %-d %H:%M")
                ),
            }
        })
        .collect()
}

fn format_live_status(status: &LiveStatus) -> String {
    let destination = status.destination.as_deref().unwrap_or("the live server");
    match status.state {
        LiveState::Connecting => format!("Live: connecting to {destination}…"),
        LiveState::Publishing => {
            let bitrate = if status.bitrate_kbps > 0 {
                format!(", {:.1} Mbps", status.bitrate_kbps as f64 / 1000.0)
            } else {
                String::new()
            };
            let fps = if status.fps_cap > 0 && status.fps_cap < status.configured_fps {
                let gpu = if status.system_gpu_percent > 0 {
                    format!(", {}% GPU", status.system_gpu_percent)
                } else {
                    String::new()
                };
                format!(
                    ", auto {} FPS (Mac {}% CPU{})",
                    status.fps_cap, status.system_busy_percent, gpu
                )
            } else {
                String::new()
            };
            format!(
                "LIVE{}{}. {} video frames, {} audio frames, {:.1} MB sent, {} reconnects, {} dropped video",
                bitrate,
                fps,
                status.frames_sent,
                status.audio_frames_sent,
                status.bytes_sent as f64 / 1_000_000.0,
                status.reconnects,
                status.dropped_video
            )
        }
        LiveState::Reconnecting => format!(
            "Live: reconnecting to {destination}… {} reconnects so far",
            status.reconnects
        ),
        LiveState::Failed => format!(
            "Live: failed — {}",
            status
                .message
                .as_deref()
                .or(status.last_error.as_deref())
                .unwrap_or("the stream stopped")
        ),
        LiveState::Idle | LiveState::Stopped => format!("Live: {}", status.state.label()),
    }
}

/// Make a source label safe for a file name: drop path separators, control
/// characters, and surrounding dots, and cap the length.
fn sanitize_file_component(input: &str) -> String {
    let cleaned: String = input
        .chars()
        .map(|ch| {
            if ch.is_control() || matches!(ch, '/' | ':' | '\\') {
                ' '
            } else {
                ch
            }
        })
        .collect();
    let trimmed = cleaned.trim().trim_matches('.').trim();
    if trimmed.is_empty() {
        "Screenshot".into()
    } else {
        trimmed.chars().take(80).collect()
    }
}

/// Pick a PNG path that does not overwrite an existing screenshot.
fn unique_png_path(directory: &Path, stem: &str) -> PathBuf {
    let candidate = directory.join(format!("{stem}.png"));
    if !candidate.exists() {
        return candidate;
    }
    for suffix in 2..=999 {
        let candidate = directory.join(format!("{stem} ({suffix}).png"));
        if !candidate.exists() {
            return candidate;
        }
    }
    directory.join(format!("{stem} {}.png", Local::now().timestamp_millis()))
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
    } else if bytes >= 1_000_000 {
        format!("{:.1} MB", bytes as f64 / 1_000_000.0)
    } else {
        format!("{} KB", (bytes as f64 / 1_000.0).round() as u64)
    }
}

#[cfg(test)]
mod tests {
    use super::{format_bytes, recent_recordings};
    use std::fs;
    use std::thread::sleep;
    use std::time::Duration;

    #[test]
    fn byte_labels_use_kb_mb_and_gb() {
        assert_eq!(format_bytes(0), "0 KB");
        assert_eq!(format_bytes(223_017), "223 KB");
        assert_eq!(format_bytes(7_877_062), "7.9 MB");
        assert_eq!(format_bytes(2_500_000_000), "2.50 GB");
    }

    #[test]
    fn recent_recordings_are_newest_first_and_skip_other_files() {
        let directory = std::env::temp_dir().join(format!(
            "legend-recent-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&directory).unwrap();
        fs::write(directory.join("notes.txt"), b"ignore").unwrap();
        fs::write(directory.join("first.mp4"), vec![0u8; 10]).unwrap();
        sleep(Duration::from_millis(25));
        fs::write(directory.join("second.mov"), vec![0u8; 20]).unwrap();
        sleep(Duration::from_millis(25));
        fs::write(directory.join("third.MP4"), vec![0u8; 30]).unwrap();

        let recent = recent_recordings(&directory, 2);
        assert_eq!(recent.len(), 2);
        assert!(recent[0].label.starts_with("third.MP4, "));
        assert!(recent[1].label.starts_with("second.mov, "));
        assert!(recent.iter().all(|item| item.path.exists()));

        let _ = fs::remove_dir_all(&directory);
        assert!(
            recent_recordings(std::path::Path::new("/nonexistent/legend-folder"), 4).is_empty()
        );
    }
}
