//! Desktop owner: exactly one codec and session, with storage before wire or playback.
mod store;
mod transport;
mod wire;

#[cfg(test)]
mod tests;

use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

use tokio::sync::{broadcast, mpsc, oneshot};
use uuid::Uuid;
use ytm_core::handoff::{
    CODE_LIFETIME_MS, CodeHolder, Device, DeviceKind, Effect, Error, Event, FrameCodec, Message, Pairing, RelayConfig, SequenceCheckpoint, Session, State, Transport,
};

use crate::backend::Backend;
use store::Store;
use transport::{Frame, Inbox, NetEvent};
pub use wire::now_ms;

pub struct Mac {
    pub local: Device,
    store: Store,
    configured_relay: Option<RelayConfig>,
    pub use_relay: bool,
    pub pair_again: bool,
    pub fault: bool,
    lan_ready: bool,
    pub lan_failed: bool,
    holder: Option<CodeHolder>,
    pairing_epoch: Arc<AtomicU64>,
    last_epoch: u64,
    pair_until: u64,
    paired: Option<Paired>,
    inbox: Inbox,
    rx: mpsc::Receiver<NetEvent>,
    frames: broadcast::Sender<Frame>,
    lan: Option<oneshot::Sender<()>>,
    relay: Option<oneshot::Sender<()>>,
    last_announce: Option<u64>,
    last_state: Option<(State, u64)>,
    force_state: bool,
    // Recognize the other link's byte-identical copy even if it lost the race.
    // A copy cannot refresh the authenticated frame's original timestamp.
    latest_presence: Option<(Frame, u64)>,
    presence: [Option<(u64, u64)>; 2],
}

struct Paired {
    credential: Uuid,
    pairing: Pairing,
    codec: FrameCodec,
    session: Session,
}

impl Paired {
    fn open(local: &Device, credential: Uuid, pairing: Pairing, checkpoint: SequenceCheckpoint) -> Result<Self, Error> {
        let codec = FrameCodec::new(local, &pairing, checkpoint)?;
        let session = Session::new(local.clone(), &pairing)?;
        Ok(Self {
            credential,
            pairing,
            codec,
            session,
        })
    }
}

// Only a durable output can leave the codec owner. On storage failure the caller
// stops the session rather than continuing with its in-memory counters.
fn committed<T>(
    codec: &mut FrameCodec,
    operation: impl FnOnce(&mut FrameCodec) -> Result<T, Error>,
    persist: impl FnOnce(SequenceCheckpoint) -> anyhow::Result<()>,
) -> anyhow::Result<Option<T>> {
    let Ok(value) = operation(codec) else { return Ok(None) };
    persist(codec.checkpoint())?;
    Ok(Some(value))
}

impl Mac {
    pub fn new(backend: &Backend, ctx: &egui::Context) -> anyhow::Result<Self> {
        let store = Store::open(backend.data_dir())?;
        let local = Device {
            id: store.device_id()?.to_string(),
            name: display_name(),
            kind: DeviceKind::Mac,
        };
        let configured_relay = match store::relay_override() {
            Ok(value) => value.or_else(wire::default_relay),
            Err(_) => {
                log::warn!("Ignoring an unreadable handoff relay override");
                None
            }
        };
        let (tx, rx) = mpsc::channel(96);
        let (frames, _) = broadcast::channel(48);
        let pair = store.load().and_then(|value| {
            value
                .map(|(id, pairing, checkpoint)| Paired::open(&local, id, pairing, checkpoint).map_err(|_| anyhow::anyhow!("invalid handoff pairing")))
                .transpose()
        });
        let pair_again = pair.is_err();
        let fault = pair_again && store.clear().is_err();
        let use_relay = store.use_relay().unwrap_or(false);
        let mut mac = Self {
            local,
            store,
            configured_relay,
            use_relay,
            pair_again,
            fault,
            holder: None,
            pair_until: 0,
            pairing_epoch: Arc::new(AtomicU64::new(0)),
            last_epoch: 0,
            paired: pair.ok().flatten(),
            inbox: Inbox { tx, wake: Some(ctx.clone()) },
            rx,
            frames,
            lan: None,
            relay: None,
            lan_ready: false,
            lan_failed: false,
            last_announce: None,
            last_state: None,
            force_state: false,
            latest_presence: None,
            presence: [None; 2],
        };
        if mac.paired.is_some() {
            mac.start_lan(backend);
            mac.start_relay(backend);
        }
        Ok(mac)
    }

