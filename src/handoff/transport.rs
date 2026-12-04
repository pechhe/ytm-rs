use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use futures_util::{SinkExt, StreamExt};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::{TcpListener, TcpStream},
    sync::{broadcast, mpsc, oneshot, watch},
    task::JoinSet,
    time::{timeout, timeout_at},
};
use tokio_tungstenite::{
    accept_hdr_async_with_config,
    tungstenite::{
        Message,
        http::{Response, StatusCode},
    },
};
use ytm_core::handoff::{Device, Pairing, PairingMessage, Transport};

use super::wire::{self, IO_TIMEOUT, PAIRING_BYTES};

const SERVICE: &str = "_peach-handoff._tcp.local.";
const MAX_LAN_CONNECTIONS: usize = 8;
static NEXT_CONNECTION: AtomicU64 = AtomicU64::new(1);
pub type Frame = Arc<[u8]>;

#[derive(Clone)]
pub(super) struct Shutdown {
    pub bye: Option<Frame>,
    pub deadline: Instant,
}

pub(super) type Stop = watch::Receiver<Option<Shutdown>>;

async fn stopping(stop: &mut Stop) -> Option<Shutdown> {
    // A LAN child can start after its parent has already seen the update.
    if stop.borrow().is_none() {
        let _ = stop.changed().await;
    }
    stop.borrow().clone()
}

pub enum NetEvent {
    Connected(Transport),
    Disconnected(Transport, u64),
    Frame(Transport, u64, Frame),
    Pair(u64, PairingMessage, oneshot::Sender<PairReply>),
    LanReady,
    LanUnavailable,
}

pub struct PairReply {
    pub message: PairingMessage,
    pub after_send: Option<Box<dyn FnOnce() + Send>>,
}

impl From<PairingMessage> for PairReply {
    fn from(message: PairingMessage) -> Self {
        Self { message, after_send: None }
    }
}

#[derive(Clone)]
pub struct Inbox {
    tx: mpsc::Sender<NetEvent>,
    pub wake: Option<egui::Context>,
    // Orders enqueue against the UI's check-and-claim for a capture retry.
    pub(super) arrival: Arc<Mutex<()>>,
}

impl Inbox {
    pub(super) fn new(tx: mpsc::Sender<NetEvent>, wake: Option<egui::Context>) -> Self {
        Self { tx, wake, arrival: Arc::default() }
    }

    pub(super) fn send(&self, event: NetEvent) -> bool {
        let sent = {
            let _arrival = self.arrival.lock().unwrap();
            self.tx.try_send(event)
        };
        match sent {
            Ok(()) => {
                if let Some(wake) = &self.wake {
                    wake.request_repaint();
                }
                true
            }
            Err(_) => false,
        }
    }
}

fn advertise(local: &Device, port: u16) -> Option<mdns_sd::ServiceDaemon> {
    let daemon = mdns_sd::ServiceDaemon::new().ok()?;
    let hostname = format!("peach-{}.local.", local.id);
    let txt = [("v", "1"), ("id", local.id.as_str())];
    let info = mdns_sd::ServiceInfo::new(SERVICE, &local.name, &hostname, "", port, &txt[..]).ok()?.enable_addr_auto();
    daemon.register(info).ok()?;
    Some(daemon)
}

fn dual_stack_listener() -> std::io::Result<TcpListener> {
    use socket2::{Domain, Protocol, Socket, Type};
    let socket = Socket::new(Domain::IPV6, Type::STREAM, Some(Protocol::TCP))?;
    socket.set_only_v6(false)?;
    socket.set_nonblocking(true)?;
    socket.bind(&std::net::SocketAddr::from((std::net::Ipv6Addr::UNSPECIFIED, 0)).into())?;
    socket.listen(128)?;
    TcpListener::from_std(socket.into())
}

pub(super) async fn lan(local: Device, pairing_epoch: Arc<AtomicU64>, inbox: Inbox, frames: broadcast::Sender<Frame>, mut stop: Stop) {
    let Ok(listener) = dual_stack_listener() else {
        inbox.send(NetEvent::LanUnavailable);
        return;
    };
    let Ok(addr) = listener.local_addr() else {
        inbox.send(NetEvent::LanUnavailable);
        return;
    };
    let Some(daemon) = advertise(&local, addr.port()) else {
        inbox.send(NetEvent::LanUnavailable);
        return;
    };
    inbox.send(NetEvent::LanReady);
    let mut jobs = JoinSet::new();
    let signal = loop {
        tokio::select! {
            biased;
            signal = stopping(&mut stop) => break signal,
            _ = jobs.join_next(), if !jobs.is_empty() => (),
            stream = listener.accept(), if jobs.len() < MAX_LAN_CONNECTIONS => {
                let Ok((stream, _)) = stream else { break None };
                let id = NEXT_CONNECTION.fetch_add(1, Ordering::Relaxed);
                jobs.spawn(serve(stream, id, pairing_epoch.clone(), inbox.clone(), frames.subscribe(), stop.clone()));
            }
        }
    };
    drop(listener);
    let ack = daemon.shutdown();
    if let Some(signal) = signal {
        let _ = timeout_at(signal.deadline.into(), async {
            if let Ok(ack) = ack {
                let _ = ack.recv_async().await;
            }
            while jobs.join_next().await.is_some() {}
        }).await;
    }
}

