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
typedef struct YtmDjAnalyzerHandle YtmDjAnalyzerHandle;
typedef struct YtmQueueHandle YtmQueueHandle;

void ytm_core_free_string(char *ptr);

YtmCoreHandle *ytm_core_open(const char *data_dir);
void ytm_core_close(YtmCoreHandle *handle);

char *ytm_core_all_tracks_json(const YtmCoreHandle *handle);
bool ytm_core_upsert_track_json(const YtmCoreHandle *handle, const char *track_json, int32_t liked_state);
bool ytm_core_set_loved_json(const YtmCoreHandle *handle, const char *track_json, bool loved);
char *ytm_core_recent_history_json(const YtmCoreHandle *handle, size_t limit);
bool ytm_core_record_play_json(const YtmCoreHandle *handle, const char *track_json);
bool ytm_core_record_skip_json(const YtmCoreHandle *handle, const char *track_json);

char *ytm_core_list_smart_playlists_json(const YtmCoreHandle *handle);
bool ytm_core_upsert_smart_playlist_json(const YtmCoreHandle *handle, const char *playlist_json);
bool ytm_core_delete_smart_playlist(const YtmCoreHandle *handle, const char *id);
char *ytm_core_evaluate_smart_playlist_json(const YtmCoreHandle *handle, const char *playlist_json, bool dj_order, const char *account_scope);

