use super::*;
use std::{sync::mpsc as sync, time::Duration};
use ytm_core::handoff::{CodeJoiner, Command, PairingMessage};

fn paired() -> (Device, Paired, FrameCodec) {
    let (device, pair, phone, _) = paired_with_accepted();
    (device, pair, phone)
}

fn paired_with_accepted() -> (Device, Paired, FrameCodec, PairingMessage) {
    let mac = Device {
        id: "mac".into(),
        name: "Mac".into(),
        kind: DeviceKind::Mac,
    };
    let phone = Device {
        id: "phone".into(),
        name: "Phone".into(),
        kind: DeviceKind::Iphone,
    };
    let mut holder = CodeHolder::new(mac.clone(), None, 100).unwrap();
    let (mut joiner, join) = CodeJoiner::join(phone.clone(), holder.code(), 100).unwrap();
    let offer = holder.receive(join, 100).unwrap().outbound.unwrap();
    let proof = joiner.receive(offer, 100).unwrap().outbound.unwrap();
    let pair_mac = holder.receive(proof, 100).unwrap();
    let accepted = pair_mac.outbound.unwrap();
    let pair_phone = joiner.receive(accepted.clone(), 100).unwrap();
    let pair = Paired::open(&mac, Uuid::new_v4(), pair_mac.pairing.unwrap(), pair_mac.initial_checkpoint.unwrap()).unwrap();
    (mac, pair, FrameCodec::new(&phone, &pair_phone.pairing.unwrap(), pair_phone.initial_checkpoint.unwrap()).unwrap(), accepted)
}

fn acknowledge(mac: &mut Mac) -> Vec<Effect> {
    let limit = std::time::Instant::now() + Duration::from_secs(3);
    loop {
        if let Some(effects) = mac.release_write(None) {
            return effects;
        }
        assert!(std::time::Instant::now() < limit, "store acknowledgement timed out");
        std::thread::yield_now();
    }
}

#[test]
fn a_blocked_store_does_not_block_frames_or_release_uncommitted_output() {
    let (device, pair, mut phone) = paired();
    let ctx = egui::Context::default();
    let (entered, writes) = sync::channel();
    let (unblock, blocked) = sync::channel();
    let store = Worker::spawn(move |request| {
        let WriteRequest::Checkpoint { checkpoint, .. } = request else { panic!("expected checkpoint") };
        entered.send(checkpoint).unwrap();
        if blocked.recv_timeout(Duration::from_secs(3))? { Ok(()) } else { anyhow::bail!("test store failure") }
    }, ctx.clone()).unwrap();
    let mut mac = Mac::with_store(device, store, || Ok(()), &ctx);
    let original = pair.codec.checkpoint();
    mac.paired = Some(pair);
    let mut wire = mac.frames.subscribe();

    assert!(mac.apply(Event::SendCommand(Command::Pause)).is_empty());
    let outgoing = writes.recv_timeout(Duration::from_secs(3)).unwrap();
    assert_ne!(outgoing, original);
    assert!(mac.release_write(None).is_none());
    assert!(matches!(wire.try_recv(), Err(broadcast::error::TryRecvError::Empty)));
    unblock.send(true).unwrap();
    assert!(acknowledge(&mut mac).is_empty());
    assert_eq!(phone.open(&wire.try_recv().unwrap(), now_ms()).unwrap(), Message::Command(Command::Pause));

    let inbound: Frame = phone.seal(Message::Command(Command::Resume), now_ms()).unwrap().into();
    assert!(mac.receive(Transport::Lan, 1, inbound.clone(), now_ms()).is_empty());
    assert_ne!(writes.recv_timeout(Duration::from_secs(3)).unwrap(), outgoing);
    let mut ui_frames = 0;
    for _ in 0..3 {
        let mut frame = ctx.run_ui(egui::RawInput::default(), |_| {
            assert!(mac.tick().is_empty());
            assert!(mac.release_write(None).is_none());
            assert!(mac.dispatch_inbound().is_none());
            ui_frames += 1;
        });
        frame.textures_delta.clear();
    }
    assert_eq!(ui_frames, 3);
    unblock.send(true).unwrap();
    assert!(acknowledge(&mut mac).is_empty());
    assert!(matches!(mac.dispatch_inbound().unwrap().as_slice(), [Effect::ApplyCommand(Command::Resume)]));
    assert!(mac.receive(Transport::Relay, 2, inbound, now_ms()).is_empty());
    assert!(mac.pending.is_none(), "authenticated duplicate must not write");

    let inbound: Frame = phone.seal(Message::Command(Command::Pause), now_ms()).unwrap().into();
    assert!(mac.receive(Transport::Lan, 1, inbound, now_ms()).is_empty());
    writes.recv_timeout(Duration::from_secs(3)).unwrap();
    unblock.send(false).unwrap();
    assert!(acknowledge(&mut mac).is_empty());
    assert!(mac.peer().is_none());
    assert!(mac.pair_again);
}

