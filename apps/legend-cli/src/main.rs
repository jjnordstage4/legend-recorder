use std::env;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::thread::sleep;
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use chrono::Local;
use legend_capabilities as capabilities;
use legend_core::{Availability, HardwarePreference, SessionController, SessionState, VideoCodec};
use legend_live::{
    AdaptiveBitrateConfig, LiveConfig, LiveEncoderControl, LiveSession, LiveState,
    LoadBalanceConfig, StreamDestination, StreamTap,
};
use legend_platform_macos::{MacRecorder as Recorder, StreamEncoderConfig};
use legend_settings::{
    validate, validate_live, CaptureMode, LivePreset, LiveResolution, RecordingSettings,
    RegionSettings, ResolutionPreset, Severity, DEFAULT_AUDIO_BITRATE_KBPS, LIVE_MAX_FPS,
    LIVE_MIN_FPS, MAX_AUDIO_BITRATE_KBPS, MIN_AUDIO_BITRATE_KBPS,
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
           --codec NAME       Video codec (default h264): h264, hevc, prores-lt,\n\
                              prores, prores-hq, or prores4444. ProRes writes a\n\
                              QuickTime .mov file with constant quality\n\
           --bitrate MBPS     Manual video bitrate in Mbps for H.264/HEVC\n\
                              (default: automatic, up to 600)\n\
           --audio-bitrate KBPS  AAC bitrate for each MP4/MOV audio track, 64-320\n\
                              (default 128)\n\
           --no-cursor        Do not draw the pointer into the recording\n\
           --system-audio     Capture the system output mix\n\
           --mic UID          Capture a microphone track by device uid / source name\n\
           --hardware-only    Fail instead of using a software encoder\n\
           --software-only    Force the CPU (software) encoder\n\
           --low-impact       Record only screen changes, use lower-priority queues\n\
                              and a shorter capture queue to keep the Mac responsive\n\
           --out PATH         Output file path (default ~/Movies/Legend). ProRes\n\
                              uses the .mov extension automatically\n\
           --rtmp URL         Also publish live to rtmp:// or rtmps:// while recording\n\
           --rtmp-preset NAME  recommended (default), youtube, instagram, tiktok, or custom\n\
           --rtmp-resolution SIZE  custom preset: 720p, 1080p, or source (match recording)\n\
           --rtmp-fps N       Custom live frame-rate cap, 15-60 (default 30)\n\
           --rtmp-bitrate MBPS  Live video bitrate override in Mbps (1-200)\n\
           --rtmp-audio-bitrate KBPS  Live AAC audio bitrate, 32-320 (default 128)\n\
           --rtmp-keyframe SECONDS  Live keyframe interval, 1-10 (default 2)\n\
           --no-adaptive-bitrate  Keep a fixed live video bitrate and frame-rate cap\n\
           --no-reconnect     Stop the live stream on the first network error\n\n\
         --window and --area are mutually exclusive. The recorder finalizes\n\
         the MP4 on stop and waits for the file before exiting.\n\
         --rtmp publishes an H.264 video stream and keeps the local MP4 even if\n\
         the network fails. Live video uses its own capped size, frame rate, and\n\
         bitrate (default 720p30 for YouTube, Instagram, TikTok, and more), so\n\
         the MP4 keeps full recording quality. Adaptive live mode lowers the\n\
         live bitrate on a slow network and lowers the live frame-rate cap when\n\
         the Mac is busy, then recovers when conditions improve. Live audio is\n\
         sent when --system-audio or --mic is on, mixed into one AAC-LC 48 kHz\n\
         stereo track.\n\n\
         INSPECT:\n\
           Prints the duration, video codec, dimensions, and audio tracks of\n\
           an MP4 or MOV file without requiring ffprobe. Exits non-zero if the\n\
           file cannot be parsed."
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
    let mut audio_bitrate_kbps: u32 = DEFAULT_AUDIO_BITRATE_KBPS;
    let mut include_cursor = true;
    let mut capture_system_audio = false;
    let mut microphone_uid: Option<String> = None;
    let mut hardware_only = false;
    let mut software_only = false;
    let mut output: Option<PathBuf> = None;
    let mut rtmp: Option<String> = None;
    let mut rtmp_bitrate_mbps: Option<u32> = None;
    let mut rtmp_audio_bitrate_kbps: u32 = 128;
    let mut rtmp_keyframe_secs: u32 = 2;
    let mut rtmp_reconnect = true;
    let mut rtmp_preset = LivePreset::Recommended;
    let mut rtmp_resolution = LiveResolution::P720;
    let mut rtmp_fps: u32 = 30;
    let mut rtmp_adaptive_bitrate = true;
    let mut low_impact = false;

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
                codec = codec_from_flag(args.get(index).context("--codec needs a value")?)?;
            }
            "--audio-bitrate" => {
                index += 1;
                let kbps: u32 = args
                    .get(index)
                    .context("--audio-bitrate needs a value")?
                    .parse()
                    .context("--audio-bitrate must be a number in kbps")?;
                if !(MIN_AUDIO_BITRATE_KBPS..=MAX_AUDIO_BITRATE_KBPS).contains(&kbps) {
                    bail!(
                        "--audio-bitrate must be between {MIN_AUDIO_BITRATE_KBPS} and {MAX_AUDIO_BITRATE_KBPS} kbps"
                    );
                }
                audio_bitrate_kbps = kbps;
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
            "--software-only" => software_only = true,
            "--low-impact" => low_impact = true,
            "--out" => {
                index += 1;
                output = Some(PathBuf::from(
                    args.get(index).context("--out needs a path")?,
                ));
            }
            "--rtmp" => {
                index += 1;
                rtmp = Some(
                    args.get(index)
                        .context("--rtmp needs an rtmp:// or rtmps:// address")?
                        .to_string(),
                );
            }
            "--rtmp-bitrate" => {
                index += 1;
                let mbps: u32 = args
                    .get(index)
                    .context("--rtmp-bitrate needs a value")?
                    .parse()
                    .context("--rtmp-bitrate must be a number in Mbps")?;
                if mbps == 0 || mbps > 200 {
                    bail!("--rtmp-bitrate must be between 1 and 200 Mbps");
                }
                rtmp_bitrate_mbps = Some(mbps);
            }
            "--rtmp-audio-bitrate" => {
                index += 1;
                let kbps: u32 = args
                    .get(index)
                    .context("--rtmp-audio-bitrate needs a value")?
                    .parse()
                    .context("--rtmp-audio-bitrate must be a number in kbps")?;
                if !(32..=320).contains(&kbps) {
                    bail!("--rtmp-audio-bitrate must be between 32 and 320 kbps");
                }
                rtmp_audio_bitrate_kbps = kbps;
            }
            "--rtmp-keyframe" => {
                index += 1;
                let seconds: u32 = args
                    .get(index)
                    .context("--rtmp-keyframe needs a value")?
                    .parse()
                    .context("--rtmp-keyframe must be a number in seconds")?;
                if !(1..=10).contains(&seconds) {
                    bail!("--rtmp-keyframe must be between 1 and 10 seconds");
                }
                rtmp_keyframe_secs = seconds;
            }
            "--rtmp-preset" => {
                index += 1;
                let value = args
                    .get(index)
                    .context("--rtmp-preset needs a value")?
                    .to_ascii_lowercase();
                rtmp_preset = match value.as_str() {
                    "recommended" | "auto" | "default" => LivePreset::Recommended,
                    "youtube" | "youtube-1080p" | "youtube1080p" => LivePreset::YouTube1080p,
                    "instagram" | "instagram-720p" | "instagram720p" => LivePreset::Instagram720p,
                    "tiktok" | "tiktok-720p" | "tiktok720p" => LivePreset::TikTok720p,
                    "custom" => LivePreset::Custom,
                    other => bail!(
                        "unsupported --rtmp-preset {other:?}; use recommended, youtube, instagram, tiktok, or custom"
                    ),
                };
            }
            "--rtmp-resolution" => {
                index += 1;
                let value = args
                    .get(index)
                    .context("--rtmp-resolution needs a value")?
                    .to_ascii_lowercase();
                rtmp_resolution = match value.as_str() {
                    "720" | "720p" => LiveResolution::P720,
                    "1080" | "1080p" => LiveResolution::P1080,
                    "source" | "match" | "match-recording" | "native" => {
                        LiveResolution::MatchRecording
                    }
                    other => {
                        bail!("unsupported --rtmp-resolution {other:?}; use 720p, 1080p, or source")
                    }
                };
            }
            "--rtmp-fps" => {
                index += 1;
                let value: u32 = args
                    .get(index)
                    .context("--rtmp-fps needs a value")?
                    .parse()
                    .context("--rtmp-fps must be a number")?;
                if !(LIVE_MIN_FPS..=LIVE_MAX_FPS).contains(&value) {
                    bail!("--rtmp-fps must be between {LIVE_MIN_FPS} and {LIVE_MAX_FPS} FPS");
                }
                rtmp_fps = value;
            }
            "--no-adaptive-bitrate" => rtmp_adaptive_bitrate = false,
            "--no-reconnect" => rtmp_reconnect = false,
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
    if rtmp_bitrate_mbps.is_some() && rtmp.is_none() {
        bail!("--rtmp-bitrate requires --rtmp");
    }
    if args.iter().any(|arg| {
        matches!(
            arg.as_str(),
            "--rtmp-preset"
                | "--rtmp-resolution"
                | "--rtmp-fps"
                | "--rtmp-audio-bitrate"
                | "--rtmp-keyframe"
                | "--no-adaptive-bitrate"
                | "--no-reconnect"
        )
    }) && rtmp.is_none()
    {
        bail!("--rtmp-preset, --rtmp-resolution, --rtmp-fps, --rtmp-audio-bitrate, --rtmp-keyframe, --no-adaptive-bitrate, and --no-reconnect require --rtmp");
    }
    let destination = match rtmp.as_deref() {
        Some(url) => Some(StreamDestination::parse(url).context("invalid --rtmp address")?),
        None => None,
    };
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
    settings.audio.audio_bitrate_kbps = audio_bitrate_kbps;
    settings.capture.include_cursor = include_cursor;
    settings.encoder.bitrate_kbps = bitrate_mbps.map(|mbps| mbps.saturating_mul(1_000));
    settings.encoder.hardware = if software_only {
        HardwarePreference::SoftwareOnly
    } else if hardware_only {
        HardwarePreference::HardwareOnly
    } else if codec.is_prores() {
        HardwarePreference::Auto
    } else {
        HardwarePreference::PreferHardware
    };
    settings.performance.low_impact = low_impact;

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

    // Resolve the live target separately from the recording. Presets cap the
    // stream at 720p30 or 1080p30 with a platform-safe bitrate, even when the
    // MP4 is recording 4K or 120 FPS.
    let live_plan = if let Some(destination) = &destination {
        let mut live_settings = settings.clone();
        live_settings.live.enabled = true;
        live_settings.live.server_url = format!(
            "{}://{}/{}",
            destination.scheme(),
            destination.authority(),
            destination.app
        );
        live_settings.live.preset = rtmp_preset;
        live_settings.live.resolution = rtmp_resolution;
        live_settings.live.fps = rtmp_fps;
        live_settings.live.bitrate_kbps = rtmp_bitrate_mbps.map(|mbps| mbps.saturating_mul(1_000));
        live_settings.live.audio_bitrate_kbps = Some(rtmp_audio_bitrate_kbps);
        live_settings.live.keyframe_interval_secs = rtmp_keyframe_secs;
        live_settings.live.reconnect = rtmp_reconnect;
        live_settings.live.adaptive_bitrate = rtmp_adaptive_bitrate;
        Some(
            validate_live(&live_settings, Some(&destination.stream_key))
                .map_err(|error| anyhow::anyhow!("invalid live settings: {error}"))?
                .context("live settings did not produce a plan")?,
        )
    } else {
        None
    };
    let live_target = live_plan
        .as_ref()
        .map(|live| live.resolve_target(plan.width, plan.height, plan.fps));
    let live_audio_enabled =
        live_plan.is_some() && (plan.capture_system_audio || plan.microphone_uid.is_some());
    let stream_audio_bitrate_bps = if live_audio_enabled {
        rtmp_audio_bitrate_kbps.saturating_mul(1_000)
    } else {
        0
    };

    let engine = if plan.codec.is_prores() {
        "constant quality".to_string()
    } else {
        format!("{} Mbps", plan.bitrate_bps / 1_000_000)
    };
    println!(
        "Recording {}×{} @ {} FPS, {} ({}) for {}s\n  source: {}\n  display: {} ({})\n  system audio: {}\n  microphone: {}\n  audio bitrate: {} kbps\n  output: {}",
        plan.width,
        plan.height,
        plan.fps,
        plan.codec.label(),
        engine,
        seconds,
        plan.source_label,
        plan.display_name,
        plan.display_id,
        if plan.capture_system_audio { "yes" } else { "no" },
        plan.microphone_uid.as_deref().unwrap_or("no"),
        plan.audio_bitrate_kbps,
        plan.output_path.display(),
    );
    if let (Some(destination), Some(live), Some(target)) = (&destination, &live_plan, live_target) {
        let audio = if live_audio_enabled {
            format!("AAC 48 kHz stereo, {} kbps", rtmp_audio_bitrate_kbps)
        } else {
            "H.264 video only".into()
        };
        println!(
            "  live: {} ({} · {}×{} at {} FPS, {:.1} Mbps; keyframe every {}s; {}; adaptive bitrate {}; reconnect {})",
            destination.redacted(),
            live.preset.label(),
            target.width,
            target.height,
            target.fps,
            target.bitrate_bps as f64 / 1_000_000.0,
            rtmp_keyframe_secs,
            audio,
            if live.adaptive_bitrate {
                "on (adaptive bitrate + load balancing)"
            } else {
                "off"
            },
            if live.reconnect { "on" } else { "off" }
        );
        if live_audio_enabled {
            let sources = match (plan.capture_system_audio, plan.microphone_uid.is_some()) {
                (true, true) => "system audio + microphone",
                (true, false) => "system audio",
                _ => "microphone",
            };
            println!("  live audio sources: {sources} (mixed into one program track)");
        }
    }

    let mut recorder = Recorder::new()?;
    let tap_feed = if let (Some(live), Some(target)) = (&live_plan, live_target) {
        let (tap, frames) = StreamTap::channel(120);
        // Live video is always H.264: require the GPU encoder when this Mac
        // has one, regardless of the recording codec.
        let live_hardware = if snapshot.hardware_encoder_for(VideoCodec::H264).is_some() {
            HardwarePreference::HardwareOnly
        } else {
            HardwarePreference::PreferHardware
        };
        recorder
            .configure_stream(
                &StreamEncoderConfig {
                    width: target.width,
                    height: target.height,
                    fps: target.fps,
                    bitrate_bps: target.bitrate_bps,
                    hardware: live_hardware,
                    keyframe_interval_secs: live.keyframe_interval_secs,
                    audio_bitrate_bps: stream_audio_bitrate_bps,
                },
                tap.clone(),
            )
            .context("could not start the live H.264 encoder")?;
        Some((tap, frames))
    } else {
        None
    };
    let keyframe_handle = live_plan.as_ref().map(|_| recorder.keyframe_handle());
    let bitrate_handle = live_plan.as_ref().map(|_| recorder.keyframe_handle());
    let fps_handle = live_plan.as_ref().map(|_| recorder.keyframe_handle());

    let mut controller = SessionController::new(recorder);
    controller
        .start(plan.clone())
        .map_err(|error| anyhow::anyhow!("{error}"))?;

    let mut live: Option<LiveSession> = match (live_plan, tap_feed) {
        (Some(live_plan), Some((tap, frames))) => {
            let keyframe = keyframe_handle.context("live encoder handle is missing")?;
            let bitrate = bitrate_handle.context("live encoder handle is missing")?;
            let fps_cap = fps_handle.context("live encoder handle is missing")?;
            let mut config = LiveConfig::new(live_plan.destination.clone());
            if !live_plan.reconnect {
                config.reconnect.max_attempts = 0;
            }
            let adaptive = match (live_plan.adaptive_bitrate, live_target) {
                (true, Some(target)) => Some(AdaptiveBitrateConfig {
                    initial_bps: target.bitrate_bps,
                    min_bps: (target.bitrate_bps / 4)
                        .max(600_000)
                        .min(target.bitrate_bps),
                    max_bps: target.bitrate_bps,
                }),
                _ => None,
            };
            config.adaptive_bitrate = adaptive;
            config.load_balance = match (live_plan.adaptive_bitrate, live_target) {
                (true, Some(target)) => Some(LoadBalanceConfig {
                    fps_cap: target.fps,
                    min_fps: (target.fps / 2).max(15).min(target.fps),
                }),
                _ => None,
            };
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
            let control = LiveEncoderControl {
                request_keyframe: Box::new(move || keyframe.request_keyframe()),
                set_bitrate,
                set_fps_cap,
            };
            Some(LiveSession::start_with_control(
                config, tap, frames, control,
            ))
        }
        _ => None,
    };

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
            let live_error = finish_live(&mut live);
            print_completion(&status);
            if let Some(error) = live_error {
                bail!("recording saved, but the live stream failed: {error}");
            }
            return Ok(());
        }

        if status.state == SessionState::Error {
            if let Some(mut session) = live.take() {
                session.stop();
            }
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
            if let Some(session) = &live {
                let live_status = session.status();
                let bitrate = if live_status.bitrate_kbps > 0 {
                    format!(" · {:.1} Mbps", live_status.bitrate_kbps as f64 / 1000.0)
                } else {
                    String::new()
                };
                let fps_note = if live_status.fps_cap > 0
                    && live_status.fps_cap < live_status.configured_fps
                {
                    format!(" · auto {} FPS cap", live_status.fps_cap)
                } else {
                    String::new()
                };
                eprintln!(
                    "    live: {}{}{} · {} video · {} audio · {:.2} MB · {} reconnects · {} dropped{}",
                    live_status.state.label(),
                    bitrate,
                    fps_note,
                    live_status.frames_sent,
                    live_status.audio_frames_sent,
                    live_status.bytes_sent as f64 / 1_000_000.0,
                    live_status.reconnects,
                    live_status.dropped_video
                        + live_status.dropped_audio
                        + live_status.dropped_source,
                    live_status
                        .last_error
                        .as_deref()
                        .map(|error| format!(" · {error}"))
                        .unwrap_or_default()
                );
            }
        }

        if started.elapsed() > deadline {
            if let Some(mut session) = live.take() {
                session.stop();
            }
            bail!("recording did not finish within the timeout");
        }

        tick = tick.wrapping_add(1);
        sleep(Duration::from_millis(if tick < 20 { 50 } else { 200 }));
    }
}

