//! Desktop owner: exactly one codec and session, with storage before wire or playback.
mod store;
mod transport;
mod wire;

#[cfg(test)]
mod tests;

use std::{
    collections::VecDeque,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
        mpsc as sync,
    },
    time::Instant,
};

use tokio::sync::{broadcast, mpsc, oneshot, watch};
use uuid::Uuid;
use ytm_core::handoff::{
    CODE_LIFETIME_MS, CodeHolder, Device, DeviceKind, Effect, Error, Event, FrameCodec, Message, Pairing, RelayConfig, SequenceCheckpoint, Session, State, Transport,
};

use crate::backend::Backend;
use store::{Store, Worker, WriteRequest};
use transport::{Frame, Inbox, NetEvent, PairReply, Shutdown, Stop};
pub use wire::now_ms;

/// Whether `state` differs from the `previous` one sent, as it stands at `now`: apart from
/// where a song is and how far behind live a station is, which move on (or keep their
/// distance) by themselves, unless they've jumped (a seek, a rewind, a skip back to live).
fn moved(previous: &State, state: &State, now: u64) -> bool {
    let mut same = state.clone();
    same.position_ms = previous.position_ms;
    same.sent_at_ms = previous.sent_at_ms;
    if let (Some(radio), Some(was)) = (&mut same.radio, &previous.radio) {
        radio.behind_ms = was.behind_ms;
    }
    let behind = state.radio.as_ref().and_then(ytm_core::handoff::Radio::behind_live);
    // A station's distance from live wobbles a little as its audio comes in.
    let behind_moved = match (previous.behind_at(now), behind) {
        (Some(was), Some(is)) => was.abs_diff(is) > 2_000,
        (was, is) => was.is_some() != is.is_some(),
    };
    same != *previous || previous.position_at(now).abs_diff(state.position_ms) > 1_000 || behind_moved
}

pub struct Mac {
    pub local: Device,
    store: Worker,
    mark_forgotten: Arc<dyn Fn() -> anyhow::Result<()> + Send + Sync>,
    /// Claims playback when a durable effect from the paired device is released.
    claim_playback: Arc<dyn Fn() + Send + Sync>,
    forget_ack: Option<sync::Receiver<bool>>,
    pending: Option<PendingWrite>,
    ready_inbound: Option<Box<Incoming>>,
    events: VecDeque<Event>,
    relay_preference: Option<bool>,
    forgetting: bool,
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
    pair_requested: bool,
    paired: Option<Paired>,
    inbox: Inbox,
    rx: mpsc::Receiver<NetEvent>,
    frames: broadcast::Sender<Frame>,
    lan: Option<LinkTask>,
    relay: Option<LinkTask>,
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
    pairing: Arc<Pairing>,
    codec: FrameCodec,
    session: Session,
}

impl Paired {
    fn open(local: &Device, credential: Uuid, pairing: Pairing, checkpoint: SequenceCheckpoint) -> Result<Self, Error> {
        let codec = FrameCodec::new(local, &pairing, checkpoint)?;
        let session = Session::new(local.clone(), &pairing)?;
        Ok(Self {
            credential,
            pairing: Arc::new(pairing),
            codec,
            session,
        })
    }
}

struct LinkTask {
    stop: watch::Sender<Option<Shutdown>>,
    done: sync::Receiver<()>,
}

impl LinkTask {
    fn channel() -> (Self, Stop, sync::Sender<()>) {
        let (stop, receiver) = watch::channel(None);
        let (done_tx, done) = sync::channel();
        (Self { stop, done }, receiver, done_tx)
    }

    fn spawn<F: std::future::Future<Output = ()> + Send + 'static>(backend: &Backend, run: impl FnOnce(Stop) -> F) -> Self {
        let (task, stop, done) = Self::channel();
        let future = run(stop);
        backend.spawn(async move {
            future.await;
            let _ = done.send(());
        });
        task
    }
}

struct PendingWrite {
    ack: sync::Receiver<bool>,
    release: Release,
}

struct Incoming {
    transport: Transport,
    id: u64,
    bytes: Frame,
    message: Message,
    received: u64,
}

// Leave at most one checkpoint in flight. Neither the wire nor playback owner
// sees its output until the worker acknowledges durability.
enum Release {
    Inbound(Box<Incoming>),
    Outbound { frames: Vec<Frame>, effects: Vec<Effect>, bye: bool },
    Pair(Box<Paired>, Option<ytm_core::handoff::PairingMessage>, oneshot::Sender<PairReply>),
    ConfirmPair(Box<Paired>),
    Relay(bool),
    Clear,
}