    pub fn peer(&self) -> Option<Device> {
        Some(self.paired.as_ref()?.pairing.peer())
    }

    pub fn peer_state(&self) -> Option<&State> {
        self.paired.as_ref()?.session.peer_state()
    }

    pub fn peer_transport(&self) -> Option<Transport> {
        let paired = self.paired.as_ref()?;
        if !paired.session.peer_present() {
            return None;
        }
        let now = now_ms();
        [Transport::Lan, Transport::Relay]
            .into_iter()
            .find(|&transport| (transport == Transport::Lan || self.use_relay) && self.presence[path(transport)].is_some_and(|(_, at)| now.saturating_sub(at) < 20_000))
    }

    pub fn relay_configured(&self) -> bool {
        self.configured_relay.is_some()
    }

    pub fn relay_needs_pairing(&self) -> bool {
        self.paired.as_ref().is_some_and(|pair| match (&self.configured_relay, &pair.pairing.relay) {
            (Some(a), Some(b)) => a.url.trim_end_matches('/') != b.url.trim_end_matches('/') || a.access_token != b.access_token,
            (None, None) => false,
            _ => true,
        })
    }

    pub fn set_relay(&mut self, backend: &Backend, on: bool) {
        if self.store.set_use_relay(on).is_err() {
            self.fault = true;
            return;
        }
        self.use_relay = on;
        self.relay = None;
        self.presence[path(Transport::Relay)] = None;
        if on {
            self.start_relay(backend);
        }
    }

    fn start_lan(&mut self, backend: &Backend) {
        if self.lan.is_some() {
            return;
        }
        if std::env::var_os("YTM_HANDOFF_NO_LAN").is_some() {
            self.lan_failed = true;
            return;
        }
        self.lan_failed = false;
        let (tx, rx) = oneshot::channel();
        backend.spawn(transport::lan(self.local.clone(), self.pairing_epoch.clone(), self.inbox.clone(), self.frames.clone(), rx));
        self.lan = Some(tx);
    }

    fn start_relay(&mut self, backend: &Backend) {
        if !self.use_relay || !self.relay_configured() || self.relay_needs_pairing() || self.relay.is_some() {
            return;
        }
        if let Some(pair) = &self.paired
            && pair.pairing.relay.is_some()
        {
            let (tx, rx) = oneshot::channel();
            backend.spawn(transport::relay(pair.pairing.clone(), self.inbox.clone(), self.frames.clone(), rx));
            self.relay = Some(tx);
        }
    }

    pub fn begin_pair(&mut self, backend: &Backend) {
        if self.paired.is_some() || self.holder.is_some() {
            return;
        }
        if self.pair_again && self.store.clear().is_err() {
            self.fault = true;
            return;
        }
        // The toggle controls this Mac's connection, not the peer's credentials.
        let relay = self.configured_relay.clone();
        let now = now_ms();
        let Ok(holder) = CodeHolder::new(self.local.clone(), relay, now) else {
            self.fault = true;
            return;
        };
        self.holder = Some(holder);
        self.pair_until = now.saturating_add(CODE_LIFETIME_MS);
        self.fault = false;
        self.start_lan(backend);
        if self.lan_ready {
            self.enable_pair_path();
        }
    }

    fn enable_pair_path(&mut self) {
        self.last_epoch = self.last_epoch.saturating_add(1);
        self.pairing_epoch.store(self.last_epoch, Ordering::Relaxed);
    }

    pub fn pairing(&self) -> bool {
        self.holder.is_some()
    }

