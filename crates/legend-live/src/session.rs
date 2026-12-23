//! Live publishing session: one worker owns the network connection, a bounded
//! media queue, and the reconnect policy.
//!
//! Only the worker thread ever holds an [`RtmpPublisher`]. A reconnect drops
//! the old publisher before it creates a new one, so two publish sessions for
//! the same output can never overlap. Every connection attempt gets a new
//! generation number.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, TryRecvError};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use legend_sysguard::LoadSampler;

use crate::destination::StreamDestination;
use crate::flv;
use crate::queue::{MediaQueue, QueueLimits};
use crate::rtmp::{RtmpError, RtmpPublisher, RtmpTimeouts};
use crate::tap::{EncodedKind, EncodedSample, StreamTap};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LiveState {
    Idle,
    Connecting,
    Publishing,
    Reconnecting,
    Stopped,
    Failed,
}

impl LiveState {
    pub fn is_active(self) -> bool {
        matches!(
            self,
            LiveState::Connecting | LiveState::Publishing | LiveState::Reconnecting
        )
    }

    pub fn label(self) -> &'static str {
        match self {
            LiveState::Idle => "Idle",
            LiveState::Connecting => "Connecting",
            LiveState::Publishing => "Live",
            LiveState::Reconnecting => "Reconnecting",
            LiveState::Stopped => "Stopped",
            LiveState::Failed => "Failed",
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct ReconnectPolicy {
    pub base_delay: Duration,
    pub max_delay: Duration,
    pub factor: f64,
    pub jitter: f64,
    /// Maximum number of consecutive connection attempts after a failure.
    pub max_attempts: u32,
    /// Minimum wait before the first reconnect after a publish session was
    /// live. Platforms such as YouTube, Instagram, and TikTok can keep the old
    /// session open briefly and reject an immediate reconnect as a duplicate.
    pub after_publish_delay: Duration,
}

impl Default for ReconnectPolicy {
    fn default() -> Self {
        Self {
            base_delay: Duration::from_millis(500),
            max_delay: Duration::from_secs(15),
            factor: 2.0,
            jitter: 0.2,
            max_attempts: 8,
            after_publish_delay: Duration::from_secs(2),
        }
    }
}

impl ReconnectPolicy {
    /// Exponential backoff with bounded jitter. `attempt` starts at zero.
    pub fn delay(&self, attempt: u32, seed: u64) -> Duration {
        let exponent = attempt.min(30) as i32;
        let base = self.base_delay.as_secs_f64() * self.factor.powi(exponent);
        let capped = base.min(self.max_delay.as_secs_f64()).max(0.0);
        let jitter = self.jitter.clamp(0.0, 1.0);
        let unit = (seed % 10_000) as f64 / 10_000.0;
        let scale = 1.0 + (unit * 2.0 - 1.0) * jitter;
        Duration::from_secs_f64((capped * scale).max(0.0))
    }

    /// Backoff delay for one reconnect attempt. The first reconnect after a
    /// live connection gets a minimum wait so the platform can release the old
    /// publish session before Legend sends the stream key again.
    pub fn reconnect_delay(&self, attempt: u32, seed: u64, after_publish: bool) -> Duration {
        let delay = self.delay(attempt, seed);
        if after_publish && attempt == 0 {
            delay.max(self.after_publish_delay)
        } else {
            delay
        }
    }
}

/// Bounds for adaptive live video bitrate. `initial_bps` is the target chosen
/// by the live preset or manual bitrate; the stream lowers itself toward
/// `min_bps` when the network falls behind and climbs back up to `max_bps`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AdaptiveBitrateConfig {
    pub initial_bps: u32,
    pub min_bps: u32,
    pub max_bps: u32,
}

/// System-load balancing bounds for live video. When the Mac is busy or the
/// live path falls behind, the session lowers the live encoder frame-rate cap
/// toward `min_fps` and restores it after the Mac stays calm. The MP4 encoder
/// keeps the recording settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LoadBalanceConfig {
    pub fps_cap: u32,
    pub min_fps: u32,
}

/// Native encoder controls shared with the live worker. The request keyframe
/// callback is always present; bitrate and frame-rate setters enable adaptive
/// behavior only when the encoder can honor them.
pub struct LiveEncoderControl {
    pub request_keyframe: Box<dyn Fn() + Send>,
    pub set_bitrate: Option<Box<dyn Fn(u32) + Send>>,
    pub set_fps_cap: Option<Box<dyn Fn(u32) + Send>>,
}

/// Adaptive bitrate controller with additive-increase / multiplicative-
/// decrease steps and cooldowns. The encoder receives each new bitrate through
/// a control callback; the MP4 encoder is never touched.
pub struct AdaptiveBitrate {
    min_bps: u32,
    max_bps: u32,
    current_bps: u32,
    last_adjust: Instant,
}

impl AdaptiveBitrate {
    pub fn new(config: AdaptiveBitrateConfig, now: Instant) -> Self {
        let min_bps = config.min_bps.max(100_000);
        let max_bps = config.max_bps.max(min_bps);
        let current_bps = config.initial_bps.clamp(min_bps, max_bps);
        Self {
            min_bps,
            max_bps,
            current_bps,
            last_adjust: now,
        }
    }

    pub fn current_bps(&self) -> u32 {
        self.current_bps
    }

