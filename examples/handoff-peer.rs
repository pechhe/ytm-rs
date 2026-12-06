//! Disposable development receiver. See `examples/handoff-peer.md`.
mod handoff_peer_mac;
#[path = "../src/handoff/transport.rs"]
mod transport;
#[path = "../src/handoff/wire.rs"]
mod wire;

use anyhow::{Context, Result, bail};
use futures_util::{SinkExt, StreamExt};
use std::{
    io::{self, BufRead, Write},
    time::Duration,
};
use tokio::net::TcpStream;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async_with_config, tungstenite::Message as Ws};
use ytm_core::handoff::{CodeJoiner, Command, Device, DeviceKind, Effect, Event, FrameCodec, Pairing, SequenceCheckpoint, Session, State, Track, TransferFailure, Transport};

use wire::now_ms;
type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

fn protocol_error(error: ytm_core::handoff::Error) -> anyhow::Error {
    anyhow::anyhow!("handoff protocol: {error:?}")
}

async fn connect_lan(address: &str) -> Result<Socket> {
    let (socket, _) = tokio::time::timeout(wire::IO_TIMEOUT, connect_async_with_config(address, Some(wire::config()), false))
        .await
        .context("LAN connection timed out")?
        .context("LAN connection failed")?;
    Ok(socket)
}

async fn pair(socket: &mut Socket, local: Device, pin: &str) -> Result<(Pairing, SequenceCheckpoint)> {
    let (mut joiner, join) = CodeJoiner::join(local, pin, now_ms()).map_err(protocol_error)?;
    socket.send(Ws::Text(serde_json::to_string(&join)?.into())).await?;
    while let Some(frame) = socket.next().await {
        let Ws::Text(json) = frame? else { continue };
        if json.len() > wire::PAIRING_BYTES {
            bail!("oversize pairing message");
        }
        let update = joiner.receive(serde_json::from_str(&json)?, now_ms()).map_err(protocol_error)?;
        if let Some(msg) = update.outbound {
            socket.send(Ws::Text(serde_json::to_string(&msg)?.into())).await?;
        }
        if let Some(error) = update.error {
            return Err(protocol_error(error));
        }
        if let Some(pairing) = update.pairing {
            return Ok((pairing, update.initial_checkpoint.context("missing paired checkpoint")?));
        }
    }
    bail!("pairing link closed")
}

async fn receive(socket: &mut Option<Socket>) -> Option<Ws> {
    if let Some(socket) = socket {
        socket.next().await.and_then(Result::ok)
    } else {
        std::future::pending().await
    }
}

fn description(state: &State) -> &str {
    if let Some(track) = &state.track {
        &track.title
    } else if let Some(radio) = &state.radio {
        &radio.station_name
    } else {
        "idle"
    }
}

struct Peer {
    session: Session,
    codec: FrameCodec,
    state: State,
    generation: u64,
    pending: Option<String>,
    hold: bool,
    lan: Option<Socket>,
    relay: Option<Socket>,
    fanout: Option<tokio::sync::broadcast::Sender<transport::Frame>>,
}

impl Peer {
    fn local_event(&mut self) -> Event {
        self.state.position_ms = self.state.position_at(now_ms());
        self.state.sent_at_ms = now_ms();
        Event::LocalState {
            state: self.state.clone(),
            playback_generation: self.generation,
        }
    }

