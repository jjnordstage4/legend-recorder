#ifndef LEGEND_MAC_H
#define LEGEND_MAC_H

#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* Discovery and permissions. Returned C strings must be freed with
 * legend_string_free(). */
char *legend_capabilities_json(void);
void legend_string_free(char *value);

/* macOS Keychain generic-password items for live stream keys. Implemented in
 * LegendNative.swift with the Security framework. The service is the app
 * bundle identifier; the account is a profile-scoped item name.
 * legend_keychain_set returns 0 on success or a negative OSStatus.
 * legend_keychain_get returns a malloc'd UTF-8 string (free with
 * legend_string_free) and sets *found to 1; it returns NULL when missing or on
 * error. legend_keychain_delete returns 0 when the item is gone. */
int legend_keychain_set(const char *service, const char *account, const char *secret);
char *legend_keychain_get(const char *service, const char *account, int *found);
int legend_keychain_delete(const char *service, const char *account);

/* System power and performance state from Swift-native ProcessInfo and
 * CoreGraphics APIs, returned as JSON (free with legend_string_free).
 * Fields: native_layer, thermal_state, low_power_mode, processor_count,
 * active_processor_count, physical_memory_bytes, display_pixel_width,
 * display_pixel_height, display_refresh_hz, recording_activity. */
char *legend_performance_json(void);
/* Keep the process responsive during recording without letting the Mac sleep.
 * low_impact uses background-friendly scheduling instead of user-initiated
 * scheduling. Both calls are idempotent and run on the app side of the C ABI. */
int legend_begin_recording_activity(int low_impact);
void legend_end_recording_activity(void);

int legend_screen_capture_permission_granted(void);
int legend_request_screen_capture_permission(void);
/* Resets this app's stale Screen Recording record, then asks again. Returns
 * the permission state at call time. */
int legend_repair_screen_capture_permission(void);
void legend_open_screen_capture_settings(void);
/* Starts a fresh instance from the current bundle. Returns 1 after the new
 * instance has been handed to LaunchServices; the caller should then quit. */
int legend_relaunch_app(void);
/* Replaces the general pasteboard contents with a UTF-8 string. */
void legend_clipboard_set(const char *text);
/* Starts an asynchronous macOS permission request. The return value is the
 * permission state at call time, not the eventual answer. */
int legend_request_microphone_permission(void);

/* Recorder lifecycle. A recorder handle is single-use at a time but can start
 * a new session after the previous one reaches completed/error.
 *
 * source_kind: 0 = entire display, 1 = window, 2 = region. window_id is a
 * CGWindowID for window capture. Region coordinates and sizes are physical
 * pixels relative to the display, converted to points internally.
 *
 * An empty path starts a stream-only session: capture and the configured live
 * encoder run, but no AVAssetWriter or file is created. That needs a stream
 * encoder configured with legend_recorder_configure_stream first.
 * keyframe_interval_secs (1-10) sets the recording keyframe interval for
 * H.264/HEVC; ProRes ignores it. */
void *legend_recorder_create(void);
int legend_recorder_start(void *recorder,
                          const char *path,
                          uint32_t display_id,
                          uint32_t source_kind,
                          uint64_t window_id,
                          uint32_t region_x,
                          uint32_t region_y,
                          uint32_t region_width,
                          uint32_t region_height,
                          uint32_t width,
                          uint32_t height,
                          uint32_t fps,
                          const char *codec, /* h264, hevc, prores422lt, prores422, prores422hq, prores4444 */
                          int hardware_mode, /* 0 auto, 1 prefer, 2 require GPU, 3 software CPU */
                          int capture_system_audio,
                          const char *microphone_uid,
                          uint32_t bitrate_bps,
                          uint32_t audio_bitrate_bps,
                          int include_cursor,
                          int exclude_legend_windows,
                          int low_impact,
                          uint32_t keyframe_interval_secs);
void legend_recorder_set_paused(void *recorder, int paused);
void legend_recorder_stop(void *recorder);
void legend_recorder_free(void *recorder);
char *legend_recorder_snapshot_json(void *recorder);

/* Live stream tap. A second VideoToolbox H.264 encoder runs beside the
 * recording writer so the MP4 path is unchanged. The sink is called on the
 * encoder thread and must not block. Kinds:
 *   0 = H.264 parameter sets: [u16 sps_len][sps][u16 pps_len][pps]
 *   1 = H.264 access unit in AVCC (4-byte length-prefixed) form
 *   2 = AAC AudioSpecificConfig
 *   3 = raw AAC access unit
 * lengths are big-endian; timestamps are microseconds on the capture clock. */
typedef void (*LegendStreamSink)(void *context,
                                 uint32_t kind,
                                 const uint8_t *data,
                                 uint32_t size,
                                 int64_t pts_us,
                                 int64_t dts_us,
                                 int keyframe);

