#![allow(clippy::missing_safety_doc)]
//! C ABI FFI layer for Swift / iOS (YtmCore.xcframework).
//!
//! All returned heap-allocated C strings must be freed with \`ytm_core_free_string\`.
//! All JSON-returning functions return UTF-8 JSON or NULL on invalid input / error.

use std::ffi::{CStr, CString, c_char};
use std::path::Path;
use std::sync::Arc;

use crate::dj::{self, DjDeckFilter, DjPreset};
use crate::library_db::{DjAnalysis, LibraryDb, SyncSnapshot, TrackInput, TrackRecord, now_unix};
use crate::queue::{PlayContext, PlayFromContextOutcome, Queue, Repeat};
use crate::smart_playlist::{self, SmartPlaylist};

pub struct YtmCoreHandle {
    db: Arc<LibraryDb>,
}

pub struct YtmDjFilterHandle {
    filter: DjDeckFilter,
}

pub struct YtmQueueHandle {
    queue: Queue,
}

fn cstr_to_str<'a>(ptr: *const c_char) -> Option<&'a str> {
    if ptr.is_null() {
        return None;
    }
    // SAFETY: Caller passes a valid NUL-terminated UTF-8 C string.
    unsafe { CStr::from_ptr(ptr) }.to_str().ok()
}

fn into_c_string(s: String) -> *mut c_char {
    CString::new(s).map(CString::into_raw).unwrap_or(std::ptr::null_mut())
}

fn json_c_string<T: serde::Serialize>(val: &T) -> *mut c_char {
    serde_json::to_string(val).ok().map(into_c_string).unwrap_or(std::ptr::null_mut())
}

/// Free a string previously returned by any \`ytm_core_*\` function.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_free_string(ptr: *mut c_char) {
    if !ptr.is_null() {
        // SAFETY: ptr was allocated by CString::into_raw in this library.
        unsafe {
            let _ = CString::from_raw(ptr);
        }
    }
}

/// Open (or create) the local SQLite library.db inside \`data_dir\`.
/// Returns NULL on error.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_open(data_dir: *const c_char) -> *mut YtmCoreHandle {
    let Some(dir) = cstr_to_str(data_dir) else {
        return std::ptr::null_mut();
    };
    match LibraryDb::open(Path::new(dir)) {
        Ok(db) => Box::into_raw(Box::new(YtmCoreHandle { db })),
        Err(_) => std::ptr::null_mut(),
    }
}

/// Close and free a \`YtmCoreHandle\`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_close(handle: *mut YtmCoreHandle) {
    if !handle.is_null() {
        // SAFETY: handle was created by ytm_core_open.
        unsafe {
            let _ = Box::from_raw(handle);
        }
    }
}

/// Return all indexed tracks as a JSON array of \`TrackRecord\`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_all_tracks_json(handle: *const YtmCoreHandle) -> *mut c_char {
    let Some(h) = (unsafe { handle.as_ref() }) else {
        return std::ptr::null_mut();
    };
    match h.db.all_tracks() {
        Ok(tracks) => json_c_string(&tracks),
        Err(_) => std::ptr::null_mut(),
    }
}

/// Upsert a track from JSON (\`TrackInput\`). \`liked_state\`: 1 = liked, 0 = unliked, -1 = unchanged.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_upsert_track_json(
    handle: *const YtmCoreHandle,
    track_json: *const c_char,
    liked_state: i32,
) -> bool {
    let (Some(h), Some(json)) = (unsafe { handle.as_ref() }, cstr_to_str(track_json)) else {
        return false;
    };
    let Ok(input) = serde_json::from_str::<TrackInput>(json) else {
        return false;
    };
    let liked = match liked_state {
        1 => Some(true),
        0 => Some(false),
        _ => None,
    };
    h.db.upsert_track(&input, liked).is_ok()
}

/// Increment play_count and update last_played_at for a track (\`TrackInput\` JSON).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_record_play_json(handle: *const YtmCoreHandle, track_json: *const c_char) -> bool {
    let (Some(h), Some(json)) = (unsafe { handle.as_ref() }, cstr_to_str(track_json)) else {
        return false;
    };
    let Ok(input) = serde_json::from_str::<TrackInput>(json) else {
        return false;
    };
    h.db.record_play_input(&input).is_ok()
}

