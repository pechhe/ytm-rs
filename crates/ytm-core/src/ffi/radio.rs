//! Synchronous radio bridge. Only the caller does I/O and decoding.

use std::ffi::c_char;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr::{self, null_mut};

use super::{YtmCoreHandle, cstr_to_str, into_c_string, json_c_string};
use crate::library_db::RadioCapture;
use crate::radio::{self, Codec, RadioSession};

const MAX_INPUT: usize = 8 * 1024 * 1024;

// Report an error to C instead of aborting on an unwinding Rust panic (e.g. a
// poisoned mutex). Invalid non-null pointers remain a violation of the caller's contract.
fn ffi_or<T>(fallback: T, call: impl FnOnce() -> T) -> T {
    match catch_unwind(AssertUnwindSafe(call)) {
        Ok(value) => value,
        Err(payload) => {
            // Dropping an arbitrary panic payload could itself panic.
            std::mem::forget(payload);
            fallback
        }
    }
}

#[repr(C)]
pub struct YtmRadioSpan {
    oldest_ms: i64,
    live_ms: i64,
    position_ms: i64,
    behind_ms: i64,
    anchor_ms: i64,
}

#[repr(C)]
pub struct YtmRadioBlock {
    sequence: u64,
    at_ms: i64,
    line_ms: i64,
    codec: i32,
}

