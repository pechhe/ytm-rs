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

use serde::{Deserialize, Serialize};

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
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Radio {
    pub station_id: String,
    pub station_name: String,
    pub live: bool,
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
    pub fn position_at(&self, now_ms: u64) -> u64 {
        let elapsed = if self.playing && !self.idle && !self.radio.as_ref().is_some_and(|r| r.live)
        {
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
    TogglePlay,
    Pause,
    Resume,
    Next,
    Prev,
    SeekTo(u64),
    TransferTo { target_device_id: String },
    PullRequest,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum Message {
    Hello(Device),
    Bye,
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