/* Configure the live encoder for the next recording. Call while idle.
 * width/height/fps are the live target, not the recording size: frames from
 * the capture buffer are scaled with VTPixelTransferSession when needed,
 * frames above the live FPS cap are rejected before any scaling work, and at
 * most two frames wait in VideoToolbox so a slow live encoder never
 * backpressures the recording. Live scaling and encoding run at utility
 * priority so recording, the interface, and other apps keep priority.
 * keyframe_interval_secs: 1-10 seconds between H.264 keyframes (also enforced
 * by duration so variable-frame-rate low-impact captures keep the interval).
 * audio_bitrate_bps: 0 sends no live audio; otherwise 32000-320000 selects a
 * mixed AAC-LC 48 kHz stereo program track built from the recording's enabled
 * system audio and microphone inputs. Returns 0 on success, -2 while a
 * recording is active, -4 for invalid parameters, -6 if the video encoder
 * could not be created, and -7 if the AAC encoder could not be created. */
int legend_recorder_configure_stream(void *recorder,
                                     uint32_t width,
                                     uint32_t height,
                                     uint32_t fps,
                                     uint32_t bitrate_bps,
                                     uint32_t keyframe_interval_secs,
                                     int hardware_mode,
                                     uint32_t audio_bitrate_bps,
                                     void *context,
                                     LegendStreamSink sink);
/* Ask the live encoder to start the next frame with a keyframe. */
void legend_recorder_request_keyframe(void *recorder);

/* Change the live H.264 average bitrate while encoding (adaptive bitrate).
 * The MP4 encoder is not affected. Returns 0 on success, -1 when no live
 * encoder is configured, and -4 for a bitrate outside 200000-200000000 bps. */
int legend_recorder_set_stream_bitrate(void *recorder, uint32_t bitrate_bps);

/* Change the live H.264 frame-rate cap while encoding (system-load balancing).
 * The encoder skips frames above this cap; the MP4 encoder is not affected.
 * Returns 0 on success, -1 when no live encoder is configured, and -4 for a
 * frame rate outside 5-60 FPS. */
int legend_recorder_set_stream_fps(void *recorder, uint32_t fps);

/* Change the capture frame-rate cap while recording (Frame Guard). The new cap
 * updates ScreenCaptureKit's minimumFrameInterval so the screen capture
 * composites and delivers fewer frames at the source, slows the pacing timer
 * in balanced mode, and caps incoming frames in low-impact mode. Returns 0 on
 * success, -1 for a null handle, and -4 for a frame rate outside 1-240 FPS. */
int legend_recorder_set_capture_fps(void *recorder, uint32_t fps);

/* Stop and remove the configured live encoder. Returns 0 on success, -1 for a
 * null handle, or -2 while a recording is active. */
int legend_recorder_clear_stream(void *recorder);

/* Stop the live encoders immediately while a recording keeps running. Local
 * recording continues at full quality; the next start configures live again.
 * Returns 0 on success or -1 for a null handle. */
int legend_recorder_suspend_stream(void *recorder);

/* Global recording hotkeys, registered with Carbon RegisterEventHotKey. They
 * work while another app is frontmost and need no Accessibility permission.
 * The handler runs on the main thread with action 1 = toggle recording
 * (Option-Command-R) or 2 = pause/resume (Option-Command-P). The handler
 * pointer must stay valid until legend_hotkeys_unregister is called.
 * legend_hotkeys_register returns 0 when both hotkeys are active. */
typedef void (*LegendHotkeyHandler)(uint32_t action);
int legend_hotkeys_register(LegendHotkeyHandler handler);
void legend_hotkeys_unregister(void);

/* Save one PNG screenshot of the selected source with the system
 * screencapture tool. source_kind: 0 = entire display, 1 = window, 2 = region
 * in physical display pixels relative to the display. Blocks until the file is
 * written and includes whatever is on screen, including Legend's own window
 * when it overlaps the source. Returns 0 on success, -1 for bad arguments, -2
 * when the display is unavailable, -3 when the capture fails, and -4 when the
 * PNG file is not created. */
int legend_take_screenshot(const char *path,
                          uint32_t display_id,
                          uint32_t source_kind,
                          uint64_t window_id,
                          uint32_t region_x,
                          uint32_t region_y,
                          uint32_t region_width,
                          uint32_t region_height,
                          int include_cursor);


/* Streaming sign-in window (WKWebView) used by the Meta and TikTok OAuth
 * flows. Opens a window at `url` and calls `callback` once with the first URL
 * that starts with `redirectPrefix`, or with NULL when the user closes the
 * window or `timeoutSeconds` passes. `callback` runs on the main thread.
 * Result strings point to memory valid only during the callback.
 * legend_oauth_web_login must be called from any thread; only one window is
 * active at a time (a new call closes the previous window with NULL).
 * legend_oauth_web_cancel closes the active window with NULL. */
typedef void (*LegendWebLoginCallback)(void *context, const char *finalURL);
void legend_oauth_web_login(const char *url,
                            const char *redirectPrefix,
                            double timeoutSeconds,
                            void *context,
                            LegendWebLoginCallback callback);
void legend_oauth_web_cancel(void);

#ifdef __cplusplus
}
#endif

#endif /* LEGEND_MAC_H */