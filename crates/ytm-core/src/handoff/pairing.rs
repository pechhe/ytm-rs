use std::collections::HashMap;

use chacha20poly1305::{
    ChaCha20Poly1305, KeyInit, Nonce,
    aead::{Aead, Payload},
};
use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use rand_core::{CryptoRng, OsRng, RngCore};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use spake2::{Ed25519Group, Identity, Password, Spake2};
use url::Url;
use zeroize::{Zeroize, Zeroizing};

use super::{Device, DeviceKind, Error, SequenceCheckpoint, VERSION};

pub const CODE_LIFETIME_MS: u64 = 5 * 60 * 1000;
const ATTEMPT_LIFETIME_MS: u64 = 30_000;
const MAX_ATTEMPTS: u8 = 5;

/// Worker origin and its access token. Persist and handle these as secrets.
#[derive(Clone, Serialize, Deserialize)]
pub struct RelayConfig {
    pub url: String,
    pub access_token: String,
}

impl RelayConfig {
    fn validate(&self) -> Result<(), Error> {
        if self.url.len() > 512
            || self.access_token.len() != 64
            || !self.access_token.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err(Error::InvalidRelayConfig);
        }
        let url = Url::parse(&self.url).map_err(|_| Error::InvalidRelayConfig)?;
        if url.scheme() != "wss"
            || !url.has_host()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.path() != "/"
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return Err(Error::InvalidRelayConfig);
        }
        Ok(())
    }
}

impl Drop for RelayConfig {
    fn drop(&mut self) {
        self.access_token.zeroize();
    }
}

/// Persist in secure storage. JSON includes secrets: never log it.
#[derive(Clone, Serialize, Deserialize)]
pub struct Pairing {
    pub key: [u8; 32],
    pub peer_device_id: String,
    pub peer_name: String,
    pub peer_kind: DeviceKind,
    pub relay: Option<RelayConfig>,
}

impl Pairing {
    fn new(key: &[u8; 32], peer: Device, relay: Option<RelayConfig>) -> Self {
        Self {
            key: *key,
            peer_device_id: peer.id,
            peer_name: peer.name,
            peer_kind: peer.kind,
            relay,
        }
    }

    pub fn peer(&self) -> Device {
        Device {
            id: self.peer_device_id.clone(),
            name: self.peer_name.clone(),
            kind: self.peer_kind,
        }
    }

    /// High-entropy, lowercase hex room ID. There is no code-derived room.
    pub fn room_id(&self) -> String {
        let mut room = [0; 32];
        self.derive(b"peach-handoff room", &mut room);
        hex(&room)
    }

    pub(super) fn derive(&self, label: &[u8], out: &mut [u8; 32]) {
        Hkdf::<Sha256>::from_prk(&self.key)
            .expect("32-byte PRK")
            .expand(label, out)
            .expect("32-byte output");
    }
}

impl Drop for Pairing {
    fn drop(&mut self) {
        self.key.zeroize();
    }
}