    async fn apply(&mut self, event: Event) -> Result<()> {
        let mut queue = std::collections::VecDeque::from([event]);
        while let Some(event) = queue.pop_front() {
            let update = self.session.apply(event, now_ms()).map_err(protocol_error)?;
            for msg in update.outbound {
                let bytes = self.codec.seal(msg, now_ms()).map_err(protocol_error)?;
                if let Some(fanout) = &self.fanout {
                    let _ = fanout.send(bytes.into());
                    continue;
                }
                let (lan, relay) = tokio::join!(send(&mut self.lan, &bytes), send(&mut self.relay, &bytes));
                if !lan {
                    self.lan = None;
                }
                if !relay {
                    self.relay = None;
                }
            }
            for effect in update.effects {
                match effect {
                    Effect::ApplyCommand(cmd) => {
                        self.state.position_ms = self.state.position_at(now_ms());
                        self.state.sent_at_ms = now_ms();
                        match cmd {
                            Command::Resume => self.state.playing = !self.state.idle,
                            Command::Pause => self.state.playing = false,
                            Command::SeekTo(at) => self.state.position_ms = at,
                            _ => (),
                        }
                        println!("command: {cmd:?} (playing={})", self.state.playing);
                        queue.push_back(self.local_event());
                    }
                    Effect::StartFromSnapshot { mut snapshot, transfer_id, .. } => {
                        snapshot.device = self.state.device.clone();
                        snapshot.position_ms = snapshot.position_at(now_ms());
                        snapshot.sent_at_ms = now_ms();
                        self.state = snapshot;
                        self.generation += 1;
                        println!("started: {} at {} ms (playing={})", description(&self.state), self.state.position_ms, self.state.playing);
                        queue.push_back(self.local_event());
                        if self.hold {
                            self.pending = Some(transfer_id);
                            println!("ack held");
                        } else {
                            queue.push_back(Event::Started { transfer_id });
                        }
                    }
                    Effect::PauseLocal { playback_generation } if playback_generation == self.generation => {
                        self.state.position_ms = self.state.position_at(now_ms());
                        self.state.sent_at_ms = now_ms();
                        self.state.playing = false;
                        println!("paused after acknowledgment");
                        queue.push_back(self.local_event());
                    }
                    Effect::PeerStateChanged(state) => println!(
                        "{}: {} at {} ms (playing={}) via {:?}",
                        state.device.name,
                        description(&state),
                        state.position_at(now_ms()),
                        state.playing,
                        self.session.last_peer_transport()
                    ),
                    Effect::PeerGone => println!("peer offline"),
                    Effect::TransferFailed { transfer_id, reason } => {
                        if self.pending.as_ref() == Some(&transfer_id) {
                            self.pending = None;
                        }
                        println!("transfer failed: {reason:?}");
                    }
                    _ => (),
                }
            }
        }
        Ok(())
    }
}

