//! Legend Guard: a low-cost local load probe and the Frame Guard policy.
//!
//! The probe is written in C (`native/sysguard.c`) and reads kernel CPU tick
//! counters, the GPU driver's utilization counters through IOKit, and memory
//! page counts. Nothing leaves this Mac, and nothing is stored or logged.
//!
//! [`FrameGuard`] is the pure policy used by the desktop app: when CPU or GPU
//! load stays high, thermal pressure rises, or Low Power Mode is on, it lowers
//! the capture frame-rate cap in steps. After a calm stretch it raises the cap
//! again toward the frame rate the user picked. The same load sample also
//! feeds the live stream's load governor.

use std::time::{Duration, Instant};

/// CPU tick counters in Mach order: user, system, idle, nice.
pub type CpuTicks = [u32; 4];

#[cfg(target_os = "macos")]
mod native {
    extern "C" {
        pub fn legend_sysguard_read_ticks(out: *mut u32) -> i32;
        pub fn legend_sysguard_gpu_utilization() -> i32;
        pub fn legend_sysguard_memory(used: *mut u64, total: *mut u64) -> i32;
    }
}

/// Busy fraction (0.0 to 1.0) between two CPU tick readings.
pub fn busy_fraction(previous: CpuTicks, current: CpuTicks) -> Option<f32> {
    // Mach tick counters are 32-bit and wrap. Wrapping deltas make a wrap read
    // as a small positive change instead of a huge jump.
    let user = current[0].wrapping_sub(previous[0]) as u64;
    let system = current[1].wrapping_sub(previous[1]) as u64;
    let idle = current[2].wrapping_sub(previous[2]) as u64;
    let nice = current[3].wrapping_sub(previous[3]) as u64;
    let busy = user.saturating_add(system).saturating_add(nice);
    let total = busy.saturating_add(idle);
    if total == 0 {
        return None;
    }
    Some((busy as f64 / total as f64).clamp(0.0, 1.0) as f32)
}

/// One local load reading. Unknown values are `None` so the UI can show a
/// dash instead of a fake zero.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LoadSample {
    /// CPU busy percentage (0-100) since the previous sample.
    pub cpu_percent: Option<f32>,
    /// GPU device utilization percentage (0-100) when the driver reports it.
    pub gpu_percent: Option<f32>,
    /// Share of physical memory in use (0-100).
    pub memory_percent: Option<f32>,
    pub memory_used_bytes: u64,
    pub memory_total_bytes: u64,
}

impl LoadSample {
    /// Busy fraction used by the load governors: the higher of CPU and GPU.
    pub fn busy_fraction(&self) -> Option<f32> {
        match (self.cpu_percent, self.gpu_percent) {
            (Some(cpu), Some(gpu)) => Some((cpu.max(gpu) / 100.0).clamp(0.0, 1.0)),
            (Some(cpu), None) => Some((cpu / 100.0).clamp(0.0, 1.0)),
            (None, Some(gpu)) => Some((gpu / 100.0).clamp(0.0, 1.0)),
            (None, None) => None,
        }
    }

    pub fn cpu_whole(&self) -> Option<u32> {
        self.cpu_percent
            .map(|value| value.round().clamp(0.0, 100.0) as u32)
    }

    pub fn gpu_whole(&self) -> Option<u32> {
        self.gpu_percent
            .map(|value| value.round().clamp(0.0, 100.0) as u32)
    }

    pub fn memory_whole(&self) -> Option<u32> {
        self.memory_percent
            .map(|value| value.round().clamp(0.0, 100.0) as u32)
    }
}

#[cfg(target_os = "macos")]
fn read_ticks() -> Option<CpuTicks> {
    let mut ticks: CpuTicks = [0; 4];
    let result = unsafe { native::legend_sysguard_read_ticks(ticks.as_mut_ptr()) };
    (result == 0).then_some(ticks)
}

#[cfg(not(target_os = "macos"))]
fn read_ticks() -> Option<CpuTicks> {
    None
}

#[cfg(target_os = "macos")]
fn read_gpu_percent() -> Option<f32> {
    let percent = unsafe { native::legend_sysguard_gpu_utilization() };
    (percent >= 0).then_some(percent.clamp(0, 100) as f32)
}