/// As a media key does, a command from the paired device claims playback as it's opened,
/// before its checkpoint commits and the window applies it; presence and replays don't.
#[test]
fn an_opened_command_or_transfer_claims_playback_on_arrival() {
    let (device, pair, mut phone) = paired();
    let ctx = egui::Context::default();
    let store = Worker::spawn(|_| Ok(()), ctx.clone()).unwrap();
    let mut mac = Mac::with_store(device, store, || Ok(()), &ctx);
    let claims = Arc::new(AtomicU64::new(0));
    let counted = claims.clone();
    mac.claim_playback = Arc::new(move || {
        counted.fetch_add(1, Ordering::SeqCst);
    });
    mac.paired = Some(pair);
    let mut open = |message: Message, claimed: u64| {
        let frame: Frame = phone.seal(message.clone(), now_ms()).unwrap().into();
        assert!(mac.receive(Transport::Lan, 1, frame.clone(), now_ms()).is_empty());
        assert_eq!(claims.load(Ordering::SeqCst), claimed, "{message:?}");
        assert!(mac.pending.is_some(), "claimed before the commit releases it");
        acknowledge(&mut mac);
        mac.ready_inbound = None;
        // The same frame again (from the relay, say) is a replay.
        assert!(mac.receive(Transport::Relay, 2, frame, now_ms()).is_empty());
        assert_eq!(claims.load(Ordering::SeqCst), claimed);
    };
    open(Message::Hello(phone_device()), 0);
    open(Message::Command(Command::Next), 1);
    open(Message::Command(Command::SeekTo(5_000)), 2);
    open(Message::PullRequest { transfer_id: "pull".into(), deadline_ms: now_ms() + 5_000 }, 2);
    open(Message::Command(Command::Pause), 3);
}

fn phone_device() -> Device {
    Device { id: "phone".into(), name: "Phone".into(), kind: DeviceKind::Iphone }
}

#[test]
fn outbound_storage_failure_never_reaches_the_wire() {
    let (device, pair, _) = paired();
    let ctx = egui::Context::default();
    let store = Worker::spawn(|_| anyhow::bail!("test store failure"), ctx.clone()).unwrap();
    let mut mac = Mac::with_store(device, store, || Ok(()), &ctx);
    mac.paired = Some(pair);
    let mut wire = mac.frames.subscribe();

    mac.apply(Event::SendCommand(Command::Pause));
    assert!(acknowledge(&mut mac).is_empty());
    assert!(matches!(wire.try_recv(), Err(broadcast::error::TryRecvError::Empty)));
    assert!(mac.fault && mac.pair_again);
    assert!(mac.peer().is_none());
}

#[test]
fn quit_commits_bye_before_flushing_both_links_without_clearing_the_pair() {
    let (device, pair, mut phone) = paired();
    let original = pair.codec.checkpoint();
    let ctx = egui::Context::default();
    let (lan, lan_stop, lan_done) = LinkTask::channel();
    let (relay, relay_stop, relay_done) = LinkTask::channel();
    let (wrote, writes) = sync::channel();
    let (commit, committing) = sync::channel();
    let store = Worker::spawn(move |request| {
        let WriteRequest::Checkpoint { checkpoint, initial: false, .. } = request else { panic!("expected a checkpoint, not a clear") };
        wrote.send(checkpoint).unwrap();
        committing.recv_timeout(Duration::from_secs(3))?;
        Ok(())
    }, ctx.clone()).unwrap();
    let mut mac = Mac::with_store(device, store, || Ok(()), &ctx);
    mac.paired = Some(pair);
    mac.lan = Some(lan);
    mac.relay = Some(relay);
    let _wire = mac.frames.subscribe();
    async fn flush(mut stop: tokio::sync::watch::Receiver<Option<Shutdown>>, done: sync::Sender<()>) -> Frame {
        stop.changed().await.unwrap();
        let signal = stop.borrow().clone().unwrap();
        done.send(()).unwrap();
        signal.bye.unwrap()
    }

    std::thread::scope(|scope| {
        let quit = scope.spawn(move || mac.shutdown(Instant::now() + Duration::from_secs(3)));
        assert_ne!(writes.recv_timeout(Duration::from_secs(3)).unwrap(), original);
        assert!(lan_stop.borrow().is_none() && relay_stop.borrow().is_none());
        commit.send(()).unwrap();
        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let (lan_bye, relay_bye) = rt.block_on(async { tokio::join!(flush(lan_stop, lan_done), flush(relay_stop, relay_done)) });
        assert_eq!(lan_bye, relay_bye);
        assert_eq!(phone.open(&lan_bye, now_ms()), Ok(Message::Bye));
        quit.join().unwrap();
    });
    assert!(matches!(writes.try_recv(), Err(sync::TryRecvError::Empty | sync::TryRecvError::Disconnected)));
}