impl Paired {
    fn write_request(&self, initial: bool) -> WriteRequest {
        WriteRequest::Checkpoint { credential: self.credential, pairing: Arc::clone(&self.pairing), checkpoint: self.codec.checkpoint(), initial }
    }
}

impl Mac {
    pub fn new(backend: &Backend, ctx: &egui::Context, claim_playback: impl Fn() + Send + Sync + 'static) -> anyhow::Result<Self> {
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
        let pair = store.load().and_then(|value| {
            value
                .map(|(id, pairing, checkpoint)| Paired::open(&local, id, pairing, checkpoint).map_err(|_| anyhow::anyhow!("invalid handoff pairing")))
                .transpose()
        });
        let pair_again = pair.is_err();
        let fault = pair_again && store.clear().is_err();
        let use_relay = store.use_relay().unwrap_or(false);
        let forgetting = store.is_forgotten().unwrap_or(false);
        let disk = Arc::new(store);
        let writer = Arc::clone(&disk);
        let store = Worker::spawn(move |request| writer.write(request), ctx.clone())?;
        let mut mac = Self::with_store(local, store, move || disk.mark_forgotten(), ctx);
        mac.forgetting = forgetting;
        mac.claim_playback = Arc::new(claim_playback);
        mac.configured_relay = configured_relay;
        mac.use_relay = use_relay;
        mac.pair_again = pair_again;
        mac.fault = fault;
        mac.paired = pair.ok().flatten();
        if mac.paired.is_some() {
            mac.start_lan(backend);
            mac.start_relay(backend);
        }
        Ok(mac)
    }

    fn with_store(local: Device, store: Worker, mark_forgotten: impl Fn() -> anyhow::Result<()> + Send + Sync + 'static, ctx: &egui::Context) -> Self {
        let (tx, rx) = mpsc::channel(96);
        let (frames, _) = broadcast::channel(48);
        Self {
            local,
            store,
            mark_forgotten: Arc::new(mark_forgotten),
            claim_playback: Arc::new(|| {}),
            forget_ack: None,
            pending: None,
            ready_inbound: None,
            events: VecDeque::new(),
            relay_preference: None,
            forgetting: false,
            configured_relay: None,
            use_relay: false,
            pair_again: false,
            fault: false,
            holder: None,
            pair_until: 0,
            pair_requested: false,
            pairing_epoch: Arc::new(AtomicU64::new(0)),
            last_epoch: 0,
            paired: None,
            inbox: Inbox::new(tx, Some(ctx.clone())),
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
        }
    }

    pub fn peer(&self) -> Option<Device> {
        if self.forgetting { return None; }
        Some(self.paired.as_ref()?.pairing.peer())
    }

    pub fn peer_state(&self) -> Option<&State> {
        self.paired.as_ref()?.session.peer_state()
    }