/// Increment skip_count for a track (\`TrackInput\` JSON).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_record_skip_json(handle: *const YtmCoreHandle, track_json: *const c_char) -> bool {
    let (Some(h), Some(json)) = (unsafe { handle.as_ref() }, cstr_to_str(track_json)) else {
        return false;
    };
    let Ok(input) = serde_json::from_str::<TrackInput>(json) else {
        return false;
    };
    h.db.record_skip_input(&input).is_ok()
}

/// List all Smart Playlists as JSON.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_list_smart_playlists_json(handle: *const YtmCoreHandle) -> *mut c_char {
    let Some(h) = (unsafe { handle.as_ref() }) else {
        return std::ptr::null_mut();
    };
    match h.db.list_smart_playlists() {
        Ok(list) => json_c_string(&list),
        Err(_) => std::ptr::null_mut(),
    }
}

/// Save (insert or update) a Smart Playlist from JSON.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_upsert_smart_playlist_json(
    handle: *const YtmCoreHandle,
    playlist_json: *const c_char,
) -> bool {
    let (Some(h), Some(json)) = (unsafe { handle.as_ref() }, cstr_to_str(playlist_json)) else {
        return false;
    };
    let Ok(sp) = serde_json::from_str::<SmartPlaylist>(json) else {
        return false;
    };
    h.db.upsert_smart_playlist(&sp).is_ok()
}

/// Delete a Smart Playlist by ID.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_delete_smart_playlist(handle: *const YtmCoreHandle, id: *const c_char) -> bool {
    let (Some(h), Some(id)) = (unsafe { handle.as_ref() }, cstr_to_str(id)) else {
        return false;
    };
    h.db.delete_smart_playlist(id).is_ok()
}

/// Evaluate a Smart Playlist JSON against all tracks in the DB (optionally harmonic DJ-ordered).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_evaluate_smart_playlist_json(
    handle: *const YtmCoreHandle,
    playlist_json: *const c_char,
    dj_order: bool,
) -> *mut c_char {
    let (Some(h), Some(json)) = (unsafe { handle.as_ref() }, cstr_to_str(playlist_json)) else {
        return std::ptr::null_mut();
    };
    let Ok(sp) = serde_json::from_str::<SmartPlaylist>(json) else {
        return std::ptr::null_mut();
    };
    let Ok(tracks) = h.db.all_tracks() else {
        return std::ptr::null_mut();
    };
    let mut matched = smart_playlist::evaluate(&sp, &tracks, now_unix());
    if dj_order {
        matched = dj::order_for_dj_mix(&matched);
    }
    json_c_string(&matched)
}

/// List all playlist folders as JSON.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_list_folders_json(handle: *const YtmCoreHandle) -> *mut c_char {
    let Some(h) = (unsafe { handle.as_ref() }) else {
        return std::ptr::null_mut();
    };
    match h.db.list_folders() {
        Ok(folders) => json_c_string(&folders),
        Err(_) => std::ptr::null_mut(),
    }
}

/// Create or rename a playlist folder. \`parent_id\` may be NULL.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_upsert_folder(
    handle: *const YtmCoreHandle,
    id: *const c_char,
    name: *const c_char,
    parent_id: *const c_char,
) -> bool {
    let (Some(h), Some(id), Some(name)) = (unsafe { handle.as_ref() }, cstr_to_str(id), cstr_to_str(name)) else {
        return false;
    };
    let parent = cstr_to_str(parent_id).filter(|s| !s.is_empty());
    h.db.upsert_folder(id, name, parent, None).is_ok()
}

/// Toggle collapsed state of a folder.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_toggle_folder(handle: *const YtmCoreHandle, id: *const c_char) -> bool {
    let (Some(h), Some(id)) = (unsafe { handle.as_ref() }, cstr_to_str(id)) else {
        return false;
    };
    h.db.toggle_folder_collapsed(id).is_ok()
}

/// Delete a playlist folder.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_delete_folder(handle: *const YtmCoreHandle, id: *const c_char) -> bool {
    let (Some(h), Some(id)) = (unsafe { handle.as_ref() }, cstr_to_str(id)) else {
        return false;
    };
    h.db.delete_folder(id).is_ok()
}