    /// Feed a congestion observation. Returns the new bitrate when it changed.
    /// Congestion lowers the rate by 25% at most once every 2 seconds. A
    /// healthy connection raises it by 12.5% at most once every 10 seconds.
    pub fn observe(&mut self, now: Instant, congested: bool) -> Option<u32> {
        let since_adjust = now.saturating_duration_since(self.last_adjust);
        if congested {
            if since_adjust < Duration::from_secs(2) {
                return None;
            }
            let stepped = ((self.current_bps as u64 * 3 / 4) as u32 / 50_000) * 50_000;
            let next = stepped.max(self.min_bps).min(self.current_bps);
            if next < self.current_bps {
                self.current_bps = next;
                self.last_adjust = now;
                return Some(next);
            }
        } else if self.current_bps < self.max_bps && since_adjust >= Duration::from_secs(10) {
            let stepped = ((self.current_bps as u64 * 9 / 8) as u32 / 50_000) * 50_000;
            let next = stepped.min(self.max_bps);
            if next > self.current_bps {
                self.current_bps = next;
                self.last_adjust = now;
                return Some(next);
            }
        }
        None
    }
}

/// Thresholds for the live load governor. The busy fraction comes from local
/// kernel CPU tick counters (0.0 idle, 1.0 fully busy).
const LOAD_OVERLOAD: f32 = 0.80;
const LOAD_CALM: f32 = 0.60;
const LOAD_OVERLOAD_HOLD: Duration = Duration::from_millis(1_000);
const LOAD_CALM_HOLD: Duration = Duration::from_secs(8);
const LOAD_MIN_INTERVAL: Duration = Duration::from_millis(1_500);

/// Keeps live encoding polite on a busy Mac. Overload (high CPU, dropped live
/// video, or a stalled send) lowers the live encoder frame-rate cap; calm
/// stretches raise it slowly. The MP4 never changes.
pub struct LoadGovernor {
    configured_fps: u32,
    min_fps: u32,
    current_fps: u32,
    overload_since: Option<Instant>,
    calm_since: Option<Instant>,
    last_change: Instant,
}

impl LoadGovernor {
    pub fn new(config: LoadBalanceConfig, now: Instant) -> Self {
        let configured_fps = config.fps_cap.clamp(5, 60);
        let min_fps = config.min_fps.clamp(5, configured_fps);
        Self {
            configured_fps,
            min_fps,
            current_fps: configured_fps,
            overload_since: None,
            calm_since: None,
            last_change: now,
        }
    }

    pub fn configured_fps(&self) -> u32 {
        self.configured_fps
    }

    pub fn min_fps(&self) -> u32 {
        self.min_fps
    }

    pub fn current_fps(&self) -> u32 {
        self.current_fps
    }

    /// Feed one observation. `busy` is the local CPU busy fraction when the
    /// platform provides it; `congested` means the live path dropped video or
    /// stalled since the previous observation. Returns the new frame-rate cap
    /// when it changed.
    pub fn observe(&mut self, now: Instant, busy: Option<f32>, congested: bool) -> Option<u32> {
        let overloaded = congested || busy.is_some_and(|value| value >= LOAD_OVERLOAD);
        if overloaded {
            self.calm_since = None;
            let since = *self.overload_since.get_or_insert(now);
            if self.current_fps > self.min_fps
                && now.saturating_duration_since(since) >= LOAD_OVERLOAD_HOLD
                && now.saturating_duration_since(self.last_change) >= LOAD_MIN_INTERVAL
            {
                let stepped = ((self.current_fps as f64 * 0.8).round() as u32)
                    .max(self.min_fps)
                    .min(self.current_fps.saturating_sub(1));
                self.current_fps = stepped;
                self.last_change = now;
                self.overload_since = None;
                return Some(stepped);
            }
            return None;
        }

        self.overload_since = None;
        if self.current_fps >= self.configured_fps {
            self.calm_since = None;
            return None;
        }
        if busy.is_some_and(|value| value > LOAD_CALM) {
            self.calm_since = None;
            return None;
        }
        let since = *self.calm_since.get_or_insert(now);
        if now.saturating_duration_since(since) >= LOAD_CALM_HOLD
            && now.saturating_duration_since(self.last_change) >= LOAD_CALM_HOLD
        {
            let stepped = ((self.current_fps as f64 * 1.25).round() as u32)
                .max(self.current_fps.saturating_add(1))
                .min(self.configured_fps);
            self.current_fps = stepped;
            self.last_change = now;
            self.calm_since = None;
            return Some(stepped);
        }
        None
    }
}

#[derive(Clone, Debug)]
pub struct LiveConfig {
    pub destination: StreamDestination,
    pub reconnect: ReconnectPolicy,
    pub queue: QueueLimits,
    pub timeouts: RtmpTimeouts,
    /// Enable adaptive live video bitrate when the session has a bitrate
    /// control callback.
    pub adaptive_bitrate: Option<AdaptiveBitrateConfig>,
    /// Enable live frame-rate load balancing when the session has an FPS setter.
    pub load_balance: Option<LoadBalanceConfig>,
}