#[cfg(not(target_os = "macos"))]
fn read_gpu_percent() -> Option<f32> {
    None
}

#[cfg(target_os = "macos")]
fn read_memory() -> Option<(u64, u64)> {
    let mut used = 0u64;
    let mut total = 0u64;
    let result = unsafe { native::legend_sysguard_memory(&mut used, &mut total) };
    (result == 0 && total > 0).then_some((used, total))
}

#[cfg(not(target_os = "macos"))]
fn read_memory() -> Option<(u64, u64)> {
    None
}

/// Samples local CPU, GPU, and memory load. The first call records the CPU
/// baseline; later calls return the busy percentage since the previous call.
/// GPU and memory values are available from the first call.
///
/// CPU ticks and memory page counts cost a few microseconds to read. The GPU
/// driver's statistics dictionary costs a few hundred microseconds, so a
/// sampler can reuse its GPU reading for a chosen interval while CPU and
/// memory stay fresh on every call.
pub struct LoadSampler {
    previous: Option<CpuTicks>,
    gpu_cache: Option<(Instant, Option<f32>)>,
    gpu_interval: Duration,
}

impl LoadSampler {
    /// Fresh CPU, GPU, and memory values on every call.
    pub fn new() -> Self {
        Self {
            previous: None,
            gpu_cache: None,
            gpu_interval: Duration::ZERO,
        }
    }

    /// CPU and memory on every call; the GPU driver is read at most once per
    /// `interval` and the last reading is reused in between.
    pub fn with_gpu_interval(interval: Duration) -> Self {
        Self {
            previous: None,
            gpu_cache: None,
            gpu_interval: interval,
        }
    }

    pub fn sample(&mut self) -> LoadSample {
        let cpu_percent = match read_ticks() {
            Some(current) => {
                let fraction = self
                    .previous
                    .and_then(|previous| busy_fraction(previous, current));
                self.previous = Some(current);
                fraction.map(|value| value * 100.0)
            }
            None => None,
        };
        let (memory_percent, memory_used_bytes, memory_total_bytes) = match read_memory() {
            Some((used, total)) => (
                Some((used as f64 / total as f64 * 100.0).clamp(0.0, 100.0) as f32),
                used,
                total,
            ),
            None => (None, 0, 0),
        };
        let gpu_percent = match self.gpu_cache {
            Some((sampled_at, value))
                if self.gpu_interval > Duration::ZERO
                    && sampled_at.elapsed() < self.gpu_interval =>
            {
                value
            }
            _ => {
                let value = read_gpu_percent();
                self.gpu_cache = Some((Instant::now(), value));
                value
            }
        };
        LoadSample {
            cpu_percent,
            gpu_percent,
            memory_percent,
            memory_used_bytes,
            memory_total_bytes,
        }
    }
}

impl Default for LoadSampler {
    fn default() -> Self {
        Self::new()
    }
}

/// macOS thermal pressure reported by `ProcessInfo`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ThermalState {
    #[default]
    Nominal,
    Fair,
    Serious,
    Critical,
    Unknown,
}

impl ThermalState {
    pub fn from_label(label: &str) -> Self {
        match label {
            "nominal" => ThermalState::Nominal,
            "fair" => ThermalState::Fair,
            "serious" => ThermalState::Serious,
            "critical" => ThermalState::Critical,
            _ => ThermalState::Unknown,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            ThermalState::Nominal => "nominal",
            ThermalState::Fair => "fair",
            ThermalState::Serious => "serious",
            ThermalState::Critical => "critical",
            ThermalState::Unknown => "unknown",
        }
    }

    /// True when macOS asks apps to reduce heat-producing work.
    pub fn is_hot(self) -> bool {
        matches!(self, ThermalState::Serious | ThermalState::Critical)
    }
}

/// Tuning for the capture Frame Guard. `target_fps` is the frame rate the
/// user picked; `min_fps` is the lowest rate the guard may step down to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FrameGuardConfig {
    pub target_fps: u32,
    pub min_fps: u32,
    /// CPU busy fraction that counts as overload.
    pub cpu_high: f32,
    /// GPU busy fraction that counts as overload.
    pub gpu_high: f32,
    /// Both loads must be at or below this fraction for a calm stretch.
    pub resume_low: f32,
    /// How long overload must last before the cap steps down.
    pub high_hold: Duration,
    /// How long calm must last before the cap steps up.
    pub calm_hold: Duration,
    /// Minimum time between two cap changes.
    pub min_interval: Duration,
}

