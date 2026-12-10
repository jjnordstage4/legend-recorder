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

int legend_screen_capture_permission_granted(void);
int legend_request_screen_capture_permission(void);
/* Resets this app's stale Screen Recording record, then asks again. Returns
 * the permission state at call time. */
int legend_repair_screen_capture_permission(void);
void legend_open_screen_capture_settings(void);
/* Starts a fresh instance from the current bundle. Returns 1 after the new
 * instance has been handed to LaunchServices; the caller should then quit. */
int legend_relaunch_app(void);
/* Applies Legend's in-app theme to the native window chrome so the title bar
 * does not diverge from the selected light or dark interface. */
void legend_apply_app_appearance(int dark);
/* Starts an asynchronous macOS permission request. The return value is the
 * permission state at call time, not the eventual answer. */
int legend_request_microphone_permission(void);

/* Recorder lifecycle. A recorder handle is single-use at a time but can start
 * a new session after the previous one reaches completed/error.
 *
 * source_kind: 0 = entire display, 1 = window, 2 = region. window_id is a
 * CGWindowID for window capture. Region coordinates and sizes are physical
 * pixels relative to the display, converted to points internally. */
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
                          const char *codec,
                          int hardware_mode,
                          int capture_system_audio,
                          const char *microphone_uid,
                          uint32_t bitrate_bps,
                          int include_cursor,
                          int exclude_legend_windows);
void legend_recorder_set_paused(void *recorder, int paused);
void legend_recorder_stop(void *recorder);
void legend_recorder_free(void *recorder);
char *legend_recorder_snapshot_json(void *recorder);

#ifdef __cplusplus
}
#endif

#endif /* LEGEND_MAC_H */