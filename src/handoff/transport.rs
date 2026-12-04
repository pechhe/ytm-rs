use std::{
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use futures_util::{SinkExt, StreamExt};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::{TcpListener, TcpStream},
    sync::{broadcast, mpsc, oneshot},
    task::JoinSet,
    time::timeout,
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

pub enum NetEvent {
    Connected(Transport),
    Disconnected(Transport, u64),
    Frame(Transport, u64, Frame),
    Pair(u64, PairingMessage, oneshot::Sender<PairingMessage>),
    LanReady,
    LanUnavailable,
}

#[derive(Clone)]
pub struct Inbox {
    pub tx: mpsc::Sender<NetEvent>,
    pub wake: Option<egui::Context>,
}

impl Inbox {
    fn send(&self, event: NetEvent) -> bool {
        match self.tx.try_send(event) {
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

pub async fn lan(local: Device, pairing_epoch: Arc<AtomicU64>, inbox: Inbox, frames: broadcast::Sender<Frame>, mut stop: oneshot::Receiver<()>) {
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
    loop {
        tokio::select! {
            _ = &mut stop => break,
            _ = jobs.join_next(), if !jobs.is_empty() => (),
            stream = listener.accept(), if jobs.len() < MAX_LAN_CONNECTIONS => {
                let Ok((stream, _)) = stream else { break };
                let id = NEXT_CONNECTION.fetch_add(1, Ordering::Relaxed);
                jobs.spawn(serve(stream, id, pairing_epoch.clone(), inbox.clone(), frames.subscribe()));
            }
        }
    }
    let _ = daemon.shutdown();
}

#[derive(Clone, Copy)]
enum Route {
    Pair(u64),
    Link,
}

#[allow(clippy::result_large_err)] // Tungstenite's upgrade callback fixes the response type.
async fn serve(stream: TcpStream, connection: u64, pairing_epoch: Arc<AtomicU64>, inbox: Inbox, frames: broadcast::Receiver<Frame>) {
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
    let Ok(Ok(mut socket)) = timeout(IO_TIMEOUT, handshake).await else { return };
    match route {
        Some(Route::Pair(epoch)) => {
            // One ordered exchange on this socket, using the single holder on the UI owner.
            for proof in [false, true] {
                let step_timeout = if proof { Duration::from_secs(30) } else { IO_TIMEOUT };
                let Ok(Some(Ok(Message::Text(json)))) = timeout(step_timeout, socket.next()).await else {
                    break;
                };
                if json.len() > PAIRING_BYTES {
                    break;
                }
                let Ok(msg) = serde_json::from_str::<PairingMessage>(&json) else { break };
                use ytm_core::handoff::PairingStep;
                if !matches!((&msg.body, proof), (PairingStep::Join { .. }, false) | (PairingStep::Proof { .. }, true)) {
                    break;
                }
                let (tx, rx) = oneshot::channel();
                if !inbox.send(NetEvent::Pair(epoch, msg, tx)) {
                    break;
                }
                let Ok(Ok(reply)) = timeout(IO_TIMEOUT, rx).await else { break };
                let rejected = matches!(reply.body, PairingStep::Rejected { .. });
                let Ok(json) = serde_json::to_string(&reply) else { break };
                if !matches!(timeout(IO_TIMEOUT, socket.send(Message::Text(json.into()))).await, Ok(Ok(()))) || rejected {
                    break;
                }
            }
            let _ = timeout(IO_TIMEOUT, socket.close(None)).await;
        }
        Some(Route::Link) => {
            link(socket, Transport::Lan, connection, &inbox, frames).await;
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
) {
    if !inbox.send(NetEvent::Connected(transport)) {
        return;
    }
    let (mut send, mut recv) = socket.split();
    let mut keepalive = tokio::time::interval_at(tokio::time::Instant::now() + Duration::from_secs(10), Duration::from_secs(10));
    let idle = tokio::time::sleep(Duration::from_secs(35));
    tokio::pin!(idle);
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
    let _ = inbox.send(NetEvent::Disconnected(transport, id));
}

pub async fn relay(pairing: Pairing, inbox: Inbox, frames: broadcast::Sender<Frame>, mut stop: oneshot::Receiver<()>) {
    let retry = async {
        let mut backoff = Duration::from_secs(1);
        loop {
            if let Some(socket) = wire::connect_relay(&pairing).await {
                let id = NEXT_CONNECTION.fetch_add(1, Ordering::Relaxed);
                let since = tokio::time::Instant::now();
                link(socket, Transport::Relay, id, &inbox, frames.subscribe()).await;
                if since.elapsed() >= Duration::from_secs(20) {
                    backoff = Duration::from_secs(1);
                }
            }
            tokio::time::sleep(backoff).await;
            backoff = (backoff * 2).min(Duration::from_secs(60));
        }
    };
    tokio::select! { _ = &mut stop => (), _ = retry => () }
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
            let inbox = Inbox { tx, wake: None };
            let epoch = Arc::new(AtomicU64::new(0));
            let (frames, _) = broadcast::channel(8);
            let send = frames.clone();
            let server = tokio::spawn(async move {
                for id in 1..=2 {
                    let (socket, _) = listener.accept().await.unwrap();
                    serve(socket, id, epoch.clone(), inbox.clone(), frames.subscribe()).await;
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
            link.close(None).await.unwrap();
            assert!(matches!(rx.recv().await, Some(NetEvent::Disconnected(Transport::Lan, 2))));
            server.await.unwrap();
        })
        .await
        .unwrap();
    }
}
