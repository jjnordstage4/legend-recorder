use std::env;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::thread::sleep;
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use chrono::Local;
use legend_capabilities as capabilities;
use legend_core::{Availability, HardwarePreference, SessionController, SessionState, VideoCodec};
use legend_platform_macos::MacRecorder as Recorder;
use legend_settings::{
    validate, CaptureMode, RecordingSettings, RegionSettings, ResolutionPreset, Severity,
};

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("legend: {error:#}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<()> {
    let args: Vec<String> = env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("capabilities") => command_capabilities(&args[1..]),
        Some("permission") => command_permission(&args[1..]),
        Some("record") => command_record(&args[1..]),
        Some("inspect") => command_inspect(&args[1..]),
        Some("help") | Some("--help") | Some("-h") | None => {
            print_help();
            Ok(())
        }
        Some(other) => bail!("unknown command '{other}'. Run `legend-cli help`."),
    }
}

fn print_help() {
    println!(
        "Legend Recorder CLI (macOS)\n\n\
         USAGE:\n\
           legend-cli capabilities [--json]\n\
           legend-cli permission <screen|microphone>\n\
           legend-cli record [options]\n\
           legend-cli inspect PATH\n\n\
         RECORD OPTIONS:\n\
           --seconds N        Recording length before automatic stop (default 10)\n\
           --display ID       Display id from `legend-cli capabilities` (default primary)\n\
           --window ID        Record one window by id from `legend-cli capabilities`\n\
           --area X,Y,W,H     Record an area in physical display pixels\n\
           --fps N            Frame rate, 1–240 (default 60; 120 works on any display)\n\
           --height N         Output height: 720, 1080, 1440, 2160, 4320 (8K), or 0 for native\n\
           --width N          Custom output width; use with --height (up to 8192)\n\
           --codec h264|hevc  Video codec (default h264)\n\
           --bitrate MBPS     Manual bitrate in Mbps (default: automatic, up to 600)\n\
           --no-cursor        Do not draw the pointer into the recording\n\
           --system-audio     Capture the system output mix\n\
           --mic UID          Capture a microphone track by device uid / source name\n\
           --hardware-only    Fail instead of using a software encoder\n\
           --out PATH         Output file path (default ~/Movies/Legend)\n\n\
         --window and --area are mutually exclusive. The recorder finalizes\n\
         the MP4 on stop and waits for the file before exiting.\n\n\
         INSPECT:\n\
           Prints the duration, video dimensions, and audio tracks of an MP4\n\
           without requiring ffprobe. Exits non-zero if the file cannot be\n\
           parsed."
    );
}

fn command_capabilities(args: &[String]) -> Result<()> {
    let snapshot = capabilities::detect().context("could not detect capabilities")?;
    if args.iter().any(|arg| arg == "--json") {
        println!("{}", serde_json::to_string_pretty(&snapshot)?);
        return Ok(());
    }

    println!(
        "Legend capabilities\n  {} {} ({}) · {}",
        snapshot.os_name, snapshot.os_version, snapshot.arch, snapshot.capture_backend
    );
    println!(
        "  Screen Recording permission: {}",
        permission_label(snapshot.screen_capture_permission)
    );
    println!(
        "  Microphone permission:      {}",
        permission_label(snapshot.microphone_permission)
    );
    println!(
        "  System audio:               {}",
        availability_label(&snapshot.system_audio)
    );
    println!(
        "  Microphone capture:         {}",
        availability_label(&snapshot.microphone_capture)
    );
    println!(
        "  Window capture:             {}",
        availability_label(&snapshot.window_capture)
    );
    println!(
        "  Area capture:               {}",
        availability_label(&snapshot.region_capture)
    );

    println!("  Displays:");
    if snapshot.displays.is_empty() {
        println!("    (none detected)");
    }
    for display in &snapshot.displays {
        println!(
            "    [{}] {} — {}×{} @ {:.0} Hz{}",
            display.id,
            display.name,
            display.width,
            display.height,
            display.refresh_hz,
            if display.is_primary { " (primary)" } else { "" }
        );
    }

    println!("  Recordable windows:");
    if snapshot.windows.is_empty() {
        println!("    (none detected)");
    }
    for window in &snapshot.windows {
        println!("    [{}] {}", window.id, window.label());
    }

    println!("  Encoders:");
    if snapshot.encoders.is_empty() {
        println!("    (none detected)");
    }
    for encoder in &snapshot.encoders {
        println!(
            "    {} — {}{}",
            encoder.codec.label(),
            encoder.name,
            if encoder.hardware { " (hardware)" } else { "" }
        );
    }

    println!("  Microphones:");
    if snapshot.microphones.is_empty() {
        println!("    (none detected)");
    }
    for microphone in &snapshot.microphones {
        println!(
            "    {} — {}{}",
            microphone.id,
            microphone.name,
            if microphone.is_default {
                " (default)"
            } else {
                ""
            }
        );
    }

    if !snapshot.limitations.is_empty() {
        println!("  Known limitations in this build:");
        for limitation in &snapshot.limitations {
            println!("    · {limitation}");
        }
    }

    Ok(())
}

