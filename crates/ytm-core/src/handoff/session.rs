use rand_core::{OsRng, RngCore};
use serde::{Deserialize, Serialize};

use super::{Command, Device, Error, Message, Pairing, State, pairing::hex, valid_id};

const TRANSFER_MS: u64 = 10_000;
const PRESENCE_MS: u64 = 20_000;
const HELLO_MS: u64 = 10_000;
const PLAYING_STATE_MS: u64 = 5_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Transport {
    Lan,
    Relay,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransferFailure {
    Timeout,
    NoMedia,
    Busy,
    StartFailed,
    UnsupportedMedia,
    Canceled,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum Event {
    LocalState(State),
    Inbound {
        message: Message,
        transport: Transport,
    },
    SendCommand(Command),
    /// Push the current snapshot to the paired peer.
    Push,
    /// Send a fresh State or Hello on link establishment.
    Announce,
    Tick,
    Bye,
    /// Report actual playback readiness, not just scheduling the load.
    Started {
        transfer_id: String,
    },
    StartFailed {
        transfer_id: String,
        reason: TransferFailure,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum Effect {
    ApplyCommand(Command),
    StartFromSnapshot {
        snapshot: State,
        transfer_id: String,
        deadline_ms: u64,
    },
    PauseLocal,
    PeerStateChanged(State),
    PeerGone,
    TransferFailed {
        transfer_id: String,
        reason: TransferFailure,
    },
}

#[derive(Default, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Update {
    pub outbound: Vec<Message>,
    pub effects: Vec<Effect>,
}

struct Transfer {
    id: String,
    deadline_ms: u64,
}

/// Playback rules for one paired peer. Only pass inbound messages accepted
/// by the same FrameCodec on both transports. The app owns playback and I/O.
pub struct Session {
    local: Device,
    peer: Device,
    local_state: Option<State>,
    peer_state: Option<State>,
    last_seen_ms: Option<u64>,
    last_transport: Option<Transport>,
    last_announce_ms: Option<u64>,
    outgoing: Option<Transfer>,
    incoming: Option<Transfer>,
}

impl Session {
    pub fn new(local: Device, pairing: &Pairing) -> Result<Self, Error> {
        let peer = pairing.peer();
        local.validate()?;
        peer.validate()?;
        if local.id == peer.id || local.kind == peer.kind {
            return Err(Error::InvalidDevice);
        }
        Ok(Self {
            local,
            peer,
            local_state: None,
            peer_state: None,
            last_seen_ms: None,
            last_transport: None,
            last_announce_ms: None,
            outgoing: None,
            incoming: None,
        })
    }

    pub fn peer_present(&self) -> bool {
        self.last_seen_ms.is_some()
    }
    pub fn last_peer_transport(&self) -> Option<Transport> {
        self.last_transport
    }
    pub fn peer_state(&self) -> Option<&State> {
        self.peer_state.as_ref()
    }
    pub fn peer_position_now(&self, now_ms: u64) -> Option<u64> {
        self.peer_state
            .as_ref()
            .filter(|s| !s.idle)
            .map(|s| s.position_at(now_ms))
    }

    pub fn apply(&mut self, event: Event, now_ms: u64) -> Result<Update, Error> {
        self.apply_with_rng(event, now_ms, &mut OsRng)
    }

    fn apply_with_rng(
        &mut self,
        event: Event,
        now_ms: u64,
        rng: &mut impl RngCore,
    ) -> Result<Update, Error> {
        match &event {
            Event::LocalState(s) => Self::validate_state(s, &self.local)?,
            Event::Inbound {
                message:
                    Message::Handoff {
                        snapshot,
                        transfer_id,
                        ..
                    },
                ..
            } => {
                Self::validate_state(snapshot, &self.peer)?;
                if !valid_id(transfer_id) {
                    return Err(Error::InvalidCommand);
                }
            }
            Event::Inbound {
                message: Message::State(s),
                ..
            } => Self::validate_state(s, &self.peer)?,
            Event::Inbound {
                message: Message::Hello(d),
                ..
            } => Self::validate_device(d, &self.peer)?,
            Event::SendCommand(Command::TransferTo { target_device_id })
                if *target_device_id != self.local.id =>
            {
                return Err(Error::InvalidCommand);
            }
            Event::Inbound {
                message: Message::Command(Command::TransferTo { target_device_id }),
                ..
            } if *target_device_id != self.peer.id => return Err(Error::InvalidCommand),
            Event::Inbound {
                message:
                    Message::HandoffStarted { transfer_id } | Message::HandoffFailed { transfer_id, .. },
                ..
            } if !valid_id(transfer_id) => return Err(Error::InvalidCommand),
            _ => {}
        }
        let mut update = Update::default();
        self.expire(now_ms, &mut update);
        match event {
            Event::LocalState(mut state) => {
                state.sent_at_ms = now_ms;
                self.local_state = Some(state);
                self.announce(now_ms, &mut update);
            }
            Event::Announce => self.announce(now_ms, &mut update),
            Event::Tick => {
                let interval = if self.local_state.as_ref().is_some_and(|s| s.playing) {
                    PLAYING_STATE_MS
                } else {
                    HELLO_MS
                };
                if self
                    .last_announce_ms
                    .is_none_or(|last| now_ms.saturating_sub(last) >= interval)
                {
                    self.announce(now_ms, &mut update);
                }
            }
            Event::Bye => update.outbound.push(Message::Bye),
            Event::SendCommand(cmd) => update.outbound.push(Message::Command(cmd)),
            Event::Push => self.push(now_ms, rng, &mut update),
            Event::Inbound { message, transport } => {
                self.inbound(message, transport, now_ms, rng, &mut update)
            }
            Event::Started { transfer_id } => {
                if self.incoming.as_ref().is_some_and(|t| t.id == transfer_id) {
                    self.incoming = None;
                    update
                        .outbound
                        .push(Message::HandoffStarted { transfer_id });
                }
            }
            Event::StartFailed {
                transfer_id,
                reason,
            } => {
                if self.incoming.as_ref().is_some_and(|t| t.id == transfer_id) {
                    self.incoming = None;
                    update.outbound.push(Message::HandoffFailed {
                        transfer_id,
                        reason,
                    });
                }
            }
        }
        Ok(update)
    }

    fn validate_device(device: &Device, expected: &Device) -> Result<(), Error> {
        device.validate()?;
        if device.id == expected.id && device.kind == expected.kind {
            Ok(())
        } else {
            Err(Error::InvalidDevice)
        }
    }

    fn validate_state(state: &State, expected: &Device) -> Result<(), Error> {
        state.validate()?;
        Self::validate_device(&state.device, expected)
    }

    fn expire(&mut self, now_ms: u64, update: &mut Update) {
        for transfer in [&mut self.outgoing, &mut self.incoming] {
            if transfer.as_ref().is_some_and(|t| now_ms >= t.deadline_ms) {
                let transfer_id = transfer.take().expect("expired transfer").id;
                update.effects.push(Effect::TransferFailed {
                    transfer_id,
                    reason: TransferFailure::Timeout,
                });
            }
        }
        if self
            .last_seen_ms
            .is_some_and(|last| now_ms.saturating_sub(last) >= PRESENCE_MS)
        {
            self.peer_gone(update);
        }
    }

    fn peer_gone(&mut self, update: &mut Update) {
        if self.last_seen_ms.take().is_some() {
            update.effects.push(Effect::PeerGone);
        }
        self.last_transport = None;
        self.peer_state = None;
    }

    fn current_snapshot(&self, now_ms: u64) -> Option<State> {
        let mut state = self.local_state.clone()?;
        state.position_ms = state.position_at(now_ms);
        state.sent_at_ms = now_ms;
        Some(state)
    }

    fn announce(&mut self, now_ms: u64, update: &mut Update) {
        self.last_announce_ms = Some(now_ms);
        update.outbound.push(match self.current_snapshot(now_ms) {
            Some(state) => Message::State(state),
            None => Message::Hello(self.local.clone()),
        });
    }

    fn push(&mut self, now_ms: u64, rng: &mut impl RngCore, update: &mut Update) {
        let mut id = [0; 16];
        rng.fill_bytes(&mut id);
        let transfer_id = hex(&id);
        if self.outgoing.is_some() || self.incoming.is_some() {
            update.effects.push(Effect::TransferFailed {
                transfer_id,
                reason: TransferFailure::Busy,
            });
            return;
        }
        let Some(snapshot) = self.current_snapshot(now_ms).filter(|s| !s.idle) else {
            update.effects.push(Effect::TransferFailed {
                transfer_id,
                reason: TransferFailure::NoMedia,
            });
            return;
        };
        let deadline_ms = now_ms.saturating_add(TRANSFER_MS);
        self.outgoing = Some(Transfer {
            id: transfer_id.clone(),
            deadline_ms,
        });
        update.outbound.push(Message::Handoff {
            snapshot,
            transfer_id,
            deadline_ms,
        });
    }

    fn inbound(
        &mut self,
        message: Message,
        transport: Transport,
        now_ms: u64,
        rng: &mut impl RngCore,
        update: &mut Update,
    ) {
        if message == Message::Bye {
            self.peer_gone(update);
            return;
        }
        self.last_seen_ms = Some(now_ms);
        self.last_transport = Some(transport);
        match message {
            Message::Hello(_) | Message::Bye => {}
            Message::State(state) => {
                self.peer_state = Some(state.clone());
                update.effects.push(Effect::PeerStateChanged(state));
            }
            Message::Command(Command::PullRequest | Command::TransferTo { .. }) => {
                self.push(now_ms, rng, update)
            }
            Message::Command(cmd) => update.effects.push(Effect::ApplyCommand(cmd)),
            Message::Handoff {
                snapshot,
                transfer_id,
                deadline_ms,
            } => {
                let reason = if now_ms >= deadline_ms {
                    Some(TransferFailure::Timeout)
                } else if self.incoming.is_some() || self.outgoing.is_some() {
                    Some(TransferFailure::Busy)
                } else if snapshot.idle {
                    Some(TransferFailure::NoMedia)
                } else {
                    None
                };
                if let Some(reason) = reason {
                    update.outbound.push(Message::HandoffFailed {
                        transfer_id,
                        reason,
                    });
                } else {
                    let deadline_ms = deadline_ms.min(now_ms.saturating_add(TRANSFER_MS));
                    self.incoming = Some(Transfer {
                        id: transfer_id.clone(),
                        deadline_ms,
                    });
                    update.effects.push(Effect::StartFromSnapshot {
                        snapshot,
                        transfer_id,
                        deadline_ms,
                    });
                }
            }
            Message::HandoffStarted { transfer_id } => {
                if self.outgoing.as_ref().is_some_and(|t| t.id == transfer_id) {
                    self.outgoing = None;
                    update.effects.push(Effect::PauseLocal);
                }
            }
            Message::HandoffFailed {
                transfer_id,
                reason,
            } => {
                if self.outgoing.as_ref().is_some_and(|t| t.id == transfer_id) {
                    self.outgoing = None;
                    update.effects.push(Effect::TransferFailed {
                        transfer_id,
                        reason,
                    });
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handoff::tests::{mac, paired, phone, state};
    use rand_chacha::ChaCha20Rng;
    use rand_core::SeedableRng;

    #[test]
    fn source_pauses_only_after_matching_started_ack() {
        let (a, b) = paired();
        let mut source = Session::new(mac(), &a).unwrap();
        let mut target = Session::new(phone(), &b).unwrap();
        let mut rng = ChaCha20Rng::seed_from_u64(15);
        source.apply(Event::LocalState(state()), 100).unwrap();
        let request = target
            .apply(Event::SendCommand(Command::PullRequest), 101)
            .unwrap()
            .outbound
            .remove(0);
        let offer = source
            .apply_with_rng(
                Event::Inbound {
                    message: request,
                    transport: Transport::Lan,
                },
                102,
                &mut rng,
            )
            .unwrap();
        assert!(offer.effects.is_empty());
        let result = target
            .apply(
                Event::Inbound {
                    message: offer.outbound.into_iter().next().unwrap(),
                    transport: Transport::Relay,
                },
                103,
            )
            .unwrap();
        let Effect::StartFromSnapshot {
            snapshot,
            transfer_id,
            ..
        } = &result.effects[0]
        else {
            panic!("expected start")
        };
        assert_eq!(snapshot.position_ms, 1002);
        assert!(
            source
                .apply(
                    Event::Inbound {
                        message: Message::HandoffStarted {
                            transfer_id: "other".into()
                        },
                        transport: Transport::Lan
                    },
                    104
                )
                .unwrap()
                .effects
                .is_empty()
        );
        let ack = target
            .apply(
                Event::Started {
                    transfer_id: transfer_id.clone(),
                },
                105,
            )
            .unwrap()
            .outbound
            .remove(0);
        assert_eq!(
            source
                .apply(
                    Event::Inbound {
                        message: ack.clone(),
                        transport: Transport::Relay
                    },
                    106
                )
                .unwrap()
                .effects,
            [Effect::PauseLocal]
        );
        assert!(
            source
                .apply(
                    Event::Inbound {
                        message: ack,
                        transport: Transport::Lan
                    },
                    107
                )
                .unwrap()
                .effects
                .is_empty()
        );
    }

    #[test]
    fn timeout_and_late_ack_never_pause_source() {
        let (a, _) = paired();
        let mut source = Session::new(mac(), &a).unwrap();
        let mut rng = ChaCha20Rng::seed_from_u64(82);
        source.apply(Event::LocalState(state()), 100).unwrap();
        let offer = source.apply_with_rng(Event::Push, 100, &mut rng).unwrap();
        let Message::Handoff {
            transfer_id,
            deadline_ms,
            ..
        } = offer.outbound.into_iter().next().unwrap()
        else {
            panic!("expected handoff")
        };
        assert!(
            source
                .apply(Event::Tick, deadline_ms - 1)
                .unwrap()
                .effects
                .is_empty()
        );
        let delayed = source
            .apply(
                Event::Inbound {
                    message: Message::HandoffStarted {
                        transfer_id: transfer_id.clone(),
                    },
                    transport: Transport::Lan,
                },
                deadline_ms,
            )
            .unwrap();
        assert_eq!(
            delayed.effects,
            [Effect::TransferFailed {
                transfer_id,
                reason: TransferFailure::Timeout
            }]
        );
    }

    #[test]
    fn failed_start_does_not_pause_source() {
        let (a, b) = paired();
        let mut source = Session::new(mac(), &a).unwrap();
        let mut target = Session::new(phone(), &b).unwrap();
        let mut rng = ChaCha20Rng::seed_from_u64(23);
        source.apply(Event::LocalState(state()), 100).unwrap();
        let message = source
            .apply_with_rng(Event::Push, 100, &mut rng)
            .unwrap()
            .outbound
            .remove(0);
        let Message::Handoff { transfer_id, .. } = &message else {
            panic!("expected handoff")
        };
        let transfer_id = transfer_id.clone();
        target
            .apply(
                Event::Inbound {
                    message,
                    transport: Transport::Relay,
                },
                101,
            )
            .unwrap();
        let reason = TransferFailure::UnsupportedMedia;
        let message = target
            .apply(
                Event::StartFailed {
                    transfer_id: transfer_id.clone(),
                    reason,
                },
                102,
            )
            .unwrap()
            .outbound
            .remove(0);
        let update = source
            .apply(
                Event::Inbound {
                    message,
                    transport: Transport::Relay,
                },
                103,
            )
            .unwrap();
        assert_eq!(
            update.effects,
            [Effect::TransferFailed {
                transfer_id: transfer_id.clone(),
                reason
            }]
        );
        assert!(
            target
                .apply(Event::Started { transfer_id }, 104)
                .unwrap()
                .outbound
                .is_empty()
        );
    }

    #[test]
    fn extrapolates_and_expires_presence() {
        let (_, b) = paired();
        let mut target = Session::new(phone(), &b).unwrap();
        let s = state();
        assert_eq!(s.position_at(99), 1000);
        assert_eq!(s.position_at(500_000), 60_000);
        let update = target
            .apply(
                Event::Inbound {
                    message: Message::State(s.clone()),
                    transport: Transport::Relay,
                },
                100,
            )
            .unwrap();
        assert_eq!(update.effects, [Effect::PeerStateChanged(s)]);
        assert_eq!(target.last_peer_transport(), Some(Transport::Relay));
        assert_eq!(target.peer_position_now(1_100), Some(2_000));
        assert_eq!(
            target.apply(Event::Tick, 20_100).unwrap().effects,
            [Effect::PeerGone]
        );
        assert_eq!(target.peer_position_now(20_100), None);
        assert!(!target.peer_present());
        assert!(
            target
                .apply(Event::Tick, 20_101)
                .unwrap()
                .effects
                .is_empty()
        );
    }

    #[test]
    fn playing_state_heartbeat_is_fresh_and_idle_hello_is_rate_limited() {
        let (a, _) = paired();
        let mut source = Session::new(mac(), &a).unwrap();
        assert_eq!(
            source.apply(Event::Tick, 0).unwrap().outbound,
            [Message::Hello(mac())]
        );
        assert!(
            source
                .apply(Event::Tick, 9_999)
                .unwrap()
                .outbound
                .is_empty()
        );
        assert_eq!(
            source.apply(Event::Tick, 10_000).unwrap().outbound,
            [Message::Hello(mac())]
        );
        source.apply(Event::LocalState(state()), 10_001).unwrap();
        assert!(
            source
                .apply(Event::Tick, 15_000)
                .unwrap()
                .outbound
                .is_empty()
        );
        let Message::State(s) = source
            .apply(Event::Tick, 15_001)
            .unwrap()
            .outbound
            .remove(0)
        else {
            panic!("expected heartbeat state")
        };
        assert_eq!((s.position_ms, s.sent_at_ms), (6000, 15_001));
    }
}
