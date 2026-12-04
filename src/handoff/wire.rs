//! Common WebSocket limits and relay upgrade for the desktop and development peer.
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::{client::IntoClientRequest, http::HeaderValue, protocol::WebSocketConfig};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async_with_config};
use ytm_core::handoff::{MAX_FRAME_BYTES, Pairing, RelayConfig};

pub const PAIRING_BYTES: usize = 4096;
pub const IO_TIMEOUT: Duration = Duration::from_secs(5);

pub fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64
}

pub fn config() -> WebSocketConfig {
    WebSocketConfig::default()
        .read_buffer_size(8192)
        .max_message_size(Some(MAX_FRAME_BYTES))
        .max_frame_size(Some(MAX_FRAME_BYTES))
}

fn relay_request(relay: &RelayConfig, room: &str) -> Option<tokio_tungstenite::tungstenite::http::Request<()>> {
    let mut url = url::Url::parse(&relay.url).ok()?;
    if relay.url.len() > 512
        || url.scheme() != "wss"
        || !url.has_host()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
        || relay.access_token.len() != 64
        || !relay.access_token.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return None;
    }
    url.set_path(&format!("/r/{room}"));
    let mut req = url.as_str().into_client_request().ok()?;
    let mut bearer = HeaderValue::from_str(&format!("Bearer {}", relay.access_token)).ok()?;
    bearer.set_sensitive(true);
    req.headers_mut().insert("authorization", bearer);
    Some(req)
}

pub fn valid_relay(relay: &RelayConfig) -> bool {
    relay_request(relay, "").is_some()
}

pub fn default_relay() -> Option<RelayConfig> {
    let relay = RelayConfig {
        url: option_env!("PEACH_HANDOFF_RELAY_URL")?.into(),
        access_token: option_env!("PEACH_HANDOFF_RELAY_TOKEN")?.into(),
    };
    valid_relay(&relay).then_some(relay)
}

pub async fn connect_relay(pairing: &Pairing) -> Option<WebSocketStream<MaybeTlsStream<TcpStream>>> {
    let request = relay_request(pairing.relay.as_ref()?, &pairing.room_id())?;
    // The async upgrade performs exactly one handshake, unlike tungstenite's sync connect.
    // An HTTP redirect is an upgrade error; never expose the error's request/URL to logs.
    tokio::time::timeout(IO_TIMEOUT, connect_async_with_config(request, Some(config()), false))
        .await
        .ok()?
        .ok()
        .map(|(socket, _)| socket)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relay_upgrade_only_accepts_tls_origins_and_uses_a_sensitive_header() {
        let mut relay = RelayConfig {
            url: "wss://relay.example/".into(),
            access_token: "ab".repeat(32),
        };
        let req = relay_request(&relay, "room").unwrap();
        assert_eq!(req.uri(), "wss://relay.example/r/room");
        assert!(req.headers()["authorization"].is_sensitive());
        assert!(valid_relay(&relay));
        for origin in [
            "ws://relay.example",
            "wss://user@relay.example",
            "wss://relay.example/room",
            "wss://relay.example/?token=bad",
        ] {
            relay.url = origin.into();
            assert!(!valid_relay(&relay));
        }
    }
}