/// Assign a playlist ID into a folder (or remove from folders if \`folder_id\` is NULL/empty).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_assign_playlist_folder(
    handle: *const YtmCoreHandle,
    folder_id: *const c_char,
    playlist_id: *const c_char,
) -> bool {
    let (Some(h), Some(pid)) = (unsafe { handle.as_ref() }, cstr_to_str(playlist_id)) else {
        return false;
    };
    match cstr_to_str(folder_id).filter(|s| !s.is_empty()) {
        Some(fid) => h.db.assign_playlist_to_folder(fid, pid).is_ok(),
        None => h.db.remove_playlist_from_folders(pid).is_ok(),
    }
}

/// Plan a DJ transition between two video IDs stored in \`library.db\`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_dj_plan_json(
    handle: *const YtmCoreHandle,
    outgoing_video_id: *const c_char,
    incoming_video_id: *const c_char,
    preset: u8,
    base_crossfade_ms: u32,
) -> *mut c_char {
    let Some(h) = (unsafe { handle.as_ref() }) else {
        return std::ptr::null_mut();
    };
    let out_a = cstr_to_str(outgoing_video_id).and_then(|id| h.db.get_dj_analysis(id).ok().flatten());
    let in_b = cstr_to_str(incoming_video_id).and_then(|id| h.db.get_dj_analysis(id).ok().flatten());
    let plan = dj::plan_transition(out_a.as_ref(), in_b.as_ref(), DjPreset::from_u8(preset), base_crossfade_ms);
    json_c_string(&plan)
}

/// Reorder a JSON array of \`TrackRecord\` for harmonic + BPM DJ mixing.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_dj_order_tracks_json(tracks_json: *const c_char) -> *mut c_char {
    let Some(json) = cstr_to_str(tracks_json) else {
        return std::ptr::null_mut();
    };
    let Ok(tracks) = serde_json::from_str::<Vec<TrackRecord>>(json) else {
        return std::ptr::null_mut();
    };
    let ordered = dj::order_for_dj_mix(&tracks);
    json_c_string(&ordered)
}

/// Analyze a buffer of mono f32 PCM samples for BPM, beat offset, Camelot key, and cues.
/// If \`handle\` and \`video_id\` are non-null, also caches the result in SQLite.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_dj_analyze_pcm_json(
    handle: *const YtmCoreHandle,
    video_id: *const c_char,
    samples: *const f32,
    sample_count: usize,
    sample_rate: u32,
    duration_ms: f32,
) -> *mut c_char {
    if samples.is_null() || sample_count == 0 || sample_rate == 0 {
        return std::ptr::null_mut();
    }
    // SAFETY: Caller provides a valid buffer of \`sample_count\` f32 samples.
    let mono = unsafe { std::slice::from_raw_parts(samples, sample_count) };
    let analysis: DjAnalysis = dj::analyze_mono(mono, sample_rate, duration_ms);
    if let (Some(h), Some(vid)) = (unsafe { handle.as_ref() }, cstr_to_str(video_id)) {
        let _ = h.db.save_dj_analysis(vid, &analysis);
    }
    json_c_string(&analysis)
}

/// Create a per-deck real-time DJ transition DSP filter for iOS AVAudioEngine.
#[unsafe(no_mangle)]
pub extern "C" fn ytm_core_dj_filter_new(sample_rate: u32) -> *mut YtmDjFilterHandle {
    Box::into_raw(Box::new(YtmDjFilterHandle {
        filter: DjDeckFilter::new(sample_rate),
    }))
}

/// Process interleaved or mono PCM samples in-place through the DJ transition filter.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_dj_filter_process(
    filter: *mut YtmDjFilterHandle,
    samples: *mut f32,
    sample_count: usize,
    channels: usize,
    preset: u8,
    progress_start: f32,
    progress_end: f32,
    incoming: bool,
) {
    let Some(f) = (unsafe { filter.as_mut() }) else {
        return;
    };
    if samples.is_null() || sample_count == 0 {
        return;
    }
    let ch = channels.max(1);
    let preset = DjPreset::from_u8(preset);
    // SAFETY: Caller provides a mutable buffer of \`sample_count\` f32 samples.
    let buf = unsafe { std::slice::from_raw_parts_mut(samples, sample_count) };
    let frames = (sample_count / ch).max(1);
    for (i, s) in buf.iter_mut().enumerate() {
        let frame = i / ch;
        let t = frame as f32 / frames as f32;
        let p = (progress_start + (progress_end - progress_start) * t).clamp(0.0, 1.0);
        *s = f.filter.process(*s, i % ch, p, incoming, preset);
    }
}

