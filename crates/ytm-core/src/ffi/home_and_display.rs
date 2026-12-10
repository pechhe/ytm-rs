//! C ABI FFI for Local Home ("Your Music") shelves, track display overrides,
//! and automatic track title/artist normalization.

use std::ffi::c_char;

use super::{YtmCoreHandle, cstr_to_str, into_c_string};
use crate::library_db::{SavedLabel, now_unix};
use crate::normalize::normalize_track_display;

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_local_home_json(
    handle: *const YtmCoreHandle,
    now_secs: i64,
) -> *mut c_char {
    let Some(h) = (unsafe { handle.as_ref() }) else {
        return std::ptr::null_mut();
    };
    let now = if now_secs > 0 { now_secs } else { now_unix() };
    match h.db.local_home(now) {
        Ok(home) => match serde_json::to_string(&home) {
            Ok(json) => into_c_string(json),
            Err(_) => std::ptr::null_mut(),
        },
        Err(_) => std::ptr::null_mut(),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_list_display_overrides_json(
    handle: *const YtmCoreHandle,
) -> *mut c_char {
    let Some(h) = (unsafe { handle.as_ref() }) else {
        return std::ptr::null_mut();
    };
    match h.db.list_display_overrides() {
        Ok(list) => match serde_json::to_string(&list) {
            Ok(json) => into_c_string(json),
            Err(_) => std::ptr::null_mut(),
        },
        Err(_) => std::ptr::null_mut(),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_set_display_override(
    handle: *const YtmCoreHandle,
    video_id: *const c_char,
    title: *const c_char,
    artist: *const c_char,
    album: *const c_char,
) -> bool {
    let Some(h) = (unsafe { handle.as_ref() }) else {
        return false;
    };
    let Some(vid) = cstr_to_str(video_id) else {
        return false;
    };
    let t = cstr_to_str(title);
    let a = cstr_to_str(artist);
    let al = cstr_to_str(album);
    h.db.set_display_override(vid, t, a, al).is_ok()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_clear_display_override(
    handle: *const YtmCoreHandle,
    video_id: *const c_char,
) -> bool {
    let Some(h) = (unsafe { handle.as_ref() }) else {
        return false;
    };
    let Some(vid) = cstr_to_str(video_id) else {
        return false;
    };
    h.db.clear_display_override(vid).unwrap_or(false)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_normalize_track_json(
    raw_title: *const c_char,
    raw_artist: *const c_char,
    has_album: bool,
) -> *mut c_char {
    let t = cstr_to_str(raw_title).unwrap_or("");
    let a = cstr_to_str(raw_artist).unwrap_or("");
    let norm = normalize_track_display(t, a, has_album);
    match serde_json::to_string(&norm) {
        Ok(json) => into_c_string(json),
        Err(_) => std::ptr::null_mut(),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_saved_labels_json(
    handle: *const YtmCoreHandle,
) -> *mut c_char {
    let Some(h) = (unsafe { handle.as_ref() }) else {
        return std::ptr::null_mut();
    };
    match h.db.list_saved_labels() {
        Ok(list) => match serde_json::to_string(&list) {
            Ok(json) => into_c_string(json),
            Err(_) => std::ptr::null_mut(),
        },
        Err(_) => std::ptr::null_mut(),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_save_label_json(
    handle: *const YtmCoreHandle,
    label_json: *const c_char,
) -> bool {
    let Some(h) = (unsafe { handle.as_ref() }) else {
        return false;
    };
    let Some(json) = cstr_to_str(label_json) else {
        return false;
    };
    let Ok(label) = serde_json::from_str::<SavedLabel>(json) else {
        return false;
    };
    h.db.save_label(&label).is_ok()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_remove_saved_label(
    handle: *const YtmCoreHandle,
    id: *const c_char,
) -> bool {
    let Some(h) = (unsafe { handle.as_ref() }) else {
        return false;
    };
    let Some(id) = cstr_to_str(id) else {
        return false;
    };
    h.db.remove_saved_label(id).unwrap_or(false)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_get_library_layout_json(
    handle: *const YtmCoreHandle,
) -> *mut c_char {
    let Some(h) = (unsafe { handle.as_ref() }) else {
        return std::ptr::null_mut();
    };
    match h.db.get_library_layout() {
        Ok(layout) => match serde_json::to_string(&layout) {
            Ok(json) => into_c_string(json),
            Err(_) => std::ptr::null_mut(),
        },
        Err(_) => std::ptr::null_mut(),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_save_library_layout_json(
    handle: *const YtmCoreHandle,
    json: *const c_char,
) -> bool {
    let Some(h) = (unsafe { handle.as_ref() }) else {
        return false;
    };
    let Some(s) = cstr_to_str(json) else {
        return false;
    };
    let Ok(mut layout) = serde_json::from_str::<crate::library_db::LibraryLayout>(s) else {
        return false;
    };
    h.db.save_library_layout(&mut layout).is_ok()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_export_light_sync_json(
    handle: *const YtmCoreHandle,
) -> *mut c_char {
    let Some(h) = (unsafe { handle.as_ref() }) else {
        return std::ptr::null_mut();
    };
    match h.db.export_light_sync_snapshot() {
        Ok(snap) => match serde_json::to_string(&snap) {
            Ok(json) => into_c_string(json),
            Err(_) => std::ptr::null_mut(),
        },
        Err(_) => std::ptr::null_mut(),
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::{CStr, CString};

    use super::*;
    use crate::ffi::ytm_core_free_string;
    use crate::library_db::{LibraryDb, TrackDisplayOverride};
    use crate::normalize::NormalizedTrack;

    #[test]
    fn ffi_display_override_sync_and_normalize() {
        let db = LibraryDb::open_in_memory().unwrap();
        let handle = YtmCoreHandle { db: db.clone() };

        let vid = CString::new("yt123").unwrap();
        let t = CString::new("Tokyo Street").unwrap();
        let a = CString::new("Wallace").unwrap();
        let al = CString::new("Mule Musiq 288").unwrap();
        assert!(unsafe {
            ytm_core_set_display_override(&handle, vid.as_ptr(), t.as_ptr(), a.as_ptr(), al.as_ptr())
        });

        let snap = db.export_sync_snapshot().unwrap();
        assert_eq!(snap.display_overrides.len(), 1);
        let db2 = LibraryDb::open_in_memory().unwrap();
        db2.merge_sync_snapshot(&snap).unwrap();
        let merged = db2.list_display_overrides().unwrap();
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].title.as_deref(), Some("Tokyo Street"));
        assert_eq!(merged[0].artist.as_deref(), Some("Wallace"));

        let raw = unsafe { ytm_core_list_display_overrides_json(&handle) };
        assert!(!raw.is_null());
        let json = unsafe { CStr::from_ptr(raw) }.to_str().unwrap().to_owned();
        unsafe { ytm_core_free_string(raw) };
        let parsed: Vec<TrackDisplayOverride> = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.len(), 1);

        let rt = CString::new("Wallace - Tokyo Street [MULEMUSIQ288]").unwrap();
        let ra = CString::new("Electronic Love Collective").unwrap();
        let nraw = unsafe { ytm_core_normalize_track_json(rt.as_ptr(), ra.as_ptr(), false) };
        assert!(!nraw.is_null());
        let njson = unsafe { CStr::from_ptr(nraw) }.to_str().unwrap().to_owned();
        unsafe { ytm_core_free_string(nraw) };
        let norm: NormalizedTrack = serde_json::from_str(&njson).unwrap();
        assert_eq!(norm.artist, "Wallace");
        assert_eq!(norm.title, "Tokyo Street");
        assert_eq!(norm.catalog_number.as_deref(), Some("MULEMUSIQ288"));

        assert!(unsafe { ytm_core_clear_display_override(&handle, vid.as_ptr()) });
        assert!(db.list_display_overrides().unwrap().is_empty());
    }
}