#[test]
fn quit_with_a_blocked_store_does_not_send_uncommitted_bye_or_hang() {
    let (device, pair, _) = paired();
    let ctx = egui::Context::default();
    let (wrote, writes) = sync::channel();
    let (unblock, blocked) = sync::channel();
    let store = Worker::spawn(move |_| {
        wrote.send(()).unwrap();
        blocked.recv_timeout(Duration::from_secs(3))?;
        Ok(())
    }, ctx.clone()).unwrap();
    let mut mac = Mac::with_store(device, store, || Ok(()), &ctx);
    mac.paired = Some(pair);
    let (task, stop, _done) = LinkTask::channel();
    mac.lan = Some(task);
    let _wire = mac.frames.subscribe();

    let start = Instant::now();
    mac.shutdown(start + Duration::from_millis(100));
    assert!(start.elapsed() < Duration::from_secs(1));
    writes.try_recv().unwrap();
    assert!(stop.borrow().as_ref().unwrap().bye.is_none());
    unblock.send(()).unwrap();
}

#[test]
fn forget_then_quit_cannot_restore_a_checkpoint_written_by_the_stalled_worker() {
    let (device, pair, _) = paired();
    let ctx = egui::Context::default();
    let profile = std::env::temp_dir().join(format!("handoff-forget-{}-scratch", Uuid::new_v4()));
    let disk = Arc::new(Store::open(&profile).unwrap());
    let pair_record = profile.join("handoff/pair.json");
    let path = pair_record.clone();
    let (unblock, blocked) = sync::channel();
    let (wrote, writes) = sync::channel();
    let store = Worker::spawn(move |request| match request {
        WriteRequest::Checkpoint { .. } => {
            blocked.recv_timeout(Duration::from_secs(3))?;
            // No test credentials: deliberately unreadable to prove load does
            // not consult the pre-Forget record even if a worker replaces it.
            std::fs::write(&path, b"stale pairing")?;
            Ok(())
        }
        WriteRequest::Clear => {
            wrote.send(()).unwrap();
            anyhow::bail!("keychain unavailable at shutdown")
        }
        _ => panic!("unexpected write"),
    }, ctx.clone()).unwrap();
    let marker = Arc::clone(&disk);
    let mut mac = Mac::with_store(device, store, move || marker.mark_forgotten(), &ctx);
    mac.paired = Some(pair);
    let _wire = mac.frames.subscribe();
    mac.apply(Event::SendCommand(Command::Pause));
    mac.forget();
    mac.shutdown(Instant::now() + Duration::from_millis(100));
    unblock.send(()).unwrap();
    writes.recv_timeout(Duration::from_secs(3)).unwrap();
    assert!(pair_record.exists());
    drop(disk);

    let restarted = Store::open(&profile).unwrap();
    assert!(restarted.load().unwrap().is_none());
    restarted.clear().unwrap();
    assert!(!pair_record.exists());
    assert!(!restarted.is_forgotten().unwrap());
    drop(restarted);
    std::fs::remove_dir_all(profile).unwrap();
}