/// Free a \`YtmDjFilterHandle\`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_dj_filter_free(filter: *mut YtmDjFilterHandle) {
    if !filter.is_null() {
        // SAFETY: filter was created by ytm_core_dj_filter_new.
        unsafe {
            let _ = Box::from_raw(filter);
        }
    }
}

/// Import a Google Takeout Liked Videos CSV file into \`library.db\`. Returns JSON \`TakeoutImportStats\`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_import_takeout_liked_csv(
    handle: *const YtmCoreHandle,
    csv_path: *const c_char,
) -> *mut c_char {
    let (Some(h), Some(path)) = (unsafe { handle.as_ref() }, cstr_to_str(csv_path)) else {
        return std::ptr::null_mut();
    };
    match h.db.import_takeout_liked_csv(Path::new(path)) {
        Ok(stats) => json_c_string(&stats),
        Err(_) => std::ptr::null_mut(),
    }
}

/// Import a Google Takeout watch-history.json file into \`library.db\`. Returns JSON \`TakeoutImportStats\`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_import_takeout_history_json(
    handle: *const YtmCoreHandle,
    json_path: *const c_char,
) -> *mut c_char {
    let (Some(h), Some(path)) = (unsafe { handle.as_ref() }, cstr_to_str(json_path)) else {
        return std::ptr::null_mut();
    };
    match h.db.import_takeout_watch_history_json(Path::new(path)) {
        Ok(stats) => json_c_string(&stats),
        Err(_) => std::ptr::null_mut(),
    }
}

/// Export a cross-device JSON sync snapshot (Smart Playlists, folders, tracks, liked dates, DJ cache).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_export_sync_json(handle: *const YtmCoreHandle) -> *mut c_char {
    let Some(h) = (unsafe { handle.as_ref() }) else {
        return std::ptr::null_mut();
    };
    match h.db.export_sync_snapshot() {
        Ok(snap) => json_c_string(&snap),
        Err(_) => std::ptr::null_mut(),
    }
}

/// Merge a cross-device JSON sync snapshot into \`library.db\`. Returns number of merged tracks, or -1 on error.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_merge_sync_json(
    handle: *const YtmCoreHandle,
    snapshot_json: *const c_char,
) -> i64 {
    let (Some(h), Some(json)) = (unsafe { handle.as_ref() }, cstr_to_str(snapshot_json)) else {
        return -1;
    };
    let Ok(snap) = serde_json::from_str::<SyncSnapshot>(json) else {
        return -1;
    };
    match h.db.merge_sync_snapshot(&snap) {
        Ok(n) => n as i64,
        Err(_) => -1,
    }
}

/// Create a new empty playback queue handle.
#[unsafe(no_mangle)]
pub extern "C" fn ytm_core_queue_new() -> *mut YtmQueueHandle {
    Box::into_raw(Box::new(YtmQueueHandle {
        queue: Queue::new(),
    }))
}

/// Restore a playback queue handle from previously exported serialized queue JSON.
/// Returns NULL on invalid input or malformed JSON.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_queue_from_json(state_json: *const c_char) -> *mut YtmQueueHandle {
    let Some(json) = cstr_to_str(state_json) else {
        return std::ptr::null_mut();
    };
    let Ok(queue) = serde_json::from_str::<Queue>(json) else {
        return std::ptr::null_mut();
    };
    Box::into_raw(Box::new(YtmQueueHandle { queue }))
}

/// Free a `YtmQueueHandle` created by `ytm_core_queue_new` or `ytm_core_queue_from_json`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_queue_free(handle: *mut YtmQueueHandle) {
    if !handle.is_null() {
        // SAFETY: handle was created by ytm_core_queue_new or ytm_core_queue_from_json.
        unsafe {
            let _ = Box::from_raw(handle);
        }
    }
}

/// Export the full queue state as serialized JSON so it can survive an app restart.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_queue_export_json(handle: *const YtmQueueHandle) -> *mut c_char {
    let Some(h) = (unsafe { handle.as_ref() }) else {
        return std::ptr::null_mut();
    };
    json_c_string(&h.queue)
}