pub(super) fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8] = b"0123456789abcdef";
    bytes
        .iter()
        .flat_map(|&b| {
            [
                DIGITS[(b >> 4) as usize] as char,
                DIGITS[(b & 15) as usize] as char,
            ]
        })
        .collect()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PairingMessage {
    pub version: u8,
    #[serde(flatten)]
    pub body: PairingStep,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PairingStep {
    Join {
        device: Device,
        spake: Vec<u8>,
    },
    Offer {
        device: Device,
        spake: Vec<u8>,
        attempt: [u8; 16],
    },
    Proof {
        attempt: [u8; 16],
        mac: [u8; 32],
    },
    Accepted {
        attempt: [u8; 16],
        mac: [u8; 32],
        nonce: [u8; 12],
        sealed_config: Vec<u8>,
    },
    Rejected {
        attempt: [u8; 16],
    },
}

impl PairingMessage {
    fn new(body: PairingStep) -> Self {
        Self {
            version: VERSION,
            body,
        }
    }

    fn check_version(&self) -> Result<(), Error> {
        if self.version == VERSION {
            Ok(())
        } else {
            Err(Error::UnsupportedVersion)
        }
    }
}

#[derive(Default, Serialize, Deserialize)]
pub struct PairingUpdate {
    pub outbound: Option<PairingMessage>,
    pub pairing: Option<Pairing>,
    /// Present only on success; persist atomically with the new pairing.
    pub initial_checkpoint: Option<SequenceCheckpoint>,
    pub error: Option<Error>,
}

struct Derived {
    key: Zeroizing<[u8; 32]>,
    proof: Zeroizing<[u8; 32]>,
}

impl Derived {
    fn new(secret: Vec<u8>, mac: &Device, phone: &Device, attempt: &[u8; 16]) -> Self {
        // Length-delimited role-ordered metadata binds both IDs and the names shown to users.
        let mut info = b"peach-handoff pairing v1\0".to_vec();
        for device in [mac, phone] {
            for value in [&device.id, &device.name] {
                info.push(value.len() as u8);
                info.extend_from_slice(value.as_bytes());
            }
        }
        info.extend_from_slice(attempt);
        let shared = Zeroizing::new(secret);
        let hkdf = Hkdf::<Sha256>::new(Some(b"peach-handoff SPAKE2 v1"), &shared);
        let mut material = Zeroizing::new([0; 64]);
        hkdf.expand(&info, &mut *material).expect("64-byte output");
        let mut key = Zeroizing::new([0; 32]);
        let mut proof = Zeroizing::new([0; 32]);
        key.copy_from_slice(&material[..32]);
        proof.copy_from_slice(&material[32..]);
        Self { key, proof }
    }

    fn confirmation(&self, role: &[u8]) -> Hmac<Sha256> {
        let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(&*self.proof).expect("HMAC key");
        mac.update(role);
        mac
    }

    fn config_cipher(&self) -> ChaCha20Poly1305 {
        let mut key = Zeroizing::new([0; 32]);
        Hkdf::<Sha256>::from_prk(&*self.key)
            .expect("32-byte PRK")
            .expand(b"peach-handoff pairing config v1", &mut *key)
            .expect("32-byte output");
        ChaCha20Poly1305::new((&*key).into())
    }

    fn seal_config(
        &self,
        relay: &Option<RelayConfig>,
        attempt: &[u8; 16],
        nonce: &[u8; 12],
    ) -> Result<Vec<u8>, Error> {
        let json =
            Zeroizing::new(serde_json::to_vec(relay).map_err(|_| Error::InvalidRelayConfig)?);
        self.config_cipher()
            .encrypt(
                Nonce::from_slice(nonce),
                Payload {
                    msg: &json,
                    aad: attempt,
                },
            )
            .map_err(|_| Error::InvalidPairingMessage)
    }

    fn open_config(
        &self,
        sealed: &[u8],
        attempt: &[u8; 16],
        nonce: &[u8; 12],
    ) -> Result<Option<RelayConfig>, Error> {
        let json = Zeroizing::new(
            self.config_cipher()
                .decrypt(
                    Nonce::from_slice(nonce),
                    Payload {
                        msg: sealed,
                        aad: attempt,
                    },
                )
                .map_err(|_| Error::AuthenticationFailed)?,
        );
        let config: Option<RelayConfig> =
            serde_json::from_slice(&json).map_err(|_| Error::InvalidRelayConfig)?;
        if let Some(relay) = &config {
            relay.validate()?;
        }
        Ok(config)
    }

    fn sign(&self, role: &[u8]) -> [u8; 32] {
        self.confirmation(role).finalize().into_bytes().into()
    }

    fn verifies(&self, role: &[u8], tag: &[u8; 32]) -> bool {
        self.confirmation(role).verify_slice(tag).is_ok()
    }
}

const MAC_PROOF: &[u8] = b"mac accepted v1";
const PHONE_PROOF: &[u8] = b"iphone proof v1";

fn identities() -> (Identity, Identity) {
    (
        Identity::new(b"peach-handoff mac v1"),
        Identity::new(b"peach-handoff iphone v1"),
    )
}

struct Pending {
    peer: Device,
    derived: Derived,
    deadline_ms: u64,
}

/// One Mac PIN. Keep the same holder across incoming LAN connections so the
/// failure count is shared. Discard it after success, expiration, or lockout.
pub struct CodeHolder {
    local: Device,
    relay: Option<RelayConfig>,
    code: Zeroizing<String>,
    deadline_ms: u64,
    failures: u8,
    complete: bool,
    pending: HashMap<[u8; 16], Pending>,
}

impl CodeHolder {
    pub fn new(local: Device, relay: Option<RelayConfig>, now_ms: u64) -> Result<Self, Error> {
        Self::with_rng(local, relay, now_ms, &mut OsRng)
    }

    fn with_rng(
        local: Device,
        relay: Option<RelayConfig>,
        now_ms: u64,
        rng: &mut (impl RngCore + CryptoRng),
    ) -> Result<Self, Error> {
        local.validate()?;
        if local.kind != DeviceKind::Mac {
            return Err(Error::InvalidDevice);
        }
        if let Some(config) = &relay {
            config.validate()?;
        }
        // Rejection sampling avoids modulo bias, including for codes with leading zeros.
        let n = loop {
            let n = rng.next_u32();
            if n < u32::MAX - (u32::MAX % 1_000_000) {
                break n % 1_000_000;
            }
        };
        Ok(Self {
            local,
            relay,
            code: Zeroizing::new(format!("{n:06}")),
            deadline_ms: now_ms.saturating_add(CODE_LIFETIME_MS),
            failures: 0,
            complete: false,
            pending: HashMap::new(),
        })
    }

    pub fn code(&self) -> &str {
        &self.code
    }

    pub fn receive(
        &mut self,
        message: PairingMessage,
        now_ms: u64,
    ) -> Result<PairingUpdate, Error> {
        self.receive_with_rng(message, now_ms, &mut OsRng)
    }

    fn receive_with_rng(
        &mut self,
        message: PairingMessage,
        now_ms: u64,
        rng: &mut (impl RngCore + CryptoRng),
    ) -> Result<PairingUpdate, Error> {
        if self.complete || self.failures >= MAX_ATTEMPTS {
            return Err(Error::PairingLocked);
        }
        if now_ms >= self.deadline_ms {
            self.pending.clear();
            self.code.zeroize();
            return Err(Error::PairingExpired);
        }
        message.check_version()?;
        self.pending.retain(|_, entry| now_ms < entry.deadline_ms);
        match message.body {
            PairingStep::Join { device, spake } => {
                device.validate()?;
                if device.kind != DeviceKind::Iphone || device.id == self.local.id {
                    return Err(Error::InvalidDevice);
                }
                if self.pending.len() >= MAX_ATTEMPTS as usize {
                    return Err(Error::InvalidPairingMessage);
                }
                let (id_a, id_b) = identities();
                let (pake, offer) = Spake2::<Ed25519Group>::start_a_with_rng(
                    &Password::new(self.code.as_bytes()),
                    &id_a,
                    &id_b,
                    &mut *rng,
                );
                let secret = pake
                    .finish(&spake)
                    .map_err(|_| Error::InvalidPairingMessage)?;
                let mut attempt = [0; 16];
                loop {
                    rng.fill_bytes(&mut attempt);
                    if !self.pending.contains_key(&attempt) {
                        break;
                    }
                }
                let derived = Derived::new(secret, &self.local, &device, &attempt);
                self.pending.insert(
                    attempt,
                    Pending {
                        peer: device,
                        derived,
                        deadline_ms: now_ms.saturating_add(ATTEMPT_LIFETIME_MS),
                    },
                );
                Ok(PairingUpdate {
                    outbound: Some(PairingMessage::new(PairingStep::Offer {
                        device: self.local.clone(),
                        spake: offer,
                        attempt,
                    })),
                    ..Default::default()
                })
            }
            PairingStep::Proof { attempt, mac } => {
                let pending = self
                    .pending
                    .remove(&attempt)
                    .ok_or(Error::InvalidPairingMessage)?;
                if !pending.derived.verifies(PHONE_PROOF, &mac) {
                    self.failures += 1;
                    let locked = self.failures >= MAX_ATTEMPTS;
                    if locked {
                        self.pending.clear();
                        self.code.zeroize();
                    }
                    return Ok(PairingUpdate {
                        outbound: Some(PairingMessage::new(PairingStep::Rejected { attempt })),
                        error: Some(if locked {
                            Error::PairingLocked
                        } else {
                            Error::WrongCode
                        }),
                        ..Default::default()
                    });
                }
                let mut nonce = [0; 12];
                rng.fill_bytes(&mut nonce);
                let sealed_config = pending.derived.seal_config(&self.relay, &attempt, &nonce)?;
                self.complete = true;
                self.pending.clear();
                self.code.zeroize();
                Ok(PairingUpdate {
                    outbound: Some(PairingMessage::new(PairingStep::Accepted {
                        attempt,
                        mac: pending.derived.sign(MAC_PROOF),
                        nonce,
                        sealed_config,
                    })),
                    pairing: Some(Pairing::new(
                        &pending.derived.key,
                        pending.peer,
                        self.relay.take(),
                    )),
                    initial_checkpoint: Some(SequenceCheckpoint::default()),
                    error: None,
                })
            }
            _ => Err(Error::InvalidPairingMessage),
        }
    }
}

enum JoinState {
    WaitingForOffer(Spake2<Ed25519Group>),
    WaitingForConfirmation {
        attempt: [u8; 16],
        peer: Device,
        derived: Derived,
    },
    Finished,
}

/// A single iPhone pairing attempt. Create another for a retry.
pub struct CodeJoiner {
    local: Device,
    deadline_ms: u64,
    state: JoinState,
}

impl CodeJoiner {
    pub fn join(local: Device, code: &str, now_ms: u64) -> Result<(Self, PairingMessage), Error> {
        Self::join_with_rng(local, code, now_ms, &mut OsRng)
    }

    fn join_with_rng(
        local: Device,
        code: &str,
        now_ms: u64,
        rng: &mut (impl RngCore + CryptoRng),
    ) -> Result<(Self, PairingMessage), Error> {
        local.validate()?;
        if local.kind != DeviceKind::Iphone {
            return Err(Error::InvalidDevice);
        }
        if code.len() != 6 || !code.bytes().all(|b| b.is_ascii_digit()) {
            return Err(Error::InvalidCode);
        }
        let (id_a, id_b) = identities();
        let (pake, spake) =
            Spake2::<Ed25519Group>::start_b_with_rng(&Password::new(code), &id_a, &id_b, rng);
        let message = PairingMessage::new(PairingStep::Join {
            device: local.clone(),
            spake,
        });
        Ok((
            Self {
                local,
                deadline_ms: now_ms.saturating_add(ATTEMPT_LIFETIME_MS),
                state: JoinState::WaitingForOffer(pake),
            },
            message,
        ))
    }

    pub fn receive(
        &mut self,
        message: PairingMessage,
        now_ms: u64,
    ) -> Result<PairingUpdate, Error> {
        if now_ms >= self.deadline_ms {
            self.state = JoinState::Finished;
            return Err(Error::PairingExpired);
        }
        message.check_version()?;
        match (
            std::mem::replace(&mut self.state, JoinState::Finished),
            message.body,
        ) {
            (
                JoinState::WaitingForOffer(pake),
                PairingStep::Offer {
                    device,
                    spake,
                    attempt,
                },
            ) => {
                device.validate()?;
                if device.kind != DeviceKind::Mac || device.id == self.local.id {
                    return Err(Error::InvalidDevice);
                }
                let secret = pake
                    .finish(&spake)
                    .map_err(|_| Error::InvalidPairingMessage)?;
                let derived = Derived::new(secret, &device, &self.local, &attempt);
                let proof = PairingMessage::new(PairingStep::Proof {
                    attempt,
                    mac: derived.sign(PHONE_PROOF),
                });
                self.state = JoinState::WaitingForConfirmation {
                    attempt,
                    peer: device,
                    derived,
                };
                Ok(PairingUpdate {
                    outbound: Some(proof),
                    ..Default::default()
                })
            }
            (
                JoinState::WaitingForConfirmation {
                    attempt,
                    peer,
                    derived,
                },
                PairingStep::Accepted {
                    attempt: received,
                    mac,
                    nonce,
                    sealed_config,
                },
            ) if attempt == received => {
                if !derived.verifies(MAC_PROOF, &mac) {
                    return Err(Error::AuthenticationFailed);
                }
                Ok(PairingUpdate {
                    pairing: Some(Pairing::new(
                        &derived.key,
                        peer,
                        derived.open_config(&sealed_config, &attempt, &nonce)?,
                    )),
                    initial_checkpoint: Some(SequenceCheckpoint::default()),
                    ..Default::default()
                })
            }
            (
                JoinState::WaitingForConfirmation { attempt, .. },
                PairingStep::Rejected { attempt: received },
            ) if attempt == received => Ok(PairingUpdate {
                error: Some(Error::WrongCode),
                ..Default::default()
            }),
            (state, _) => {
                self.state = state;
                Err(Error::InvalidPairingMessage)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handoff::{
        FrameCodec, Message,
        tests::{mac, phone},
    };
    use rand_chacha::ChaCha20Rng;
    use rand_core::SeedableRng;

    fn attempt(
        holder: &mut CodeHolder,
        code: &str,
        rng: &mut ChaCha20Rng,
    ) -> (PairingUpdate, PairingUpdate) {
        let (mut joiner, join) = CodeJoiner::join_with_rng(phone(), code, 1, rng).unwrap();
        let offer = holder
            .receive_with_rng(join, 2, rng)
            .unwrap()
            .outbound
            .unwrap();
        let proof = joiner.receive(offer, 3).unwrap().outbound.unwrap();
        let mut confirmed = holder.receive_with_rng(proof, 4, rng).unwrap();
        let joined = joiner
            .receive(confirmed.outbound.take().unwrap(), 5)
            .unwrap();
        (confirmed, joined)
    }

    fn relay() -> RelayConfig {
        RelayConfig {
            url: "wss://relay.example".into(),
            access_token: "b9".repeat(32),
        }
    }

    #[test]
    fn tampered_relay_config_prevents_pairing() {
        let mut rng = ChaCha20Rng::seed_from_u64(27);
        let mut holder = CodeHolder::with_rng(mac(), Some(relay()), 0, &mut rng).unwrap();
        let (mut joiner, join) =
            CodeJoiner::join_with_rng(phone(), holder.code(), 1, &mut rng).unwrap();
        let offer = holder
            .receive_with_rng(join, 2, &mut rng)
            .unwrap()
            .outbound
            .unwrap();
        let proof = joiner.receive(offer, 3).unwrap().outbound.unwrap();
        let mut accepted = holder
            .receive_with_rng(proof, 4, &mut rng)
            .unwrap()
            .outbound
            .unwrap();
        assert!(
            !serde_json::to_string(&accepted)
                .unwrap()
                .contains(&relay().access_token)
        );
        let PairingStep::Accepted { sealed_config, .. } = &mut accepted.body else {
            panic!("expected acceptance");
        };
        sealed_config[0] ^= 1;
        assert!(matches!(
            joiner.receive(accepted, 5),
            Err(Error::AuthenticationFailed)
        ));
    }

    #[test]
    fn success_and_confirmation() {
        let mut rng = ChaCha20Rng::seed_from_u64(42);
        let mut holder = CodeHolder::with_rng(mac(), Some(relay()), 0, &mut rng).unwrap();
        let code = holder.code().to_owned();
        assert_eq!(code.len(), 6);
        let (a, b) = attempt(&mut holder, &code, &mut rng);
        let (mac_checkpoint, phone_checkpoint) =
            (a.initial_checkpoint.unwrap(), b.initial_checkpoint.unwrap());
        assert_eq!(mac_checkpoint, SequenceCheckpoint::default());
        assert_eq!(phone_checkpoint, SequenceCheckpoint::default());
        let (a, b) = (a.pairing.unwrap(), b.pairing.unwrap());
        let mut mac_codec = FrameCodec::new(&mac(), &a, mac_checkpoint).unwrap();
        let mut phone_codec = FrameCodec::new(&phone(), &b, phone_checkpoint).unwrap();
        let hello = Message::Hello(mac());
        let sealed = mac_codec.seal(hello.clone(), 6).unwrap();
        assert_eq!(phone_codec.open(&sealed, 6), Ok(hello));
        assert_eq!(a.key, b.key);
        assert_eq!(a.peer(), phone());
        assert_eq!(b.peer(), mac());
        assert_eq!(a.room_id(), b.room_id());
        for pairing in [a, b] {
            let config = pairing.relay.as_ref().unwrap();
            assert_eq!(config.url, relay().url);
            assert!(config.access_token == relay().access_token);
        }
    }

    #[test]
    fn wrong_code_and_lockout() {
        let mut rng = ChaCha20Rng::seed_from_u64(54);
        let mut holder = CodeHolder::with_rng(mac(), None, 0, &mut rng).unwrap();
        let code = holder.code().to_owned();
        let wrong = if code == "000000" { "000001" } else { "000000" };
        for n in 1..=MAX_ATTEMPTS {
            let (a, b) = attempt(&mut holder, wrong, &mut rng);
            assert!(a.pairing.is_none() && b.pairing.is_none());
            assert!(a.initial_checkpoint.is_none() && b.initial_checkpoint.is_none());
            assert_eq!(
                a.error,
                Some(if n == MAX_ATTEMPTS {
                    Error::PairingLocked
                } else {
                    Error::WrongCode
                })
            );
            assert_eq!(b.error, Some(Error::WrongCode));
        }
        let (_, start) = CodeJoiner::join_with_rng(phone(), &code, 1, &mut rng).unwrap();
        assert!(matches!(
            holder.receive_with_rng(start, 2, &mut rng),
            Err(Error::PairingLocked)
        ));
    }

    #[test]
    fn expired_code_cannot_be_used() {
        let mut rng = ChaCha20Rng::seed_from_u64(91);
        let mut holder = CodeHolder::with_rng(mac(), None, 0, &mut rng).unwrap();
        let (_, start) =
            CodeJoiner::join_with_rng(phone(), holder.code(), CODE_LIFETIME_MS, &mut rng).unwrap();
        assert!(matches!(
            holder.receive_with_rng(start, CODE_LIFETIME_MS, &mut rng),
            Err(Error::PairingExpired)
        ));
    }
}
