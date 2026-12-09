//! Manual pause/resume probe for the real ScreenCaptureKit backend.
//!
//! Run with:
//!
//! ```text
//! cargo test -p legend-cli --test pause_probe -- --ignored --nocapture
//! ```
//!
//! This records the real display, so it needs Screen Recording permission and
//! an interactive desktop. It is ignored because headless CI cannot grant TCC
//! or provide a desktop, not because the path is optional.

#![cfg(target_os = "macos")]

use std::thread::sleep;
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use chrono::Local;
use legend_capabilities as capabilities;
use legend_core::{SessionController, SessionState};
use legend_platform_macos::MacRecorder;
use legend_settings::{validate, RecordingSettings, ResolutionPreset};

#[test]
#[ignore = "records the real display; requires Screen Recording permission"]
fn pause_excludes_paused_time_from_the_finalized_mp4() -> Result<()> {
    let directory = std::env::temp_dir().join(format!("legend-pause-probe-{}", std::process::id()));
    std::fs::create_dir_all(&directory)?;
    let output = directory.join("pause.mp4");
    let _ = std::fs::remove_file(&output);

    let caps = capabilities::detect().context("could not detect capabilities")?;
    let mut settings = RecordingSettings::default();
    settings.output.directory = directory.display().to_string();
    settings.output.filename_template = "pause".into();
    settings.video.resolution = ResolutionPreset::Native;
    settings.video.fps = 30;
    settings.audio.system_audio = false;
    settings.audio.microphone = false;

    let report = validate(&settings, &caps, Local::now());
    if let Some(error) = report.first_error() {
        bail!("{error}");
    }
    let plan = report.plan.context("validation produced no plan")?;
    let (plan_width, plan_height) = (plan.width, plan.height);

    let mut controller = SessionController::new(MacRecorder::new()?);
    controller.start(plan)?;

    let wall_start = Instant::now();
    let mut paused = false;
    let mut resumed = false;

    loop {
        let status = controller.poll();
        if status.state == SessionState::Error {
            bail!("recording failed: {:?}", status.message);
        }

        if !paused && status.state == SessionState::Recording && status.duration_ms >= 800 {
            controller.set_paused(true)?;
            paused = true;
            println!(
                "paused at {} ms (wall {:.2}s)",
                status.duration_ms,
                wall_start.elapsed().as_secs_f64()
            );
            sleep(Duration::from_millis(1_500));
            controller.set_paused(false)?;
            resumed = true;
        }

        if resumed && status.duration_ms >= 2_500 {
            controller.stop()?;
            break;
        }

        if wall_start.elapsed() > Duration::from_secs(60) {
            bail!("probe timed out before the recording started");
        }
        sleep(Duration::from_millis(50));
    }

    let status = loop {
        let status = controller.poll();
        match status.state {
            SessionState::Completed => break status,
            SessionState::Error => bail!("finalization failed: {:?}", status.message),
            _ => sleep(Duration::from_millis(50)),
        }
        if wall_start.elapsed() > Duration::from_secs(60) {
            bail!("finalization timed out");
        }
    };

    let path = status.path.context("completed status had no output path")?;
    let bytes = std::fs::read(&path)
        .with_context(|| format!("could not read the finalized file {}", path.display()))?;
    let info = legend_core::mp4::inspect(&bytes).context("finalized file is not a valid MP4")?;
    let video = info.video.context("finalized MP4 has no video track")?;

    println!(
        "media: {:.3}s, {}×{}, {} frames; status {} ms",
        info.duration_ms as f64 / 1000.0,
        video.width,
        video.height,
        video.frame_count,
        status.duration_ms
    );

    // Five seconds of wall clock minus 1.5 s of pause is 3.5 s of recording
    // time; the probe stops at 2.5 s of active time. If pause were a no-op the
    // whole run would take under 3 s, so this proves the pause actually slept.
    assert!(
        wall_start.elapsed() >= Duration::from_millis(3_800),
        "wall clock was too short to include the 1.5 s pause: {:?}",
        wall_start.elapsed()
    );
    assert!(
        (2_200..=3_200).contains(&info.duration_ms),
        "finalized MP4 duration {} ms is not about 2.5 s of active time",
        info.duration_ms
    );
    assert!(
        status.duration_ms <= 3_200,
        "status duration {} ms kept growing through finalization",
        status.duration_ms
    );
    assert_eq!(video.width, plan_width);
    assert_eq!(video.height, plan_height);
    assert!(
        video.frame_count >= 40,
        "only {} frames were encoded",
        video.frame_count
    );

    Ok(())
}
