use super::{Device, DeviceKind, Pairing, Repeat, State, Track};

pub(crate) fn mac() -> Device {
    Device {
        id: "mac-id".into(),
        name: "Mac".into(),
        kind: DeviceKind::Mac,
    }
}

pub(crate) fn phone() -> Device {
    Device {
        id: "iphone-id".into(),
        name: "iPhone".into(),
        kind: DeviceKind::Iphone,
    }
}

pub(crate) fn paired() -> (Pairing, Pairing) {
    fn pair(device: Device) -> Pairing {
        Pairing {
            key: [42; 32],
            peer_device_id: device.id,
            peer_name: device.name,
            peer_kind: device.kind,
            relay: None,
        }
    }
    (pair(phone()), pair(mac()))
}

pub(crate) fn state() -> State {
    State {
        device: mac(),
        playing: true,
        position_ms: 1000,
        sent_at_ms: 100,
        duration_ms: 60_000,
        track: Some(Track {
            video_id: "video".into(),
            title: "Track".into(),
            artists: vec![],
            album: None,
            artwork_url: None,
            duration_ms: 60_000,
            artist_id: None,
            first_artist: None,
        }),
        upcoming: vec![],
        current_index: Some(0),
        context_name: None,
        repeat: Repeat::Off,
        shuffle: false,
        dj_mode: false,
        radio: None,
        idle: false,
    }
}
