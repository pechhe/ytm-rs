//! Transport-independent playback handoff. See [the protocol](README.md).

mod frame;
mod pairing;
mod session;

pub use frame::{FrameCodec, MAX_FRAME_BYTES, SequenceCheckpoint};
pub use pairing::{
    CODE_LIFETIME_MS, CodeHolder, CodeJoiner, Pairing, PairingMessage, PairingStep, PairingUpdate,
    RelayConfig,
};
pub use session::{Effect, Event, Session, TransferFailure, Transport, Update};

use serde::{Deserialize, Deserializer, Serialize};

#[cfg(test)]
pub(crate) mod tests;

pub const VERSION: u8 = 1;
pub const MAX_QUEUE_TRACKS: usize = 200;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Error {
    InvalidDevice,
    InvalidCode,
    PairingExpired,
    PairingLocked,
    InvalidPairingMessage,
    InvalidRelayConfig,
    WrongCode,
    UnsupportedVersion,
    InvalidFrame,
    FrameTooLarge,
    AuthenticationFailed,
    Replay,
    Superseded,
    StaleFrame,
    SequenceExhausted,
    InvalidState,
    InvalidCommand,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeviceKind {
    Mac,
    Iphone,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Device {
    pub id: String,
    pub name: String,
    pub kind: DeviceKind,
}

fn valid_id(id: &str) -> bool {
    (1..=64).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

impl Device {
    fn validate(&self) -> Result<(), Error> {
        if valid_id(&self.id)
            && (1..=128).contains(&self.name.len())
            && !self.name.chars().any(char::is_control)
        {
            Ok(())
        } else {
            Err(Error::InvalidDevice)
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Track {
    pub video_id: String,
    pub title: String,
    pub artists: Vec<String>,
    pub album: Option<String>,
    pub artwork_url: Option<String>,
    pub duration_ms: u64,
    /// The first credited artist's page (`UC…`), if the sender knows it: names can be
    /// shared. Added after the first release: an older peer neither sends nor reads it, and
    /// one sent without it, or with something that isn't an id (a number, say), reads as
    /// none rather than losing the State.
    #[serde(default, skip_serializing_if = "unsendable_id", deserialize_with = "artist_id")]
    pub artist_id: Option<String>,
    /// The first credited artist's name, if the sender knows it: `artists` is the credit as
    /// shown, which can name several in one ("Diplo & DJ Fresh"), and the receiver looks
    /// the first one up by this without `artist_id`. Added with it, and read the same way:
    /// an older peer neither sends nor reads it, and one that isn't a string reads as none.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "name")]
    pub first_artist: Option<String>,
}

fn unsendable_id(id: &Option<String>) -> bool {
    !id.as_deref().is_some_and(valid_id)
}

fn artist_id<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Sent {
        Id(String),
        Other(serde::de::IgnoredAny),
    }
    Ok(match Option::<Sent>::deserialize(d)? {
        Some(Sent::Id(id)) if valid_id(&id) => Some(id),
        _ => None,
    })
}

/// A name, if it's a string with something in it: anything else reads as none.
fn name<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Sent {
        Name(String),
        Other(serde::de::IgnoredAny),
    }
    Ok(match Option::<Sent>::deserialize(d)? {
        Some(Sent::Name(name)) if !name.trim().is_empty() => Some(name),
        _ => None,
    })
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Radio {
    pub station_id: String,
    pub station_name: String,
    pub live: bool,
    /// The station's logo's address, if the sender has one. Added after the first
    /// release: one sent without it reads as none. It goes across only when it's one to
    /// fetch ([`logo_url`]): another, or a huge one, is left out rather than the State lost
    /// as too big, whichever device fills it in.
    #[serde(default, skip_serializing_if = "unsendable")]
    pub logo: Option<String>,
    /// How far behind live the sender plays, in ms, as `sent_at_ms` stamps it, while it
    /// isn't live and knows. Added after logos: an older peer neither sends nor reads it,
    /// and one sent without it reads as none. Read it through [`Self::behind_live`]: live,
    /// it means nothing, and the core leaves it out of what it sends.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub behind_ms: Option<u64>,
}

impl Radio {
    /// How far behind live, if it isn't live and the sender said: never with `live`, and
    /// never nothing at all.
    pub fn behind_live(&self) -> Option<u64> {
        self.behind_ms.filter(|ms| !self.live && *ms > 0)
    }

    /// [`Self::logo`], if it's one to fetch.
    pub fn logo_url(&self) -> Option<&str> {
        logo_url(self.logo.as_deref())
    }
}

/// A station logo's address, if it's one to fetch and send: a web address of at most
/// 2048 bytes. Both ends apply it on the way out (the core writes every frame) and in.
pub fn logo_url(logo: Option<&str>) -> Option<&str> {
    logo.filter(|l| l.len() <= 2048 && (l.starts_with("https://") || l.starts_with("http://")))
}

fn unsendable(logo: &Option<String>) -> bool {
    logo_url(logo.as_deref()).is_none()
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Repeat {
    #[default]
    Off,
    One,
    All,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct State {
    pub device: Device,
    pub playing: bool,
    pub position_ms: u64,
    pub sent_at_ms: u64,
    pub duration_ms: u64,
    pub track: Option<Track>,
    pub upcoming: Vec<Track>,
    /// Zero-based position in the source playback queue, not in `upcoming`.
    pub current_index: Option<u32>,
    pub context_name: Option<String>,
    pub repeat: Repeat,
    pub shuffle: bool,
    pub dj_mode: bool,
    pub radio: Option<Radio>,
    pub idle: bool,
}

impl State {
    /// Where a song is at `now_ms`: a playing one moves on, radio (which has no position)
    /// and paused media don't.
    pub fn position_at(&self, now_ms: u64) -> u64 {
        let elapsed = if self.playing && !self.idle && self.radio.is_none() {
            now_ms.saturating_sub(self.sent_at_ms)
        } else {
            0
        };
        let position = self.position_ms.saturating_add(elapsed);
        if self.duration_ms == 0 {
            position
        } else {
            position.min(self.duration_ms)
        }
    }

    /// How far behind live the radio is at `now_ms` ([`Radio::behind_live`]): playing, it
    /// keeps its distance; paused, live moves on without it.
    pub fn behind_at(&self, now_ms: u64) -> Option<u64> {
        let behind = self.radio.as_ref()?.behind_live()?;
        Some(if self.playing { behind } else { behind.saturating_add(now_ms.saturating_sub(self.sent_at_ms)) })
    }

    fn validate(&self) -> Result<(), Error> {
        self.device.validate()?;
        if self.upcoming.len() > MAX_QUEUE_TRACKS
            || self.idle != (self.track.is_none() && self.radio.is_none())
            || (self.idle && self.playing)
        {
            return Err(Error::InvalidState);
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum Command {
    Pause,
    Resume,
    Next,
    Prev,
    SeekTo(u64),
    TransferTo { target_device_id: String },
    PullRequest,
    PlayTrack { track: Track },
    QueueNext { track: Track },
    QueueLast { track: Track },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum Message {
    Hello(Device),
    Bye,
    /// Compact JSON SyncSnapshot (Listen Later, saved labels, display overrides) synced live between paired devices.
    LibraryDelta(String),
    State(State),
    Command(Command),
    PullRequest {
        transfer_id: String,
        deadline_ms: u64,
    },
    Handoff {
        snapshot: State,
        transfer_id: String,
        deadline_ms: u64,
        requested: bool,
    },
    HandoffStarted {
        transfer_id: String,
    },
    HandoffFailed {
        transfer_id: String,
        reason: TransferFailure,
    },
}

#[cfg(test)]
mod wire {
    use super::*;

    fn radio_state(radio: serde_json::Value) -> serde_json::Value {
        let mut state = serde_json::to_value(tests::state()).unwrap();
        state["track"] = serde_json::Value::Null;
        state["radio"] = radio;
        state
    }

    #[test]
    fn a_station_from_before_logos_still_reads() {
        let old = radio_state(serde_json::json!({"station_id": "https://stream.example/live", "station_name": "Kiosk", "live": true}));
        let state: State = serde_json::from_value(old).unwrap();
        assert_eq!(state.radio.unwrap().logo, None);
    }

    #[test]
    fn a_stations_logo_goes_across_only_when_theres_one() {
        let mut radio = Radio { station_id: "https://stream.example/live".into(), station_name: "Kiosk".into(), live: true, logo: None, behind_ms: None };
        assert!(serde_json::to_value(&radio).unwrap().get("logo").is_none(), "as an older peer sends it");
        radio.logo = Some("https://kiosk.example/logo.png".into());
        let sent = serde_json::to_string(&radio).unwrap();
        let got: Radio = serde_json::from_str(&sent).unwrap();
        assert_eq!(got.logo_url(), Some("https://kiosk.example/logo.png"));
        // An older peer's Radio, without the field, ignores it.
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Old {
            station_id: String,
            station_name: String,
            live: bool,
        }
        assert!(serde_json::from_str::<Old>(&sent).is_ok());
        for odd in ["file:///etc/hosts", "javascript:alert(1)", ""] {
            assert_eq!(Radio { logo: Some(odd.into()), ..got.clone() }.logo_url(), None, "{odd}");
        }
    }

    /// How far behind live a station plays goes across while it isn't live, and comes back;
    /// a peer from before it, sending or reading, reads the rest as before.
    #[test]
    fn how_far_behind_live_goes_across_and_older_peers_read_the_rest() {
        let behind = Radio { station_id: "https://stream.example/live".into(), station_name: "Kiosk".into(), live: false, logo: None, behind_ms: Some(95_000) };
        let sent = serde_json::to_string(&behind).unwrap();
        assert!(sent.contains("\"behind_ms\":95000"), "{sent}");
        let got: Radio = serde_json::from_str(&sent).unwrap();
        assert_eq!((got.live, got.behind_live()), (false, Some(95_000)));
        // Live, or not known: not sent, as an older peer sends it.
        let live = Radio { live: true, behind_ms: None, ..behind.clone() };
        assert!(serde_json::to_value(&live).unwrap().get("behind_ms").is_none());
        // From an older peer, without it: none, the station read.
        let old: State = serde_json::from_value(radio_state(serde_json::json!({"station_id": "https://stream.example/live", "station_name": "Kiosk", "live": false}))).unwrap();
        assert_eq!(old.radio.as_ref().map(|r| (r.live, r.behind_ms)), Some((false, None)));
        assert_eq!(old.behind_at(u64::MAX), None);
        // An older peer's Radio ignores it.
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Old {
            station_id: String,
            station_name: String,
            live: bool,
        }
        assert!(serde_json::from_str::<Old>(&sent).is_ok());
        // Live with a distance, or behind by nothing, says nothing.
        assert_eq!(Radio { live: true, ..behind.clone() }.behind_live(), None);
        assert_eq!(Radio { behind_ms: Some(0), ..behind }.behind_live(), None);
    }

    /// A station behind live keeps its distance while it plays, and falls further behind
    /// while paused; radio has no position to move on, live or not.
    #[test]
    fn a_station_keeps_its_distance_from_live_while_playing() {
        let mut state = radio_station(false, Some(30_000));
        assert_eq!((state.behind_at(100), state.behind_at(60_100)), (Some(30_000), Some(30_000)));
        assert_eq!(state.position_at(60_100), 0);
        state.playing = false;
        assert_eq!(state.behind_at(60_100), Some(90_000));
        assert_eq!(radio_station(true, None).behind_at(60_100), None);
    }

    fn radio_station(live: bool, behind_ms: Option<u64>) -> State {
        let mut state = tests::state();
        state.track = None;
        state.duration_ms = 0;
        state.position_ms = 0;
        state.radio = Some(Radio { station_id: "https://stream.example/live".into(), station_name: "Kiosk".into(), live, logo: None, behind_ms });
        state
    }

    /// The current song's and the queue's artist ids go across and come back; one that
    /// isn't an id is left out rather than read.
    #[test]
    fn artist_ids_go_across_with_the_song_and_the_queue() {
        let mut state = tests::state();
        state.track.as_mut().unwrap().artist_id = Some("UCwgX_dLqGYna_7Fm8ecf4Ng".into());
        state.upcoming = vec![Track { video_id: "next".into(), artist_id: Some("UCdiplo".into()), ..state.track.clone().unwrap() }];
        let got: State = serde_json::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
        assert_eq!(got, state);
        assert_eq!(got.upcoming[0].artist_id.as_deref(), Some("UCdiplo"));
        let mut json = serde_json::to_value(&state).unwrap();
        state.track.as_mut().unwrap().artist_id = Some("not an id/../".into());
        assert!(serde_json::to_value(&state).unwrap()["track"].get("artist_id").is_none(), "not sent");
        json["upcoming"][0]["artist_id"] = "../../".into();
        assert_eq!(serde_json::from_value::<State>(json.clone()).unwrap().upcoming[0].artist_id, None, "not read");
        // Not a string at all: ignored, the State read.
        for odd in [serde_json::json!(42), serde_json::json!({"id": "UCx"}), serde_json::json!(["UCx"]), serde_json::json!(true)] {
            json["track"]["artist_id"] = odd.clone();
            let got = serde_json::from_value::<State>(json.clone()).unwrap_or_else(|e| panic!("{odd}: {e}"));
            assert_eq!((got.track.unwrap().artist_id, got.upcoming[0].artist_id.is_none()), (None, true), "{odd}");
        }
        // And through the core's own parse of a whole message.
        let mut message = serde_json::to_value(Message::State(tests::state())).unwrap();
        message["data"]["track"]["artist_id"] = 42.into();
        assert!(matches!(serde_json::from_value::<Message>(message).unwrap(), Message::State(s) if s.track.as_ref().unwrap().artist_id.is_none()));
    }

    /// A State from a peer from before artist ids, without the field, still reads; and an
    /// older peer's Track ignores the field.
    #[test]
    fn a_song_from_before_artist_ids_still_reads() {
        let mut old = serde_json::to_value(tests::state()).unwrap();
        old["track"].as_object_mut().unwrap().remove("artist_id");
        old["upcoming"] = serde_json::json!([{"video_id": "next", "title": "Next", "artists": ["A"], "album": null, "artwork_url": null, "duration_ms": 0}]);
        let state: State = serde_json::from_value(old).unwrap();
        assert_eq!(state.track.unwrap().artist_id, None);
        assert_eq!(state.upcoming[0].artist_id, None);
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct Old {
            video_id: String,
            title: String,
            artists: Vec<String>,
            album: Option<String>,
            artwork_url: Option<String>,
            duration_ms: u64,
        }
        let sent = serde_json::to_string(&Track { artist_id: Some("UCdiplo".into()), first_artist: Some("Diplo".into()), ..tests::state().track.unwrap() }).unwrap();
        assert!(sent.contains("UCdiplo") && sent.contains("\"first_artist\":\"Diplo\"") && serde_json::from_str::<Old>(&sent).is_ok());
        assert!(!serde_json::to_string(&tests::state().track.unwrap()).unwrap().contains("first_artist"), "none, not sent");
    }

    /// A song's first artist's name goes across beside its credit, which goes as shown; one
    /// that isn't a string, or is empty, is left out, the State read.
    #[test]
    fn a_songs_first_artist_goes_across_beside_its_credit() {
        let mut state = tests::state();
        let credit = Track { artists: vec!["Diplo & DJ Fresh".into()], first_artist: Some("Diplo".into()), ..state.track.clone().unwrap() };
        state.track = Some(credit.clone());
        state.upcoming = vec![Track { video_id: "next".into(), artists: vec!["Simon & Garfunkel feat. Straße".into()], first_artist: None, ..credit }];
        let got: State = serde_json::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
        assert_eq!(got, state);
        assert_eq!(got.track.as_ref().unwrap().artists, ["Diplo & DJ Fresh"], "the credit as shown");
        let mut json = serde_json::to_value(&state).unwrap();
        for odd in [serde_json::json!(42), serde_json::json!({"name": "Diplo"}), serde_json::json!(["Diplo"]), serde_json::json!(""), serde_json::json!(null)] {
            json["track"]["first_artist"] = odd.clone();
            let got = serde_json::from_value::<State>(json.clone()).unwrap_or_else(|e| panic!("{odd}: {e}"));
            assert_eq!(got.track.unwrap().first_artist, None, "{odd}");
        }
    }

    #[test]
    fn a_logo_too_big_to_send_is_left_out_not_the_state() {
        let huge = format!("https://kiosk.example/{}.png", "a".repeat(70_000));
        let mut state = tests::state();
        state.track = None;
        state.upcoming.clear();
        state.radio = Some(Radio { station_id: "https://stream.example/live".into(), station_name: "Kiosk".into(), live: true, logo: Some(huge), behind_ms: None });
        let json = serde_json::to_value(&state).unwrap();
        assert!(json["radio"].get("logo").is_none(), "left out");
        assert_eq!(json["radio"]["station_name"], "Kiosk");
        for odd in ["file:///etc/hosts", ""] {
            state.radio.as_mut().unwrap().logo = Some(odd.into());
            assert!(serde_json::to_value(&state).unwrap()["radio"].get("logo").is_none(), "{odd}");
        }
        let at_most = format!("https://kiosk.example/{}", "a".repeat(2048 - 22));
        assert_eq!(at_most.len(), 2048);
        state.radio.as_mut().unwrap().logo = Some(at_most.clone());
        assert_eq!(serde_json::to_value(&state).unwrap()["radio"]["logo"], at_most.as_str());
    }
}