async fn send(socket: &mut Option<Socket>, bytes: &[u8]) -> bool {
    match socket {
        Some(socket) => matches!(tokio::time::timeout(wire::IO_TIMEOUT, socket.send(Ws::Binary(bytes.to_vec().into()))).await, Ok(Ok(()))),
        None => true,
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let address = std::env::args().nth(1).context("usage: handoff-peer ws://LAN-HOST:PORT | --role mac")?;
    if address == "--role" && std::env::args().nth(2).as_deref() == Some("mac") {
        return handoff_peer_mac::run().await;
    }
    if !address.starts_with("ws://") {
        bail!("pair using a local ws:// address");
    }
    let mut lines = io::stdin().lock().lines();
    eprint!("Mac pairing code: ");
    io::stderr().flush()?;
    let pin = lines.next().context("missing pairing code")??;
    drop(lines);
    let local = Device {
        id: uuid::Uuid::new_v4().to_string(),
        name: "iPhone".into(),
        kind: DeviceKind::Iphone,
    };
    let base = address.trim_end_matches('/');
    let mut socket = connect_lan(&format!("{base}/pair")).await?;
    let (pairing, checkpoint) = tokio::time::timeout(Duration::from_secs(30), pair(&mut socket, local.clone(), pin.trim()))
        .await
        .context("pairing timed out")??;
    drop(socket);
    let address = format!("{base}/link");
    let socket = connect_lan(&address).await?;
    let has_relay = pairing.relay.as_ref().is_some_and(wire::valid_relay);
    println!("paired (relay configured: {has_relay})");
    let mut peer = Peer {
        session: Session::new(local.clone(), &pairing).map_err(protocol_error)?,
        codec: FrameCodec::new(&local, &pairing, checkpoint).map_err(protocol_error)?,
        state: State {
            device: local,
            playing: false,
            position_ms: 0,
            sent_at_ms: now_ms(),
            duration_ms: 0,
            track: None,
            upcoming: Vec::new(),
            current_index: None,
            context_name: None,
            repeat: Default::default(),
            shuffle: false,
            dj_mode: false,
            radio: None,
            idle: true,
        },
        generation: 0,
        pending: None,
        hold: false,
        lan: Some(socket),
        relay: None,
        fanout: None,
    };
    let event = peer.local_event();
    peer.apply(event).await?;
    let (tx, mut rx) = tokio::sync::mpsc::channel(8);
    std::thread::spawn(move || {
        for line in io::stdin().lock().lines().map_while(Result::ok) {
            if tx.blocking_send(line).is_err() {
                break;
            }
        }
    });
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    loop {
        let event = tokio::select! {
            ws = receive(&mut peer.lan) => {
                match ws {
                    Some(Ws::Binary(bytes)) => peer.codec.open(&bytes, now_ms()).ok().map(|message| Event::Inbound { message, transport: Transport::Lan }),
                    Some(Ws::Close(_)) | None => { peer.lan = None; println!("LAN closed"); None }
                    _ => None,
                }
            }
            ws = receive(&mut peer.relay) => {
                match ws {
                    Some(Ws::Binary(bytes)) => peer.codec.open(&bytes, now_ms()).ok().map(|message| Event::Inbound { message, transport: Transport::Relay }),
                    Some(Ws::Close(_)) | None => { peer.relay = None; println!("relay closed"); None }
                    _ => None,
                }
            }
            _ = tick.tick() => Some(Event::Tick),
            line = rx.recv() => {
                let Some(line) = line else { break };
                let (verb, args) = line.trim().split_once(' ').unwrap_or((line.trim(), ""));
                match verb {
                    "play" => Some(Event::SendCommand(Command::Resume)),
                    "pause" => Some(Event::SendCommand(Command::Pause)),
                    "next" => Some(Event::SendCommand(Command::Next)),
                    "prev" => Some(Event::SendCommand(Command::Prev)),
                    "seek" => args.parse().ok().map(|at| Event::SendCommand(Command::SeekTo(at))),
                    "push" => Some(Event::Push),
                    "pull" => Some(Event::SendCommand(Command::PullRequest)),
                    "hold" => { peer.hold = !peer.hold; println!("hold acknowledgments: {}", peer.hold); None }
                    "ack" => peer.pending.take().map(|transfer_id| Event::Started { transfer_id }),
                    "fail" => peer.pending.take().map(|transfer_id| Event::StartFailed { transfer_id, reason: TransferFailure::StartFailed }),
                    "track" => {
                        let (id, title) = args.split_once(' ').unwrap_or((args, "Peer fixture"));
                        if id.is_empty() { println!("usage: track VIDEO_ID TITLE"); continue; }
                        peer.state.track = Some(Track { video_id: id.into(), title: title.into(), artists: Vec::new(), album: None, artwork_url: None, duration_ms: 0, artist_id: None, first_artist: None });
                        peer.state.radio = None;
                        peer.state.idle = false;
                        peer.state.playing = true;
                        peer.state.position_ms = 0;
                        peer.state.duration_ms = 0;
                        peer.state.sent_at_ms = now_ms();
                        peer.generation += 1;
                        Some(peer.local_event())
                    }
                    "lan" | "relay" | "both" => {
                        if verb == "relay" { peer.lan = None; }
                        else if peer.lan.is_none() { peer.lan = connect_lan(&address).await.ok(); }
                        if verb == "lan" { peer.relay = None; }
                        else if peer.relay.is_none() { peer.relay = wire::connect_relay(&pairing).await; }
                        println!("links: lan={} relay={}", peer.lan.is_some(), peer.relay.is_some());
                        Some(Event::Announce)
                    }
                    "quit" => { peer.apply(Event::Bye).await?; break; }
                    _ => { println!("play | pause | next | prev | seek MS | push | pull | hold | ack | fail | track VIDEO_ID TITLE | lan | relay | both | quit"); None }
                }
            }
        };
        if let Some(event) = event {
            peer.apply(event).await?;
        }
    }
    Ok(())
}