/// Replace the queue's state from previously exported serialized queue JSON.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_queue_import_json(
    handle: *mut YtmQueueHandle,
    state_json: *const c_char,
) -> bool {
    let (Some(h), Some(json)) = (unsafe { handle.as_mut() }, cstr_to_str(state_json)) else {
        return false;
    };
    let Ok(queue) = serde_json::from_str::<Queue>(json) else {
        return false;
    };
    h.queue = queue;
    true
}

/// Return the current queue snapshot (`QueueSnapshot`) as JSON:
/// `current`, `manual`, `auto`, `context`, `context_name`, `shuffle`, `repeat`,
/// `needs_choice`, `can_go_previous`, `play_next_cursor`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_queue_snapshot_json(handle: *const YtmQueueHandle) -> *mut c_char {
    let Some(h) = (unsafe { handle.as_ref() }) else {
        return std::ptr::null_mut();
    };
    json_c_string(&h.queue.snapshot())
}

/// Return the next `TrackInput` that `ytm_core_queue_advance_json` will play as JSON
/// without mutating state, or NULL if nothing is next.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_queue_peek_next_json(handle: *const YtmQueueHandle) -> *mut c_char {
    let Some(h) = (unsafe { handle.as_ref() }) else {
        return std::ptr::null_mut();
    };
    h.queue.peek_next().map(json_c_string).unwrap_or(std::ptr::null_mut())
}

/// Return `true` if `manual` is non-empty (so playing from a context needs a user choice).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_queue_needs_choice(handle: *const YtmQueueHandle) -> bool {
    let Some(h) = (unsafe { handle.as_ref() }) else {
        return false;
    };
    h.queue.needs_choice()
}

/// Append a JSON array of `TrackInput` to the end of `manual`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_queue_add_to_queue_json(
    handle: *mut YtmQueueHandle,
    tracks_json: *const c_char,
) -> bool {
    let (Some(h), Some(json)) = (unsafe { handle.as_mut() }, cstr_to_str(tracks_json)) else {
        return false;
    };
    let Ok(tracks) = serde_json::from_str::<Vec<TrackInput>>(json) else {
        return false;
    };
    h.queue.add_to_queue(tracks);
    true
}

/// Insert a JSON array of `TrackInput` at the play-next cursor in `manual`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_queue_play_next_json(
    handle: *mut YtmQueueHandle,
    tracks_json: *const c_char,
) -> bool {
    let (Some(h), Some(json)) = (unsafe { handle.as_mut() }, cstr_to_str(tracks_json)) else {
        return false;
    };
    let Ok(tracks) = serde_json::from_str::<Vec<TrackInput>>(json) else {
        return false;
    };
    h.queue.play_next(tracks);
    true
}

/// Attempt to play `tracks_json` (`[TrackInput]`) from `context_json` (`PlayContext`)
/// starting at `start_index`.
///
/// Returns `0` (`Played`) if `manual` was empty and playback started, `1` (`NeedsChoice`)
/// if `manual` was non-empty (no state changed), `2` (`Empty`) if `tracks` was empty,
/// or `-1` on invalid handle/JSON.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_queue_play_from_context_json(
    handle: *mut YtmQueueHandle,
    context_json: *const c_char,
    tracks_json: *const c_char,
    start_index: usize,
) -> i32 {
    let (Some(h), Some(ctx_str), Some(tracks_str)) = (
        unsafe { handle.as_mut() },
        cstr_to_str(context_json),
        cstr_to_str(tracks_json),
    ) else {
        return -1;
    };
    let (Ok(context), Ok(tracks)) = (
        serde_json::from_str::<PlayContext>(ctx_str),
        serde_json::from_str::<Vec<TrackInput>>(tracks_str),
    ) else {
        return -1;
    };
    match h.queue.play_from_context(context, tracks, start_index) {
        PlayFromContextOutcome::Played => 0,
        PlayFromContextOutcome::NeedsChoice => 1,
        PlayFromContextOutcome::Empty => 2,
    }
}

/// Play `tracks_json[start_index]` from `context_json` immediately, keeping `manual`
/// intact and replacing `auto` with the rest of the new context.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_queue_play_now_json(
    handle: *mut YtmQueueHandle,
    context_json: *const c_char,
    tracks_json: *const c_char,
    start_index: usize,
) -> bool {
    let (Some(h), Some(ctx_str), Some(tracks_str)) = (
        unsafe { handle.as_mut() },
        cstr_to_str(context_json),
        cstr_to_str(tracks_json),
    ) else {
        return false;
    };
    let (Ok(context), Ok(tracks)) = (
        serde_json::from_str::<PlayContext>(ctx_str),
        serde_json::from_str::<Vec<TrackInput>>(tracks_str),
    ) else {
        return false;
    };
    h.queue.play_now(context, tracks, start_index)
}

