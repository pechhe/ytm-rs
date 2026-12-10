use chacha20poly1305::{
    ChaCha20Poly1305, KeyInit, Nonce,
    aead::{Aead, Payload},
};
use rand_core::{OsRng, RngCore};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use super::{Command, Device, Error, Message, Pairing, VERSION};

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
    /// All outbound frames, including State; used in the routing header.
    pub sent: u64,
    /// Outbound frames other than State.
    pub sent_transient: u64,
    pub received_state: u64,
    /// High-water mark in the transient counter, not the routing-header sequence.
    pub received_transient: u64,
    /// Little-endian bitmap; bit N records `received_transient - N`.
    pub received_window: [u8; 16],
    /// Highest accepted routing-header sequence, across all message types.
    pub received_latest: u64,
    /// Last accepted routing-header sequence of each set-style intent.
    pub received_seek: u64,
    pub received_play_state: u64,
    /// Routing-header sequence of the last accepted Bye, or zero before any Bye.
    pub received_bye: u64,
}

impl SequenceCheckpoint {
    fn record(&mut self, seq: u64, transient_seq: u64, message: &Message) -> Result<(), Error> {
        if seq == 0 {
            return Err(Error::Replay);
        }
        if seq < self.received_bye {
            return Err(Error::Superseded);
        }
        if matches!(message, Message::State(_)) {
            if seq <= self.received_state {
                return Err(Error::Replay);
            }
            self.received_state = seq;
        } else {
            let mut seen = u128::from_le_bytes(self.received_window);
            if transient_seq > self.received_transient {
                let shift = transient_seq - self.received_transient;
                seen = if shift < 128 { seen << shift } else { 0 };
                self.received_transient = transient_seq;
            }
            let offset = self.received_transient - transient_seq;
            if offset >= 128 || seen & (1 << offset) != 0 {
                return Err(Error::Replay);
            }
            self.received_window = (seen | (1 << offset)).to_le_bytes();

            let last_intent = match message {
                Message::Bye => {
                    if seq <= self.received_latest {
                        return Err(Error::Superseded);
                    }
                    self.received_bye = seq;
                    None
                }
                Message::Command(command) => match command {
                    Command::SeekTo(_) => Some(&mut self.received_seek),
                    Command::Pause | Command::Resume => Some(&mut self.received_play_state),
                    Command::Next
                    | Command::Prev
                    | Command::TransferTo { .. }
                    | Command::PullRequest
                    | Command::PlayTrack { .. }
                    | Command::QueueNext { .. }
                    | Command::QueueLast { .. } => None,
                },
                _ => None,
            };
            if let Some(last) = last_intent {
                if seq <= *last {
                    return Err(Error::Superseded);
                }
                *last = seq;
            }
        }
        self.received_latest = self.received_latest.max(seq);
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
    /// Zero for State; otherwise a contiguous counter independent of State traffic.
    transient_sequence: u64,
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
        let is_state = matches!(message, Message::State(_));
        let transient_sequence = if is_state {
            0
        } else {
            self.checkpoint
                .sent_transient
                .checked_add(1)
                .ok_or(Error::SequenceExhausted)?
        };
        let mut nonce = [0; NONCE_LEN];
        rng.fill_bytes(&mut nonce);
        let mut frame = vec![
            b'P',
            b'H',
            VERSION,
            if is_state { STATE_FLAG } else { 0 },
            self.local_id.len() as u8,
        ];
        frame.extend_from_slice(self.local_id.as_bytes());
        frame.extend_from_slice(&seq.to_be_bytes());
        frame.extend_from_slice(&nonce);
        let body = serde_json::to_vec(&PayloadBody {
            sent_at_ms: now_ms,
            transient_sequence,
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
        if !is_state {
            self.checkpoint.sent_transient = transient_sequence;
        }
        Ok(frame)
    }

    /// Authenticate and order frames before accepting them for session dispatch.
    /// Any error leaves the checkpoint unchanged.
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
        let is_state = frame[3] == STATE_FLAG;
        if is_state != matches!(body.message, Message::State(_))
            || is_state != (body.transient_sequence == 0)
            || body.transient_sequence > seq
        {
            return Err(Error::InvalidFrame);
        }
        if now_ms.saturating_sub(body.sent_at_ms) >= MAX_AGE_MS
            || body.sent_at_ms.saturating_sub(now_ms) > MAX_FUTURE_MS
        {
            return Err(Error::StaleFrame);
        }
        validate(&body.message, &self.peer_id)?;
        let mut next = self.checkpoint;
        next.record(seq, body.transient_sequence, &body.message)?;
        self.checkpoint = next;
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
        let mut sender = FrameCodec::new(&mac(), &a, sender.checkpoint()).unwrap();
        let pause = Message::Command(Command::Pause);
        let pause_frame = sender.seal(pause.clone(), 102).unwrap();
        assert_eq!(receiver.open(&pause_frame, 102), Ok(pause));
        let persisted = serde_json::to_vec(&receiver.checkpoint()).unwrap();
        let mut receiver =
            FrameCodec::new(&phone(), &b, serde_json::from_slice(&persisted).unwrap()).unwrap();
        assert_eq!(receiver.open(&pause_frame, 102), Err(Error::Replay));
        assert_eq!(receiver.open(&ack_frame, 102), Ok(ack));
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
    fn newer_set_commands_supersede_only_their_own_intent_class() {
        let (a, b) = paired();
        let mut sender = FrameCodec::new(&mac(), &a, SequenceCheckpoint::default()).unwrap();
        let mut receiver = FrameCodec::new(&phone(), &b, SequenceCheckpoint::default()).unwrap();
        let seek = Message::Command(Command::SeekTo(8_000));
        let pause = Message::Command(Command::Pause);
        let next = Message::Command(Command::Next);
        let ack = Message::HandoffStarted {
            transfer_id: "id".into(),
        };
        let older_seek = sender
            .seal(Message::Command(Command::SeekTo(2_000)), 100)
            .unwrap();
        let older_resume = sender
            .seal(Message::Command(Command::Resume), 100)
            .unwrap();
        let next_frame = sender.seal(next.clone(), 100).unwrap();
        let ack_frame = sender.seal(ack.clone(), 100).unwrap();
        let latest_seek = sender.seal(seek.clone(), 101).unwrap();
        let latest_pause = sender.seal(pause.clone(), 101).unwrap();

        assert_eq!(receiver.open(&latest_pause, 101), Ok(pause));
        assert_eq!(receiver.open(&latest_seek, 101), Ok(seek));
        let checkpoint = receiver.checkpoint();
        let mut receiver = FrameCodec::new(&phone(), &b, checkpoint).unwrap();
        assert_eq!(receiver.open(&older_seek, 102), Err(Error::Superseded));
        assert_eq!(receiver.open(&older_resume, 102), Err(Error::Superseded));
        assert_eq!(receiver.checkpoint(), checkpoint);
        assert_eq!(receiver.open(&latest_seek, 102), Err(Error::Replay));
        assert_eq!(receiver.open(&next_frame, 102), Ok(next));
        assert_eq!(receiver.open(&ack_frame, 102), Ok(ack));
    }

    #[test]
    fn bye_must_follow_every_accepted_frame() {
        for latest in [
            Message::State(state()),
            Message::Hello(mac()),
            Message::Command(Command::Resume),
            Message::HandoffStarted {
                transfer_id: "id".into(),
            },
        ] {
            let (a, b) = paired();
            let mut sender = FrameCodec::new(&mac(), &a, SequenceCheckpoint::default()).unwrap();
            let mut receiver =
                FrameCodec::new(&phone(), &b, SequenceCheckpoint::default()).unwrap();
            let earlier_command = Message::Command(Command::Next);
            let earlier_frame = sender.seal(earlier_command.clone(), 100).unwrap();
            let delayed_bye = sender.seal(Message::Bye, 100).unwrap();
            let reconnected = sender.seal(latest.clone(), 101).unwrap();

            assert_eq!(receiver.open(&reconnected, 101), Ok(latest));
            assert_eq!(receiver.open(&earlier_frame, 102), Ok(earlier_command));
            let mut receiver = FrameCodec::new(&phone(), &b, receiver.checkpoint()).unwrap();
            assert_eq!(receiver.open(&delayed_bye, 102), Err(Error::Superseded));
            let fresh_bye = sender.seal(Message::Bye, 103).unwrap();
            assert_eq!(receiver.open(&fresh_bye, 103), Ok(Message::Bye));
            assert_eq!(receiver.open(&fresh_bye, 103), Err(Error::Replay));
        }
    }

    #[test]
    fn bye_fences_delayed_state_and_transients_across_restart() {
        let (a, b) = paired();
        let mut sender = FrameCodec::new(&mac(), &a, SequenceCheckpoint::default()).unwrap();
        let mut receiver = FrameCodec::new(&phone(), &b, SequenceCheckpoint::default()).unwrap();
        let state = Message::State(state());
        let delayed_state = sender.seal(state.clone(), 100).unwrap();
        let delayed_next = sender.seal(Message::Command(Command::Next), 100).unwrap();
        let bye = sender.seal(Message::Bye, 101).unwrap();
        let reconnect = sender.seal(state.clone(), 102).unwrap();

        assert_eq!(receiver.open(&bye, 101), Ok(Message::Bye));
        let checkpoint = receiver.checkpoint();
        assert_eq!(checkpoint.received_bye, 3);
        assert_eq!(receiver.open(&delayed_state, 101), Err(Error::Superseded));
        assert_eq!(receiver.open(&delayed_next, 101), Err(Error::Superseded));
        assert_eq!(receiver.checkpoint(), checkpoint);

        let persisted = serde_json::to_vec(&checkpoint).unwrap();
        let mut receiver =
            FrameCodec::new(&phone(), &b, serde_json::from_slice(&persisted).unwrap()).unwrap();
        assert_eq!(receiver.open(&delayed_state, 102), Err(Error::Superseded));
        assert_eq!(receiver.open(&delayed_next, 102), Err(Error::Superseded));
        assert_eq!(receiver.checkpoint(), checkpoint);
        assert_eq!(receiver.open(&reconnect, 102), Ok(state));
        assert_eq!(receiver.open(&delayed_next, 102), Err(Error::Superseded));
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
