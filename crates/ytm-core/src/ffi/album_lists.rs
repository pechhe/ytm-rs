//! Album lists for the iPhone: the albums known, the lists, and a list's albums now.

use std::ffi::c_char;
use std::ptr::null_mut;

use super::{YtmCoreHandle, cstr_to_str, json_c_string};
use crate::album_list::{self, AlbumInput, AlbumList};
use crate::library_db::now_unix;

/// Every album known as JSON ([SavedAlbum]), the saved ones first.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_saved_albums_json(handle: *const YtmCoreHandle) -> *mut c_char {
    let Some(h) = (unsafe { handle.as_ref() }) else { return null_mut() };
    h.db.saved_albums().map_or(null_mut(), |a| json_c_string(&a))
}

/// Keep albums ([AlbumInput]): `library` true if they're the library's saved albums as
/// just read (newest first), so those not among them are no longer saved.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_remember_albums_json(handle: *const YtmCoreHandle, albums_json: *const c_char, library: bool) -> bool {
    let (Some(h), Some(json)) = (unsafe { handle.as_ref() }, cstr_to_str(albums_json)) else { return false };
    let Ok(albums) = serde_json::from_str::<Vec<AlbumInput>>(json) else { return false };
    if library { h.db.sync_saved_albums(&albums, now_unix()).is_ok() } else { h.db.remember_albums(&albums).is_ok() }
}

/// Every album list as JSON ([AlbumList]), oldest made first.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_album_lists_json(handle: *const YtmCoreHandle) -> *mut c_char {
    let Some(h) = (unsafe { handle.as_ref() }) else { return null_mut() };
    h.db.album_lists().map_or(null_mut(), |l| json_c_string(&l))
}

/// Save an album list (JSON); false if it can't be saved as it is.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_save_album_list_json(handle: *const YtmCoreHandle, list_json: *const c_char) -> bool {
    let (Some(h), Some(json)) = (unsafe { handle.as_ref() }, cstr_to_str(list_json)) else { return false };
    serde_json::from_str::<AlbumList>(json).is_ok_and(|list| h.db.save_album_list(&list).is_ok())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_delete_album_list(handle: *const YtmCoreHandle, id: *const c_char) -> bool {
    let (Some(h), Some(id)) = (unsafe { handle.as_ref() }, cstr_to_str(id)) else { return false };
    h.db.delete_album_list(id).is_ok()
}

/// Put albums ([AlbumInput]) at the end of a manual list; true if any went in.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_add_to_album_list_json(handle: *const YtmCoreHandle, list_id: *const c_char, albums_json: *const c_char) -> bool {
    let (Some(h), Some(id), Some(json)) = (unsafe { handle.as_ref() }, cstr_to_str(list_id), cstr_to_str(albums_json)) else { return false };
    let Ok(albums) = serde_json::from_str::<Vec<AlbumInput>>(json) else { return false };
    h.db.add_to_album_list(id, &albums, now_unix()).unwrap_or(false)
}

/// A list's albums now (it may be a draft, not saved): [{"name", "start"?, "end"?,
/// "albums": [{"album", "stars", "liked_songs", "first_liked"}]}], one section a window
/// for a repeating list. NULL if it doesn't read or its window can't expand.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_album_list_sections_json(handle: *const YtmCoreHandle, list_json: *const c_char) -> *mut c_char {
    let (Some(h), Some(json)) = (unsafe { handle.as_ref() }, cstr_to_str(list_json)) else { return null_mut() };
    let Ok(list) = serde_json::from_str::<AlbumList>(json) else { return null_mut() };
    let Ok(library) = h.db.album_library() else { return null_mut() };
    album_list::evaluate(&list, &library, now_unix()).map_or(null_mut(), |s| json_c_string(&s))
}

