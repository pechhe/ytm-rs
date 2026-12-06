//! A paired checkpoint is never initialized from a missing/corrupt on-disk value.
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use uuid::Uuid;
use ytm_core::handoff::{DeviceKind, Pairing, RelayConfig, SequenceCheckpoint};

const SERVICE: &str = "Peach Music Handoff";
const RELAY_OVERRIDE: &str = "relay-override";

pub(super) enum WriteRequest {
    Checkpoint { credential: Uuid, pairing: std::sync::Arc<Pairing>, checkpoint: SequenceCheckpoint, initial: bool },
    ConfirmPair(Uuid),
    Relay(bool),
    Clear,
}

use std::sync::mpsc;

pub(super) struct Worker(mpsc::Sender<(WriteRequest, mpsc::Sender<bool>)>);

impl Worker {
    pub fn spawn(mut write: impl FnMut(WriteRequest) -> Result<()> + Send + 'static, wake: egui::Context) -> Result<Self> {
        let (tx, rx) = mpsc::channel::<(WriteRequest, mpsc::Sender<bool>)>();
        std::thread::Builder::new().name("handoff-store".into()).spawn(move || {
            while let Ok((request, ack)) = rx.recv() {
                let _ = ack.send(write(request).is_ok());
                wake.request_repaint();
            }
        })?;
        Ok(Self(tx))
    }

    pub fn submit(&self, request: WriteRequest) -> mpsc::Receiver<bool> {
        let (tx, rx) = mpsc::channel();
        let _ = self.0.send((request, tx));
        rx
    }

    pub fn after_delivery(&self, request: WriteRequest) -> (Box<dyn FnOnce() + Send>, mpsc::Receiver<bool>) {
        let worker = self.0.clone();
        let (tx, rx) = mpsc::channel();
        let submit = move || {
            let _ = worker.send((request, tx));
        };
        (Box::new(submit), rx)
    }
}


#[derive(Deserialize, Serialize)]
struct Record {
    credential: Uuid,
    #[serde(default)]
    provisional: bool,
    peer_device_id: String,
    peer_name: String,
    peer_kind: DeviceKind,
    checkpoint: SequenceCheckpoint,
}

#[derive(Deserialize, Serialize)]
struct Secret {
    key: [u8; 32],
    relay: Option<RelayConfig>,
    checkpoint: SequenceCheckpoint,
}

pub struct Store {
    dir: PathBuf,
    _lock: File,
}

impl Store {
    pub fn open(data_dir: &Path) -> Result<Self> {
        let dir = data_dir.join("handoff");
        fs::create_dir_all(&dir)?;
        let lock = OpenOptions::new().write(true).create(true).truncate(false).open(dir.join("lock"))?;
        lock.try_lock().context("handoff profile is already open")?;
        Ok(Self { dir, _lock: lock })
    }

    pub fn device_id(&self) -> Result<Uuid> {
        let path = self.dir.join("device.json");
        if let Some(id) = read(&path)? {
            return Ok(id);
        }
        let id = Uuid::new_v4();
        replace(&path, &id)?;
        Ok(id)
    }

    pub fn use_relay(&self) -> Result<bool> {
        Ok(read(&self.dir.join("use-relay.json"))?.unwrap_or(true))
    }

    pub fn set_use_relay(&self, on: bool) -> Result<()> {
        replace(&self.dir.join("use-relay.json"), &on)
    }

    fn forget_marker(&self) -> PathBuf {
        self.dir.join("forgotten.json")
    }

    pub(super) fn is_forgotten(&self) -> Result<bool> {
        Ok(self.forget_marker().try_exists()?)
    }

    pub(super) fn mark_forgotten(&self) -> Result<()> {
        replace(&self.forget_marker(), &true)
    }

    pub fn load(&self) -> Result<Option<(Uuid, Pairing, SequenceCheckpoint)>> {
        // An in-flight checkpoint may still replace pair.json after Forget.
        if self.is_forgotten()? {
            return Ok(None);
        }
        let Some(record): Option<Record> = read(&self.dir.join("pair.json"))? else {
            return Ok(None);
        };
        // Quit may abandon the initial commit before handing Accepted to the
        // transport. Even a late successful write must not restore that link.
        if record.provisional {
            return Ok(None);
        }
        let entry = entry(record.credential)?;
        let secret: Secret = serde_json::from_slice(&entry.get_secret().context("pairing credential unavailable")?).context("invalid pairing credential")?;
        // The keychain witnesses the last checkpoint: restoring only a data-directory
        // backup cannot revive counters. An interrupted two-store commit fails closed.
        if secret.checkpoint != record.checkpoint {
            bail!("handoff checkpoint mismatch");
        }
        let pairing = Pairing {
            key: secret.key,
            relay: secret.relay,
            peer_device_id: record.peer_device_id,
            peer_name: record.peer_name,
            peer_kind: record.peer_kind,
        };
        Ok(Some((record.credential, pairing, record.checkpoint)))
    }

