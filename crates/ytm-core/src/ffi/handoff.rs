use std::{ffi::c_char, ptr};

use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, de::DeserializeOwned};

use super::{cstr_to_str, json_c_string};
use crate::handoff::{
    CodeJoiner, Device, FrameCodec, MAX_FRAME_BYTES, Pairing, SequenceCheckpoint, Session, State,
};

pub struct YtmHandoffJoiner(CodeJoiner);
pub struct YtmHandoffCodec(FrameCodec);
pub struct YtmHandoffSession(Session);

fn parse<T: DeserializeOwned>(json: *const c_char) -> Option<T> {
    serde_json::from_str(cstr_to_str(json)?).ok()
}

#[derive(Deserialize)]
struct JoinInput {
    local: Device,
    code: zeroize::Zeroizing<String>,
}

#[derive(Deserialize)]
struct ConnectionInput {
    local: Device,
    pairing: Pairing,
}

#[derive(Deserialize)]
struct CodecInput {
    #[serde(flatten)]
    connection: ConnectionInput,
    checkpoint: SequenceCheckpoint,
}

/// Returns the phone joiner and writes its first pairing message to `out_json`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_handoff_join_json(
    input: *const c_char,
    now_ms: u64,
    out_json: *mut *mut c_char,
) -> *mut YtmHandoffJoiner {
    let Some(out) = (unsafe { out_json.as_mut() }) else {
        return ptr::null_mut();
    };
    *out = ptr::null_mut();
    let Some(JoinInput { local, code }) = parse(input) else {
        return ptr::null_mut();
    };
    let Ok((joiner, first)) = CodeJoiner::join(local, &code, now_ms) else {
        return ptr::null_mut();
    };
    *out = json_c_string(&first);
    if out.is_null() {
        return ptr::null_mut();
    }
    Box::into_raw(Box::new(YtmHandoffJoiner(joiner)))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_handoff_pairing_receive_json(
    handle: *mut YtmHandoffJoiner,
    message: *const c_char,
    now_ms: u64,
) -> *mut c_char {
    let (Some(h), Some(msg)) = (unsafe { handle.as_mut() }, parse(message)) else {
        return ptr::null_mut();
    };
    h.0.receive(msg, now_ms)
        .ok()
        .map(|v| json_c_string(&v))
        .unwrap_or(ptr::null_mut())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_handoff_joiner_free(handle: *mut YtmHandoffJoiner) {
    if !handle.is_null() {
        drop(unsafe { Box::from_raw(handle) });
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_handoff_codec_new_json(
    input: *const c_char,
) -> *mut YtmHandoffCodec {
    let Some(CodecInput {
        connection,
        checkpoint,
    }) = parse(input)
    else {
        return ptr::null_mut();
    };
    FrameCodec::new(&connection.local, &connection.pairing, checkpoint)
        .ok()
        .map(|codec| Box::into_raw(Box::new(YtmHandoffCodec(codec))))
        .unwrap_or(ptr::null_mut())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_handoff_seal_json(
    handle: *mut YtmHandoffCodec,
    input: *const c_char,
    now_ms: u64,
) -> *mut c_char {
    let (Some(h), Some(message)) = (unsafe { handle.as_mut() }, parse(input)) else {
        return ptr::null_mut();
    };
    h.0.seal(message, now_ms)
        .ok()
        .map(|frame| json_c_string(&STANDARD.encode(frame)))
        .unwrap_or(ptr::null_mut())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_handoff_open_json(
    handle: *mut YtmHandoffCodec,
    input: *const c_char,
    now_ms: u64,
) -> *mut c_char {
    let (Some(h), Some(json)) = (unsafe { handle.as_mut() }, cstr_to_str(input)) else {
        return ptr::null_mut();
    };
    let max_base64 = MAX_FRAME_BYTES.div_ceil(3) * 4;
    // JSON may escape any base64 character as six bytes (\uXXXX).
    if json.len() > max_base64 * 6 + 2 {
        return ptr::null_mut();
    }
    let Ok(base64) = serde_json::from_str::<String>(json) else {
        return ptr::null_mut();
    };
    if base64.len() > max_base64 {
        return ptr::null_mut();
    }
    let Ok(frame) = STANDARD.decode(base64) else {
        return ptr::null_mut();
    };
    h.0.open(&frame, now_ms)
        .ok()
        .map(|message| json_c_string(&message))
        .unwrap_or(ptr::null_mut())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_handoff_checkpoint_json(
    handle: *const YtmHandoffCodec,
) -> *mut c_char {
    let Some(h) = (unsafe { handle.as_ref() }) else {
        return ptr::null_mut();
    };
    json_c_string(&h.0.checkpoint())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_handoff_codec_free(handle: *mut YtmHandoffCodec) {
    if !handle.is_null() {
        drop(unsafe { Box::from_raw(handle) });
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_handoff_session_new_json(
    input: *const c_char,
) -> *mut YtmHandoffSession {
    let Some(ConnectionInput { local, pairing }) = parse(input) else {
        return ptr::null_mut();
    };
    Session::new(local, &pairing)
        .ok()
        .map(|session| Box::into_raw(Box::new(YtmHandoffSession(session))))
        .unwrap_or(ptr::null_mut())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_handoff_session_apply_json(
    handle: *mut YtmHandoffSession,
    event: *const c_char,
    now_ms: u64,
) -> *mut c_char {
    let (Some(h), Some(evt)) = (unsafe { handle.as_mut() }, parse(event)) else {
        return ptr::null_mut();
    };
    h.0.apply(evt, now_ms)
        .ok()
        .map(|u| json_c_string(&u))
        .unwrap_or(ptr::null_mut())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_handoff_peer_json(
    handle: *const YtmHandoffSession,
    now_ms: u64,
) -> *mut c_char {
    let Some(h) = (unsafe { handle.as_ref() }) else {
        return ptr::null_mut();
    };
    json_c_string(&serde_json::json!({
        "present": h.0.peer_present(), "state": h.0.peer_state(),
        "position_ms": h.0.peer_position_now(now_ms), "last_transport": h.0.last_peer_transport(),
    }))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_handoff_session_free(handle: *mut YtmHandoffSession) {
    if !handle.is_null() {
        drop(unsafe { Box::from_raw(handle) });
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_handoff_room_id_json(pairing: *const c_char) -> *mut c_char {
    let Some(pairing) = parse::<Pairing>(pairing) else {
        return ptr::null_mut();
    };
    json_c_string(&pairing.room_id())
}

/// The size in bytes of the core's own JSON for a `State`, which is what is sealed;
/// -1 if `state` isn't one. Callers trimming a State to fit a frame measure with this,
/// not their own encoder: the core writes absent optional fields as `null`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ytm_core_handoff_state_size_json(state: *const c_char) -> i64 {
    parse::<State>(state)
        .and_then(|state| serde_json::to_vec(&state).ok())
        .map_or(-1, |json| json.len() as i64)
}

#[cfg(test)]
mod tests {
    use std::ffi::CString;

    use super::*;
    use crate::{
        ffi::ytm_core_free_string,
        handoff::{
            CodeHolder, Command, Effect, Event, Message, PairingMessage, PairingUpdate, Transport,
            Update,
            tests::{mac, paired, phone},
        },
    };

    fn json(val: impl serde::Serialize) -> CString {
        CString::new(serde_json::to_vec(&val).unwrap()).unwrap()
    }

    unsafe fn read<T: DeserializeOwned>(ptr: *mut c_char) -> T {
        let parsed = parse(ptr).expect("valid FFI response");
        unsafe { ytm_core_free_string(ptr) };
        parsed
    }

    #[test]
    fn ffi_state_size_is_the_core_json_with_nulls() {
        let mut state = crate::handoff::tests::state();
        let mut track = state.track.clone().unwrap();
        track.album = None;
        track.artwork_url = None;
        state.upcoming = vec![track; 200];
        // Swift's encoder leaves out absent fields; the core writes them as null.
        let mut swift = serde_json::to_value(&state).unwrap();
        for track in swift["upcoming"].as_array_mut().unwrap() {
            track.as_object_mut().unwrap().retain(|_, v| !v.is_null());
        }
        let core = serde_json::to_vec(&state).unwrap().len() as i64;
        unsafe {
            assert_eq!(
                ytm_core_handoff_state_size_json(json(&swift).as_ptr()),
                core
            );
            assert!(core > serde_json::to_vec(&swift).unwrap().len() as i64);
            assert_eq!(ytm_core_handoff_state_size_json(c"{}".as_ptr()), -1);
            assert_eq!(ytm_core_handoff_state_size_json(ptr::null()), -1);
        }
    }

    #[test]
    fn ffi_seals_a_phone_state_with_a_huge_logo_leaving_the_logo_out() {
        let (mac_pairing, phone_pairing) = paired();
        let input = json(serde_json::json!({
            "local": phone(), "pairing": phone_pairing, "checkpoint": SequenceCheckpoint::default(),
        }));
        let mut state = crate::handoff::tests::state();
        state.device = phone();
        state.track = None;
        state.upcoming.clear();
        state.current_index = None;
        // As the iPhone fills it in, straight from its station.
        let mut message = serde_json::to_value(Message::State(state)).unwrap();
        message["data"]["radio"] = serde_json::json!({
            "station_id": "https://stream.example/live", "station_name": "Kiosk", "live": true,
            "logo": format!("https://kiosk.example/{}.png", "a".repeat(70_000)),
        });
        unsafe {
            assert!(ytm_core_handoff_state_size_json(json(&message["data"]).as_ptr()) < 4_000);
            let codec = ytm_core_handoff_codec_new_json(input.as_ptr());
            let sealed = ytm_core_handoff_seal_json(codec, json(&message).as_ptr(), 1);
            assert!(!sealed.is_null(), "the State goes, not lost as too big");
            let sealed: String = read(sealed);
            let mut mac_codec = FrameCodec::new(&mac(), &mac_pairing, SequenceCheckpoint::default()).unwrap();
            let Message::State(got) = mac_codec.open(&STANDARD.decode(sealed).unwrap(), 1).unwrap() else { panic!() };
            let radio = got.radio.unwrap();
            assert_eq!((radio.station_name.as_str(), radio.logo), ("Kiosk", None));
            ytm_core_handoff_codec_free(codec);
        }
    }

    #[test]
    fn ffi_requires_the_checkpoint_bye_fence() {
        let (_, pairing) = paired();
        let mut checkpoint = serde_json::to_value(SequenceCheckpoint::default()).unwrap();
        assert_eq!(
            checkpoint.as_object_mut().unwrap().remove("received_bye"),
            Some(serde_json::json!(0)),
        );
        let input = json(serde_json::json!({
            "local": phone(), "pairing": pairing, "checkpoint": checkpoint,
        }));
        unsafe {
            assert!(ytm_core_handoff_codec_new_json(input.as_ptr()).is_null());
        }
    }

    #[test]
    fn ffi_rejects_null_or_missing_checkpoints() {
        let (_, pairing) = paired();
        for input in [
            serde_json::json!({"local": phone(), "pairing": pairing, "checkpoint": null}),
            serde_json::json!({"local": phone(), "pairing": pairing}),
        ] {
            unsafe {
                assert!(ytm_core_handoff_codec_new_json(json(input).as_ptr()).is_null());
            }
        }
    }

    #[test]
    fn ffi_rejects_legacy_toggle_play_without_advancing_the_checkpoint() {
        let (_, pairing) = paired();
        let checkpoint = SequenceCheckpoint::default();
        let input = json(serde_json::json!({
            "local": phone(), "pairing": pairing, "checkpoint": checkpoint,
        }));
        let message = c"{\"type\":\"command\",\"data\":{\"type\":\"toggle_play\"}}";
        let event = c"{\"type\":\"send_command\",\"data\":{\"type\":\"toggle_play\"}}";
        unsafe {
            let codec = ytm_core_handoff_codec_new_json(input.as_ptr());
            let session = ytm_core_handoff_session_new_json(input.as_ptr());
            assert!(!codec.is_null());
            assert!(!session.is_null());
            assert!(ytm_core_handoff_seal_json(codec, message.as_ptr(), 1).is_null());
            assert!(ytm_core_handoff_session_apply_json(session, event.as_ptr(), 1).is_null());
            assert_eq!(
                read::<SequenceCheckpoint>(ytm_core_handoff_checkpoint_json(codec)),
                checkpoint,
            );
            ytm_core_handoff_codec_free(codec);
            ytm_core_handoff_session_free(session);
        }
    }

    #[test]
    fn ffi_pairs_and_applies_an_authenticated_command_once_with_swift_json() {
        let mut holder = CodeHolder::new(mac(), None, 0).unwrap();
        let mut device = phone();
        device.name = "iPhone / \"Café\"".into();
        let input = CString::new(format!(
            r#"{{"local":{{"id":"{}","name":"iPhone \/ \"Caf\u00e9\"","kind":"iphone"}},"code":"{}"}}"#,
            device.id,
            holder.code(),
        )).unwrap();
        unsafe {
            let mut first = ptr::null_mut();
            let joiner = ytm_core_handoff_join_json(input.as_ptr(), 1, &mut first);
            assert!(!joiner.is_null());
            let join: PairingMessage = read(first);
            let offer = json(holder.receive(join, 1).unwrap().outbound.unwrap());
            let proof: PairingUpdate = read(ytm_core_handoff_pairing_receive_json(
                joiner,
                offer.as_ptr(),
                1,
            ));
            assert!(proof.pairing.is_none() && proof.initial_checkpoint.is_none());
            let reply = holder.receive(proof.outbound.unwrap(), 1).unwrap();
            let accepted: PairingUpdate = read(ytm_core_handoff_pairing_receive_json(
                joiner,
                json(reply.outbound).as_ptr(),
                1,
            ));
            let (mac_pairing, phone_pairing) = (reply.pairing.unwrap(), accepted.pairing.unwrap());
            assert_eq!(mac_pairing.peer(), device);
            ytm_core_handoff_joiner_free(joiner);
            let room: String = read(ytm_core_handoff_room_id_json(json(&phone_pairing).as_ptr()));
            assert_eq!(room, mac_pairing.room_id());
            let initial_checkpoint = accepted.initial_checkpoint.unwrap();
            let input = json(serde_json::json!({
                "local": phone(), "pairing": &phone_pairing, "checkpoint": initial_checkpoint,
            }));
            let codec = ytm_core_handoff_codec_new_json(input.as_ptr());
            let session = ytm_core_handoff_session_new_json(input.as_ptr());
            // Make the sequence header contain consecutive 0xff bytes so base64 has '/'.
            let sent = 0x00ff_ffff_0000_0000;
            let mut mac_codec = FrameCodec::new(
                &mac(),
                &mac_pairing,
                SequenceCheckpoint {
                    sent,
                    ..reply.initial_checkpoint.unwrap()
                },
            )
            .unwrap();
            let encrypted = mac_codec.seal(Message::Command(Command::Pause), 2).unwrap();
            let base64 = STANDARD.encode(encrypted);
            assert!(base64.contains('/'));
            let encrypted = CString::new(format!(r#""{}""#, base64.replace('/', r#"\/"#))).unwrap();
            let message: Message = read(ytm_core_handoff_open_json(codec, encrypted.as_ptr(), 2));
            let event = json(Event::Inbound {
                message,
                transport: Transport::Lan,
            });
            let update: Update = read(ytm_core_handoff_session_apply_json(
                session,
                event.as_ptr(),
                2,
            ));
            assert_eq!(update.effects, [Effect::ApplyCommand(Command::Pause)]);
            assert!(ytm_core_handoff_open_json(codec, encrypted.as_ptr(), 2).is_null());
            let sealed: String = read(ytm_core_handoff_seal_json(
                codec,
                json(Message::Bye).as_ptr(),
                3,
            ));
            assert_eq!(
                mac_codec
                    .open(&STANDARD.decode(sealed).unwrap(), 3)
                    .unwrap(),
                Message::Bye
            );
            let checkpoint: SequenceCheckpoint = read(ytm_core_handoff_checkpoint_json(codec));
            assert_eq!(
                checkpoint,
                SequenceCheckpoint {
                    sent: 1,
                    sent_transient: 1,
                    received_transient: 1,
                    received_window: 1_u128.to_le_bytes(),
                    received_latest: sent + 1,
                    received_play_state: sent + 1,
                    ..Default::default()
                }
            );
            ytm_core_handoff_codec_free(codec);
            ytm_core_handoff_session_free(session);
        }
    }
}
