use super::*;
use std::{sync::mpsc as sync, time::Duration};
use ytm_core::handoff::{CodeJoiner, Command};

fn paired() -> (Device, Paired, FrameCodec) {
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
    let pair_phone = joiner.receive(pair_mac.outbound.unwrap(), 100).unwrap();
    let pair = Paired::open(&mac, Uuid::new_v4(), pair_mac.pairing.unwrap(), pair_mac.initial_checkpoint.unwrap()).unwrap();
    (mac, pair, FrameCodec::new(&phone, &pair_phone.pairing.unwrap(), pair_phone.initial_checkpoint.unwrap()).unwrap())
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
    let mut mac = Mac::with_store(device, store, PathBuf::new(), &ctx);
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

#[test]
fn outbound_storage_failure_never_reaches_the_wire() {
    let (device, pair, _) = paired();
    let ctx = egui::Context::default();
    let store = Worker::spawn(|_| anyhow::bail!("test store failure"), ctx.clone()).unwrap();
    let mut mac = Mac::with_store(device, store, PathBuf::new(), &ctx);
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
    let mut mac = Mac::with_store(device, store, PathBuf::new(), &ctx);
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
    let mut mac = Mac::with_store(device, store, PathBuf::new(), &ctx);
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
    let disk = Store::open(&profile).unwrap();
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
    let mut mac = Mac::with_store(device, store, disk.forget_marker(), &ctx);
    mac.paired = Some(pair);
    let _wire = mac.frames.subscribe();
    mac.apply(Event::SendCommand(Command::Pause));
    mac.forget();
    assert!(mac.peer().is_none());
    mac.shutdown(Instant::now() + Duration::from_millis(100));
    unblock.send(()).unwrap();
    writes.recv_timeout(Duration::from_secs(3)).unwrap();
    assert!(pair_record.exists());
    drop(disk);

    let restarted = Store::open(&profile).unwrap();
    assert!(restarted.load().unwrap().is_none());
    restarted.clear().unwrap();
    assert!(!pair_record.exists());
    assert!(!restarted.forget_marker().exists());
    drop(restarted);
    std::fs::remove_dir_all(profile).unwrap();
}