/// Advance playback on song end (replays current under Repeat One).
/// Returns the resulting current `TrackInput` as JSON, or NULL if nothing next.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_queue_advance_json(handle: *mut YtmQueueHandle) -> *mut c_char {
    let Some(h) = (unsafe { handle.as_mut() }) else {
        return std::ptr::null_mut();
    };
    h.queue.advance().map(json_c_string).unwrap_or(std::ptr::null_mut())
}

/// Explicitly skip to the next song (bypasses Repeat One).
/// Returns the resulting current `TrackInput` as JSON, or NULL if nothing next.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_queue_next_json(handle: *mut YtmQueueHandle) -> *mut c_char {
    let Some(h) = (unsafe { handle.as_mut() }) else {
        return std::ptr::null_mut();
    };
    h.queue.next().map(json_c_string).unwrap_or(std::ptr::null_mut())
}

/// Step back to the previous track on the history stack.
/// Returns the resulting current `TrackInput` as JSON, or NULL if history is empty.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_queue_previous_json(handle: *mut YtmQueueHandle) -> *mut c_char {
    let Some(h) = (unsafe { handle.as_mut() }) else {
        return std::ptr::null_mut();
    };
    h.queue.previous().map(json_c_string).unwrap_or(std::ptr::null_mut())
}

/// Enable or disable shuffle (`auto` only). Returns `false` only if `handle` is NULL.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_queue_set_shuffle(handle: *mut YtmQueueHandle, enabled: bool) -> bool {
    let Some(h) = (unsafe { handle.as_mut() }) else {
        return false;
    };
    h.queue.set_shuffle(enabled);
    true
}

/// Toggle shuffle and return the new shuffle state (`false` if `handle` is NULL).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_queue_toggle_shuffle(handle: *mut YtmQueueHandle) -> bool {
    let Some(h) = (unsafe { handle.as_mut() }) else {
        return false;
    };
    h.queue.toggle_shuffle()
}

/// Set repeat mode (`0` = off, `1` = all, `2` = one).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_queue_set_repeat(handle: *mut YtmQueueHandle, repeat: u8) -> bool {
    let Some(h) = (unsafe { handle.as_mut() }) else {
        return false;
    };
    h.queue.set_repeat(Repeat::from_u8(repeat));
    true
}

/// Cycle repeat mode (`0` = off -> `1` = all -> `2` = one -> `0` = off) and return the new mode.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_queue_cycle_repeat(handle: *mut YtmQueueHandle) -> u8 {
    let Some(h) = (unsafe { handle.as_mut() }) else {
        return 0;
    };
    h.queue.cycle_repeat().as_u8()
}

/// Remove the track at `index` from `manual`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_queue_remove_manual(handle: *mut YtmQueueHandle, index: usize) -> bool {
    let Some(h) = (unsafe { handle.as_mut() }) else {
        return false;
    };
    h.queue.remove_manual(index).is_some()
}

/// Remove the track at `index` from `auto`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_queue_remove_auto(handle: *mut YtmQueueHandle, index: usize) -> bool {
    let Some(h) = (unsafe { handle.as_mut() }) else {
        return false;
    };
    h.queue.remove_auto(index).is_some()
}

/// Move a track within `manual` from `from_index` to `to_index`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_queue_move_manual(
    handle: *mut YtmQueueHandle,
    from_index: usize,
    to_index: usize,
) -> bool {
    let Some(h) = (unsafe { handle.as_mut() }) else {
        return false;
    };
    h.queue.move_manual(from_index, to_index)
}

/// Move a track at `auto_index` from `auto` into `manual` at `manual_index`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_queue_move_auto_to_manual(
    handle: *mut YtmQueueHandle,
    auto_index: usize,
    manual_index: usize,
) -> bool {
    let Some(h) = (unsafe { handle.as_mut() }) else {
        return false;
    };
    h.queue.move_auto_to_manual(auto_index, manual_index)
}

/// Clear all tracks from `manual` and reset the play-next cursor.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_queue_clear_manual(handle: *mut YtmQueueHandle) -> bool {
    let Some(h) = (unsafe { handle.as_mut() }) else {
        return false;
    };
    h.queue.clear_manual();
    true
}