fn permission_label(permission: legend_core::PermissionState) -> &'static str {
    match permission {
        legend_core::PermissionState::Granted => "granted",
        legend_core::PermissionState::Denied => "not granted",
        legend_core::PermissionState::NotDetermined => "not determined",
        legend_core::PermissionState::Restricted => "restricted",
        legend_core::PermissionState::Unknown => "unknown",
    }
}

fn availability_label(availability: &Availability) -> String {
    match availability {
        Availability::Supported => "available".into(),
        Availability::RequiresPermission { detail } => format!("needs permission — {detail}"),
        Availability::Unavailable { reason } => format!("unavailable — {reason}"),
    }
}

fn command_permission(args: &[String]) -> Result<()> {
    let target = args.first().map(String::as_str).unwrap_or("");
    match target {
        "screen" => {
            let granted = capabilities::request_screen_capture_permission();
            if granted {
                println!("Screen Recording permission is granted.");
            } else {
                println!(
                    "Screen Recording permission is not granted. Enable Legend (or your terminal) in \
                     System Settings → Privacy & Security → Screen Recording, then relaunch."
                );
            }
            Ok(())
        }
        "microphone" => {
            let granted = capabilities::request_microphone_permission();
            if granted {
                println!("Microphone permission is granted.");
            } else {
                println!(
                    "Microphone permission is not granted yet. Respond to the macOS prompt, then \
                     run `legend-cli capabilities` again."
                );
            }
            Ok(())
        }
        other => bail!("unknown permission target '{other}'. Use `screen` or `microphone`."),
    }
}

