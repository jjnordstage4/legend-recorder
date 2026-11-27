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

int legend_request_screen_capture_permission(void);
/* Starts an asynchronous macOS permission request. The return value is the
 * permission state at call time, not the eventual answer. */
int legend_request_microphone_permission(void);

/* Recorder lifecycle. A recorder handle is single-use at a time but can start
 * a new session after the previous one reaches completed/error. */
void *legend_recorder_create(void);
int legend_recorder_start(void *recorder,
                          const char *path,
                          uint32_t display_id,
                          uint32_t width,
                          uint32_t height,
                          uint32_t fps,
                          const char *codec,
                          int hardware_mode,
                          int capture_system_audio,
                          const char *microphone_uid,
                          uint32_t bitrate_bps,
                          int include_cursor);
void legend_recorder_set_paused(void *recorder, int paused);
void legend_recorder_stop(void *recorder);
void legend_recorder_free(void *recorder);
char *legend_recorder_snapshot_json(void *recorder);

#ifdef __cplusplus
}
#endif

#endif /* LEGEND_MAC_H */