    pub fn peer_transport(&self) -> Option<Transport> {
        let paired = self.paired.as_ref()?;
        if self.forgetting || !paired.session.peer_present() {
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

    pub fn set_relay(&mut self, on: bool) {
        self.relay_preference = Some(on);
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
        self.lan = Some(LinkTask::spawn(backend, |stop| transport::lan(self.local.clone(), self.pairing_epoch.clone(), self.inbox.clone(), self.frames.clone(), stop)));
    }

    fn start_relay(&mut self, backend: &Backend) {
        if !self.use_relay || !self.relay_configured() || self.relay_needs_pairing() || self.relay.is_some() {
            return;
        }
        if let Some(pair) = &self.paired
            && pair.pairing.relay.is_some()
        {
            self.relay = Some(LinkTask::spawn(backend, |stop| transport::relay((*pair.pairing).clone(), self.inbox.clone(), self.frames.clone(), stop)));
        }
    }

    pub fn begin_pair(&mut self, backend: &Backend) {
        if self.paired.is_some() || self.holder.is_some() || self.pending.is_some() || self.forgetting {
            return;
        }
        if self.pair_again && self.fault {
            self.pair_requested = true;
            self.submit(WriteRequest::Clear, Release::Clear);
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
        self.holder.is_some() || self.pair_requested
    }

    pub fn code(&self) -> Option<&str> {
        self.lan_ready.then_some(())?;
        self.holder.as_ref().map(CodeHolder::code)
    }

    pub fn cancel_pair(&mut self) {
        self.pairing_epoch.store(0, Ordering::Relaxed);
        self.holder = None;
        self.pair_requested = false;
        if self.paired.is_none() {
            self.stop_lan();
        }
    }

    fn stop_lan(&mut self) {
        self.lan = None;
        self.lan_ready = false;
    }

    pub fn forget(&mut self) {
        if self.forgetting || self.forget_ack.is_some() || self.paired.is_none() {
            return;
        }
        let mark = Arc::clone(&self.mark_forgotten);
        let wake = self.inbox.wake.clone();
        let (send, ack) = sync::channel();
        // The fence must not queue behind a possibly stalled Keychain write.
        // Clear still runs on that worker, and only after this write is durable.
        match std::thread::Builder::new().name("handoff-forget".into()).spawn(move || {
            let _ = send.send(mark().is_ok());
            if let Some(wake) = wake {
                wake.request_repaint();
            }
        }) {
            Ok(_) => self.forget_ack = Some(ack),
            Err(_) => self.fault = true,
        }
    }

    fn poll_forget(&mut self) -> Option<Vec<Effect>> {
        let ok = match self.forget_ack.as_ref()?.try_recv() {
            Ok(ok) => ok,
            Err(sync::TryRecvError::Empty) => return None,
            Err(sync::TryRecvError::Disconnected) => false,
        };
        self.forget_ack = None;
        if ok {
            self.forgetting = true;
            self.events.clear();
        } else {
            self.fault = true;
        }
        Some(vec![])
    }

    pub fn shutdown(mut self, deadline: Instant) {
        self.pairing_epoch.store(0, Ordering::Relaxed);
        let mut bye = None;
        let mut clear = self.forgetting || self.forget_ack.take().is_some_and(|ack| {
            ack.recv_timeout(deadline.saturating_duration_since(Instant::now())) == Ok(true)
        });
        let mut can_send_bye = self.paired.is_some();
        // Drain the single outstanding commit, but do not dispatch playback or
        // send queued UI events now that the app is exiting.
        if let Some(PendingWrite { ack, release }) = self.pending.take() {
            let ok = ack.recv_timeout(deadline.saturating_duration_since(Instant::now())) == Ok(true);
            can_send_bye &= ok;
            match release {
                Release::Clear => {
                    clear = false;
                    can_send_bye = false;
                }
                Release::Pair(..) => clear = true, // Best effort: the provisional record is already fenced.
                Release::ConfirmPair(pair) if ok => {
                    self.paired = Some(*pair);
                    can_send_bye = true;
                }
                Release::Outbound { frames, bye: true, .. } => {
                    can_send_bye = false;
                    if ok {
                        bye = frames.into_iter().next();
                    }
                }
                _ => (),
            }
        }
        if can_send_bye && Instant::now() < deadline {
            self.apply(Event::Bye);
            if let Some(PendingWrite { ack, release: Release::Outbound { frames, .. } }) = self.pending.take()
                && ack.recv_timeout(deadline.saturating_duration_since(Instant::now())) == Ok(true)
            {
                bye = frames.into_iter().next();
            }
        }
        let signal = Shutdown { bye, deadline };
        let links = [self.lan.take(), self.relay.take()];
        for link in links.iter().flatten() {
            link.stop.send_replace(Some(signal.clone()));
        }
        if clear {
            // The provisional record or Forget marker prevents resurrection
            // even if the worker cannot delete the old Keychain item now.
            let _ = self.store.submit(WriteRequest::Clear).recv_timeout(deadline.saturating_duration_since(Instant::now()));
        }
        for link in links.into_iter().flatten() {
            let _ = link.done.recv_timeout(deadline.saturating_duration_since(Instant::now()));
        }
    }

    fn clear_pairing(&mut self) {
        self.submit(WriteRequest::Clear, Release::Clear);
    }

    fn submit(&mut self, request: WriteRequest, release: Release) {
        debug_assert!(self.pending.is_none());
        self.pending = Some(PendingWrite { ack: self.store.submit(request), release });
    }

    fn reset(&mut self) {
        self.paired = None;
        self.ready_inbound = None;
        self.events.clear();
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
        if self.paired.is_none() || self.pending.is_some() || self.forgetting || self.forget_ack.is_some() {
            return vec![];
        }
        let now = now_ms();
        let forced = std::mem::take(&mut self.force_state);
        let heartbeat = if state.playing { 5_000 } else { 10_000 };
        if !forced
            && let Some((previous, old_generation)) = &self.last_state
            && generation == *old_generation
            && !moved(previous, &state, now)
            && now.saturating_sub(previous.sent_at_ms) < heartbeat
        {
            return vec![];
        }
        state.sent_at_ms = now;
        self.last_state = Some((state.clone(), generation));
        self.apply(Event::LocalState {
            state,
            playback_generation: generation,
        })
    }

    pub fn position_changed(&mut self) {
        self.force_state = true;
    }

    pub fn event(&mut self, event: Event) {
        if self.peer().is_some() && self.forget_ack.is_none() && self.events.len() < 96 {
            self.events.push_back(event);
        }
    }

    fn apply(&mut self, event: Event) -> Vec<Effect> {
        let Some(pair) = &mut self.paired else {
            return vec![];
        };
        let bye = matches!(event, Event::Bye);
        let Ok(update) = pair.session.apply(event, now_ms()) else {
            return vec![];
        };
        if self.frames.receiver_count() != 0 {
            let frames: Vec<Frame> = update.outbound.into_iter().filter_map(|msg| pair.codec.seal(msg, now_ms()).ok().map(Into::into)).collect();
            if !frames.is_empty() {
                let request = pair.write_request(false);
                self.submit(request, Release::Outbound { frames, effects: update.effects, bye });
                return vec![];
            }
        }
        self.release_effects(update.effects)
    }

    fn release_effects(&self, effects: Vec<Effect>) -> Vec<Effect> {
        if effects.iter().any(moves_playback) {
            (self.claim_playback)();
        }
        effects
    }

    /// A queued frame could take playback, but must not claim it until durable.
    /// Leave the retry intact while that decision is pending, even if the inbox
    /// hasn't been polled yet because an unrelated checkpoint is in flight.
    pub fn with_capture_retry<T>(&self, retry: impl FnOnce() -> Option<T>) -> Option<T> {
        let _arrival = self.inbox.arrival.lock().unwrap();
        if self.paired.is_some() && !self.forgetting
            && (!self.rx.is_empty() || self.ready_inbound.is_some()
                || self.pending.as_ref().is_some_and(|write| match &write.release {
                    Release::Inbound(_) => true,
                    Release::Outbound { effects, .. } => effects.iter().any(moves_playback),
                    _ => false,
                }))
        {
            return None;
        }
        retry()
    }

    pub fn tick(&mut self) -> Vec<Effect> {
        let now = now_ms();
        if self.holder.is_some() && now >= self.pair_until {
            self.cancel_pair();
        }
        if self.pending.is_none() && self.ready_inbound.is_none() && self.events.is_empty() && !self.forgetting && self.forget_ack.is_none() {
            self.apply(Event::Tick)
        } else {
            vec![]
        }
    }

    pub fn active(&self) -> bool {
        self.holder.is_some() || self.paired.is_some() || self.pending.is_some() || self.forgetting || self.relay_preference.is_some()
    }

    /// Process one item so the playback owner can apply effects and publish again
    /// before the next inbound message (especially an acknowledgment) is opened.
    pub fn poll(&mut self, backend: &Backend) -> Option<Vec<Effect>> {
        if self.forget_ack.is_some() {
            return self.poll_forget();
        }
        if self.pending.is_some() {
            return self.release_write(Some(backend));
        }
        if self.forgetting {
            self.apply(Event::Bye);
            if self.pending.is_none() {
                self.clear_pairing();
            }
            return Some(vec![]);
        }
        if let Some(on) = self.relay_preference.take() {
            self.submit(WriteRequest::Relay(on), Release::Relay(on));
            return Some(vec![]);
        }
        if let Some(effects) = self.dispatch_inbound() {
            return Some(effects);
        }
        if let Some(event) = self.events.pop_front() {
            return Some(self.apply(event));
        }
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
                self.apply(Event::Announce)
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
                            if let Some(pairing) = update.pairing {
                                self.pairing_epoch.store(0, Ordering::Relaxed);
                                if let Some(checkpoint) = update.initial_checkpoint
                                    && let Ok(pair) = Paired::open(&self.local, Uuid::new_v4(), pairing, checkpoint)
                                {
                                    self.submit(pair.write_request(true), Release::Pair(Box::new(pair), update.outbound, reply));
                                } else {
                                    self.storage_failure();
                                }
                            } else if let Some(message) = update.outbound {
                                let _ = reply.send(message.into());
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
        if let Ok(message) = pair.codec.open(&bytes, now) {
            let request = pair.write_request(false);
            self.submit(request, Release::Inbound(Box::new(Incoming { transport, id, bytes, message, received: now })));
        } else if let Some((last, at)) = &self.latest_presence
            && **last == *bytes
            && now.saturating_sub(*at) < 1_000
        {
            self.presence[path(transport)] = Some((id, *at));
        }
        vec![]
    }

    fn release_write(&mut self, backend: Option<&Backend>) -> Option<Vec<Effect>> {
        let ok = match self.pending.as_mut()?.ack.try_recv() {
            Ok(ok) => ok,
            Err(sync::TryRecvError::Empty) => return None,
            Err(sync::TryRecvError::Disconnected) => false,
        };
        let release = self.pending.take().expect("write acknowledged").release;
        let effects = match release {
            Release::Clear => {
                self.reset();
                self.forgetting = false;
                self.fault = !ok;
                self.pair_again = !ok;
                if std::mem::take(&mut self.pair_requested) && ok && let Some(backend) = backend {
                    self.begin_pair(backend);
                }
                vec![]
            }
            Release::Relay(on) => {
                if ok {
                    self.use_relay = on;
                    self.relay = None;
                    self.presence[path(Transport::Relay)] = None;
                    if let Some(backend) = backend {
                        self.start_relay(backend);
                    }
                } else {
                    self.fault = true;
                }
                vec![]
            }
            _ if !ok => {
                match release {
                    Release::Pair(..) => log::debug!("Handoff pairing initial commit failed"),
                    Release::ConfirmPair(..) => log::debug!("Handoff pairing reply delivery or confirmation commit failed"),
                    _ => (),
                }
                self.cancel_pair();
                self.storage_failure();
                vec![]
            }
            Release::Pair(pair, message, reply) => {
                if self.holder.take().is_some() && let Some(message) = message {
                    // Queue confirmation only after Accepted is flushed to the
                    // socket. Merely queueing the reply could race a disconnect.
                    let (after_send, ack) = self.store.after_delivery(WriteRequest::ConfirmPair(pair.credential));
                    if reply.send(PairReply { message, after_send: Some(after_send) }).is_ok() {
                        self.pending = Some(PendingWrite { ack, release: Release::ConfirmPair(pair) });
                        return Some(vec![]);
                    }
                }
                log::debug!("Handoff pairing canceled before Accepted was released");
                self.clear_pairing();
                vec![]
            }
            Release::ConfirmPair(pair) => {
                self.paired = Some(*pair);
                self.pair_again = false;
                if !self.forgetting && let Some(backend) = backend {
                    self.start_relay(backend);
                }
                vec![]
            }
            Release::Outbound { frames, effects, bye } if !self.forgetting || bye => {
                for frame in frames {
                    let _ = self.frames.send(frame);
                }
                if bye {
                    self.clear_pairing();
                }
                effects
            }
            Release::Inbound(inbound) if !self.forgetting => {
                // Give the UI a chance to republish the actual local snapshot if it
                // changed while the commit was in flight (e.g. before a pull request).
                self.ready_inbound = Some(inbound);
                vec![]
            }
            _ => vec![],
        };
        Some(self.release_effects(effects))
    }

    fn dispatch_inbound(&mut self) -> Option<Vec<Effect>> {
        let Incoming { transport, id, bytes, message, received } = *self.ready_inbound.take()?;
        if transport == Transport::Relay && !self.use_relay {
            return Some(vec![]);
        }
        if matches!(message, Message::State(_) | Message::Hello(_)) {
            self.latest_presence = Some((bytes, received));
        }
        if message == Message::Bye {
            self.latest_presence = None;
            self.presence = [None; 2];
        } else {
            self.presence[path(transport)] = Some((id, received));
        }
        Some(self.apply(Event::Inbound { message, transport }))
    }
}

/// Only effects that actually move playback take ownership from a capture retry.
fn moves_playback(effect: &Effect) -> bool {
    matches!(effect, Effect::ApplyCommand(_) | Effect::StartFromSnapshot { .. } | Effect::PauseLocal { .. })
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