impl FrameGuardConfig {
    /// Defaults for a recording at `target_fps`: step down to one third of the
    /// target (at least 5 FPS), with an 80% CPU/GPU threshold and a 55% resume
    /// threshold. Targets below 5 FPS stay fixed.
    pub fn for_target(target_fps: u32) -> Self {
        let target = target_fps.clamp(1, 240);
        let floor = ((target as f32) / 3.0).round() as u32;
        let min_fps = floor.max(5).min(target).max(1);
        Self {
            target_fps: target,
            min_fps,
            cpu_high: 0.80,
            gpu_high: 0.80,
            resume_low: 0.55,
            high_hold: Duration::from_millis(1_500),
            calm_hold: Duration::from_secs(6),
            min_interval: Duration::from_secs(2),
        }
    }
}

/// Frame Guard: keeps Legend polite on a busy Mac by lowering the capture
/// frame-rate cap when CPU or GPU load stays high, the Mac reports serious
/// thermal pressure, or Low Power Mode is on. After a calm stretch it raises
/// the cap again. Recording never stops; it just uses fewer frames while the
/// other work needs the machine.
pub struct FrameGuard {
    config: FrameGuardConfig,
    current_fps: u32,
    overload_since: Option<Instant>,
    calm_since: Option<Instant>,
    last_change: Instant,
}

impl FrameGuard {
    pub fn new(config: FrameGuardConfig, now: Instant) -> Self {
        Self {
            current_fps: config.target_fps,
            config,
            overload_since: None,
            calm_since: None,
            last_change: now,
        }
    }

    pub fn config(&self) -> &FrameGuardConfig {
        &self.config
    }

    pub fn current_fps(&self) -> u32 {
        self.current_fps
    }

    /// True while the guard holds the capture rate below the user's target.
    pub fn is_yielding(&self) -> bool {
        self.current_fps < self.config.target_fps
    }