    pub fn code(&self) -> Option<&str> {
        self.lan_ready.then_some(())?;
        self.holder.as_ref().map(CodeHolder::code)
    }

    pub fn cancel_pair(&mut self) {
        self.pairing_epoch.store(0, Ordering::Relaxed);
        self.holder = None;
        if self.paired.is_none() {
            self.stop_lan();
        }
    }

    fn stop_lan(&mut self) {
        self.lan = None;
        self.lan_ready = false;
    }

    pub fn forget(&mut self) {
        self.event(Event::Bye);
        self.reset();
        if self.store.clear().is_err() {
            self.fault = true;
            self.pair_again = true;
        } else {
            self.fault = false;
            self.pair_again = false;
        }
    }

    fn reset(&mut self) {
        self.paired = None;
        self.relay = None;
        self.stop_lan();
        self.last_state = None;
        self.latest_presence = None;
        self.presence = [None; 2];
    }

    fn storage_failure(&mut self) {
        self.reset();
        self.fault = true;
        self.pair_again = true;
    }

    pub fn publish(&mut self, mut state: State, generation: u64) -> Vec<Effect> {
        if self.paired.is_none() {
            return vec![];
        }
        let now = now_ms();
        let forced = std::mem::take(&mut self.force_state);
        let heartbeat = if state.playing { 5_000 } else { 10_000 };
        if !forced && let Some((previous, old_generation)) = &self.last_state {
            let position = state.position_ms;
            state.position_ms = previous.position_ms;
            state.sent_at_ms = previous.sent_at_ms;
            let changed = state != *previous || generation != *old_generation || previous.position_at(now).abs_diff(position) > 1_000;
            state.position_ms = position;
            if !changed && now.saturating_sub(previous.sent_at_ms) < heartbeat {
                return vec![];
            }
        }
        state.sent_at_ms = now;
        self.last_state = Some((state.clone(), generation));
        self.event(Event::LocalState {
            state,
            playback_generation: generation,
        })
    }

    pub fn position_changed(&mut self) {
        self.force_state = true;
    }

    pub fn event(&mut self, event: Event) -> Vec<Effect> {
        let Some(pair) = &mut self.paired else {
            return vec![];
        };
        let Ok(update) = pair.session.apply(event, now_ms()) else {
            return vec![];
        };
        for message in update.outbound {
            if self.frames.receiver_count() == 0 {
                continue;
            }
            match committed(
                &mut pair.codec,
                |codec| codec.seal(message, now_ms()),
                |checkpoint| self.store.save(pair.credential, &pair.pairing, checkpoint),
            ) {
                Ok(Some(frame)) => {
                    let _ = self.frames.send(frame.into());
                }
                Ok(None) => (),
                Err(_) => {
                    self.storage_failure();
                    return vec![];
                }
            }
        }
        update.effects
    }

    pub fn tick(&mut self) -> Vec<Effect> {
        let now = now_ms();
        if self.holder.is_some() && now >= self.pair_until {
            self.cancel_pair();
        }
        self.event(Event::Tick)
    }

    pub fn active(&self) -> bool {
        self.holder.is_some() || self.paired.is_some()
    }