impl LiveConfig {
    pub fn new(destination: StreamDestination) -> Self {
        Self {
            destination,
            reconnect: ReconnectPolicy::default(),
            queue: QueueLimits::default(),
            timeouts: RtmpTimeouts::default(),
            adaptive_bitrate: None,
            load_balance: None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct LiveStatus {
    pub state: LiveState,
    pub message: Option<String>,
    pub destination: Option<String>,
    pub generation: u64,
    pub connections: u64,
    pub reconnects: u64,
    pub frames_sent: u64,
    pub audio_frames_sent: u64,
    pub bytes_sent: u64,
    pub dropped_video: u64,
    pub dropped_audio: u64,
    pub dropped_source: u64,
    pub queue_bytes: usize,
    pub queue_units: usize,
    /// Current live video bitrate in kbps when adaptive bitrate is active.
    /// Zero means adaptive bitrate is off or unavailable.
    pub bitrate_kbps: u32,
    /// Number of adaptive bitrate changes made during this session.
    pub bitrate_changes: u64,
    /// Current live encoder frame-rate cap. Zero means load balancing is off.
    pub fps_cap: u32,
    /// Frame-rate cap chosen by the preset or the user, before load balancing.
    pub configured_fps: u32,
    /// Number of live frame-rate cap changes made during this session.
    pub fps_changes: u64,
    /// Local CPU busy percentage from the latest load sample (0 when unknown).
    pub system_busy_percent: u32,
    /// Local GPU busy percentage from the latest load sample (0 when unknown).
    pub system_gpu_percent: u32,
    pub last_error: Option<String>,
}

impl Default for LiveStatus {
    fn default() -> Self {
        Self {
            state: LiveState::Idle,
            message: None,
            destination: None,
            generation: 0,
            connections: 0,
            reconnects: 0,
            frames_sent: 0,
            audio_frames_sent: 0,
            bytes_sent: 0,
            dropped_video: 0,
            dropped_audio: 0,
            dropped_source: 0,
            queue_bytes: 0,
            queue_units: 0,
            bitrate_kbps: 0,
            bitrate_changes: 0,
            fps_cap: 0,
            configured_fps: 0,
            fps_changes: 0,
            system_busy_percent: 0,
            system_gpu_percent: 0,
            last_error: None,
        }
    }
}

impl LiveStatus {
    pub fn is_finished(&self) -> bool {
        matches!(self.state, LiveState::Stopped | LiveState::Failed)
    }
}

struct Shared {
    status: LiveStatus,
    stop: bool,
}

type SharedHandle = Arc<(Mutex<Shared>, Condvar)>;

fn lock_status(shared: &SharedHandle) -> std::sync::MutexGuard<'_, Shared> {
    shared
        .0
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn update_status(shared: &SharedHandle, change: impl FnOnce(&mut LiveStatus)) {
    let mut guard = lock_status(shared);
    change(&mut guard.status);
}

/// Block for `duration`, waking early when stop is requested. Returns true when
/// the session must stop.
fn wait_for_stop(shared: &SharedHandle, duration: Duration) -> bool {
    let guard = lock_status(shared);
    if guard.stop {
        return true;
    }
    let (guard, _) = shared
        .1
        .wait_timeout_while(guard, duration, |state| !state.stop)
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    guard.stop
}

pub struct LiveSession {
    shared: SharedHandle,
    /// Lock-free mirror of `Shared.stop` for the worker hot loop.
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl LiveSession {
    pub fn start(
        config: LiveConfig,
        tap: Arc<StreamTap>,
        frames: Receiver<EncodedSample>,
        request_keyframe: Box<dyn Fn() + Send>,
    ) -> Self {
        Self::start_with_control(
            config,
            tap,
            frames,
            LiveEncoderControl {
                request_keyframe,
                set_bitrate: None,
                set_fps_cap: None,
            },
        )
    }

    /// Start a live session with an optional live encoder bitrate setter.
    /// Adaptive bitrate is enabled only when the config has bounds and this
    /// callback; sessions without it keep the configured encoder bitrate.
    pub fn start_with_bitrate(
        config: LiveConfig,
        tap: Arc<StreamTap>,
        frames: Receiver<EncodedSample>,
        request_keyframe: Box<dyn Fn() + Send>,
        set_bitrate: Option<Box<dyn Fn(u32) + Send>>,
    ) -> Self {
        Self::start_with_control(
            config,
            tap,
            frames,
            LiveEncoderControl {
                request_keyframe,
                set_bitrate,
                set_fps_cap: None,
            },
        )
    }

    /// Start a live session with native encoder controls. Adaptive bitrate and
    /// system-load balancing are enabled only when the matching setter exists;
    /// both also respect the `adaptive_bitrate` switch in the configuration.
    pub fn start_with_control(
        mut config: LiveConfig,
        tap: Arc<StreamTap>,
        frames: Receiver<EncodedSample>,
        control: LiveEncoderControl,
    ) -> Self {
        if control.set_bitrate.is_none() || config.adaptive_bitrate.is_none() {
            config.adaptive_bitrate = None;
        }
        if config.adaptive_bitrate.is_none() || control.set_fps_cap.is_none() {
            config.load_balance = None;
        }
        let initial_bitrate_kbps = config
            .adaptive_bitrate
            .map(|adaptive| adaptive.initial_bps / 1000)
            .unwrap_or(0);
        let initial_fps_cap = config
            .load_balance
            .map(|balance| balance.fps_cap.clamp(5, 60))
            .unwrap_or(0);
        let shared: SharedHandle = Arc::new((
            Mutex::new(Shared {
                status: LiveStatus {
                    state: LiveState::Connecting,
                    message: Some("Connecting".into()),
                    destination: Some(config.destination.redacted()),
                    bitrate_kbps: initial_bitrate_kbps,
                    fps_cap: initial_fps_cap,
                    configured_fps: initial_fps_cap,
                    ..LiveStatus::default()
                },
                stop: false,
            }),
            Condvar::new(),
        ));
        let stop = Arc::new(AtomicBool::new(false));
        let worker_shared = Arc::clone(&shared);
        let worker_stop = Arc::clone(&stop);
        let thread = thread::Builder::new()
            .name("legend-live".into())
            .spawn(move || {
                run_worker(config, tap, frames, control, worker_shared, worker_stop);
            })
            .expect("could not start the live publishing thread");
        Self {
            shared,
            stop,
            thread: Some(thread),
        }
    }

    pub fn status(&self) -> LiveStatus {
        lock_status(&self.shared).status.clone()
    }

    /// Ask the worker to stop and wait for it to finish. Safe to call more
    /// than once. Waiting is bounded by the connection timeouts.
    pub fn stop(&mut self) {
        {
            let mut guard = lock_status(&self.shared);
            guard.stop = true;
        }
        self.stop.store(true, Ordering::Release);
        self.shared.1.notify_all();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for LiveSession {
    fn drop(&mut self) {
        self.stop();
    }
}

struct Connection {
    publisher: RtmpPublisher,
    base_us: Option<i64>,
    video_config_sent: bool,
    audio_config_sent: bool,
    last_keyframe_request: Option<Instant>,
    last_video_timestamp_ms: Option<u32>,
    last_audio_timestamp_ms: Option<u32>,
}

enum LoopEnd {
    Stopped,
    Disconnected(RtmpError),
}

enum Sent {
    Video,
    Audio,
    Skipped,
}

/// Feed one congestion observation to the adaptive bitrate controller and
/// send the new rate to the native encoder when it changes.
fn observe_adaptive(
    adaptive: &mut Option<AdaptiveBitrate>,
    set_bitrate: &Option<Box<dyn Fn(u32) + Send>>,
    shared: &SharedHandle,
    bitrate_changes: &mut u64,
    congested: bool,
) {
    let Some(state) = adaptive.as_mut() else {
        return;
    };
    let Some(setter) = set_bitrate.as_ref() else {
        return;
    };
    if let Some(bps) = state.observe(Instant::now(), congested) {
        setter(bps);
        *bitrate_changes += 1;
        let kbps = bps / 1000;
        let changes = *bitrate_changes;
        update_status(shared, |status| {
            status.bitrate_kbps = kbps;
            status.bitrate_changes = changes;
        });
    }
}

fn run_worker(
    config: LiveConfig,
    tap: Arc<StreamTap>,
    frames: Receiver<EncodedSample>,
    control: LiveEncoderControl,
    shared: SharedHandle,
    stop: Arc<AtomicBool>,
) {
    let mut queue = MediaQueue::new(config.queue);
    let mut video_config: Option<(Vec<u8>, Vec<u8>)> = None;
    let mut audio_config: Option<Vec<u8>> = None;
    let mut adaptive = config
        .adaptive_bitrate
        .map(|adaptive| AdaptiveBitrate::new(adaptive, Instant::now()));
    let mut governor = config
        .load_balance
        .map(|balance| LoadGovernor::new(balance, Instant::now()));
    // The GPU driver read costs a few hundred microseconds; one reading per
    // second is enough for a governor that holds overload for 1 s.
    let mut load_sampler = governor
        .as_ref()
        .map(|_| LoadSampler::with_gpu_interval(Duration::from_secs(1)));
    let mut bitrate_changes: u64 = 0;
    let mut fps_changes: u64 = 0;
    let mut last_busy_percent: u32 = 0;
    let mut last_gpu_percent: u32 = 0;
    let mut last_load_dropped_video: u64 = 0;
    let mut pending_load_congestion = false;
    let mut next_load_check = Instant::now() + Duration::from_millis(500);
    let mut last_seen_dropped_video: u64 = 0;
    let mut frames_sent: u64 = 0;
    let mut audio_frames_sent: u64 = 0;
    let mut attempts: u32 = 0;
    let mut ever_published = false;
    let mut generation: u64 = 0;
    let mut failed = false;
    let mut jitter_seed: u64 = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos() as u64)
        .unwrap_or(0x5EED_1234);

    let refresh_progress = |shared: &SharedHandle,
                            queue: &MediaQueue,
                            tap: &StreamTap,
                            publisher: Option<&RtmpPublisher>,
                            frames_sent: u64,
                            audio_frames_sent: u64| {
        update_status(shared, |status| {
            status.frames_sent = frames_sent;
            status.audio_frames_sent = audio_frames_sent;
            status.dropped_video = queue.dropped_video();
            status.dropped_audio = queue.dropped_audio();
            status.dropped_source = tap.dropped();
            status.queue_bytes = queue.bytes();
            status.queue_units = queue.len();
            if let Some(publisher) = publisher {
                status.bytes_sent = publisher.payload_bytes_sent();
            }
        });
    };

    'outer: loop {
        if stop.load(Ordering::Acquire) {
            break;
        }

        let connecting = if ever_published {
            LiveState::Reconnecting
        } else {
            LiveState::Connecting
        };
        update_status(&shared, |status| {
            status.state = connecting;
            status.message = Some(connecting.label().to_string());
        });

        let publisher = match RtmpPublisher::publish(&config.destination, config.timeouts) {
            Ok(publisher) => publisher,
            Err(error) => {
                let message = config.destination.sanitize(&error.to_string());
                // After a live session ends, platforms can keep the old
                // publisher open for a moment and reject an immediate retry
                // as a duplicate. Retry a rejection twice with a wait before
                // treating it as final. A rejected key on first connect is
                // still terminal right away.
                let duplicate_retry = error.is_terminal()
                    && ever_published
                    && matches!(&error, RtmpError::Rejected { .. })
                    && config.reconnect.max_attempts > 0
                    && attempts < 2;
                if error.is_terminal() && !duplicate_retry {
                    update_status(&shared, |status| {
                        status.state = LiveState::Failed;
                        status.message = Some(message.clone());
                        status.last_error = Some(message);
                    });
                    refresh_progress(&shared, &queue, &tap, None, frames_sent, audio_frames_sent);
                    failed = true;
                    break;
                }
                attempts += 1;
                if attempts > config.reconnect.max_attempts {
                    let text = attempt_failure_summary("connect", attempts, &message);
                    update_status(&shared, |status| {
                        status.state = LiveState::Failed;
                        status.message = Some(text.clone());
                        status.last_error = Some(message);
                    });
                    refresh_progress(&shared, &queue, &tap, None, frames_sent, audio_frames_sent);
                    failed = true;
                    break;
                }
                jitter_seed = jitter_seed
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1);
                let mut delay = config.reconnect.reconnect_delay(
                    attempts.saturating_sub(1),
                    jitter_seed,
                    ever_published && attempts == 1,
                );
                if duplicate_retry {
                    delay = delay.max(config.reconnect.after_publish_delay);
                }
                update_status(&shared, |status| {
                    status.state = if ever_published {
                        LiveState::Reconnecting
                    } else {
                        LiveState::Connecting
                    };
                    status.last_error = Some(message.clone());
                    status.message = Some(format!(
                        "{message} Retrying in {:.1}s.",
                        delay.as_secs_f64()
                    ));
                });
                refresh_progress(&shared, &queue, &tap, None, frames_sent, audio_frames_sent);
                if wait_for_stop(&shared, delay) {
                    break;
                }
                continue;
            }
        };

        generation += 1;
        attempts = 0;
        queue.require_keyframe();
        {
            let published_before = ever_published;
            ever_published = true;
            update_status(&shared, |status| {
                status.state = LiveState::Publishing;
                status.message = Some("Live".into());
                status.generation = generation;
                status.connections += 1;
                if published_before {
                    status.reconnects += 1;
                }
                status.last_error = None;
            });
        }
        refresh_progress(
            &shared,
            &queue,
            &tap,
            Some(&publisher),
            frames_sent,
            audio_frames_sent,
        );
        let mut connection = Connection {
            publisher,
            base_us: None,
            video_config_sent: false,
            audio_config_sent: false,
            last_keyframe_request: Some(Instant::now()),
            last_video_timestamp_ms: None,
            last_audio_timestamp_ms: None,
        };
        // Every new publish session starts at a random-access point.
        (control.request_keyframe)();
        let end = loop {
            if stop.load(Ordering::Acquire) {
                break LoopEnd::Stopped;
            }

            // Pull pending samples into the bounded queue.
            let mut ingest_failed = false;
            loop {
                match frames.try_recv() {
                    Ok(sample) => {
                        let changed_video =
                            ingest_sample(sample, &mut video_config, &mut audio_config, &mut queue);
                        if changed_video {
                            connection.video_config_sent = false;
                            queue.require_keyframe();
                        }
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        ingest_failed = true;
                        break;
                    }
                }
            }
            if ingest_failed {
                break LoopEnd::Stopped;
            }

            // Congestion signals: queued media spans more than half a second,
            // video had to be dropped, or one send stalled. The queue bound
            // is 1.2 seconds, so this reacts before viewers see a long delay.
            let queue_congested =
                queue.duration_us() >= 500_000 || queue.dropped_video() > last_seen_dropped_video;
            last_seen_dropped_video = queue.dropped_video();

            // Local load check. Runs at most twice a second and keeps the
            // native live encoder polite on a busy Mac: lower the live FPS
            // cap while the system is overloaded, restore it when calm. The
            // MP4 encoder is never touched.
            if let Some(gov) = governor.as_mut() {
                let now = Instant::now();
                if now >= next_load_check {
                    next_load_check = now + Duration::from_millis(500);
                    // The C probe in legend-sysguard returns CPU and GPU busy
                    // percentages. The governor yields to the higher of the
                    // two, so a GPU-bound game slows the live encoder just as
                    // a CPU-bound app does.
                    let sample = load_sampler
                        .as_mut()
                        .map(LoadSampler::sample)
                        .unwrap_or_default();
                    let busy = sample.busy_fraction();
                    let busy_percent = sample.cpu_whole().unwrap_or(0);
                    let gpu_percent = sample.gpu_whole().unwrap_or(0);
                    if busy_percent != last_busy_percent || gpu_percent != last_gpu_percent {
                        last_busy_percent = busy_percent;
                        last_gpu_percent = gpu_percent;
                        update_status(&shared, |status| {
                            status.system_busy_percent = busy_percent;
                            status.system_gpu_percent = gpu_percent;
                        });
                    }
                    let dropped_since = queue.dropped_video() > last_load_dropped_video;
                    last_load_dropped_video = queue.dropped_video();
                    let congested_for_load = pending_load_congestion || dropped_since;
                    pending_load_congestion = false;
                    if let Some(fps) = gov.observe(now, busy, congested_for_load) {
                        if let Some(setter) = control.set_fps_cap.as_ref() {
                            setter(fps);
                            fps_changes += 1;
                            let changes = fps_changes;
                            update_status(&shared, |status| {
                                status.fps_cap = fps;
                                status.fps_changes = changes;
                            });
                        }
                    }
                }
            }

            if let Some(sample) = queue.pop() {
                let send_started = Instant::now();
                match send_sample(&mut connection, sample, &video_config, &audio_config) {
                    Ok(Sent::Video) => frames_sent += 1,
                    Ok(Sent::Audio) => audio_frames_sent += 1,
                    Ok(Sent::Skipped) => {}
                    Err(error) => break LoopEnd::Disconnected(error),
                }
                let send_congested =
                    queue_congested || send_started.elapsed() >= Duration::from_millis(120);
                pending_load_congestion |= send_congested;
                observe_adaptive(
                    &mut adaptive,
                    &control.set_bitrate,
                    &shared,
                    &mut bitrate_changes,
                    send_congested,
                );
                refresh_progress(
                    &shared,
                    &queue,
                    &tap,
                    Some(&connection.publisher),
                    frames_sent,
                    audio_frames_sent,
                );
                continue;
            }

            pending_load_congestion |= queue_congested;
            observe_adaptive(
                &mut adaptive,
                &control.set_bitrate,
                &shared,
                &mut bitrate_changes,
                queue_congested,
            );

            if let Err(error) = connection.publisher.poll() {
                break LoopEnd::Disconnected(error);
            }
            refresh_progress(
                &shared,
                &queue,
                &tap,
                Some(&connection.publisher),
                frames_sent,
                audio_frames_sent,
            );

            if queue.awaiting_keyframe()
                && connection
                    .last_keyframe_request
                    .map(|requested| requested.elapsed() >= Duration::from_millis(500))
                    .unwrap_or(true)
            {
                (control.request_keyframe)();
                connection.last_keyframe_request = Some(Instant::now());
            }

            match frames.recv_timeout(Duration::from_millis(10)) {
                Ok(sample) => {
                    let changed_video =
                        ingest_sample(sample, &mut video_config, &mut audio_config, &mut queue);
                    if changed_video {
                        connection.video_config_sent = false;
                        queue.require_keyframe();
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break LoopEnd::Stopped,
            }
        };

        match end {
            LoopEnd::Stopped => {
                refresh_progress(
                    &shared,
                    &queue,
                    &tap,
                    Some(&connection.publisher),
                    frames_sent,
                    audio_frames_sent,
                );
                connection.publisher.close();
                break 'outer;
            }
            LoopEnd::Disconnected(error) => {
                let message = config.destination.sanitize(&error.to_string());
                refresh_progress(
                    &shared,
                    &queue,
                    &tap,
                    Some(&connection.publisher),
                    frames_sent,
                    audio_frames_sent,
                );
                connection.publisher.close();
                if error.is_terminal() {
                    update_status(&shared, |status| {
                        status.state = LiveState::Failed;
                        status.message = Some(message.clone());
                        status.last_error = Some(message);
                    });
                    failed = true;
                    break 'outer;
                }
                attempts += 1;
                if attempts > config.reconnect.max_attempts {
                    let text = attempt_failure_summary("reconnect", attempts, &message);
                    update_status(&shared, |status| {
                        status.state = LiveState::Failed;
                        status.message = Some(text);
                        status.last_error = Some(message);
                    });
                    failed = true;
                    break 'outer;
                }
                jitter_seed = jitter_seed
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1);
                let delay = config.reconnect.reconnect_delay(
                    attempts.saturating_sub(1),
                    jitter_seed,
                    ever_published && attempts == 1,
                );
                update_status(&shared, |status| {
                    status.state = LiveState::Reconnecting;
                    status.last_error = Some(message.clone());
                    status.message = Some(format!(
                        "{message} Reconnecting in {:.1}s.",
                        delay.as_secs_f64()
                    ));
                });
                if wait_for_stop(&shared, delay) {
                    break 'outer;
                }
            }
        }
    }

    queue.clear();
    refresh_progress(&shared, &queue, &tap, None, frames_sent, audio_frames_sent);
    update_status(&shared, |status| {
        if !failed && status.state != LiveState::Failed {
            status.state = LiveState::Stopped;
            status.message = Some("Stopped".into());
        }
    });
}

/// One attempt reads as a plain failure; several attempts get a count.
fn attempt_failure_summary(verb: &str, attempts: u32, message: &str) -> String {
    if attempts <= 1 {
        format!("Could not {verb}. {message}")
    } else {
        format!("Could not {verb} after {attempts} attempts. {message}")
    }
}

/// Store new configs and queue media. Returns true when the video parameter
/// sets changed, which requires a fresh sequence header and keyframe.
fn ingest_sample(
    sample: EncodedSample,
    video_config: &mut Option<(Vec<u8>, Vec<u8>)>,
    audio_config: &mut Option<Vec<u8>>,
    queue: &mut MediaQueue,
) -> bool {
    match sample.kind {
        EncodedKind::VideoConfig { sps, pps } => {
            let changed = video_config
                .as_ref()
                .map(|(old_sps, old_pps)| old_sps != &sps || old_pps != &pps)
                .unwrap_or(false);
            *video_config = Some((sps, pps));
            changed
        }
        EncodedKind::AudioConfig { config } => {
            *audio_config = Some(config);
            false
        }
        _ => {
            queue.push(sample);
            false
        }
    }
}

fn send_sample(
    connection: &mut Connection,
    sample: EncodedSample,
    video_config: &Option<(Vec<u8>, Vec<u8>)>,
    audio_config: &Option<Vec<u8>>,
) -> Result<Sent, RtmpError> {
    match sample.kind {
        EncodedKind::Video { data, keyframe } => {
            let Some((sps, pps)) = video_config else {
                // A keyframe without parameter sets cannot be decoded. Skip it
                // and wait for the next one.
                return Ok(Sent::Skipped);
            };
            let base = *connection.base_us.get_or_insert(sample.dts_us);
            let mut timestamp_ms = ((sample.dts_us - base).max(0) / 1000) as u32;
            if let Some(previous) = connection.last_video_timestamp_ms {
                if timestamp_ms <= previous {
                    timestamp_ms = previous.saturating_add(1);
                }
            }
            connection.last_video_timestamp_ms = Some(timestamp_ms);
            if !connection.video_config_sent {
                let header = flv::avc_sequence_header(sps, pps)
                    .map_err(|error| RtmpError::Protocol(error.to_string()))?;
                connection.publisher.send_video(0, &header)?;
                connection.video_config_sent = true;
            }
            // The encoder runs without frame reordering, so PTS equals DTS.
            let tag = flv::avc_video_tag(&data, keyframe, 0)
                .map_err(|error| RtmpError::Protocol(error.to_string()))?;
            connection.publisher.send_video(timestamp_ms, &tag)?;
            Ok(Sent::Video)
        }
        EncodedKind::Audio { data } => {
            let Some(config) = audio_config else {
                return Ok(Sent::Skipped);
            };
            let base = *connection.base_us.get_or_insert(sample.pts_us);
            let mut timestamp_ms = ((sample.pts_us - base).max(0) / 1000) as u32;
            if let Some(previous) = connection.last_audio_timestamp_ms {
                if timestamp_ms <= previous {
                    timestamp_ms = previous.saturating_add(1);
                }
            }
            connection.last_audio_timestamp_ms = Some(timestamp_ms);
            if !connection.audio_config_sent {
                connection
                    .publisher
                    .send_audio(0, &flv::aac_sequence_header(config))?;
                connection.audio_config_sent = true;
            }
            connection
                .publisher
                .send_audio(timestamp_ms, &flv::aac_audio_tag(&data))?;
            Ok(Sent::Audio)
        }
        _ => Ok(Sent::Skipped),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_grows_with_attempt_and_stays_bounded() {
        let policy = ReconnectPolicy {
            base_delay: Duration::from_millis(100),
            max_delay: Duration::from_secs(2),
            factor: 2.0,
            jitter: 0.2,
            max_attempts: 8,
            after_publish_delay: Duration::from_secs(2),
        };
        let mid = 5000; // jitter factor 1.0
        assert_eq!(policy.delay(0, mid), Duration::from_millis(100));
        assert_eq!(policy.delay(1, mid), Duration::from_millis(200));
        assert_eq!(policy.delay(2, mid), Duration::from_millis(400));
        assert_eq!(policy.delay(20, mid), Duration::from_secs(2));
        // Jitter stays inside +/-20%.
        let low = policy.delay(0, 0);
        let high = policy.delay(0, 9999);
        assert!(low >= Duration::from_millis(79) && low <= Duration::from_millis(81));
        assert!(high >= Duration::from_millis(119) && high <= Duration::from_millis(120));
        assert!(policy.delay(5, 0) <= Duration::from_millis(2400));
    }

    #[test]
    fn reconnect_wait_after_a_live_session_has_a_floor() {
        let policy = ReconnectPolicy {
            base_delay: Duration::from_millis(100),
            max_delay: Duration::from_secs(10),
            factor: 2.0,
            jitter: 0.0,
            max_attempts: 8,
            after_publish_delay: Duration::from_secs(2),
        };
        assert_eq!(
            policy.reconnect_delay(0, 0, false),
            Duration::from_millis(100)
        );
        assert_eq!(policy.reconnect_delay(0, 0, true), Duration::from_secs(2));
        assert_eq!(
            policy.reconnect_delay(1, 0, true),
            Duration::from_millis(200)
        );
    }

    #[test]
    fn adaptive_bitrate_steps_down_with_cooldown_and_recovers_slowly() {
        let base = Instant::now();
        let mut adaptive = AdaptiveBitrate::new(
            AdaptiveBitrateConfig {
                initial_bps: 4_000_000,
                min_bps: 1_000_000,
                max_bps: 4_000_000,
            },
            base,
        );
        assert_eq!(adaptive.current_bps(), 4_000_000);
        // Within the 2-second cooldown nothing changes.
        assert_eq!(
            adaptive.observe(base + Duration::from_millis(500), true),
            None
        );
        assert_eq!(
            adaptive.observe(base + Duration::from_secs(2), true),
            Some(3_000_000)
        );
        assert_eq!(adaptive.observe(base + Duration::from_secs(3), true), None);
        assert_eq!(
            adaptive.observe(base + Duration::from_secs(4), true),
            Some(2_250_000)
        );
        assert_eq!(
            adaptive.observe(base + Duration::from_secs(6), true),
            Some(1_650_000)
        );
        assert_eq!(
            adaptive.observe(base + Duration::from_secs(8), true),
            Some(1_200_000)
        );
        assert_eq!(
            adaptive.observe(base + Duration::from_secs(10), true),
            Some(1_000_000)
        );
        assert_eq!(adaptive.observe(base + Duration::from_secs(12), true), None);
        // A healthy connection waits 10 seconds, then raises the rate by 12.5%.
        assert_eq!(
            adaptive.observe(base + Duration::from_secs(19), false),
            None
        );
        assert_eq!(
            adaptive.observe(base + Duration::from_secs(20), false),
            Some(1_100_000)
        );
        assert_eq!(
            adaptive.observe(base + Duration::from_secs(25), false),
            None
        );
    }

    #[test]
    fn load_governor_lowers_under_busy_cpu_and_recovers_slowly() {
        let base = Instant::now();
        let mut governor = LoadGovernor::new(
            LoadBalanceConfig {
                fps_cap: 30,
                min_fps: 15,
            },
            base,
        );
        assert_eq!(governor.configured_fps(), 30);
        assert_eq!(governor.min_fps(), 15);
        assert_eq!(governor.current_fps(), 30);

        // Busy CPU lowers the cap in steps, no faster than every 1.5 s, and
        // never below the floor.
        let mut changes = Vec::new();
        let mut last_change_at = base;
        let mut now = base;
        for _ in 0..40 {
            now += Duration::from_millis(500);
            if let Some(fps) = governor.observe(now, Some(0.92), false) {
                assert!(now.duration_since(last_change_at) >= Duration::from_millis(1_500));
                changes.push(fps);
                last_change_at = now;
            }
        }
        assert_eq!(changes, vec![24, 19, 15]);
        assert_eq!(governor.current_fps(), 15);

        // A busy value between the calm and overload thresholds holds the cap.
        let mut hold = now;
        for _ in 0..30 {
            hold += Duration::from_millis(500);
            assert_eq!(governor.observe(hold, Some(0.70), false), None);
        }
        assert_eq!(governor.current_fps(), 15);

        // Calm CPU restores the cap 25% at a time, no faster than every 8 s.
        now = hold;
        let mut raised = Vec::new();
        let mut last_raise = last_change_at;
        for _ in 0..90 {
            now += Duration::from_millis(500);
            if let Some(fps) = governor.observe(now, Some(0.25), false) {
                assert!(now.duration_since(last_raise) >= Duration::from_secs(8));
                raised.push(fps);
                last_raise = now;
            }
        }
        assert_eq!(raised, vec![19, 24, 30]);
        assert_eq!(governor.current_fps(), 30);
    }

    #[test]
    fn load_governor_reacts_to_congestion_without_cpu_data() {
        let base = Instant::now();
        let mut governor = LoadGovernor::new(
            LoadBalanceConfig {
                fps_cap: 60,
                min_fps: 30,
            },
            base,
        );
        let mut now = base;
        let mut first = None;
        for _ in 0..8 {
            now += Duration::from_millis(500);
            if let Some(fps) = governor.observe(now, None, true) {
                first = Some(fps);
                break;
            }
        }
        assert_eq!(first, Some(48));
        assert_eq!(governor.current_fps(), 48);
    }

    #[test]
    fn load_governor_never_changes_at_or_below_the_floor() {
        let base = Instant::now();
        let mut governor = LoadGovernor::new(
            LoadBalanceConfig {
                fps_cap: 15,
                min_fps: 15,
            },
            base,
        );
        let mut now = base;
        for _ in 0..20 {
            now += Duration::from_secs(1);
            assert_eq!(governor.observe(now, Some(1.0), true), None);
        }
        let clamped = LoadGovernor::new(
            LoadBalanceConfig {
                fps_cap: 24,
                min_fps: 90,
            },
            base,
        );
        assert_eq!(clamped.min_fps(), 24);
        assert_eq!(clamped.current_fps(), 24);
    }

    #[test]
    fn state_labels_are_stable() {
        assert_eq!(LiveState::Connecting.label(), "Connecting");
        assert_eq!(LiveState::Publishing.label(), "Live");
        assert!(LiveState::Reconnecting.is_active());
        assert!(!LiveState::Failed.is_active());
        assert!(LiveStatus {
            state: LiveState::Stopped,
            ..LiveStatus::default()
        }
        .is_finished());
    }
}