/// Every saved list's albums now, from one read of the library: {"<list id>": [sections]}
/// (as `ytm_core_album_list_sections_json`), without a list whose window can't expand.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_album_lists_sections_json(handle: *const YtmCoreHandle) -> *mut c_char {
    let Some(h) = (unsafe { handle.as_ref() }) else { return null_mut() };
    let (Ok(lists), Ok(library)) = (h.db.album_lists(), h.db.album_library()) else { return null_mut() };
    let matches = library.matches();
    let now = now_unix();
    let sections: std::collections::HashMap<String, Vec<album_list::AlbumSection>> =
        lists.iter().filter_map(|l| Some((l.id.clone(), album_list::evaluate_matches(l, &matches, now).ok()?))).collect();
    json_c_string(&sections)
}

/// The genres among the saved albums, most common first ([String]).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_album_genres_json(handle: *const YtmCoreHandle) -> *mut c_char {
    let Some(h) = (unsafe { handle.as_ref() }) else { return null_mut() };
    h.db.saved_albums().map_or(null_mut(), |a| json_c_string(&album_list::known_genres(&a)))
}

#[cfg(test)]
mod tests {
    use std::ffi::{CStr, CString};

    use super::*;
    use crate::ffi::{ytm_core_close, ytm_core_free_string, ytm_core_open};

    fn take(p: *mut c_char) -> serde_json::Value {
        assert!(!p.is_null());
        let v = serde_json::from_str(unsafe { CStr::from_ptr(p) }.to_str().unwrap()).unwrap();
        unsafe { ytm_core_free_string(p) };
        v
    }

    #[test]
    fn the_phone_keeps_albums_and_lists_and_reads_a_lists_albums() {
        let dir = std::env::temp_dir().join(format!("ytm-core-ffi-albums-{}", uuid::Uuid::new_v4()));
        let c = |s: &str| CString::new(s).unwrap();
        unsafe {
            let h = ytm_core_open(c(dir.to_str().unwrap()).as_ptr());
            let albums = c(r#"[{"browse_id":"MPREb_a","title":"A","artist":"X","year":2001},{"browse_id":"MPREb_b","title":"B","artist":"Y"}]"#);
            assert!(ytm_core_remember_albums_json(h, albums.as_ptr(), true));
            assert_eq!(take(ytm_core_saved_albums_json(h)).as_array().unwrap().len(), 2);
            let list = c(r#"{"id":"al-1","name":"Mine","kind":"manual","created_at":1,"updated_at":1}"#);
            assert!(ytm_core_save_album_list_json(h, list.as_ptr()));
            assert!(!ytm_core_save_album_list_json(h, c(r#"{"id":"al-2","name":"","created_at":1,"updated_at":1}"#).as_ptr()), "no name");
            assert!(ytm_core_add_to_album_list_json(h, c("al-1").as_ptr(), c(r#"[{"browse_id":"MPREb_b","title":"B","artist":"Y"}]"#).as_ptr()));
            let saved = take(ytm_core_album_lists_json(h));
            assert_eq!(saved[0]["items"][0]["album_id"], "MPREb_b");
            let sections = take(ytm_core_album_list_sections_json(h, c(&saved[0].to_string()).as_ptr()));
            assert_eq!(sections[0]["albums"][0]["album"]["title"], "B");
            let draft = c(r#"{"id":"al-3","name":"Old","kind":"smart","rules":[{"field":"Year","op":"Before","value":"2010"}],"created_at":1,"updated_at":1}"#);
            let sections = take(ytm_core_album_list_sections_json(h, draft.as_ptr()));
            assert_eq!(sections[0]["albums"].as_array().unwrap().len(), 1);
            assert!(ytm_core_album_list_sections_json(h, c("{").as_ptr()).is_null());
            assert_eq!(take(ytm_core_album_genres_json(h)), serde_json::json!([]));
            // Every saved list at once, by id.
            let all = take(ytm_core_album_lists_sections_json(h));
            assert_eq!(all.as_object().unwrap().len(), 1);
            assert_eq!(all["al-1"][0]["albums"][0]["album"]["title"], "B");
            assert!(ytm_core_delete_album_list(h, c("al-1").as_ptr()));
            assert_eq!(take(ytm_core_album_lists_json(h)), serde_json::json!([]));
            ytm_core_close(h);
        }
        let _ = std::fs::remove_dir_all(dir);
    }
}
