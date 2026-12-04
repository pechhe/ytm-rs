//! Opaque playback handoff relay; see README.md.

use serde::{Deserialize, Serialize};
use subtle::ConstantTimeEq;
use worker::*;

const MAX_SOCKETS: usize = 4;
const WS_OPEN: u16 = 1;
const MAX_CACHED_SENDERS: usize = 8;
const MAX_FRAME: usize = 64 * 1024;
const TTL_MS: i64 = 60 * 60 * 1000;
const BURST: f64 = 20.0;
const RATE_PER_SEC: f64 = 5.0;

#[event(fetch)]
async fn fetch(req: Request, env: Env, _ctx: Context) -> Result<Response> {
    let url = req.url()?;
    let Some(raw) = url.path().strip_prefix("/r/") else {
        return Response::error("not found", 404);
    };
    if raw.len() != 64 || !raw.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Response::error("invalid room", 400);
    }
    if !req
        .headers()
        .get("Upgrade")?
        .is_some_and(|v| v.eq_ignore_ascii_case("websocket"))
    {
        return Response::error("expected a websocket upgrade", 426);
    }
    let Ok(secret) = env.secret("RELAY_ACCESS_TOKEN") else {
        return Response::error("relay unavailable", 503);
    };
    let expected = secret.to_string();
    if !valid_token(&expected) {
        return Response::error("relay unavailable", 503);
    }
    let auth = req.headers().get("Authorization")?;
    if !authorized(&expected, auth.as_deref()) {
        return Response::error("unauthorized", 401);
    }
    let ip = req
        .headers()
        .get("CF-Connecting-IP")?
        .unwrap_or_else(|| "unknown".into());
    if !env.rate_limiter("CONNECT_LIMIT")?.limit(ip).await?.success {
        return Response::error("too many connections", 429);
    }
    env.durable_object("ROOMS")?
        .id_from_name(&raw.to_ascii_lowercase())?
        .get_stub()?
        .fetch_with_request(req)
        .await
}

fn valid_token(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

fn authorized(expected: &str, header: Option<&str>) -> bool {
    let Some(token) = header.and_then(|v| v.strip_prefix("Bearer ")) else {
        return false;
    };
    token.len() == 64 && bool::from(expected.as_bytes().ct_eq(token.as_bytes()))
}

#[derive(Serialize, Deserialize)]
struct Bucket {
    tokens: f64,
    last_ms: i64,
}

impl Bucket {
    fn take(&mut self, now_ms: i64) -> bool {
        let elapsed = now_ms.saturating_sub(self.last_ms).max(0);
        self.tokens = (self.tokens + elapsed as f64 / 1000.0 * RATE_PER_SEC).min(BURST);
        self.last_ms = now_ms;
        if self.tokens < 1.0 {
            return false;
        }
        self.tokens -= 1.0;
        true
    }
}

/// Parse only the clear routing header. Everything after it is opaque to the relay.
struct Header<'a> {
    sender: &'a str,
    sequence: &'a [u8],
    cache: bool,
}

fn header(frame: &[u8]) -> Option<Header<'_>> {
    if frame.len() < 5 || frame.len() > MAX_FRAME || frame[..3] != *b"PH\x01" || frame[3] > 1 {
        return None;
    }
    let len = frame[4] as usize;
    let seq_start = 5 + len;
    let seq_end = seq_start + 8;
    if !(1..=64).contains(&len) || frame.len() < seq_end + 12 + 16 {
        return None;
    }
    let sender = &frame[5..seq_start];
    if !sender
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    {
        return None;
    }
    Some(Header {
        sender: std::str::from_utf8(sender).ok()?,
        sequence: &frame[seq_start..seq_end],
        cache: frame[3] == 1,
    })
}

#[durable_object]
pub struct Room {
    state: State,
}

impl DurableObject for Room {
    fn new(state: State, _env: Env) -> Self {
        // Let the runtime answer keepalives without waking the room.
        if let Ok(pair) = WebSocketRequestResponsePair::new("ping", "pong") {
            state.set_websocket_auto_response(&pair);
        }
        Self { state }
    }

    async fn fetch(&self, _req: Request) -> Result<Response> {
        if self.sockets().count() >= MAX_SOCKETS {
            return Response::error("room is full", 429);
        }
        let sql = self.sql()?;
        let now = now_ms();
        let cached = sql.exec(
            "SELECT frame FROM latest WHERE received_at > ? ORDER BY received_at, sender",
            vec![(now - TTL_MS).into()],
        )?;
        let pair = WebSocketPair::new()?;
        self.state.accept_web_socket(&pair.server);
        pair.server.serialize_attachment(&Bucket {
            tokens: BURST,
            last_ms: now,
        })?;
        for row in cached.raw() {
            if let [SqlStorageValue::Blob(bytes)] = row?.as_slice() {
                pair.server.send_with_bytes(bytes)?;
            }
        }
        Response::from_websocket(pair.client)
    }

