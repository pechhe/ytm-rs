#ifndef YTM_CORE_H
#define YTM_CORE_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct YtmCoreHandle YtmCoreHandle;
typedef struct YtmDjFilterHandle YtmDjFilterHandle;

void ytm_core_free_string(char *ptr);

YtmCoreHandle *ytm_core_open(const char *data_dir);
void ytm_core_close(YtmCoreHandle *handle);

char *ytm_core_all_tracks_json(const YtmCoreHandle *handle);
bool ytm_core_upsert_track_json(const YtmCoreHandle *handle, const char *track_json, int32_t liked_state);
bool ytm_core_record_play_json(const YtmCoreHandle *handle, const char *track_json);
bool ytm_core_record_skip_json(const YtmCoreHandle *handle, const char *track_json);

char *ytm_core_list_smart_playlists_json(const YtmCoreHandle *handle);
bool ytm_core_upsert_smart_playlist_json(const YtmCoreHandle *handle, const char *playlist_json);
bool ytm_core_delete_smart_playlist(const YtmCoreHandle *handle, const char *id);
char *ytm_core_evaluate_smart_playlist_json(const YtmCoreHandle *handle, const char *playlist_json, bool dj_order, const char *account_scope);

char *ytm_core_list_folders_json(const YtmCoreHandle *handle);
bool ytm_core_upsert_folder(const YtmCoreHandle *handle, const char *id, const char *name, const char *parent_id);
bool ytm_core_toggle_folder(const YtmCoreHandle *handle, const char *id);
bool ytm_core_delete_folder(const YtmCoreHandle *handle, const char *id);
bool ytm_core_assign_playlist_folder(const YtmCoreHandle *handle, const char *folder_id, const char *playlist_id);

char *ytm_core_dj_plan_json(
    const YtmCoreHandle *handle,
    const char *outgoing_video_id,
    const char *incoming_video_id,
    uint8_t preset,
    uint32_t base_crossfade_ms
);
char *ytm_core_dj_order_tracks_json(const char *tracks_json);
char *ytm_core_dj_analyze_pcm_json(
    const YtmCoreHandle *handle,
    const char *video_id,
    const float *samples,
    size_t sample_count,
    uint32_t sample_rate,
    float duration_ms
);

YtmDjFilterHandle *ytm_core_dj_filter_new(uint32_t sample_rate);
void ytm_core_dj_filter_process(
    YtmDjFilterHandle *filter,
    float *samples,
    size_t sample_count,
    size_t channels,
    uint8_t preset,
    float progress_start,
    float progress_end,
    bool incoming
);
void ytm_core_dj_filter_free(YtmDjFilterHandle *filter);

char *ytm_core_import_takeout_liked_csv(const YtmCoreHandle *handle, const char *csv_path);
char *ytm_core_import_takeout_history_json(const YtmCoreHandle *handle, const char *json_path);

char *ytm_core_export_sync_json(const YtmCoreHandle *handle);
int64_t ytm_core_merge_sync_json(const YtmCoreHandle *handle, const char *snapshot_json);

#ifdef __cplusplus
}
#endif

#endif /* YTM_CORE_H */