#[test]
fn forget_leaves_the_peer_visible_and_frames_running_until_the_marker_is_durable() {
    let (device, pair, _) = paired();
    let ctx = egui::Context::default();
    let (entered, writing) = sync::channel();
    let (unblock, blocked) = sync::channel();
    let blocked = std::sync::Mutex::new(blocked);
    let store = Worker::spawn(|_| panic!("Forget must not clear before its marker is durable"), ctx.clone()).unwrap();
    let mut mac = Mac::with_store(device, store, move || {
        entered.send(())?;
        blocked.lock().unwrap().recv_timeout(Duration::from_secs(3))?;
        Ok(())
    }, &ctx);
    mac.paired = Some(pair);
    mac.forget();
    writing.recv_timeout(Duration::from_secs(3)).unwrap();
    let mut frames = 0;
    for _ in 0..3 {
        let mut frame = ctx.run_ui(egui::RawInput::default(), |_| {
            assert!(mac.tick().is_empty());
            assert!(mac.poll_forget().is_none());
            assert!(mac.peer().is_some());
            frames += 1;
        });
        frame.textures_delta.clear();
    }
    assert_eq!(frames, 3);
    unblock.send(()).unwrap();
    let limit = Instant::now() + Duration::from_secs(3);
    while mac.poll_forget().is_none() {
        assert!(Instant::now() < limit, "Forget marker acknowledgement timed out");
        std::thread::yield_now();
    }
    assert!(mac.peer().is_none());
}

#[test]
fn quit_before_accepted_cannot_restore_a_late_provisional_commit_even_if_clear_fails() {
    let (device, pair, _, message) = paired_with_accepted();
    let ctx = egui::Context::default();
    let profile = std::env::temp_dir().join(format!("handoff-provisional-{}-scratch", Uuid::new_v4()));
    let disk = Store::open(&profile).unwrap();
    let record_path = profile.join("handoff/pair.json");
    let path = record_path.clone();
    let (commit, blocked) = sync::channel();
    let (clearing, clear_attempted) = sync::channel();
    let store = Worker::spawn(move |request| match request {
        WriteRequest::Checkpoint { credential, pairing, checkpoint, initial: true } => {
            blocked.recv_timeout(Duration::from_secs(3))?;
            // The late write uses the on-disk schema; no Keychain item is needed
            // because startup must discard it before it even tries the Keychain.
            let record = serde_json::json!({
                "credential": credential, "provisional": true, "checkpoint": checkpoint,
                "peer_device_id": pairing.peer_device_id, "peer_name": pairing.peer_name, "peer_kind": pairing.peer_kind,
            });
            std::fs::write(&path, serde_json::to_vec(&record)?)?;
            Ok(())
        }
        WriteRequest::Clear => {
            clearing.send(())?;
            anyhow::bail!("test clear failed")
        }
        _ => panic!("must not confirm after quit"),
    }, ctx.clone()).unwrap();
    let mut mac = Mac::with_store(device, store, || Ok(()), &ctx);
    let (reply, accepted) = oneshot::channel();
    mac.holder = Some(CodeHolder::new(mac.local.clone(), None, now_ms()).unwrap());
    mac.submit(pair.write_request(true), Release::Pair(Box::new(pair), Some(message), reply));
    mac.shutdown(Instant::now());
    assert!(accepted.blocking_recv().is_err());
    commit.send(()).unwrap();
    clear_attempted.recv_timeout(Duration::from_secs(3)).unwrap();
    assert!(record_path.exists());
    drop(disk);

    let restarted = Store::open(&profile).unwrap();
    assert!(restarted.load().unwrap().is_none());
    drop(restarted);
    std::fs::remove_dir_all(profile).unwrap();
}

#[test]
fn only_a_flushed_accepted_confirms_the_pairing() {
    for flushed in [false, true] {
        let (device, pair, _, message) = paired_with_accepted();
        let credential = pair.credential;
        let ctx = egui::Context::default();
        let (confirmed, confirming) = sync::channel();
        let store = Worker::spawn(move |request| match request {
            WriteRequest::Checkpoint { initial: true, .. } => Ok(()),
            WriteRequest::ConfirmPair(id) => Ok(confirmed.send(id)?),
            _ => panic!("unexpected store request"),
        }, ctx.clone()).unwrap();
        let mut mac = Mac::with_store(device, store, || Ok(()), &ctx);
        mac.holder = Some(CodeHolder::new(mac.local.clone(), None, now_ms()).unwrap());
        let (reply, accepted) = oneshot::channel();
        mac.submit(pair.write_request(true), Release::Pair(Box::new(pair), Some(message), reply));
        acknowledge(&mut mac);
        let reply = accepted.blocking_recv().unwrap();
        assert!(mac.peer().is_none());
        assert!(matches!(confirming.try_recv(), Err(sync::TryRecvError::Empty)));
        if flushed {
            reply.after_send.unwrap()();
            assert_eq!(confirming.recv_timeout(Duration::from_secs(3)).unwrap(), credential);
        } else {
            drop(reply);
        }
        acknowledge(&mut mac);
        assert_eq!(mac.peer().is_some(), flushed);
    }
}