    fn save(&self, credential: Uuid, pairing: &Pairing, checkpoint: SequenceCheckpoint, provisional: bool) -> Result<()> {
        let record = Record {
            credential,
            provisional,
            peer_device_id: pairing.peer_device_id.clone(),
            peer_name: pairing.peer_name.clone(),
            peer_kind: pairing.peer_kind,
            checkpoint,
        };
        let secret = Secret {
            key: pairing.key,
            relay: pairing.relay.clone(),
            checkpoint,
        };
        let mut bytes = serde_json::to_vec(&secret).context("could not encode pairing credential")?;
        let stored = entry(credential).and_then(|entry| entry.set_secret(&bytes).context("could not commit pairing credential"));
        bytes.fill(0);
        stored?;
        replace(&self.dir.join("pair.json"), &record)
    }

    pub(super) fn write(&self, request: WriteRequest) -> Result<()> {
        match request {
            WriteRequest::Checkpoint { credential, pairing, checkpoint, initial } => {
                if initial {
                    // Remove any fenced record left over from an interrupted pair or Forget.
                    self.clear()?;
                }
                let result = self.save(credential, &pairing, checkpoint, initial);
                if initial && result.is_err() {
                    let _ = remove_credential(credential);
                }
                result
            }
            WriteRequest::ConfirmPair(credential) => {
                let path = self.dir.join("pair.json");
                let mut record: Record = read(&path)?.context("missing provisional pairing")?;
                if record.credential != credential || !record.provisional {
                    bail!("wrong provisional pairing");
                }
                record.provisional = false;
                replace(&path, &record)
            }
            WriteRequest::Relay(on) => self.set_use_relay(on),
            WriteRequest::Clear => self.clear(),
        }
    }

    pub fn clear(&self) -> Result<()> {
        // Even an older checkpoint format may still name its keychain item.
        #[derive(Deserialize)]
        struct CredentialOnly {
            credential: Uuid,
        }
        let path = self.dir.join("pair.json");
        if let Ok(Some(CredentialOnly { credential })) = read(&path) {
            remove_credential(credential)?;
        }
        remove_durable(&path, &self.dir)?;
        // Lift the restart fence only after pair.json is durably gone.
        remove_durable(&self.forget_marker(), &self.dir)
    }
}

fn remove_durable(path: &Path, dir: &Path) -> Result<()> {
    match fs::remove_file(path) {
        Ok(()) => sync_dir(dir),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
    }
}

pub fn remove_credential(id: Uuid) -> Result<()> {
    match entry(id)?.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(_) => bail!("could not remove pairing credential"),
    }
}

fn entry(id: Uuid) -> Result<keyring::Entry> {
    keyring::Entry::new(SERVICE, &id.to_string()).context("could not open pairing credential")
}

pub fn relay_override() -> Result<Option<RelayConfig>> {
    let entry = keyring::Entry::new(SERVICE, RELAY_OVERRIDE)?;
    let mut bytes = match entry.get_secret() {
        Ok(bytes) => bytes,
        Err(keyring::Error::NoEntry) => return Ok(None),
        Err(_) => bail!("could not read relay override"),
    };
    let parsed = serde_json::from_slice::<RelayConfig>(&bytes).ok().filter(super::wire::valid_relay);
    bytes.fill(0);
    parsed.map(Some).context("invalid relay override")
}

fn read<T: DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

fn replace<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    let dir = path.parent().context("handoff file has no parent directory")?;
    let temp = dir.join(format!(".{}.tmp", Uuid::new_v4()));
    let result = (|| {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&temp)?;
        serde_json::to_writer(&mut file, value)?;
        file.flush()?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temp, path)?;
        sync_dir(dir)
    })();
    if result.is_err() {
        let _ = fs::remove_file(temp);
    }
    result
}

fn sync_dir(dir: &Path) -> Result<()> {
    #[cfg(unix)]
    File::open(dir)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn incomplete_write_never_replaces_the_checkpoint() {
        struct SerializationFailure;
        impl Serialize for SerializationFailure {
            fn serialize<S: serde::Serializer>(&self, _: S) -> std::result::Result<S::Ok, S::Error> {
                Err(serde::ser::Error::custom("fixture write failure"))
            }
        }
        let dir = std::env::temp_dir().join(format!("handoff-test-{}-scratch", Uuid::new_v4()));
        let store = Store::open(&dir).unwrap();
        let path = store.dir.join("pair.json");
        replace(&path, &"previous checkpoint").unwrap();
        assert!(replace(&path, &SerializationFailure).is_err());
        assert_eq!(read::<String>(&path).unwrap().as_deref(), Some("previous checkpoint"));
        assert_eq!(fs::read_dir(&store.dir).unwrap().count(), 2);
        drop(store);
        fs::remove_dir_all(dir).unwrap();
    }
}