fn command_inspect(args: &[String]) -> Result<()> {
    let path = args.first().context("inspect needs an MP4 or MOV path")?;
    if args.len() > 1 {
        bail!("inspect takes exactly one path");
    }

    let bytes = std::fs::read(path).with_context(|| format!("could not read {path}"))?;
    let info = legend_core::mp4::inspect(&bytes)
        .with_context(|| format!("{path} is not a readable MP4 or MOV file"))?;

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

/// Map the `--codec` flag to a codec. ProRes names are also accepted with
/// their numeric suffix (for example `prores422hq`).
fn codec_from_flag(value: &str) -> Result<VideoCodec> {
    match value.to_ascii_lowercase().as_str() {
        "h264" | "avc" => Ok(VideoCodec::H264),
        "hevc" | "h265" => Ok(VideoCodec::Hevc),
        "prores-lt" | "prores422lt" | "prores422-lt" => Ok(VideoCodec::ProRes422Lt),
        "prores" | "prores422" => Ok(VideoCodec::ProRes422),
        "prores-hq" | "prores422hq" | "prores422-hq" => Ok(VideoCodec::ProRes422Hq),
        "prores4444" | "prores-4444" => Ok(VideoCodec::ProRes4444),
        other => bail!(
            "unsupported codec {other:?}; use h264, hevc, prores-lt, prores, prores-hq, or prores4444"
        ),
    }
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

/// Stop the live session and report its final state. Returns an error message
/// when the stream ended in a failed state; the recording is unaffected.
fn finish_live(live: &mut Option<LiveSession>) -> Option<String> {
    let mut session = live.take()?;
    session.stop();
    let status = session.status();
    println!("\nLive stream ended: {}", status.state.label());
    println!(
        "  destination: {}\n  {} video frames · {} audio frames · {:.2} MB sent · {} reconnects\n  dropped: {} video, {} audio, {} at source",
        status.destination.as_deref().unwrap_or("(unknown)"),
        status.frames_sent,
        status.audio_frames_sent,
        status.bytes_sent as f64 / 1_000_000.0,
        status.reconnects,
        status.dropped_video,
        status.dropped_audio,
        status.dropped_source,
    );
    if status.bitrate_kbps > 0 {
        let fps = if status.fps_cap > 0 {
            format!(
                " · FPS cap {} ({} changes)",
                status.fps_cap, status.fps_changes
            )
        } else {
            String::new()
        };
        println!(
            "  adaptive bitrate: {:.1} Mbps ({} changes){}",
            status.bitrate_kbps as f64 / 1000.0,
            status.bitrate_changes,
            fps
        );
    }
    if status.state == LiveState::Failed {
        return status
            .message
            .clone()
            .or_else(|| status.last_error.clone())
            .or_else(|| Some("unknown live stream error".into()));
    }
    if status.connections == 0 {
        if let Some(error) = status.last_error.clone() {
            return Some(format!("the live stream never connected: {error}"));
        }
    }
    None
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
    use super::{codec_from_flag, output_directory, resolution_from_flags};
    use legend_core::VideoCodec;
    use legend_settings::ResolutionPreset;
    use std::path::{Path, PathBuf};

    #[test]
    fn codec_flags_include_prores_variants() {
        assert_eq!(codec_from_flag("h264").unwrap(), VideoCodec::H264);
        assert_eq!(codec_from_flag("hevc").unwrap(), VideoCodec::Hevc);
        assert_eq!(
            codec_from_flag("prores-lt").unwrap(),
            VideoCodec::ProRes422Lt
        );
        assert_eq!(codec_from_flag("prores").unwrap(), VideoCodec::ProRes422);
        assert_eq!(
            codec_from_flag("prores-hq").unwrap(),
            VideoCodec::ProRes422Hq
        );
        assert_eq!(
            codec_from_flag("prores4444").unwrap(),
            VideoCodec::ProRes4444
        );
        assert!(codec_from_flag("av1").is_err());
    }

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