#[unsafe(no_mangle)]
pub extern "C" fn ytm_radio_create() -> *mut RadioSession {
    ffi_or(null_mut(), || {
        Box::into_raw(Box::default())
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_radio_destroy(handle: *mut RadioSession) {
    ffi_or((), || {
        if !handle.is_null() {
            drop(unsafe { Box::from_raw(handle) });
        }
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_radio_start_body(handle: *const RadioSession, content_type: *const c_char, icy_interval: usize) -> bool {
    ffi_or(false, || {
        let (Some(h), Some(content_type)) = (unsafe { handle.as_ref() }, cstr_to_str(content_type)) else { return false };
        h.start_body(content_type, icy_interval);
        true
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_radio_push(handle: *const RadioSession, data: *const u8, size: usize, arrival_ms: i64, segment_ms: i64) -> bool {
    ffi_or(false, || {
        let Some(h) = (unsafe { handle.as_ref() }) else { return false };
        if data.is_null() || !(1..=MAX_INPUT).contains(&size) || !(0..=253_402_300_799_999).contains(&arrival_ms) || !(0..=600_000).contains(&segment_ms) {
            return false;
        }
        let bytes = unsafe { std::slice::from_raw_parts(data, size) };
        if segment_ms == 0 { h.push_body(bytes, arrival_ms).is_ok() } else { h.push_segment(bytes, segment_ms, arrival_ms).is_ok() }
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_radio_set_title(handle: *const RadioSession, title: *const c_char) -> bool {
    ffi_or(false, || {
        let (Some(h), Some(title)) = (unsafe { handle.as_ref() }, cstr_to_str(title)) else { return false };
        h.set_title(title.into());
        true
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_radio_title(handle: *const RadioSession) -> *mut c_char {
    ffi_or(null_mut(), || {
        unsafe { handle.as_ref() }.and_then(RadioSession::title).map_or(null_mut(), into_c_string)
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_radio_span_at(handle: *const RadioSession, position_ms: i64, span: *mut YtmRadioSpan) -> bool {
    ffi_or(false, || {
        let Some(h) = (unsafe { handle.as_ref() }) else { return false };
        if span.is_null() { return false; }
        let Some(s) = h.span_at(position_ms) else { return false };
        unsafe { ptr::write(span, YtmRadioSpan { oldest_ms: s.oldest_ms, live_ms: s.live_ms, position_ms: s.position_ms, behind_ms: s.behind_ms, anchor_ms: s.anchor_ms }) };
        true
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_radio_live_at(handle: *const RadioSession, now_ms: i64, live_ms: *mut i64, hold_back_ms: *mut i64) -> bool {
    ffi_or(false, || {
        let Some(h) = (unsafe { handle.as_ref() }) else { return false };
        if live_ms.is_null() || hold_back_ms.is_null() {
            return false;
        }
        let Some((live, hold)) = h.live_at(now_ms) else { return false };
        unsafe {
            ptr::write(live_ms, live);
            ptr::write(hold_back_ms, hold);
        }
        true
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn ytm_radio_still_live(was: bool, behind_ms: i64, hold_back_ms: i64) -> bool {
    crate::radio::still_live(was, behind_ms, hold_back_ms)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_radio_seek(handle: *const RadioSession, position_ms: i64) -> u64 {
    ffi_or(u64::MAX, || {
        unsafe { handle.as_ref() }.and_then(|h| h.seek(position_ms)).unwrap_or(u64::MAX)
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_radio_read(handle: *const RadioSession, sequence: u64, data: *mut u8, capacity: usize, info: *mut YtmRadioBlock) -> usize {
    ffi_or(0, || {
        let Some(h) = (unsafe { handle.as_ref() }) else { return 0 };
        let Some(chunk) = h.read(sequence) else { return 0 };
        let codec = match h.codec() {
            Some(Codec::Mp3) => 1,
            Some(Codec::Adts) => 2,
            None => return 0,
        };
        if !info.is_null() {
            unsafe { ptr::write(info, YtmRadioBlock { sequence: chunk.seq, at_ms: chunk.at_ms, line_ms: chunk.line_ms, codec }) };
        }
        let needed = chunk.bytes.len();
        if !data.is_null() && capacity >= needed {
            unsafe { ptr::copy_nonoverlapping(chunk.bytes.as_ptr(), data, needed) };
        }
        needed
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_radio_fingerprint_json(mono_16k: *const f32, frames: usize) -> *mut c_char {
    ffi_or(null_mut(), || {
        if mono_16k.is_null() || !(16_000..=16_000 * 30).contains(&frames) {
            return null_mut();
        }
        let samples = unsafe { std::slice::from_raw_parts(mono_16k, frames) };
        let sig = radio::Signature::from_samples(samples);
        if sig.peaks() == 0 { return null_mut(); }
        json_c_string(&serde_json::json!({"samplems": sig.duration_ms(), "uri": sig.to_uri()}))
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_radio_playlist_json(base: *const c_char, body: *const c_char) -> *mut c_char {
    ffi_or(null_mut(), || {
        let (Some(base), Some(body)) = (cstr_to_str(base), cstr_to_str(body)) else { return null_mut() };
        let Ok(base) = url::Url::parse(base) else { return null_mut() };
        if let Some(variant) = radio::best_variant(&base, body) {
            return json_c_string(&serde_json::json!({"variant": variant.as_str()}));
        }
        if body.lines().map(str::trim).any(|line| line.starts_with("#EXT-X-BYTERANGE") || line.strip_prefix("#EXT-X-KEY:").is_some_and(|v| v != "METHOD=NONE")) {
            return null_mut();
        }
        let Ok(p) = radio::playlist(&base, body) else { return null_mut() };
        let segments: Vec<_> = p.segments.iter().map(|(seconds, u)| serde_json::json!({"seconds": seconds, "url": u.as_str()})).collect();
        json_c_string(&serde_json::json!({"first": p.first, "target": p.target, "segments": segments, "ended": body.contains("#EXT-X-ENDLIST")}))
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_radio_directory_json(body: *const c_char) -> *mut c_char {
    ffi_or(null_mut(), || {
        let Some(body) = cstr_to_str(body) else { return null_mut() };
        let Ok(rows) = serde_json::from_str::<Vec<serde_json::Value>>(body) else { return null_mut() };
        json_c_string(&radio::parse_directory(&rows))
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_radio_stations_json(handle: *const YtmCoreHandle) -> *mut c_char {
    ffi_or(null_mut(), || {
        let mut stations = radio::presets();
        if let Some(h) = unsafe { handle.as_ref() } {
            let Ok(added) = h.db.radio_stations() else { return null_mut() };
            stations.extend(added.into_iter().map(|s| radio::Station { name: s.name, url: s.url, about: String::new(), added: true }));
        }
        json_c_string(&stations)
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_radio_save_station(handle: *const YtmCoreHandle, url: *const c_char, name: *const c_char) -> bool {
    ffi_or(false, || {
        let (Some(h), Some(url), Some(name)) = (unsafe { handle.as_ref() }, cstr_to_str(url), cstr_to_str(name)) else { return false };
        h.db.add_radio_station(url, name).is_ok()
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_radio_remove_station(handle: *const YtmCoreHandle, url: *const c_char) -> bool {
    ffi_or(false, || {
        let (Some(h), Some(url)) = (unsafe { handle.as_ref() }, cstr_to_str(url)) else { return false };
        h.db.remove_radio_station(url).is_ok()
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_radio_captures_json(handle: *const YtmCoreHandle, limit: usize) -> *mut c_char {
    ffi_or(null_mut(), || {
        unsafe { handle.as_ref() }.and_then(|h| h.db.radio_captures(limit).ok()).map_or(null_mut(), |captures| json_c_string(&captures))
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_radio_save_capture_json(handle: *const YtmCoreHandle, body: *const c_char) -> bool {
    ffi_or(false, || {
        let (Some(h), Some(body)) = (unsafe { handle.as_ref() }, cstr_to_str(body)) else { return false };
        let Ok(capture) = serde_json::from_str::<RadioCapture>(body) else { return false };
        h.db.add_radio_capture(&capture).is_ok()
    })
}

/// The capture of `title` by `artist` on `station` heard within `within_ms` of `at_ms`, the
/// nearest if there are more, as JSON; NULL if there's none (or on error). However many
/// captures there are, of any station: it asks the library, not a page of it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_radio_capture_near_json(
    handle: *const YtmCoreHandle,
    station: *const c_char,
    title: *const c_char,
    artist: *const c_char,
    at_ms: i64,
    within_ms: i64,
) -> *mut c_char {
    ffi_or(null_mut(), || {
        let (Some(h), Some(station), Some(title), Some(artist)) = (unsafe { handle.as_ref() }, cstr_to_str(station), cstr_to_str(title), cstr_to_str(artist)) else {
            return null_mut();
        };
        match h.db.radio_capture_near(station, title, artist, at_ms, within_ms) {
            Ok(Some(capture)) => json_c_string(&capture),
            _ => null_mut(),
        }
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_radio_remove_capture(handle: *const YtmCoreHandle, id: *const c_char) -> bool {
    ffi_or(false, || {
        let (Some(h), Some(id)) = (unsafe { handle.as_ref() }, cstr_to_str(id)) else { return false };
        h.db.remove_radio_capture(id).is_ok()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::MaybeUninit;

    #[test]
    fn the_same_airing_is_found_past_any_number_of_newer_captures() {
        use std::ffi::{CStr, CString};
        let dir = std::env::temp_dir().join(format!("ytm-core-radio-near-{}", uuid::Uuid::new_v4()));
        let dir_c = CString::new(dir.to_str().unwrap()).unwrap();
        let t: i64 = 1_700_000_000_000;
        unsafe {
            let h = crate::ffi::ytm_core_open(dir_c.as_ptr());
            assert!(!h.is_null());
            let save = |id: String, station: &str, title: &str, at: i64| {
                let c = RadioCapture { id, station: station.into(), heard_at_ms: at, title: title.into(), artist: "Artist".into(), track_json: None, sure: true };
                let body = CString::new(serde_json::to_string(&c).unwrap()).unwrap();
                assert!(ytm_core_radio_save_capture_json(h, body.as_ptr()));
            };
            save("a".into(), "Rinse FM", "Song A", t);
            save("é".into(), "Rinse FM", "Élan", t + 1);
            // Pushed out of any page of the newest: an import, other stations, later songs.
            for i in 0..600 {
                save(format!("other-{i}"), if i % 2 == 0 { "NTS 1" } else { "Rinse FM" }, &format!("Other {i}"), t + 60_000 + i);
            }
            let newest = ytm_core_radio_captures_json(h, 500);
            assert!(!CStr::from_ptr(newest).to_str().unwrap().contains("\"id\":\"a\""), "not among the newest 500");
            crate::ffi::ytm_core_free_string(newest);
            let near = |station: &str, title: &str, at: i64| {
                let (s, ti, ar) = (CString::new(station).unwrap(), CString::new(title).unwrap(), CString::new("ARTIST").unwrap());
                let p = ytm_core_radio_capture_near_json(h, s.as_ptr(), ti.as_ptr(), ar.as_ptr(), at, 15 * 60_000);
                if p.is_null() {
                    return None;
                }
                let c: RadioCapture = serde_json::from_str(CStr::from_ptr(p).to_str().unwrap()).unwrap();
                crate::ffi::ytm_core_free_string(p);
                Some(c.id)
            };
            assert_eq!(near("Rinse FM", "song a", t + 30_000).as_deref(), Some("a"));
            assert_eq!(near("Rinse FM", "élan", t + 30_000).as_deref(), Some("é"), "in any case beyond ASCII too");
            assert_eq!(near("NTS 1", "Song A", t + 30_000), None, "only on its station");
            assert_eq!(near("Rinse FM", "Song A", t + 16 * 60_000), None, "only within the airing");
            crate::ffi::ytm_core_close(h);
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn radio_ffi_accepts_uninitialized_out_storage() {
        let handle = ytm_radio_create();
        assert!(!handle.is_null());
        let mut frame = [0; 417];
        frame[..4].copy_from_slice(&[0xff, 0xfb, 0x90, 0x44]);
        let bytes = frame.repeat(10);
        let mut span = MaybeUninit::uninit();
        let mut block = MaybeUninit::uninit();
        let mut data = Vec::<u8>::with_capacity(bytes.len());
        unsafe {
            assert!(ytm_radio_start_body(handle, c"audio/mpeg".as_ptr(), 0));
            assert!(ytm_radio_push(handle, bytes.as_ptr(), bytes.len(), 1_000, 0));
            assert!(!ytm_radio_span_at(handle, i64::MAX, null_mut()));
            assert!(ytm_radio_span_at(handle, i64::MAX, span.as_mut_ptr()));
            assert_eq!(span.assume_init().live_ms, 1_000);
            assert_eq!(ytm_radio_read(handle, 0, data.as_mut_ptr(), data.capacity(), block.as_mut_ptr()), bytes.len());
            data.set_len(bytes.len());
            assert_eq!(data, bytes);
            let block = block.assume_init();
            assert_eq!((block.sequence, block.codec), (0, 1));
            assert_eq!(ytm_radio_read(handle, 0, null_mut(), 0, null_mut()), bytes.len());
            ytm_radio_destroy(handle);
        }
    }

    #[test]
    fn radio_ffi_contains_an_ingest_panic() {
        let session = RadioSession::default();
        session.poison_ingest_for_test();
        // A poisoned lock panics on use. The C caller should only see sentinels.
        unsafe {
            assert!(ytm_radio_title(&session).is_null());
            assert!(!ytm_radio_start_body(&session, c"audio/mpeg".as_ptr(), 0));
        }
    }
}
