use chacha20poly1305::{
    ChaCha20Poly1305, KeyInit, Nonce,
    aead::{Aead, Payload},
};
use rand_core::{OsRng, RngCore};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use super::{Device, Error, Message, Pairing, VERSION};

pub const MAX_FRAME_BYTES: usize = 64 * 1024;
const STATE_FLAG: u8 = 1;
const NONCE_LEN: usize = 12;
const TAG_LEN: usize = 16;
const MAX_AGE_MS: u64 = 20_000;
const MAX_FUTURE_MS: u64 = 5_000;

/// Persist per pairing, atomically before sending a frame or acting on one.
/// Use zeroes only on fresh pairing (or replay/sequence continuity is lost).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SequenceCheckpoint {
    pub sent: u64,
    pub received_state: u64,
    pub received_transient: u64,
    /// Little-endian bitmap; bit N records `received_transient - N`.
    pub received_window: [u8; 16],
}

impl SequenceCheckpoint {
    fn record(&mut self, seq: u64, is_state: bool) -> Result<(), Error> {
        if seq == 0 {
            return Err(Error::Replay);
        }
        if is_state {
            if seq <= self.received_state {
                return Err(Error::Replay);
            }
            self.received_state = seq;
        } else {
            let mut seen = u128::from_le_bytes(self.received_window);
            if seq > self.received_transient {
                let shift = seq - self.received_transient;
                seen = if shift < 128 { seen << shift } else { 0 };
                self.received_transient = seq;
            }
            let offset = self.received_transient - seq;
            if offset >= 128 || seen & (1 << offset) != 0 {
                return Err(Error::Replay);
            }
            self.received_window = (seen | (1 << offset)).to_le_bytes();
        }
        Ok(())
    }
}

/// One codec for both transports. Supply sender/receiver wall time in Unix milliseconds.
pub struct FrameCodec {
    local_id: String,
    peer_id: String,
    cipher: ChaCha20Poly1305,
    checkpoint: SequenceCheckpoint,
}

#[derive(Serialize, Deserialize)]
struct PayloadBody {
    sent_at_ms: u64,
    message: Message,
}

impl FrameCodec {
    pub fn new(
        local: &Device,
        pairing: &Pairing,
        checkpoint: SequenceCheckpoint,
    ) -> Result<Self, Error> {
        local.validate()?;
        pairing.peer().validate()?;
        if local.id == pairing.peer_device_id || local.kind == pairing.peer_kind {
            return Err(Error::InvalidDevice);
        }
        let mut key = Zeroizing::new([0; 32]);
        pairing.derive(b"peach-handoff frame v1", &mut key);
        Ok(Self {
            local_id: local.id.clone(),
            peer_id: pairing.peer_device_id.clone(),
            cipher: ChaCha20Poly1305::new((&*key).into()),
            checkpoint,
        })
    }

    pub fn checkpoint(&self) -> SequenceCheckpoint {
        self.checkpoint
    }

    /// Seal once and fan out the same bytes over both transports.
    pub fn seal(&mut self, message: Message, now_ms: u64) -> Result<Vec<u8>, Error> {
        self.seal_with_rng(message, now_ms, &mut OsRng)
    }

    fn seal_with_rng(
        &mut self,
        message: Message,
        now_ms: u64,
        rng: &mut impl RngCore,
    ) -> Result<Vec<u8>, Error> {
        validate(&message, &self.local_id)?;
        let seq = self
            .checkpoint
            .sent
            .checked_add(1)
            .ok_or(Error::SequenceExhausted)?;
        let mut nonce = [0; NONCE_LEN];
        rng.fill_bytes(&mut nonce);
        let mut frame = vec![
            b'P',
            b'H',
            VERSION,
            if matches!(message, Message::State(_)) {
                STATE_FLAG
            } else {
                0
            },
            self.local_id.len() as u8,
        ];
        frame.extend_from_slice(self.local_id.as_bytes());
        frame.extend_from_slice(&seq.to_be_bytes());
        frame.extend_from_slice(&nonce);
        let body = serde_json::to_vec(&PayloadBody {
            sent_at_ms: now_ms,
            message,
        })
        .map_err(|_| Error::InvalidFrame)?;
        if frame.len() + body.len() + TAG_LEN > MAX_FRAME_BYTES {
            return Err(Error::FrameTooLarge);
        }
        let ciphertext = self
            .cipher
            .encrypt(
                Nonce::from_slice(&nonce),
                Payload {
                    msg: &body,
                    aad: &frame,
                },
            )
            .map_err(|_| Error::InvalidFrame)?;
        frame.extend_from_slice(&ciphertext);
        self.checkpoint.sent = seq;
        Ok(frame)
    }

