//! Listen Later FFI bindings for Swift / iOS (`YtmCore.xcframework`).

use std::ffi::c_char;
use std::ptr::null_mut;

use super::{YtmCoreHandle, cstr_to_str, json_c_string};
use crate::library_db::now_unix;
use crate::listen_later::{
    ListenLaterAlbumTrack, SaveAlbumInput, SaveOutcome, SaveSongInput, meets_listen_threshold,
};

fn encode_outcome(outcome: SaveOutcome) -> i32 {
    match outcome {
        SaveOutcome::Added => 0,
        SaveOutcome::MovedBack => 1,
        SaveOutcome::AlreadySaved => 2,
    }
}

/// All Listen Later entries as JSON (`[ListenLaterItem]`), unlistened first, then listened.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_list_listen_later_json(handle: *const YtmCoreHandle) -> *mut c_char {
    let Some(h) = (unsafe { handle.as_ref() }) else { return null_mut() };
    h.db.list_listen_later().map_or(null_mut(), |items| json_c_string(&items))
}

/// Save a song (`SaveSongInput` JSON) to Listen Later.
/// Returns `0` = added, `1` = moved back from Listened, `2` = already in To Listen, `-1` = error.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_save_listen_later_song_json(handle: *const YtmCoreHandle, input_json: *const c_char) -> i32 {
    let (Some(h), Some(json)) = (unsafe { handle.as_ref() }, cstr_to_str(input_json)) else { return -1 };
    let Ok(input) = serde_json::from_str::<SaveSongInput>(json) else { return -1 };
    if input.video_id.is_empty() {
        return -1;
    }
    h.db.save_listen_later_song(&input, now_unix()).map_or(-1, encode_outcome)
}

/// Save an album (`SaveAlbumInput` JSON) to Listen Later as a grouped entry.
/// Returns `0` = added, `1` = moved back from Listened, `2` = already in To Listen, `-1` = error.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_save_listen_later_album_json(handle: *const YtmCoreHandle, input_json: *const c_char) -> i32 {
    let (Some(h), Some(json)) = (unsafe { handle.as_ref() }, cstr_to_str(input_json)) else { return -1 };
    let Ok(input) = serde_json::from_str::<SaveAlbumInput>(json) else { return -1 };
    if input.album_id.is_empty() {
        return -1;
    }
    h.db.save_listen_later_album(&input, now_unix()).map_or(-1, encode_outcome)
}

/// Populate or refresh tracks (`[ListenLaterAlbumTrack]` JSON) for a saved Listen Later album.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_set_listen_later_album_tracks_json(
    handle: *const YtmCoreHandle,
    album_id: *const c_char,
    tracks_json: *const c_char,
) -> bool {
    let (Some(h), Some(id), Some(json)) = (unsafe { handle.as_ref() }, cstr_to_str(album_id), cstr_to_str(tracks_json)) else {
        return false;
    };
    let Ok(tracks) = serde_json::from_str::<Vec<ListenLaterAlbumTrack>>(json) else { return false };
    h.db.set_listen_later_album_tracks(id, &tracks).unwrap_or(false)
}

/// Record that `video_id` was heard past the listen threshold. Returns `true` if any Listen Later
/// song or album state changed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_mark_listen_later_heard(handle: *const YtmCoreHandle, video_id: *const c_char) -> bool {
    let (Some(h), Some(vid)) = (unsafe { handle.as_ref() }, cstr_to_str(video_id)) else { return false };
    h.db.mark_listen_later_heard(&[vid], now_unix()).is_ok_and(|o| o.any_changed())
}

/// Manually mark a Listen Later entry (`id`: `"song:<vid>"` or `"album:<aid>"`) listened or unlistened.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_set_listen_later_listened(
    handle: *const YtmCoreHandle,
    id: *const c_char,
    listened: bool,
) -> bool {
    let (Some(h), Some(id)) = (unsafe { handle.as_ref() }, cstr_to_str(id)) else { return false };
    h.db.set_listen_later_listened(id, listened, now_unix()).unwrap_or(false)
}

/// Remove a Listen Later entry by its canonical id.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_remove_listen_later(handle: *const YtmCoreHandle, id: *const c_char) -> bool {
    let (Some(h), Some(id)) = (unsafe { handle.as_ref() }, cstr_to_str(id)) else { return false };
    h.db.remove_listen_later(id).unwrap_or(false)
}

/// Remove all entries marked listened. Returns the number deleted, or `-1` on error.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_clear_listened_listen_later(handle: *const YtmCoreHandle) -> i32 {
    let Some(h) = (unsafe { handle.as_ref() }) else { return -1 };
    h.db.clear_listened_listen_later().map_or(-1, |n| n as i32)
}

/// Whether playback at `position_secs` / `duration_secs` (<= 0 if unknown) counts as listened.
#[unsafe(no_mangle)]
pub extern "C" fn ytm_core_meets_listen_threshold(position_secs: f64, duration_secs: f64, finished: bool) -> bool {
    let dur = (duration_secs.is_finite() && duration_secs > 0.0).then_some(duration_secs);
    meets_listen_threshold(position_secs, dur, finished)
}

#[cfg(test)]
mod tests {
    use std::ffi::{CStr, CString};

    use super::*;
    use crate::ffi::ytm_core_free_string;
    use crate::library_db::LibraryDb;
    use crate::listen_later::ListenLaterItem;

    #[test]
    fn ffi_save_mark_heard_clear_and_sync_snapshot_roundtrip() {
        let db = LibraryDb::open_in_memory().unwrap();
        let handle = YtmCoreHandle { db: db.clone() };

        let song_json = CString::new(r#"{"video_id":"v1","title":"Song One","artist":"Artist"}"#).unwrap();
        assert_eq!(unsafe { ytm_core_save_listen_later_song_json(&handle, song_json.as_ptr()) }, 0);
        assert_eq!(unsafe { ytm_core_save_listen_later_song_json(&handle, song_json.as_ptr()) }, 2);

        let vid = CString::new("v1").unwrap();
        assert!(unsafe { ytm_core_mark_listen_later_heard(&handle, vid.as_ptr()) });
        assert!(!unsafe { ytm_core_mark_listen_later_heard(&handle, vid.as_ptr()) });

        let raw = unsafe { ytm_core_list_listen_later_json(&handle) };
        assert!(!raw.is_null());
        let json_str = unsafe { CStr::from_ptr(raw) }.to_str().unwrap().to_owned();
        unsafe { ytm_core_free_string(raw) };
        let items: Vec<ListenLaterItem> = serde_json::from_str(&json_str).unwrap();
        assert_eq!(items.len(), 1);
        assert!(items[0].is_listened());

        // SyncSnapshot carries Listen Later items across Mac <-> iOS.
        let snap = db.export_sync_snapshot().unwrap();
        assert_eq!(snap.listen_later.len(), 1);
        let db2 = LibraryDb::open_in_memory().unwrap();
        db2.merge_sync_snapshot(&snap).unwrap();
        let merged = db2.list_listen_later().unwrap();
        assert_eq!(merged.len(), 1);
        assert!(merged[0].is_listened());

        assert_eq!(unsafe { ytm_core_clear_listened_listen_later(&handle) }, 1);
        assert!(db.list_listen_later().unwrap().is_empty());
        assert!(ytm_core_meets_listen_threshold(120.0, 200.0, false));
        assert!(!ytm_core_meets_listen_threshold(10.0, 200.0, false));
        assert!(ytm_core_meets_listen_threshold(0.0, -1.0, true));
    }
}
