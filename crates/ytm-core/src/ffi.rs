#![allow(clippy::missing_safety_doc)]
//! C ABI FFI layer for Swift / iOS (YtmCore.xcframework).
//!
//! All returned heap-allocated C strings must be freed with \`ytm_core_free_string\`.
//! All JSON-returning functions return UTF-8 JSON or NULL on invalid input / error.

mod handoff;
mod radio;

use std::ffi::{CStr, CString, c_char};
use std::path::Path;
use std::sync::Arc;

use crate::dj::{self, DjDeckFilter, DjPreset};
use crate::library_db::{DjAnalysis, LibraryDb, SyncSnapshot, TrackInput, TrackRecord, now_unix};
use crate::smart_playlist::{self, SmartPlaylist};

pub struct YtmCoreHandle {
    db: Arc<LibraryDb>,
}

pub struct YtmDjFilterHandle {
    filter: DjDeckFilter,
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

/// Save (insert or update) a Smart Playlist from JSON; false if it can't be saved.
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
    // A playlist whose Playlist rules come back round to it can't be saved.
    let Ok(all) = h.db.list_smart_playlists() else {
        return false;
    };
    if smart_playlist::dependency_cycle(&sp.id, &sp.rules, &all).is_some() {
        return false;
    }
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
    account_scope: *const c_char,
) -> *mut c_char {
    let (Some(h), Some(json)) = (unsafe { handle.as_ref() }, cstr_to_str(playlist_json)) else {
        return std::ptr::null_mut();
    };
    let Ok(sp) = serde_json::from_str::<SmartPlaylist>(json) else {
        return std::ptr::null_mut();
    };
    let now = now_unix();
    let scope = cstr_to_str(account_scope).filter(|s| !s.is_empty()).map(|s| (s.to_owned(), String::new()));
    let Ok(library) = h.db.library_scoped(now, scope.as_ref()) else {
        return std::ptr::null_mut();
    };
    let Ok(mut matched) = smart_playlist::Evaluator::new(&library, now).playlist(&sp) else {
        return std::ptr::null_mut();
    };
    if dj_order && !sp.output.dj_order {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ffi_daily_playlist_uses_the_requested_sign_in_scope() {
        use smart_playlist::{Node, Refresh, Rule, RuleField, RuleOp};
        let h = YtmCoreHandle { db: LibraryDb::open_in_memory().unwrap() };
        let mut playlist = smart_playlist::starter_presets(0).remove(0);
        playlist.rules = vec![Node::Rule(Rule::new(RuleField::Playlist, RuleOp::IsIn, "PLx", ""))];
        playlist.output.refresh = Refresh::Daily;
        h.db.upsert_smart_playlist(&playlist).unwrap();
        let json = CString::new(serde_json::to_string(&playlist).unwrap()).unwrap();
        for (account, song) in [("ios-a", "v1"), ("ios-b", "v2")] {
            h.db.upsert_track(&crate::library_db::TrackInput { video_id: song.into(), ..Default::default() }, None).unwrap();
            h.db.set_seen_playlist(&(account.into(), String::new()), "PLx", song, &[song.into()]).unwrap();
        }
        for (account, song) in [("ios-a", "v1"), ("ios-b", "v2"), ("ios-a", "v1")] {
            let account = CString::new(account).unwrap();
            unsafe {
                let result = ytm_core_evaluate_smart_playlist_json(&h, json.as_ptr(), false, account.as_ptr());
                assert!(!result.is_null());
                let tracks: serde_json::Value = serde_json::from_str(CStr::from_ptr(result).to_str().unwrap()).unwrap();
                ytm_core_free_string(result);
                assert_eq!(tracks.as_array().unwrap().len(), 1);
                assert_eq!(tracks[0]["video_id"], song);
            }
        }
    }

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
}