    /// Authenticate before updating State freshness or transient replay tracking.
    pub fn open(&mut self, frame: &[u8], now_ms: u64) -> Result<Message, Error> {
        if frame.len() > MAX_FRAME_BYTES {
            return Err(Error::FrameTooLarge);
        }
        let id_end = 5 + self.peer_id.len();
        let seq_end = id_end + 8;
        let header_end = seq_end + NONCE_LEN;
        if frame.len() < header_end + TAG_LEN || frame[..2] != *b"PH" {
            return Err(Error::InvalidFrame);
        }
        if frame[2] != VERSION {
            return Err(Error::UnsupportedVersion);
        }
        if frame[3] > STATE_FLAG
            || frame[4] as usize != self.peer_id.len()
            || &frame[5..id_end] != self.peer_id.as_bytes()
        {
            return Err(Error::InvalidFrame);
        }
        let seq = u64::from_be_bytes(frame[id_end..seq_end].try_into().expect("eight bytes"));
        let plaintext = self
            .cipher
            .decrypt(
                Nonce::from_slice(&frame[seq_end..header_end]),
                Payload {
                    msg: &frame[header_end..],
                    aad: &frame[..header_end],
                },
            )
            .map_err(|_| Error::AuthenticationFailed)?;
        let body: PayloadBody =
            serde_json::from_slice(&plaintext).map_err(|_| Error::InvalidFrame)?;
        if (frame[3] == STATE_FLAG) != matches!(body.message, Message::State(_)) {
            return Err(Error::InvalidFrame);
        }
        if now_ms.saturating_sub(body.sent_at_ms) >= MAX_AGE_MS
            || body.sent_at_ms.saturating_sub(now_ms) > MAX_FUTURE_MS
        {
            return Err(Error::StaleFrame);
        }
        validate(&body.message, &self.peer_id)?;
        self.checkpoint.record(seq, frame[3] == STATE_FLAG)?;
        Ok(body.message)
    }
}

fn validate(message: &Message, device_id: &str) -> Result<(), Error> {
    let device = match message {
        Message::Hello(device) => device,
        Message::State(state)
        | Message::Handoff {
            snapshot: state, ..
        } => {
            state.validate()?;
            &state.device
        }
        _ => return Ok(()),
    };
    device.validate()?;
    if device.id == device_id {
        Ok(())
    } else {
        Err(Error::InvalidDevice)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handoff::{
        Command,
        tests::{mac, paired, phone, state},
    };
    use rand_chacha::ChaCha20Rng;
    use rand_core::SeedableRng;

    #[test]
    fn late_transients_survive_heartbeats_and_dedup_across_restart() {
        let (a, b) = paired();
        let mut sender = FrameCodec::new(&mac(), &a, SequenceCheckpoint::default()).unwrap();
        let mut receiver = FrameCodec::new(&phone(), &b, SequenceCheckpoint::default()).unwrap();
        let old_state = sender.seal(Message::State(state()), 100).unwrap();
        let seek = Message::Command(Command::SeekTo(200));
        let seek_frame = sender.seal(seek.clone(), 100).unwrap();
        let ack = Message::HandoffStarted {
            transfer_id: "id".into(),
        };
        let ack_frame = sender.seal(ack.clone(), 100).unwrap();
        // A stream of State frames cannot advance the transient replay window.
        for _ in 0..130 {
            let heartbeat = sender.seal(Message::State(state()), 101).unwrap();
            assert_eq!(receiver.open(&heartbeat, 101), Ok(Message::State(state())));
        }
        assert_eq!(receiver.open(&old_state, 101), Err(Error::Replay));
        assert_eq!(receiver.open(&ack_frame, 101), Ok(ack));
        let persisted = serde_json::to_vec(&receiver.checkpoint()).unwrap();
        let mut receiver =
            FrameCodec::new(&phone(), &b, serde_json::from_slice(&persisted).unwrap()).unwrap();
        assert_eq!(receiver.open(&ack_frame, 102), Err(Error::Replay));
        assert_eq!(receiver.open(&seek_frame, 102), Ok(seek));
        assert_eq!(receiver.open(&seek_frame, 102), Err(Error::Replay));
        let newer_command = sender.seal(Message::Command(Command::Next), 103).unwrap();
        assert_eq!(
            receiver.open(&newer_command, 103),
            Ok(Message::Command(Command::Next))
        );
        assert_eq!(receiver.open(&seek_frame, 103), Err(Error::Replay));
    }

    #[test]
    fn authenticates_before_recording_sequence_and_dedupes_across_paths_and_restart() {
        let (a, b) = paired();
        let mut sender = FrameCodec::new(&mac(), &a, SequenceCheckpoint::default()).unwrap();
        let mut receiver = FrameCodec::new(&phone(), &b, SequenceCheckpoint::default()).unwrap();
        let mut rng = ChaCha20Rng::seed_from_u64(52);
        let cmd = Message::Command(Command::SeekTo(200));
        let bytes = sender.seal_with_rng(cmd.clone(), 10, &mut rng).unwrap();
        let mut corrupt = bytes.clone();
        corrupt[5 + mac().id.len()] = 0xff; // corrupt the authenticated sequence header
        assert_eq!(
            receiver.open(&corrupt, 11),
            Err(Error::AuthenticationFailed)
        );
        let last = corrupt.len() - 1;
        corrupt.copy_from_slice(&bytes);
        corrupt[last] ^= 1;
        assert_eq!(
            receiver.open(&corrupt, 11),
            Err(Error::AuthenticationFailed)
        );
        assert_eq!(receiver.open(&bytes, 11), Ok(cmd)); // LAN
        assert_eq!(receiver.open(&bytes, 12), Err(Error::Replay)); // relay
        let mut receiver = FrameCodec::new(&phone(), &b, receiver.checkpoint()).unwrap();
        assert_eq!(receiver.open(&bytes, 13), Err(Error::Replay));
        let mut sender = FrameCodec::new(&mac(), &a, sender.checkpoint()).unwrap();
        let stale = sender.seal_with_rng(Message::Bye, 20, &mut rng).unwrap();
        assert_eq!(
            receiver.open(&stale, 20 + MAX_AGE_MS),
            Err(Error::StaleFrame)
        );
        let fresh = sender
            .seal_with_rng(Message::Bye, 20 + MAX_AGE_MS, &mut rng)
            .unwrap();
        assert_eq!(receiver.open(&fresh, 20 + MAX_AGE_MS), Ok(Message::Bye));
    }
}
