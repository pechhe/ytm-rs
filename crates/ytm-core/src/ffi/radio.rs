//! Synchronous radio bridge. Only the caller does I/O and decoding.

use std::ffi::c_char;
use std::ptr::null_mut;

use super::{YtmCoreHandle, cstr_to_str, into_c_string, json_c_string};
use crate::library_db::RadioCapture;
use crate::radio::{self, Codec, RadioSession};

const MAX_INPUT: usize = 8 * 1024 * 1024;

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
    Box::into_raw(Box::default())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_radio_destroy(handle: *mut RadioSession) {
    if !handle.is_null() {
        drop(unsafe { Box::from_raw(handle) });
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_radio_start_body(handle: *const RadioSession, content_type: *const c_char, icy_interval: usize) -> bool {
    let (Some(h), Some(content_type)) = (unsafe { handle.as_ref() }, cstr_to_str(content_type)) else { return false };
    h.start_body(content_type, icy_interval);
    true
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_radio_push(handle: *const RadioSession, data: *const u8, size: usize, arrival_ms: i64, segment_ms: i64) -> bool {
    let Some(h) = (unsafe { handle.as_ref() }) else { return false };
    if data.is_null() || !(1..=MAX_INPUT).contains(&size) || !(0..=253_402_300_799_999).contains(&arrival_ms) || !(0..=600_000).contains(&segment_ms) {
        return false;
    }
    let bytes = unsafe { std::slice::from_raw_parts(data, size) };
    if segment_ms == 0 { h.push_body(bytes, arrival_ms).is_ok() } else { h.push_segment(bytes, segment_ms, arrival_ms).is_ok() }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_radio_set_title(handle: *const RadioSession, title: *const c_char) -> bool {
    let (Some(h), Some(title)) = (unsafe { handle.as_ref() }, cstr_to_str(title)) else { return false };
    h.set_title(title.into());
    true
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_radio_title(handle: *const RadioSession) -> *mut c_char {
    unsafe { handle.as_ref() }.and_then(RadioSession::title).map_or(null_mut(), into_c_string)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_radio_span_at(handle: *const RadioSession, position_ms: i64, span: *mut YtmRadioSpan) -> bool {
    let (Some(h), Some(out)) = (unsafe { handle.as_ref() }, unsafe { span.as_mut() }) else { return false };
    let Some(s) = h.span_at(position_ms) else { return false };
    *out = YtmRadioSpan { oldest_ms: s.oldest_ms, live_ms: s.live_ms, position_ms: s.position_ms, behind_ms: s.behind_ms, anchor_ms: s.anchor_ms };
    true
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_radio_seek(handle: *const RadioSession, position_ms: i64) -> u64 {
    unsafe { handle.as_ref() }.and_then(|h| h.seek(position_ms)).unwrap_or(u64::MAX)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_radio_read(handle: *const RadioSession, sequence: u64, data: *mut u8, capacity: usize, info: *mut YtmRadioBlock) -> usize {
    let Some(h) = (unsafe { handle.as_ref() }) else { return 0 };
    let Some(chunk) = h.read(sequence) else { return 0 };
    let codec = match h.codec() {
        Some(Codec::Mp3) => 1,
        Some(Codec::Adts) => 2,
        None => return 0,
    };
    if let Some(out) = unsafe { info.as_mut() } {
        *out = YtmRadioBlock { sequence: chunk.seq, at_ms: chunk.at_ms, line_ms: chunk.line_ms, codec };
    }
    let needed = chunk.bytes.len();
    if !data.is_null() && capacity >= needed {
        unsafe { std::ptr::copy_nonoverlapping(chunk.bytes.as_ptr(), data, needed) };
    }
    needed
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_radio_fingerprint_json(mono_16k: *const f32, frames: usize) -> *mut c_char {
    if mono_16k.is_null() || !(16_000..=16_000 * 30).contains(&frames) {
        return null_mut();
    }
    let samples = unsafe { std::slice::from_raw_parts(mono_16k, frames) };
    let sig = radio::Signature::from_samples(samples);
    if sig.peaks() == 0 { return null_mut(); }
    json_c_string(&serde_json::json!({"samplems": sig.duration_ms(), "uri": sig.to_uri()}))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_radio_playlist_json(base: *const c_char, body: *const c_char) -> *mut c_char {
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
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_radio_directory_json(body: *const c_char) -> *mut c_char {
    let Some(body) = cstr_to_str(body) else { return null_mut() };
    let Ok(rows) = serde_json::from_str::<Vec<serde_json::Value>>(body) else { return null_mut() };
    json_c_string(&radio::parse_directory(&rows))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_radio_stations_json(handle: *const YtmCoreHandle) -> *mut c_char {
    let mut stations = radio::presets();
    if let Some(h) = unsafe { handle.as_ref() } {
        let Ok(added) = h.db.radio_stations() else { return null_mut() };
        stations.extend(added.into_iter().map(|s| radio::Station { name: s.name, url: s.url, about: String::new(), added: true }));
    }
    json_c_string(&stations)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_radio_save_station(handle: *const YtmCoreHandle, url: *const c_char, name: *const c_char) -> bool {
    let (Some(h), Some(url), Some(name)) = (unsafe { handle.as_ref() }, cstr_to_str(url), cstr_to_str(name)) else { return false };
    h.db.add_radio_station(url, name).is_ok()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_radio_remove_station(handle: *const YtmCoreHandle, url: *const c_char) -> bool {
    let (Some(h), Some(url)) = (unsafe { handle.as_ref() }, cstr_to_str(url)) else { return false };
    h.db.remove_radio_station(url).is_ok()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_radio_captures_json(handle: *const YtmCoreHandle, limit: usize) -> *mut c_char {
    unsafe { handle.as_ref() }.and_then(|h| h.db.radio_captures(limit).ok()).map_or(null_mut(), |captures| json_c_string(&captures))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_radio_save_capture_json(handle: *const YtmCoreHandle, body: *const c_char) -> bool {
    let (Some(h), Some(body)) = (unsafe { handle.as_ref() }, cstr_to_str(body)) else { return false };
    let Ok(capture) = serde_json::from_str::<RadioCapture>(body) else { return false };
    h.db.add_radio_capture(&capture).is_ok()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_radio_remove_capture(handle: *const YtmCoreHandle, id: *const c_char) -> bool {
    let (Some(h), Some(id)) = (unsafe { handle.as_ref() }, cstr_to_str(id)) else { return false };
    h.db.remove_radio_capture(id).is_ok()
}