    /// Feed one observation and return the new capture FPS cap when it
    /// changed. `low_power` comes from macOS Low Power Mode.
    pub fn observe(
        &mut self,
        now: Instant,
        sample: &LoadSample,
        thermal: ThermalState,
        low_power: bool,
    ) -> Option<u32> {
        let cpu_high = sample
            .cpu_percent
            .is_some_and(|value| value / 100.0 >= self.config.cpu_high);
        let gpu_high = sample
            .gpu_percent
            .is_some_and(|value| value / 100.0 >= self.config.gpu_high);
        let overloaded = cpu_high || gpu_high || thermal.is_hot() || low_power;

        if overloaded {
            self.calm_since = None;
            let since = *self.overload_since.get_or_insert(now);
            if self.current_fps > self.config.min_fps
                && now.saturating_duration_since(since) >= self.config.high_hold
                && now.saturating_duration_since(self.last_change) >= self.config.min_interval
            {
                let stepped = ((self.current_fps as f64 * 0.75).round() as u32)
                    .max(self.config.min_fps)
                    .min(self.current_fps.saturating_sub(1));
                if stepped < self.current_fps {
                    self.current_fps = stepped;
                    self.last_change = now;
                    self.overload_since = None;
                    return Some(stepped);
                }
            }
            return None;
        }

        self.overload_since = None;
        if self.current_fps >= self.config.target_fps {
            self.calm_since = None;
            return None;
        }
        let calm = sample
            .cpu_percent
            .is_none_or(|value| value / 100.0 <= self.config.resume_low)
            && sample
                .gpu_percent
                .is_none_or(|value| value / 100.0 <= self.config.resume_low);
        if !calm {
            self.calm_since = None;
            return None;
        }
        let since = *self.calm_since.get_or_insert(now);
        if now.saturating_duration_since(since) >= self.config.calm_hold
            && now.saturating_duration_since(self.last_change) >= self.config.calm_hold
        {
            let stepped = ((self.current_fps as f64 * 1.34).round() as u32)
                .max(self.current_fps.saturating_add(1))
                .min(self.config.target_fps);
            self.current_fps = stepped;
            self.last_change = now;
            self.calm_since = None;
            return Some(stepped);
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(cpu: Option<f32>, gpu: Option<f32>) -> LoadSample {
        LoadSample {
            cpu_percent: cpu,
            gpu_percent: gpu,
            ..LoadSample::default()
        }
    }

    #[test]
    fn busy_fraction_counts_user_system_and_nice_against_idle() {
        assert_eq!(busy_fraction([0, 0, 0, 0], [50, 30, 120, 0]), Some(0.4));
        assert_eq!(busy_fraction([0, 0, 0, 0], [0, 0, 100, 0]), Some(0.0));
        assert_eq!(busy_fraction([0, 0, 0, 0], [50, 50, 0, 0]), Some(1.0));
        // A 32-bit tick wrap is a small positive delta.
        let wrapped = busy_fraction([u32::MAX - 5, 0, 0, 0], [5, 0, 100, 0]);
        assert_eq!(wrapped, Some(11.0 / 111.0));
        // No ticks elapsed yet.
        assert_eq!(busy_fraction([10, 10, 10, 10], [10, 10, 10, 10]), None);
    }

    #[test]
    fn busy_fraction_uses_the_higher_of_cpu_and_gpu() {
        assert_eq!(sample(Some(20.0), Some(70.0)).busy_fraction(), Some(0.7));
        assert_eq!(sample(Some(90.0), Some(10.0)).busy_fraction(), Some(0.9));
        assert_eq!(sample(None, Some(50.0)).busy_fraction(), Some(0.5));
        assert_eq!(sample(Some(40.0), None).busy_fraction(), Some(0.4));
        assert_eq!(sample(None, None).busy_fraction(), None);
        assert_eq!(sample(Some(12.6), None).cpu_whole(), Some(13));
    }

    #[test]
    fn thermal_labels_parse_both_ways() {
        for state in [
            ThermalState::Nominal,
            ThermalState::Fair,
            ThermalState::Serious,
            ThermalState::Critical,
        ] {
            assert_eq!(ThermalState::from_label(state.label()), state);
        }
        assert_eq!(ThermalState::from_label("mystery"), ThermalState::Unknown);
        assert!(ThermalState::Serious.is_hot());
        assert!(ThermalState::Critical.is_hot());
        assert!(!ThermalState::Fair.is_hot());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn sampler_reads_real_cpu_gpu_and_memory_values() {
        let mut sampler = LoadSampler::new();
        // The first sample records the CPU baseline but still fills GPU and
        // memory when the driver provides them.
        let first = sampler.sample();
        assert!(first.cpu_percent.is_none());
        assert!(first.memory_total_bytes > 0);
        let mut cpu = None;
        for _ in 0..8 {
            std::thread::sleep(Duration::from_millis(40));
            let next = sampler.sample();
            if let Some(value) = next.cpu_percent {
                cpu = Some(value);
                break;
            }
        }
        let cpu = cpu.expect("kernel CPU tick delta");
        assert!((0.0..=100.0).contains(&cpu), "unexpected CPU value {cpu}");
        let gpu = sample(Some(0.0), None).gpu_percent;
        assert!(gpu.is_none());
        let live = sampler.sample();
        if let Some(value) = live.gpu_percent {
            assert!(
                (0.0..=100.0).contains(&value),
                "unexpected GPU value {value}"
            );
        }
    }

    #[test]
    fn frame_guard_lowers_under_cpu_load_and_recovers_slowly() {
        let base = Instant::now();
        let mut guard = FrameGuard::new(FrameGuardConfig::for_target(60), base);
        assert_eq!(guard.config().min_fps, 20);
        assert_eq!(guard.current_fps(), 60);
        assert!(!guard.is_yielding());

        let mut changes = Vec::new();
        let mut last_change_at = base;
        let mut now = base;
        for _ in 0..30 {
            now += Duration::from_millis(500);
            if let Some(fps) = guard.observe(
                now,
                &sample(Some(92.0), Some(10.0)),
                ThermalState::Nominal,
                false,
            ) {
                assert!(now.duration_since(last_change_at) >= Duration::from_millis(2_000));
                changes.push(fps);
                last_change_at = now;
            }
        }
        assert_eq!(changes, vec![45, 34, 26, 20]);
        assert_eq!(guard.current_fps(), 20);
        assert!(guard.is_yielding());

        // A load between the resume and high thresholds holds the cap.
        let mut hold = now;
        for _ in 0..30 {
            hold += Duration::from_millis(500);
            assert_eq!(
                guard.observe(
                    hold,
                    &sample(Some(70.0), Some(20.0)),
                    ThermalState::Nominal,
                    false
                ),
                None
            );
        }
        assert_eq!(guard.current_fps(), 20);

        // Calm CPU and GPU restore the cap in steps, never faster than 6 s.
        now = hold;
        let mut raised = Vec::new();
        let mut last_raise = last_change_at;
        for _ in 0..80 {
            now += Duration::from_millis(500);
            if let Some(fps) = guard.observe(
                now,
                &sample(Some(25.0), Some(10.0)),
                ThermalState::Nominal,
                false,
            ) {
                assert!(now.duration_since(last_raise) >= Duration::from_secs(6));
                raised.push(fps);
                last_raise = now;
            }
        }
        assert_eq!(raised, vec![27, 36, 48, 60]);
        assert!(!guard.is_yielding());
    }

    #[test]
    fn frame_guard_reacts_to_gpu_heat_and_low_power() {
        let base = Instant::now();
        // GPU alone drives the guard down.
        let mut guard = FrameGuard::new(FrameGuardConfig::for_target(30), base);
        assert_eq!(guard.config().min_fps, 10);
        let mut now = base;
        let mut gpu_step = None;
        for _ in 0..8 {
            now += Duration::from_millis(500);
            if let Some(fps) = guard.observe(
                now,
                &sample(Some(10.0), Some(96.0)),
                ThermalState::Nominal,
                false,
            ) {
                gpu_step = Some(fps);
                break;
            }
        }
        assert_eq!(gpu_step, Some(23));
        assert_eq!(guard.current_fps(), 23);

        // Serious thermal pressure counts as overload even with light load.
        let mut guard = FrameGuard::new(FrameGuardConfig::for_target(60), base);
        now = base;
        let mut thermal_step = None;
        for _ in 0..8 {
            now += Duration::from_millis(500);
            if let Some(fps) = guard.observe(
                now,
                &sample(Some(5.0), Some(5.0)),
                ThermalState::Serious,
                false,
            ) {
                thermal_step = Some(fps);
                break;
            }
        }
        assert_eq!(thermal_step, Some(45));

        // Low Power Mode steps down too, and stays at the floor.
        let mut guard = FrameGuard::new(FrameGuardConfig::for_target(30), base);
        now = base;
        let mut changes = Vec::new();
        for _ in 0..30 {
            now += Duration::from_millis(500);
            if let Some(fps) = guard.observe(
                now,
                &sample(Some(5.0), Some(5.0)),
                ThermalState::Nominal,
                true,
            ) {
                changes.push(fps);
            }
        }
        assert_eq!(changes, vec![23, 17, 13, 10]);
        assert_eq!(guard.current_fps(), 10);
    }

    #[test]
    fn frame_guard_never_changes_at_or_below_the_floor() {
        let base = Instant::now();
        let mut guard = FrameGuard::new(FrameGuardConfig::for_target(3), base);
        assert_eq!(guard.config().min_fps, 3);
        let mut now = base;
        for _ in 0..20 {
            now += Duration::from_secs(1);
            assert_eq!(
                guard.observe(
                    now,
                    &sample(Some(100.0), Some(100.0)),
                    ThermalState::Critical,
                    true
                ),
                None
            );
        }
        assert_eq!(guard.current_fps(), 3);

        // A 15 FPS target steps down to 11, 8, 6, then holds at 5.
        let mut guard = FrameGuard::new(FrameGuardConfig::for_target(15), base);
        assert_eq!(guard.config().min_fps, 5);
        now = base;
        let mut changes = Vec::new();
        for _ in 0..30 {
            now += Duration::from_millis(500);
            if let Some(fps) =
                guard.observe(now, &sample(Some(95.0), None), ThermalState::Nominal, false)
            {
                changes.push(fps);
            }
        }
        assert_eq!(changes, vec![11, 8, 6, 5]);
    }
}