#[derive(Clone, Copy)]
enum Route {
    Pair(u64),
    Link,
}

#[allow(clippy::result_large_err)] // Tungstenite's upgrade callback fixes the response type.
async fn serve(stream: TcpStream, connection: u64, pairing_epoch: Arc<AtomicU64>, inbox: Inbox, frames: broadcast::Receiver<Frame>, mut stop: Stop) {
    let mut route = None;
    let handshake = accept_hdr_async_with_config(
        stream,
        |req: &tokio_tungstenite::tungstenite::handshake::server::Request, response| {
            let epoch = pairing_epoch.load(Ordering::Relaxed);
            route = match req.uri().path_and_query().map(|p| p.as_str()) {
                Some("/pair") if epoch != 0 => Some(Route::Pair(epoch)),
                Some("/link") => Some(Route::Link),
                _ => None,
            };
            if route.is_some() {
                Ok(response)
            } else {
                Err(Response::builder().status(StatusCode::NOT_FOUND).body(None).expect("valid status"))
            }
        },
        Some(wire::config()),
    );
    let result = tokio::select! {
        biased;
        _ = stopping(&mut stop) => return,
        result = timeout(IO_TIMEOUT, handshake) => result,
    };
    let Ok(Ok(mut socket)) = result else { return };
    match route {
        Some(Route::Pair(epoch)) => {
            let pair = async {
                // One ordered exchange on this socket, using the single holder on the UI owner.
                use ytm_core::handoff::PairingStep;
                for proof in [false, true] {
                    let step = if proof { "Proof" } else { "Join" };
                    let step_timeout = if proof { Duration::from_secs(30) } else { IO_TIMEOUT };
                    let result = async {
                        let json = match timeout(step_timeout, socket.next()).await {
                            Ok(Some(Ok(Message::Text(json)))) => json,
                            Err(_) => return Err("timed out reading message"),
                            _ => return Err("missing text message"),
                        };
                        if json.len() > PAIRING_BYTES {
                            return Err("message too large");
                        }
                        let msg = serde_json::from_str::<PairingMessage>(&json).map_err(|_| "invalid message")?;
                        if !matches!((&msg.body, proof), (PairingStep::Join { .. }, false) | (PairingStep::Proof { .. }, true)) {
                            return Err("unexpected message type");
                        }
                        let (tx, rx) = oneshot::channel();
                        if !inbox.send(NetEvent::Pair(epoch, msg, tx)) {
                            return Err("pairing owner unavailable");
                        }
                        let reply = timeout(IO_TIMEOUT, rx).await.map_err(|_| "timed out waiting for owner")?.map_err(|_| "owner did not release reply")?;
                        let rejected = matches!(reply.message.body, PairingStep::Rejected { .. });
                        let json = serde_json::to_string(&reply.message).map_err(|_| "reply serialization failed")?;
                        if !matches!(timeout(IO_TIMEOUT, socket.send(Message::Text(json.into()))).await, Ok(Ok(()))) {
                            return Err("reply send failed");
                        }
                        if let Some(after_send) = reply.after_send {
                            after_send();
                        }
                        if rejected { Err("attempt rejected") } else { Ok(()) }
                    }.await;
                    if let Err(reason) = result {
                        log::debug!("Handoff pairing closed at {step}: {reason}");
                        break;
                    }
                }
                let _ = timeout(IO_TIMEOUT, socket.close(None)).await;
            };
            tokio::select! {
                _ = stopping(&mut stop) => log::debug!("Handoff pairing socket stopped"),
                _ = pair => (),
            }
        }
        Some(Route::Link) => {
            link(socket, Transport::Lan, connection, &inbox, frames, &mut stop).await;
        }
        None => (),
    }
}

