//! Local CPU load sampling for the live load governor.
//!
//! The sampler reads aggregate CPU tick counters from the kernel and turns two
//! consecutive readings into a busy fraction (0.0 to 1.0). The value stays on
//! this Mac and in this process: it is never logged, stored, or sent.

/// CPU tick counters in the Mach order: user, system, idle, nice.
type CpuTicks = [u32; 4];

fn busy_fraction(previous: CpuTicks, current: CpuTicks) -> Option<f32> {
    // Mach tick counters are 32-bit and wrap. Use wrapping deltas so a wrap
    // between two samples reads as a small positive change, not a huge jump.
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

#[cfg(target_os = "macos")]
#[allow(deprecated)] // libc's replacement suggestion would add a new crate; the call is stable.
fn read_ticks() -> Option<CpuTicks> {
    use std::mem;

    let mut info: libc::host_cpu_load_info = unsafe { mem::zeroed() };
    let mut count = libc::HOST_CPU_LOAD_INFO_COUNT;
    let result = unsafe {
        libc::host_statistics(
            libc::mach_host_self(),
            libc::HOST_CPU_LOAD_INFO,
            &mut info as *mut libc::host_cpu_load_info as libc::host_info_t,
            &mut count,
        )
    };
    if result != libc::KERN_SUCCESS {
        return None;
    }
    let ticks = info.cpu_ticks;
    Some([ticks[0], ticks[1], ticks[2], ticks[3]])
}

#[cfg(not(target_os = "macos"))]
fn read_ticks() -> Option<CpuTicks> {
    None
}

/// Samples aggregate CPU use between calls. The first call only records a
/// baseline and returns `None`; later calls return the busy fraction since the
/// previous call, or `None` when the platform or counters do not provide it.
pub struct CpuLoadSampler {
    previous: Option<CpuTicks>,
}

impl CpuLoadSampler {
    pub fn new() -> Self {
        Self { previous: None }
    }

    pub fn sample(&mut self) -> Option<f32> {
        let current = read_ticks()?;
        let fraction = self
            .previous
            .and_then(|previous| busy_fraction(previous, current));
        self.previous = Some(current);
        fraction
    }
}

impl Default for CpuLoadSampler {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[cfg(target_os = "macos")]
    #[test]
    fn samples_a_valid_busy_fraction_from_the_kernel() {
        let mut sampler = CpuLoadSampler::new();
        // The first sample establishes the baseline.
        assert_eq!(sampler.sample(), None);
        let mut fraction = None;
        for _ in 0..8 {
            std::thread::sleep(std::time::Duration::from_millis(40));
            if let Some(value) = sampler.sample() {
                fraction = Some(value);
                break;
            }
        }
        let fraction = fraction.expect("kernel CPU load ticks");
        assert!((0.0..=1.0).contains(&fraction), "unexpected {fraction}");
    }
}