fn command_record(args: &[String]) -> Result<()> {
    let mut seconds: u64 = 10;
    let mut display_id: Option<u32> = None;
    let mut window_id: Option<u64> = None;
    let mut area: Option<RegionSettings> = None;
    let mut fps: u32 = 60;
    let mut width: u32 = 0;
    let mut height: u32 = 1080;
    let mut codec = VideoCodec::H264;
    let mut bitrate_mbps: Option<u32> = None;
    let mut include_cursor = true;
    let mut capture_system_audio = false;
    let mut microphone_uid: Option<String> = None;
    let mut hardware_only = false;
    let mut output: Option<PathBuf> = None;

    let mut index = 0;
    while index < args.len() {
        let argument = &args[index];
        match argument.as_str() {
            "--seconds" => {
                index += 1;
                seconds = args
                    .get(index)
                    .context("--seconds needs a value")?
                    .parse()
                    .context("--seconds must be a number")?;
            }
            "--display" => {
                index += 1;
                display_id = Some(
                    args.get(index)
                        .context("--display needs an id")?
                        .parse()
                        .context("--display must be a number")?,
                );
            }
            "--window" => {
                index += 1;
                window_id = Some(
                    args.get(index)
                        .context("--window needs an id")?
                        .parse()
                        .context("--window must be a number")?,
                );
            }
            "--area" => {
                index += 1;
                let value = args.get(index).context("--area needs X,Y,W,H")?;
                let parts: Vec<&str> = value.split(',').map(str::trim).collect();
                if parts.len() != 4 {
                    bail!("--area must use the form X,Y,W,H");
                }
                area = Some(RegionSettings {
                    x: parts[0].parse().context("--area X must be a number")?,
                    y: parts[1].parse().context("--area Y must be a number")?,
                    width: parts[2].parse().context("--area width must be a number")?,
                    height: parts[3].parse().context("--area height must be a number")?,
                });
            }
            "--fps" => {
                index += 1;
                fps = args
                    .get(index)
                    .context("--fps needs a value")?
                    .parse()
                    .context("--fps must be a number")?;
            }
            "--height" => {
                index += 1;
                height = args
                    .get(index)
                    .context("--height needs a value")?
                    .parse()
                    .context("--height must be a number")?;
            }
            "--width" => {
                index += 1;
                width = args
                    .get(index)
                    .context("--width needs a value")?
                    .parse()
                    .context("--width must be a number")?;
            }
            "--codec" => {
                index += 1;
                codec = match args.get(index).map(String::as_str) {
                    Some("h264") => VideoCodec::H264,
                    Some("hevc") => VideoCodec::Hevc,
                    other => bail!("unsupported codec {other:?}; use h264 or hevc"),
                };
            }
            "--bitrate" => {
                index += 1;
                let mbps: u32 = args
                    .get(index)
                    .context("--bitrate needs a value")?
                    .parse()
                    .context("--bitrate must be a number in Mbps")?;
                if mbps == 0 || mbps > 600 {
                    bail!("--bitrate must be between 1 and 600 Mbps");
                }
                bitrate_mbps = Some(mbps);
            }
            "--no-cursor" => include_cursor = false,
            "--system-audio" => capture_system_audio = true,
            "--mic" => {
                index += 1;
                microphone_uid = Some(
                    args.get(index)
                        .context("--mic needs a device uid")?
                        .to_string(),
                );
            }
            "--hardware-only" => hardware_only = true,
            "--out" => {
                index += 1;
                output = Some(PathBuf::from(
                    args.get(index).context("--out needs a path")?,
                ));
            }
            other => bail!("unknown record option '{other}'. Run `legend-cli help`."),
        }
        index += 1;
    }

    if seconds == 0 {
        bail!("--seconds must be greater than zero");
    }
    if window_id.is_some() && area.is_some() {
        bail!("--window and --area cannot be combined");
    }
    let capture_mode = if window_id.is_some() {
        CaptureMode::Window
    } else if area.is_some() {
        CaptureMode::Region
    } else {
        CaptureMode::Display
    };

    let resolution = resolution_from_flags(width, height)?;

    let snapshot = capabilities::detect().context("could not detect capabilities")?;
    let mut settings = RecordingSettings::default();
    settings.capture.display_id = display_id;
    settings.capture.mode = capture_mode;
    settings.capture.window_id = window_id;
    settings.capture.region = area;
    settings.video.resolution = resolution;
    settings.video.fps = fps;
    settings.video.codec = codec;
    settings.audio.system_audio = capture_system_audio;
    settings.audio.microphone = microphone_uid.is_some();
    settings.audio.microphone_id = microphone_uid;
    settings.capture.include_cursor = include_cursor;
    settings.encoder.bitrate_kbps = bitrate_mbps.map(|mbps| mbps.saturating_mul(1_000));
    settings.encoder.hardware = if hardware_only {
        HardwarePreference::HardwareOnly
    } else {
        HardwarePreference::PreferHardware
    };

    if let Some(output) = &output {
        settings.output.directory = output_directory(output).display().to_string();
        settings.output.filename_template = output
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or("Recording")
            .to_string();
    }

    let report = validate(&settings, &snapshot, Local::now());
    for issue in &report.issues {
        let prefix = match issue.severity {
            Severity::Error => "error",
            Severity::Warning => "warning",
            Severity::Info => "info",
        };
        eprintln!("{prefix}: {}", issue.message);
    }
    if let Some(error) = report.first_error() {
        bail!("configuration is not valid: {error}");
    }
    let plan = report.plan.context("no recording plan was produced")?;

    println!(
        "Recording {}×{} @ {} FPS, {} ({}) for {}s\n  source: {}\n  display: {} ({})\n  system audio: {}\n  microphone: {}\n  output: {}",
        plan.width,
        plan.height,
        plan.fps,
        plan.codec.label(),
        plan.hardware.label(),
        seconds,
        plan.source_label,
        plan.display_name,
        plan.display_id,
        if plan.capture_system_audio { "yes" } else { "no" },
        plan.microphone_uid.as_deref().unwrap_or("no"),
        plan.output_path.display(),
    );

    let mut controller = SessionController::new(Recorder::new()?);
    controller
        .start(plan.clone())
        .map_err(|error| anyhow::anyhow!("{error}"))?;

    let started = Instant::now();
    let deadline = Duration::from_secs(seconds.saturating_add(120));
    let mut stop_requested = false;
    let mut last_print = Instant::now() - Duration::from_secs(10);
    let mut tick = 0u32;

    loop {
        let status = controller.poll();

        if !stop_requested && status.duration_ms >= seconds.saturating_mul(1000) {
            controller
                .stop()
                .map_err(|error| anyhow::anyhow!("{error}"))?;
            stop_requested = true;
        }

        if status.state == SessionState::Completed {
            print_completion(&status);
            return Ok(());
        }

        if status.state == SessionState::Error {
            bail!(
                "recording failed: {}",
                status.message.as_deref().unwrap_or("unknown error")
            );
        }

        if last_print.elapsed() >= Duration::from_secs(2) && status.state == SessionState::Recording
        {
            last_print = Instant::now();
            eprintln!(
                "  {:>5.1}s · {} frames · {} dropped · {} skipped · {}",
                status.duration_ms as f64 / 1000.0,
                status.frames_appended,
                status.frames_dropped,
                status.frames_skipped,
                status.encoder.as_deref().unwrap_or("encoder pending")
            );
        }

        if started.elapsed() > deadline {
            bail!("recording did not finish within the timeout");
        }

        tick = tick.wrapping_add(1);
        sleep(Duration::from_millis(if tick < 20 { 50 } else { 200 }));
    }
}