/// Jump to the track at `index` in `manual`, dropping earlier `manual` tracks.
/// Returns the resulting current `TrackInput` as JSON, or NULL if out of bounds.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_queue_jump_to_manual_json(
    handle: *mut YtmQueueHandle,
    index: usize,
) -> *mut c_char {
    let Some(h) = (unsafe { handle.as_mut() }) else {
        return std::ptr::null_mut();
    };
    h.queue
        .jump_to_manual(index)
        .map(json_c_string)
        .unwrap_or(std::ptr::null_mut())
}

/// Jump to the track at `index` in `auto`, dropping earlier `auto` tracks while keeping `manual`.
/// Returns the resulting current `TrackInput` as JSON, or NULL if out of bounds.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_queue_jump_to_auto_json(
    handle: *mut YtmQueueHandle,
    index: usize,
) -> *mut c_char {
    let Some(h) = (unsafe { handle.as_mut() }) else {
        return std::ptr::null_mut();
    };
    h.queue
        .jump_to_auto(index)
        .map(json_c_string)
        .unwrap_or(std::ptr::null_mut())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ffi_roundtrip_sync_and_dj() {
        let tmp = std::env::temp_dir().join(format!("ytm-core-ffi-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&tmp).unwrap();
        unsafe {
        let dir_c = CString::new(tmp.to_str().unwrap()).unwrap();
        let handle = ytm_core_open(dir_c.as_ptr());
        assert!(!handle.is_null());

        let track_json = CString::new(
            r#"{"video_id":"v1","title":"Strobe","artist":"deadmau5","album":"For Lack of a Better Name","duration_secs":637,"art_url":null,"is_upload":false}"#,
        )
        .unwrap();
        assert!(ytm_core_upsert_track_json(handle, track_json.as_ptr(), 1));
        assert!(ytm_core_record_play_json(handle, track_json.as_ptr()));

        let snap_ptr = ytm_core_export_sync_json(handle);
        assert!(!snap_ptr.is_null());
        let snap_str = CStr::from_ptr(snap_ptr).to_str().unwrap().to_owned();
        assert!(snap_str.contains("Strobe"));
        ytm_core_free_string(snap_ptr);

        let filt = ytm_core_dj_filter_new(44_100);
        assert!(!filt.is_null());
        let mut samples = vec![0.5f32; 128];
        ytm_core_dj_filter_process(filt, samples.as_mut_ptr(), samples.len(), 2, 0, 0.0, 1.0, false);
        ytm_core_dj_filter_free(filt);

        ytm_core_close(handle);
        }
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn ffi_queue_lifecycle_mutations_and_snapshot() {
        use crate::queue::{ContextKind, PlayContext, QueueSnapshot, Repeat};

        unsafe {
            let take = |ptr: *mut c_char| -> Option<String> {
                if ptr.is_null() {
                    return None;
                }
                let s = CStr::from_ptr(ptr).to_str().unwrap().to_owned();
                ytm_core_free_string(ptr);
                Some(s)
            };

            let q = ytm_core_queue_new();
            assert!(!q.is_null());
            assert!(!ytm_core_queue_needs_choice(q));

            let ctx_json = CString::new(
                serde_json::to_string(&PlayContext::new("pl1", "Road Trip", ContextKind::Playlist))
                    .unwrap(),
            )
            .unwrap();
            let list_json = CString::new(
                serde_json::to_string(&vec![
                    TrackInput {
                        video_id: "v1".into(),
                        title: "One".into(),
                        artist: "Artist".into(),
                        ..Default::default()
                    },
                    TrackInput {
                        video_id: "v2".into(),
                        title: "Two".into(),
                        artist: "Artist".into(),
                        ..Default::default()
                    },
                    TrackInput {
                        video_id: "v3".into(),
                        title: "Three".into(),
                        artist: "Artist".into(),
                        ..Default::default()
                    },
                ])
                .unwrap(),
            )
            .unwrap();

            assert_eq!(
                ytm_core_queue_play_from_context_json(q, ctx_json.as_ptr(), list_json.as_ptr(), 0),
                0
            );

            let add_json = CString::new(
                r#"[{"video_id":"m1","title":"Manual","artist":"A","album":null,"duration_secs":120,"art_url":null,"is_upload":false}]"#,
            )
            .unwrap();
            assert!(ytm_core_queue_add_to_queue_json(q, add_json.as_ptr()));
            assert!(ytm_core_queue_needs_choice(q));

            // play_from_context returns 1 (NeedsChoice) when manual is non-empty.
            assert_eq!(
                ytm_core_queue_play_from_context_json(q, ctx_json.as_ptr(), list_json.as_ptr(), 1),
                1
            );

            let next_json = CString::new(
                r#"[{"video_id":"n1","title":"Next","artist":"A","album":null,"duration_secs":120,"art_url":null,"is_upload":false}]"#,
            )
            .unwrap();
            assert!(ytm_core_queue_play_next_json(q, next_json.as_ptr()));

            let snap_str = take(ytm_core_queue_snapshot_json(q)).unwrap();
            let snap: QueueSnapshot = serde_json::from_str(&snap_str).unwrap();
            assert_eq!(snap.current.as_ref().map(|t| t.video_id.as_str()), Some("v1"));
            assert_eq!(
                snap.manual.iter().map(|t| t.video_id.as_str()).collect::<Vec<_>>(),
                vec!["n1", "m1"]
            );
            assert_eq!(
                snap.auto.iter().map(|t| t.video_id.as_str()).collect::<Vec<_>>(),
                vec!["v2", "v3"]
            );
            assert_eq!(snap.context_name.as_deref(), Some("Road Trip"));
            assert!(snap.needs_choice);

            let peeked: TrackInput =
                serde_json::from_str(&take(ytm_core_queue_peek_next_json(q)).unwrap()).unwrap();
            assert_eq!(peeked.video_id, "n1");

            // Repeat One replays on advance, skips on next.
            assert_eq!(ytm_core_queue_cycle_repeat(q), Repeat::All.as_u8());
            assert_eq!(ytm_core_queue_cycle_repeat(q), Repeat::One.as_u8());
            let adv_one: TrackInput =
                serde_json::from_str(&take(ytm_core_queue_advance_json(q)).unwrap()).unwrap();
            assert_eq!(adv_one.video_id, "v1");

            let skipped: TrackInput =
                serde_json::from_str(&take(ytm_core_queue_next_json(q)).unwrap()).unwrap();
            assert_eq!(skipped.video_id, "n1");

            let prev: TrackInput =
                serde_json::from_str(&take(ytm_core_queue_previous_json(q)).unwrap()).unwrap();
            assert_eq!(prev.video_id, "v1");

            // Export / restore from serialized JSON.
            let exported = CString::new(take(ytm_core_queue_export_json(q)).unwrap()).unwrap();
            let restored = ytm_core_queue_from_json(exported.as_ptr());
            assert!(!restored.is_null());
            let restored_snap: QueueSnapshot =
                serde_json::from_str(&take(ytm_core_queue_snapshot_json(restored)).unwrap()).unwrap();
            assert_eq!(restored_snap.context_name.as_deref(), Some("Road Trip"));
            assert!(ytm_core_queue_clear_manual(restored));
            assert!(!ytm_core_queue_needs_choice(restored));

            assert!(ytm_core_queue_play_now_json(
                q,
                ctx_json.as_ptr(),
                list_json.as_ptr(),
                0
            ));
            assert!(ytm_core_queue_move_auto_to_manual(restored, 0, 0));
            assert!(ytm_core_queue_set_repeat(q, 0));
            assert!(ytm_core_queue_set_shuffle(q, true));
            assert!(!ytm_core_queue_toggle_shuffle(q));
            assert!(ytm_core_queue_move_manual(q, 0, 1));
            assert!(ytm_core_queue_remove_manual(q, 0));
            assert!(!ytm_core_queue_move_manual(q, 0, 5));
            assert!(ytm_core_queue_remove_auto(q, 0));
            assert!(take(ytm_core_queue_jump_to_auto_json(q, 0)).is_some());
            assert!(take(ytm_core_queue_jump_to_manual_json(q, 0)).is_some());
            assert!(take(ytm_core_queue_jump_to_auto_json(q, 99)).is_none());
            assert!(ytm_core_queue_import_json(q, exported.as_ptr()));
            assert!(ytm_core_queue_needs_choice(q));

            ytm_core_queue_free(restored);
            ytm_core_queue_free(q);
        }
    }
}