async fn link<S: AsyncRead + AsyncWrite + Unpin>(
    socket: tokio_tungstenite::WebSocketStream<S>,
    transport: Transport,
    id: u64,
    inbox: &Inbox,
    mut frames: broadcast::Receiver<Frame>,
    stop: &mut Stop,
) {
    if !inbox.send(NetEvent::Connected(transport)) {
        return;
    }
    let (mut send, mut recv) = socket.split();
    let mut keepalive = tokio::time::interval_at(tokio::time::Instant::now() + Duration::from_secs(10), Duration::from_secs(10));
    let idle = tokio::time::sleep(Duration::from_secs(35));
    tokio::pin!(idle);
    let run = async {
        loop {
            let outgoing = tokio::select! {
                msg = recv.next() => {
                    idle.as_mut().reset(tokio::time::Instant::now() + Duration::from_secs(35));
                    match msg {
                        Some(Ok(Message::Binary(bytes))) => {
                            // Failed authentication and ordering are handled by the owner.
                            let _ = inbox.send(NetEvent::Frame(transport, id, Arc::from(bytes.as_ref())));
                            continue;
                        }
                        Some(Ok(Message::Text(text))) if text == "ping" && transport == Transport::Lan => Message::Text("pong".into()),
                        Some(Ok(Message::Ping(_))) => {
                            // Tungstenite queues the protocol Pong automatically.
                            if !matches!(timeout(IO_TIMEOUT, send.flush()).await, Ok(Ok(()))) { break; }
                            continue;
                        }
                        Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                        _ => continue,
                    }
                }
                frame = frames.recv() => match frame { Ok(frame) => Message::Binary(frame.as_ref().to_vec().into()), Err(_) => break },
                _ = keepalive.tick(), if transport == Transport::Relay => Message::Text("ping".into()),
                _ = &mut idle => break,
            };
            if !matches!(timeout(IO_TIMEOUT, send.send(outgoing)).await, Ok(Ok(()))) {
                break;
            }
        }
    };
    let signal = tokio::select! {
        biased;
        signal = stopping(stop) => signal,
        _ = run => None,
    };
    if let Some(signal) = signal {
        let _ = timeout_at(signal.deadline.into(), async {
            if let Some(bye) = signal.bye {
                // SinkExt::send flushes the encrypted frame before the close.
                let _ = send.send(Message::Binary(bye.as_ref().to_vec().into())).await;
            }
            let _ = send.close().await;
        }).await;
    }
    let _ = inbox.send(NetEvent::Disconnected(transport, id));
}

pub(super) async fn relay(pairing: Pairing, inbox: Inbox, frames: broadcast::Sender<Frame>, mut stop: Stop) {
    let mut backoff = Duration::from_secs(1);
    loop {
        let socket = tokio::select! {
            biased;
            _ = stopping(&mut stop) => return,
            socket = wire::connect_relay(&pairing) => socket,
        };
        if let Some(socket) = socket {
            let id = NEXT_CONNECTION.fetch_add(1, Ordering::Relaxed);
            let since = tokio::time::Instant::now();
            link(socket, Transport::Relay, id, &inbox, frames.subscribe(), &mut stop).await;
            if since.elapsed() >= Duration::from_secs(20) {
                backoff = Duration::from_secs(1);
            }
        }
        tokio::select! {
            _ = stopping(&mut stop) => return,
            _ = tokio::time::sleep(backoff) => (),
        }
        backoff = (backoff * 2).min(Duration::from_secs(60));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio_tungstenite::connect_async;

    #[tokio::test]
    async fn closed_pair_path_refuses_upgrade_and_link_exchanges_binary_and_pong() {
        timeout(IO_TIMEOUT, async {
            let listener = dual_stack_listener().unwrap();
            let port = listener.local_addr().unwrap().port();
            let (tx, mut rx) = mpsc::channel(8);
            let inbox = Inbox::new(tx, None);
            let epoch = Arc::new(AtomicU64::new(0));
            let (frames, _) = broadcast::channel(8);
            let send = frames.clone();
            let (shutdown, stop) = watch::channel(None);
            let server = tokio::spawn(async move {
                for id in 1..=2 {
                    let (socket, _) = listener.accept().await.unwrap();
                    serve(socket, id, epoch.clone(), inbox.clone(), frames.subscribe(), stop.clone()).await;
                }
            });
            assert!(
                matches!(connect_async(format!("ws://127.0.0.1:{port}/pair")).await, Err(tokio_tungstenite::tungstenite::Error::Http(response)) if response.status() == StatusCode::NOT_FOUND)
            );
            let (mut link, _) = connect_async(format!("ws://[::1]:{port}/link")).await.unwrap();
            assert!(matches!(rx.recv().await, Some(NetEvent::Connected(Transport::Lan))));
            link.send(Message::Text("ping".into())).await.unwrap();
            assert_eq!(link.next().await.unwrap().unwrap(), Message::Text("pong".into()));
            link.send(Message::Binary(vec![1, 2, 3].into())).await.unwrap();
            assert!(matches!(rx.recv().await, Some(NetEvent::Frame(Transport::Lan, 2, frame)) if *frame == [1, 2, 3]));
            send.send(Arc::from([4_u8, 5, 6])).unwrap();
            assert_eq!(link.next().await.unwrap().unwrap(), Message::Binary(vec![4, 5, 6].into()));
            shutdown.send_replace(Some(Shutdown { bye: Some(Arc::from([7_u8, 8, 9])), deadline: Instant::now() + IO_TIMEOUT }));
            assert_eq!(link.next().await.unwrap().unwrap(), Message::Binary(vec![7, 8, 9].into()));
            assert!(matches!(link.next().await.unwrap().unwrap(), Message::Close(_)));
            assert!(matches!(rx.recv().await, Some(NetEvent::Disconnected(Transport::Lan, 2))));
            server.await.unwrap();
        })
        .await
        .unwrap();
    }
}