    /// Process one item so the playback owner can apply effects and publish again
    /// before the next inbound message (especially an acknowledgment) is opened.
    pub fn poll(&mut self, backend: &Backend) -> Option<Vec<Effect>> {
        let now = now_ms();
        let effects = match self.rx.try_recv().ok()? {
            NetEvent::LanReady if self.lan.is_some() => {
                self.lan_ready = true;
                if self.holder.is_some() {
                    self.enable_pair_path();
                }
                vec![]
            }
            NetEvent::LanUnavailable if self.lan.is_some() => {
                self.cancel_pair();
                self.lan = None;
                self.lan_failed = true;
                vec![]
            }
            NetEvent::Connected(transport) if transport == Transport::Lan || self.use_relay => {
                if self.last_announce.is_some_and(|at| now.saturating_sub(at) < 250) {
                    return Some(vec![]);
                }
                self.last_announce = Some(now);
                self.event(Event::Announce)
            }
            NetEvent::Disconnected(transport, id) => {
                let seen = &mut self.presence[path(transport)];
                if seen.is_some_and(|(current, _)| current == id) {
                    *seen = None;
                }
                vec![]
            }
            NetEvent::Frame(transport, id, bytes) if transport == Transport::Lan || self.use_relay => self.receive(transport, id, bytes, now),
            NetEvent::Pair(epoch, message, reply) if epoch == self.pairing_epoch.load(Ordering::Relaxed) && now < self.pair_until => {
                if let Some(holder) = &mut self.holder {
                    match holder.receive(message, now) {
                        Ok(update) => {
                            if update.error == Some(Error::PairingLocked) {
                                // Let this socket forward Rejected before stopping the LAN server next tick.
                                self.pairing_epoch.store(0, Ordering::Relaxed);
                                self.pair_until = now;
                            }
                            let mut send = true;
                            if let Some(pairing) = update.pairing {
                                self.holder = None;
                                self.pairing_epoch.store(0, Ordering::Relaxed);
                                let id = Uuid::new_v4();
                                let Some(checkpoint) = update.initial_checkpoint else {
                                    self.storage_failure();
                                    return Some(vec![]);
                                };
                                if let Ok(pair) = Paired::open(&self.local, id, pairing, checkpoint)
                                    && self.store.save(id, &pair.pairing, checkpoint).is_ok()
                                {
                                    self.paired = Some(pair);
                                    self.pair_again = false;
                                    self.start_relay(backend);
                                } else {
                                    let _ = store::remove_credential(id);
                                    self.storage_failure();
                                    send = false;
                                }
                            }
                            if send
                                && let Some(message) = update.outbound
                                && reply.send(message).is_err()
                                && self.paired.is_some()
                            {
                                self.forget();
                            }
                        }
                        Err(Error::PairingExpired | Error::PairingLocked) => self.cancel_pair(),
                        Err(_) => (),
                    }
                }
                vec![]
            }
            _ => vec![],
        };
        Some(effects)
    }

    fn receive(&mut self, transport: Transport, id: u64, bytes: Frame, now: u64) -> Vec<Effect> {
        let Some(pair) = &mut self.paired else {
            return vec![];
        };
        let message = committed(
            &mut pair.codec,
            |codec| codec.open(&bytes, now),
            |checkpoint| self.store.save(pair.credential, &pair.pairing, checkpoint),
        );
        match message {
            Ok(Some(message)) => {
                if matches!(message, Message::State(_) | Message::Hello(_)) {
                    self.latest_presence = Some((bytes, now));
                }
                if message == Message::Bye {
                    self.latest_presence = None;
                    self.presence = [None; 2];
                } else {
                    self.presence[path(transport)] = Some((id, now));
                }
                self.event(Event::Inbound { message, transport })
            }
            Ok(None) => {
                if let Some((last, at)) = &self.latest_presence
                    && **last == *bytes
                    && now.saturating_sub(*at) < 1_000
                {
                    self.presence[path(transport)] = Some((id, *at));
                }
                vec![]
            }
            Err(_) => {
                self.storage_failure();
                vec![]
            }
        }
    }
}

fn path(transport: Transport) -> usize {
    match transport {
        Transport::Lan => 0,
        Transport::Relay => 1,
    }
}

fn display_name() -> String {
    let name = std::process::Command::new("/usr/sbin/scutil")
        .args(["--get", "ComputerName"])
        .output()
        .ok()
        .filter(|out| out.status.success())
        .and_then(|out| String::from_utf8(out.stdout).ok());
    if let Some(name) = name {
        let name = name.trim();
        // DNS-SD instance names must fit in a single DNS label.
        if !name.is_empty() && name.len() <= 63 {
            return name.into();
        }
    }
    crate::tr!("handoff-this-mac").into()
}