// Album lists (album_list). Albums are [{"browse_id","title","artist","art_url"?,"year"?}];
// library true: the library's saved albums as just read, newest first (others are unsaved).
char *ytm_core_saved_albums_json(const YtmCoreHandle *handle);
bool ytm_core_remember_albums_json(const YtmCoreHandle *handle, const char *albums_json, bool library);
char *ytm_core_album_lists_json(const YtmCoreHandle *handle);
bool ytm_core_save_album_list_json(const YtmCoreHandle *handle, const char *list_json);
bool ytm_core_delete_album_list(const YtmCoreHandle *handle, const char *id);
bool ytm_core_add_to_album_list_json(const YtmCoreHandle *handle, const char *list_id, const char *albums_json);
// A list's albums now (a draft too): [{"name","start"?,"end"?,"albums":[{"album","stars","liked_songs","first_liked"}]}].
char *ytm_core_album_list_sections_json(const YtmCoreHandle *handle, const char *list_json);
// Every saved list's albums now, read together: {"<list id>": [sections], ...}; a list
// whose window can't expand isn't there.
char *ytm_core_album_lists_sections_json(const YtmCoreHandle *handle);
char *ytm_core_album_genres_json(const YtmCoreHandle *handle);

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
char *ytm_core_dj_plan_now_json(
    const YtmCoreHandle *handle,
    const char *outgoing_video_id,
    const char *incoming_video_id,
    uint8_t preset,
    double from_ms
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

YtmDjAnalyzerHandle *ytm_core_dj_analyzer_new(uint32_t sample_rate, size_t expected_samples);
void ytm_core_dj_analyzer_push(YtmDjAnalyzerHandle *analyzer, const float *samples, size_t sample_count);
char *ytm_core_dj_analyzer_finish_json(
    YtmDjAnalyzerHandle *analyzer,
    const YtmCoreHandle *handle,
    const char *video_id);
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

// Playback handoff. Serialize calls to each handle. All returned strings
// (including *out_json) are UTF-8 JSON, freed with ytm_core_free_string.
// NULL indicates invalid input/error. now_ms is Unix wall time in milliseconds.
// Pairing JSON includes a key and optional relay {url, access_token}; keep it secret.
// Persist initial_checkpoint with the pairing, then persist the entire updated
// checkpoint atomically before sending or dispatching. codec_new_json requires it.
// open_json accepts escaped JSON base64 strings. NULL from open_json means
// drop this frame, not close the connection.
// local_state events carry {state, playback_generation}; apply pause_local only
// if its playback_generation is still current. The session correlates pull replies.
// See crates/ytm-core/src/handoff/README.md for the JSON schemas and lifecycle.
typedef struct YtmHandoffJoiner YtmHandoffJoiner;
typedef struct YtmHandoffCodec YtmHandoffCodec;
typedef struct YtmHandoffSession YtmHandoffSession;
YtmHandoffJoiner *ytm_core_handoff_join_json(const char *input, uint64_t now_ms, char **out_json);
char *ytm_core_handoff_pairing_receive_json(YtmHandoffJoiner *handle, const char *message, uint64_t now_ms);
void ytm_core_handoff_joiner_free(YtmHandoffJoiner *handle);
YtmHandoffCodec *ytm_core_handoff_codec_new_json(const char *input);
char *ytm_core_handoff_seal_json(YtmHandoffCodec *handle, const char *message, uint64_t now_ms);
char *ytm_core_handoff_open_json(YtmHandoffCodec *handle, const char *frame, uint64_t now_ms);
char *ytm_core_handoff_checkpoint_json(const YtmHandoffCodec *handle);
void ytm_core_handoff_codec_free(YtmHandoffCodec *handle);
YtmHandoffSession *ytm_core_handoff_session_new_json(const char *input);
char *ytm_core_handoff_session_apply_json(YtmHandoffSession *handle, const char *event, uint64_t now_ms);
char *ytm_core_handoff_peer_json(const YtmHandoffSession *handle, uint64_t now_ms);
void ytm_core_handoff_session_free(YtmHandoffSession *handle);
char *ytm_core_handoff_room_id_json(const char *pairing);
// Bytes of the core's JSON for a State (absent fields as null), or -1 if it isn't one.
int64_t ytm_core_handoff_state_size_json(const char *state);

// Network I/O and compressed audio decoding are caller-owned.
typedef struct YtmRadioSession YtmRadioSession;
typedef struct {
    int64_t oldest_ms, live_ms, position_ms, behind_ms, anchor_ms;
} YtmRadioSpan;
typedef struct {
    uint64_t sequence;
    int64_t at_ms, line_ms; // at_ms = anchor_ms + line_ms
    int32_t codec; // 1 = MP3, 2 = ADTS AAC (including HE-AAC)
} YtmRadioBlock;

// Serialize writers. Concurrent reads are allowed; destroy only after all calls finish.
YtmRadioSession *ytm_radio_create(void);
void ytm_radio_destroy(YtmRadioSession *handle);
bool ytm_radio_start_body(const YtmRadioSession *handle, const char *content_type, size_t icy_interval);
// segment_ms == 0: arbitrary stream-body bytes. > 0: complete HLS segment.
bool ytm_radio_push(const YtmRadioSession *handle, const uint8_t *data, size_t size, int64_t arrival_ms, int64_t segment_ms);
bool ytm_radio_set_title(const YtmRadioSession *handle, const char *title);
char *ytm_radio_title(const YtmRadioSession *handle);
// On success, initializes *span. The caller need not initialize it first.
bool ytm_radio_span_at(const YtmRadioSession *handle, int64_t position_ms, YtmRadioSpan *span);
// Live at now_ms (where playing live plays; see Timeshift::live_at) and the stream's
// hold-back, for ytm_radio_still_live. False while nothing is held.
bool ytm_radio_live_at(const YtmRadioSession *handle, int64_t now_ms, int64_t *live_ms, int64_t *hold_back_ms);
// Whether playback behind_ms behind live is live, given whether it was last time.
bool ytm_radio_still_live(bool was, int64_t behind_ms, int64_t hold_back_ms);
// Resolve a position to an independent read cursor; UINT64_MAX if empty.
uint64_t ytm_radio_seek(const YtmRadioSession *handle, int64_t position_ms);
// Returns bytes needed, without copying if capacity is insufficient; 0 if not yet held.
// A non-null info is initialized on success. If sequence has aged out, it
// describes the oldest remaining block instead.
size_t ytm_radio_read(const YtmRadioSession *handle, uint64_t sequence, uint8_t *data, size_t capacity, YtmRadioBlock *info);
// Pass the selected stream window, decoded to mono 16 kHz float PCM.
char *ytm_radio_fingerprint_json(const float *mono_16k, size_t frames);
char *ytm_radio_playlist_json(const char *base, const char *body);
char *ytm_radio_directory_json(const char *body);
// NTS Discover (crate::nts): an address to fetch (kind: mixtapes, genres, moods, recent,
// genre/mood with an ID, search with words, episode with its path; NULL for anything
// else), how long its answer stays good, and its answers read: the Infinite Mixtapes as
// stations (body NULL: those built in), genres or moods ([{"id","name"}]), a list of
// episodes ({"cards","total"}), and an episode with its tracklist, `songs` to search for
// row by row (null where a row names none) and `playlist_name`. NULL if not readable.
char *ytm_nts_url(const char *kind, const char *value, size_t offset);
int64_t ytm_nts_fresh_ms(const char *url);
char *ytm_nts_mixtapes_json(const char *body);
char *ytm_nts_tags_json(const char *body, bool moods);
char *ytm_nts_list_json(const char *body, size_t offset);
char *ytm_nts_episode_json(const char *body);
// Station logos (radio::logo): the directory questions to ask in turn, what an answer
// knows ({"favicon","homepage"}, or NULL), the pictures to try best first (any argument
// may be NULL), whether a picture's size makes a logo, whether an HTTP status (asked of
// `asked`, answered from `answered`, where its redirects ended) is a miss that won't pass,
// whether an answer that's no picture at all is, whether a download stopped at its cap is
// (`content_type` may be NULL), whether the station's homepage answered from its own site
// (else a look settles nothing), how long to wait before looking again (0: not this run),
// and the limits
// on each download ({"max_bytes","max_page_bytes","max_answer_bytes","max_redirects",
// "deadline_secs","kept_side"}).
char *ytm_radio_logo_lookups_json(const char *stream_url, const char *name);
char *ytm_radio_logo_lead_json(const char *body, const char *stream_url, const char *name);
char *ytm_radio_logo_candidates_json(const char *homepage, const char *html, const char *favicon);
bool ytm_radio_logo_usable(uint32_t width, uint32_t height);
bool ytm_radio_logo_gone(uint16_t status, const char *asked, const char *answered);
bool ytm_radio_logo_no_picture_gone(const char *asked, const char *answered);
bool ytm_radio_logo_too_big_gone(const char *asked, const char *answered, const char *content_type);
bool ytm_radio_logo_page_answered(const char *homepage, const char *answered);
uint64_t ytm_radio_logo_retry_secs(uint32_t attempt);
char *ytm_radio_logo_limits_json(void);
// What to fetch for a station's shows: a JSON array of URLs; NULL with no schedule source.
char *ytm_radio_show_requests_json(const char *station_url, int64_t now_ms);
// responses: [{"url": ..., "body": ...}]. Returns {"shows": [...], "refresh_at_ms": ...,
// "more_requests": [...]}: fetch those next and call again with every response. NULL if
// none could be read.
char *ytm_radio_lineup_json(const char *station_url, const char *responses, int64_t now_ms);
// Following shows (see radio::follow). What to fetch for the shows ahead, read with
// ytm_radio_lineup_json; NULL with no schedule source.
char *ytm_radio_ahead_requests_json(const char *station_url, int64_t now_ms);
// Which of stations (JSON [url]) have a show followed on their network: [url].
char *ytm_radio_stations_to_read_json(const char *follows, const char *stations);
// [follow ID or null] for each of shows ([Show]) on the station, from follows ([Follow]).
char *ytm_radio_followed_json(const char *follows, const char *station_url, const char *shows);
// The responses ([{"url", "body"}]) to requests (a JSON array: ytm_radio_ahead_requests_json's,
// or the line-up's ytm_radio_show_requests_json's) made at now_ms, those that failed left
// out, read: {"shows": [Show], "complete", "known": [[from, to]]}, complete only if every one
// was answered and read; a complete read says what's on from now_ms to its last show's end.
// NULL if none could be.
char *ytm_radio_schedule_read_json(const char *station_url, const char *requests, const char *responses, int64_t now_ms);
// schedule ({"shows", "complete", "known"}) with fresh (a later read of the station's shows,
// the same shape) taken in where fresh says what's on, the rest kept.
char *ytm_radio_ahead_overlay_json(const char *schedule, const char *fresh);
// {"follows", "stations": [{"url", "name", "shows", "complete"}], "now_ms", "heads_up", "cap",
// "pending"} -> {"remove": [id], "add": [Alert], "next": [{follow_id, station_url,
// station_name, title, hosts, start_ms, end_ms}]}. A pending alert is cancelled only where a
// station's read says its airing is gone (complete, or where its shows run unbroken), or
// for a show unfollowed or a heads-up switched off.
char *ytm_radio_alert_plan_json(const char *request);

char *ytm_core_radio_stations_json(const YtmCoreHandle *handle);
bool ytm_core_radio_save_station(const YtmCoreHandle *handle, const char *url, const char *name);
char *ytm_core_radio_follows_json(const YtmCoreHandle *handle);
// The Follow kept for show (a Show as JSON), or NULL for a station without a schedule.
char *ytm_core_radio_follow_json(const YtmCoreHandle *handle, const char *station_url, const char *station_name, const char *show, int64_t now_ms);
bool ytm_core_radio_unfollow(const YtmCoreHandle *handle, const char *follow_id, int64_t now_ms);
bool ytm_core_radio_remove_station(const YtmCoreHandle *handle, const char *url);
// The user's stations whose logo is yet to be looked for ([{"url","name","generation"}]),
// and what looking found (an address, or "" for none): kept, and true, only while the
// station is still that generation and has none.
char *ytm_core_radio_logos_wanted_json(const YtmCoreHandle *handle);
bool ytm_core_radio_set_logo(const YtmCoreHandle *handle, const char *url, int64_t generation, const char *logo);
char *ytm_core_radio_captures_json(const YtmCoreHandle *handle, size_t limit);
bool ytm_core_radio_save_capture_json(const YtmCoreHandle *handle, const char *body);
/* The capture of `title` by `artist` on `station` heard within `within_ms` of `at_ms` (the
 * nearest), as JSON; NULL if there's none. Free with ytm_core_free_string. */
char *ytm_core_radio_capture_near_json(const YtmCoreHandle *handle, const char *station, const char *title,
                                       const char *artist, int64_t at_ms, int64_t within_ms);
bool ytm_core_radio_remove_capture(const YtmCoreHandle *handle, const char *id);

/* Queue model (shared desktop / iOS playback queue) */
YtmQueueHandle *ytm_core_queue_new(void);
YtmQueueHandle *ytm_core_queue_from_json(const char *state_json);
void ytm_core_queue_free(YtmQueueHandle *handle);
char *ytm_core_queue_export_json(const YtmQueueHandle *handle);
bool ytm_core_queue_import_json(YtmQueueHandle *handle, const char *state_json);

char *ytm_core_queue_snapshot_json(const YtmQueueHandle *handle);
char *ytm_core_queue_auto_ids_json(const YtmQueueHandle *handle);
char *ytm_core_queue_peek_next_json(const YtmQueueHandle *handle);
bool ytm_core_queue_needs_choice(const YtmQueueHandle *handle);

bool ytm_core_queue_add_to_queue_json(YtmQueueHandle *handle, const char *tracks_json);
bool ytm_core_queue_play_next_json(YtmQueueHandle *handle, const char *tracks_json);
/* Returns 0 = played, 1 = needs_choice (manual non-empty), 2 = empty, -1 = error (including out-of-range start_index). */
int32_t ytm_core_queue_play_from_context_json(
    YtmQueueHandle *handle,
    const char *context_json,
    const char *tracks_json,
    size_t start_index
);
bool ytm_core_queue_play_now_json(
    YtmQueueHandle *handle,
    const char *context_json,
    const char *tracks_json,
    size_t start_index
);
bool ytm_core_queue_append_to_context_json(
    YtmQueueHandle *handle,
    const char *context_id,
    const char *tracks_json
);

char *ytm_core_queue_advance_json(YtmQueueHandle *handle);
char *ytm_core_queue_next_json(YtmQueueHandle *handle);
char *ytm_core_queue_previous_json(YtmQueueHandle *handle);

bool ytm_core_queue_set_shuffle(YtmQueueHandle *handle, bool enabled);
bool ytm_core_queue_toggle_shuffle(YtmQueueHandle *handle);
/* repeat: 0 = off, 1 = all, 2 = one */
bool ytm_core_queue_set_repeat(YtmQueueHandle *handle, uint8_t repeat);
uint8_t ytm_core_queue_cycle_repeat(YtmQueueHandle *handle);

bool ytm_core_queue_remove_manual(YtmQueueHandle *handle, size_t index);
bool ytm_core_queue_remove_auto(YtmQueueHandle *handle, size_t index);
bool ytm_core_queue_move_manual(YtmQueueHandle *handle, size_t from_index, size_t to_index);
bool ytm_core_queue_move_auto_to_manual(YtmQueueHandle *handle, size_t auto_index, size_t manual_index);
bool ytm_core_queue_clear_manual(YtmQueueHandle *handle);
char *ytm_core_queue_jump_to_manual_json(YtmQueueHandle *handle, size_t index);
char *ytm_core_queue_jump_to_auto_json(YtmQueueHandle *handle, size_t index);
/* order_json: a JSON array of indices into `auto`, each once (DJ mixing's harmonic order). */
bool ytm_core_queue_reorder_auto_json(YtmQueueHandle *handle, const char *order_json);

/* Listen Later (songs + grouped albums with automatic listened tracking) */
char *ytm_core_list_listen_later_json(const YtmCoreHandle *handle);
/* Returns 0 = added, 1 = moved back from Listened, 2 = already saved, -1 = error. */
int32_t ytm_core_save_listen_later_song_json(const YtmCoreHandle *handle, const char *input_json);
int32_t ytm_core_save_listen_later_album_json(const YtmCoreHandle *handle, const char *input_json);
bool ytm_core_set_listen_later_album_tracks_json(const YtmCoreHandle *handle, const char *album_id, const char *tracks_json);
bool ytm_core_mark_listen_later_heard(const YtmCoreHandle *handle, const char *video_id);
bool ytm_core_set_listen_later_listened(const YtmCoreHandle *handle, const char *id, bool listened);
bool ytm_core_remove_listen_later(const YtmCoreHandle *handle, const char *id);
int32_t ytm_core_clear_listened_listen_later(const YtmCoreHandle *handle);
bool ytm_core_meets_listen_threshold(double position_secs, double duration_secs, bool finished);

/* Local "Your Music" Home shelves, track display overrides, and automatic normalization */
char *ytm_core_local_home_json(const YtmCoreHandle *handle, int64_t now_secs);
char *ytm_core_list_display_overrides_json(const YtmCoreHandle *handle);
bool ytm_core_set_display_override(
    const YtmCoreHandle *handle,
    const char *video_id,
    const char *title,
    const char *artist,
    const char *album
);
bool ytm_core_clear_display_override(const YtmCoreHandle *handle, const char *video_id);
char *ytm_core_normalize_track_json(const char *raw_title, const char *raw_artist, bool has_album);
char *ytm_core_saved_labels_json(const YtmCoreHandle *handle);
bool ytm_core_save_label_json(const YtmCoreHandle *handle, const char *label_json);
bool ytm_core_remove_saved_label(const YtmCoreHandle *handle, const char *id);
char *ytm_core_get_library_layout_json(const YtmCoreHandle *handle);
bool ytm_core_save_library_layout_json(const YtmCoreHandle *handle, const char *json);
char *ytm_core_export_light_sync_json(const YtmCoreHandle *handle);

#ifdef __cplusplus
}
#endif

#endif /* YTM_CORE_H */
