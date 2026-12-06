//! In-memory PIN holder for iPhone Simulator checks, with the same LAN server as the app.
use std::{
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use anyhow::{Result, bail};
use tokio::sync::{broadcast, mpsc, watch};
use ytm_core::handoff::{CODE_LIFETIME_MS, CodeHolder, Device, DeviceKind, Event, FrameCodec, Session, State, Track};

use super::{
    Peer, now_ms, protocol_error,
    transport::{self, Inbox, NetEvent},
};

pub async fn run() -> Result<()> {
    let local = Device {
        id: uuid::Uuid::new_v4().to_string(),
        name: "Peach Music Test Mac".into(),
        kind: DeviceKind::Mac,
    };
    let deadline = now_ms() + CODE_LIFETIME_MS;
    let mut holder = Some(CodeHolder::new(local.clone(), super::wire::default_relay(), now_ms()).map_err(protocol_error)?);
    let epoch = Arc::new(AtomicU64::new(1));
    let (tx, mut rx) = mpsc::channel(64);
    let (frames, _) = broadcast::channel(32);
    let (_stop, stopped) = watch::channel(None);
    let inbox = Inbox::new(tx, None);
    tokio::spawn(transport::lan(local.clone(), epoch.clone(), inbox.clone(), frames.clone(), stopped));
    let (_relay_stop, relay_stopped) = watch::channel(None);
    let mut relay_stopped = Some(relay_stopped);
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    let mut peer: Option<Peer> = None;
    loop {
        let event = tokio::select! {
            event = rx.recv() => match event {
                Some(NetEvent::LanReady) => {
                    // The terminal is the display for this manual fixture, not an app log.
                    if let Some(holder) = &holder { println!("Pair {} with code {}", local.name, holder.code()); }
                    None
                }
                Some(NetEvent::LanUnavailable) => bail!("could not advertise the LAN service"),
                Some(NetEvent::Pair(1, message, reply)) if now_ms() < deadline => {
                    if let Some(holder) = &mut holder
                        && let Ok(update) = holder.receive(message, now_ms())
                    {
                        if let Some(pairing) = update.pairing {
                            let state = State {
                                device: local.clone(), playing: true, position_ms: 0, sent_at_ms: now_ms(), duration_ms: 0,
                                track: Some(Track { video_id: "dQw4w9WgXcQ".into(), title: "Mac playback fixture".into(), artists: vec!["Peach Music".into()], album: None, artwork_url: None, duration_ms: 0, artist_id: None, first_artist: None }),
                                upcoming: Vec::new(), current_index: Some(0), context_name: None, repeat: Default::default(), shuffle: false, dj_mode: false, radio: None, idle: false,
                            };
                            let mut new = Peer {
                                session: Session::new(local.clone(), &pairing).map_err(protocol_error)?,
                                codec: FrameCodec::new(&local, &pairing, update.initial_checkpoint.ok_or_else(|| anyhow::anyhow!("missing paired checkpoint"))?).map_err(protocol_error)?,
                                state, generation: 1, pending: None, hold: false, lan: None, relay: None, fanout: Some(frames.clone()),
                            };
                            let event = new.local_event();
                            new.apply(event).await?;
                            peer = Some(new);
                            if pairing.relay.is_some() && let Some(stop) = relay_stopped.take() {
                                tokio::spawn(transport::relay(pairing, inbox.clone(), frames.clone(), stop));
                            }
                            epoch.store(0, Ordering::Relaxed);
                        }
                        if let Some(outbound) = update.outbound { let _ = reply.send(outbound.into()); }
                    }
                    if peer.is_some() { holder = None; }
                    None
                }
                Some(NetEvent::Connected(transport)) => { println!("connected: {transport:?}"); Some(Event::Announce) }
                Some(NetEvent::Disconnected(transport, id)) => { println!("disconnected: {transport:?} #{id}"); None }
                Some(NetEvent::Frame(transport, id, bytes)) => {
                    peer.as_mut().and_then(|peer| peer.codec.open(&bytes, now_ms()).ok()).map(|message| {
                        println!("authenticated frame: {transport:?} #{id}");
                        Event::Inbound { message, transport }
                    })
                }
                Some(NetEvent::Pair(..)) => None,
                None => break,
            },
            _ = tick.tick() => {
                if holder.is_some() && now_ms() >= deadline { bail!("pairing code expired; restart the fixture"); }
                Some(Event::Tick)
            }
        };
        if let (Some(peer), Some(event)) = (&mut peer, event) {
            peer.apply(event).await?;
        }
    }
    Ok(())
}