    async fn websocket_message(&self, ws: WebSocket, msg: WebSocketIncomingMessage) -> Result<()> {
        let Some(mut bucket) = ws.deserialize_attachment::<Bucket>()? else {
            return Ok(());
        };
        let now = now_ms();
        let allowed = bucket.take(now);
        ws.serialize_attachment(&bucket)?;
        if !allowed {
            return Ok(());
        }

        let WebSocketIncomingMessage::Binary(frame) = msg else {
            return ws.close(Some(1003), Some("expected a binary frame"));
        };
        if frame.len() > MAX_FRAME {
            return ws.close(Some(1009), Some("frame too large"));
        }
        let Some(header) = header(&frame) else {
            return ws.close(Some(1002), Some("invalid frame header"));
        };

        // Only State replaces State: caching commands or transfer acks would replay effects.
        if header.cache {
            let storage = self.state.storage();
            if storage.get_alarm().await?.is_none() {
                storage.set_alarm(TTL_MS).await?;
            }
            let sql = self.sql()?;
            Self::prune(&sql, now)?;
            sql.exec(
                "INSERT INTO latest (sender, sequence, received_at, frame) VALUES (?, ?, ?, ?) \
                 ON CONFLICT(sender) DO UPDATE SET sequence = excluded.sequence, received_at = excluded.received_at, frame = excluded.frame \
                 WHERE excluded.sequence > latest.sequence",
                vec![header.sender.into(), header.sequence.to_vec().into(), now.into(), frame.clone().into()],
            )?;
            sql.exec(
                "DELETE FROM latest WHERE sender IN (SELECT sender FROM latest ORDER BY received_at DESC, sender DESC LIMIT -1 OFFSET ?)",
                vec![(MAX_CACHED_SENDERS as i32).into()],
            )?;
        }
        for other in self.sockets().filter(|other| other != &ws) {
            let _ = other.send_with_bytes(&frame);
        }
        Ok(())
    }

    async fn websocket_close(
        &self,
        ws: WebSocket,
        code: usize,
        _reason: String,
        _clean: bool,
    ) -> Result<()> {
        // Complete the handshake if the runtime has not done so automatically.
        let _ = ws.close(u16::try_from(code).ok(), Some("bye"));
        Ok(())
    }

    async fn alarm(&self) -> Result<Response> {
        let sql = self.sql()?;
        let now = now_ms();
        Self::prune(&sql, now)?;
        #[derive(Deserialize)]
        struct Oldest {
            received_at: i64,
        }
        let oldest = sql
            .exec(
                "SELECT received_at FROM latest ORDER BY received_at LIMIT 1",
                None,
            )?
            .next::<Oldest>()
            .next()
            .transpose()?;
        if let Some(oldest) = oldest {
            self.state
                .storage()
                .set_alarm((oldest.received_at + TTL_MS - now).max(1))
                .await?;
        }
        Response::ok("ok")
    }
}

impl Room {
    fn sockets(&self) -> impl Iterator<Item = WebSocket> + use<> {
        self.state
            .get_websockets()
            .into_iter()
            .filter(|ws| ws.as_ref().ready_state() == WS_OPEN)
    }

    fn sql(&self) -> Result<SqlStorage> {
        let sql = self.state.storage().sql();
        sql.exec("CREATE TABLE IF NOT EXISTS latest (sender TEXT PRIMARY KEY, sequence BLOB NOT NULL, received_at INTEGER NOT NULL, frame BLOB NOT NULL)", None)?;
        Ok(sql)
    }

    fn prune(sql: &SqlStorage, now: i64) -> Result<()> {
        sql.exec(
            "DELETE FROM latest WHERE received_at <= ?",
            vec![(now - TTL_MS).into()],
        )?;
        Ok(())
    }
}

fn now_ms() -> i64 {
    Date::now().as_millis() as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn admission_requires_exact_bearer_token() {
        let token = "ab".repeat(32);
        assert!(valid_token(&token));
        assert!(!valid_token("short"));
        assert!(!authorized(&token, None));
        assert!(!authorized(&token, Some(&token)));
        assert!(!authorized(
            &token,
            Some(&format!("Bearer {}", "ab".repeat(31)))
        ));
        assert!(!authorized(
            &token,
            Some(&format!("Bearer {}", "ac".repeat(32)))
        ));
        assert!(authorized(&token, Some(&format!("Bearer {token}"))));
    }

    #[test]
    fn limits_and_refills_per_socket() {
        let mut bucket = Bucket {
            tokens: BURST,
            last_ms: 0,
        };
        for _ in 0..20 {
            assert!(bucket.take(0));
        }
        assert!(!bucket.take(0));
        assert!(!bucket.take(199));
        assert!(bucket.take(200));
        assert!(!bucket.take(200));
    }
}