fn command_inspect(args: &[String]) -> Result<()> {
    let path = args.first().context("inspect needs an MP4 path")?;
    if args.len() > 1 {
        bail!("inspect takes exactly one path");
    }

    let bytes = std::fs::read(path).with_context(|| format!("could not read {path}"))?;
    let info = legend_core::mp4::inspect(&bytes)
        .with_context(|| format!("{path} is not a readable MP4"))?;

    println!("{path}");
    println!("  duration: {:.3} s", info.duration_ms as f64 / 1000.0);
    match &info.video {
        Some(video) => println!(
            "  video:    {} · {}×{} · {} frames",
            video.codec, video.width, video.height, video.frame_count
        ),
        None => println!("  video:    none"),
    }
    if info.audio.is_empty() {
        println!("  audio:    none");
    } else {
        for (index, audio) in info.audio.iter().enumerate() {
            println!(
                "  audio {}:  {} · {} Hz · {} ch · {} packets",
                index + 1,
                audio.codec,
                audio.sample_rate,
                audio.channels,
                audio.packet_count
            );
        }
    }

    Ok(())
}

/// Resolve the CLI's sizing flags. Preset heights keep their familiar names;
/// pairing `--width` with `--height` requests an exact custom size up to 8K.
fn resolution_from_flags(width: u32, height: u32) -> Result<ResolutionPreset> {
    if width > 0 {
        if height == 0 {
            bail!("--width requires a positive --height");
        }
        return Ok(ResolutionPreset::Custom { width, height });
    }

    match height {
        0 => Ok(ResolutionPreset::Native),
        720 => Ok(ResolutionPreset::P720),
        1080 => Ok(ResolutionPreset::P1080),
        1440 => Ok(ResolutionPreset::P1440),
        2160 => Ok(ResolutionPreset::Uhd4k),
        4320 => Ok(ResolutionPreset::Uhd8k),
        other => bail!(
            "unsupported --height {other}; use 720, 1080, 1440, 2160, 4320, 0, or --width/--height for a custom size"
        ),
    }
}

/// `Path::new("clip.mp4").parent()` is `Some("")`, which is not a usable
/// directory. Treat an empty parent as the current directory so `--out
/// clip.mp4` works without requiring a leading `./`.
fn output_directory(output: &Path) -> PathBuf {
    output
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf()
}

fn print_completion(status: &legend_core::BackendStatus) {
    let seconds = status.duration_ms as f64 / 1000.0;
    let megabytes = status.file_bytes as f64 / 1_000_000.0;
    println!(
        "\nSaved {}\n  {:.1}s · {} frames · {} dropped · {} skipped · {} audio samples · {:.1} MB\n  encoder: {}",
        status
            .path
            .as_ref()
            .map(|path| path.display().to_string())
            .unwrap_or_else(|| "(unknown path)".into()),
        seconds,
        status.frames_appended,
        status.frames_dropped,
        status.frames_skipped,
        status.audio_frames,
        megabytes,
        status.encoder.as_deref().unwrap_or("unknown"),
    );
    if let Some(message) = &status.message {
        println!("  note: {message}");
    }
}

#[cfg(test)]
mod tests {
    use super::{output_directory, resolution_from_flags};
    use legend_settings::ResolutionPreset;
    use std::path::{Path, PathBuf};

    #[test]
    fn custom_and_eight_k_sizes_parse() {
        assert_eq!(
            resolution_from_flags(7680, 4320).unwrap(),
            ResolutionPreset::Custom {
                width: 7680,
                height: 4320
            }
        );
        assert_eq!(
            resolution_from_flags(0, 4320).unwrap(),
            ResolutionPreset::Uhd8k
        );
        assert!(resolution_from_flags(0, 4321).is_err());
        assert!(resolution_from_flags(3840, 0).is_err());
    }

    #[test]
    fn bare_output_filename_uses_current_directory() {
        assert_eq!(output_directory(Path::new("clip.mp4")), PathBuf::from("."));
    }

    #[test]
    fn output_parent_is_preserved() {
        assert_eq!(
            output_directory(Path::new("/tmp/legend/clip.mp4")),
            PathBuf::from("/tmp/legend")
        );
    }
}
