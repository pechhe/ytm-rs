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

fn pause_arriving_before_capture_retry(heartbeat: bool, commit_pause: bool) {
    use crate::{audio::AudioHandle, ytmapi::Api};

    let (device, pair, mut phone) = paired();
    let ctx = egui::Context::default();
    let (entered, writes) = sync::channel();
    let (unblock, blocked) = sync::channel();
    let store = Worker::spawn(move |request| {
        assert!(matches!(request, WriteRequest::Checkpoint { initial: false, .. }));
        entered.send(()).unwrap();
        if blocked.recv_timeout(Duration::from_secs(3))? { Ok(()) } else { anyhow::bail!("test store failure") }
    }, ctx.clone()).unwrap();
    let mut mac = Mac::with_store(device, store, || Ok(()), &ctx);
    mac.paired = Some(pair);
    let audio = AudioHandle::disconnected();
    let backend = Backend::mocked(Api::mocked(|_, _, _| panic!("unexpected API request")), "/dev/null".into());
    let remote = audio.clone();
    mac.claim_playback = Arc::new(move || { remote.claim_playback(); });

    // The capture resume was refused by the engine and is ready to retry in the UI.
    let epoch = audio.claim_playback();
    let retry = || Some(audio.claim_playback_from(epoch));
    let _wire = mac.frames.subscribe();
    if heartbeat {
        assert!(mac.tick().is_empty());
        writes.recv_timeout(Duration::from_secs(3)).unwrap();
    }
    let frame: Frame = phone.seal(Message::Command(Command::Pause), now_ms()).unwrap().into();
    assert!(mac.inbox.send(NetEvent::Frame(Transport::Lan, 1, frame.clone())));
    // Even a frame enqueued after this UI frame's last poll beats the retry.
    assert_eq!(mac.with_capture_retry(retry), None);

    let poll_ready = |mac: &mut Mac| {
        let limit = Instant::now() + Duration::from_secs(3);
        loop {
            if let Some(effects) = mac.poll(&backend) {
                return effects;
            }
            assert!(Instant::now() < limit, "poll timed out");
            std::thread::yield_now();
        }
    };
    if heartbeat {
        assert!(mac.poll(&backend).is_none());
        assert_eq!(mac.with_capture_retry(retry), None);
        assert!(audio.owns_playback(epoch));
        unblock.send(true).unwrap();
        assert!(poll_ready(&mut mac).is_empty());
        assert_eq!(mac.with_capture_retry(retry), None, "the Pause is still in the inbox");
    }

    assert!(poll_ready(&mut mac).is_empty());
    writes.recv_timeout(Duration::from_secs(3)).unwrap();
    assert!(mac.poll(&backend).is_none());
    assert_eq!(mac.with_capture_retry(retry), None, "the inbound checkpoint has not committed");
    assert!(audio.owns_playback(epoch), "pending is not a playback claim");
    unblock.send(commit_pause).unwrap();
    assert!(poll_ready(&mut mac).is_empty());
    if commit_pause {
        assert_eq!(mac.with_capture_retry(retry), None, "the durable effect has not been released yet");
        assert!(audio.owns_playback(epoch));
        assert_eq!(poll_ready(&mut mac), vec![Effect::ApplyCommand(Command::Pause)]);
        assert_eq!(mac.with_capture_retry(retry), Some(false), "the released Pause owns playback");

        let newer_epoch = audio.claim_playback();
        assert!(mac.inbox.send(NetEvent::Frame(Transport::Lan, 1, frame)));
        assert!(poll_ready(&mut mac).is_empty());
        assert!(mac.pending.is_none(), "a replay does not write a checkpoint");
        assert!(audio.owns_playback(newer_epoch), "a replay does not claim playback");
    } else {
        assert!(mac.poll(&backend).is_none());
        assert!(mac.pair_again);
        assert_eq!(mac.with_capture_retry(retry), Some(true), "storage failure leaves the capture retry valid");
    }
}

#[test]
fn accepted_pause_beats_capture_retry_with_no_pending_checkpoint() {
    pause_arriving_before_capture_retry(false, true);
}

#[test]
fn accepted_pause_beats_capture_retry_behind_a_heartbeat_checkpoint() {
    pause_arriving_before_capture_retry(true, true);
}

#[test]
fn failed_pause_does_not_cancel_capture_retry_behind_a_heartbeat_checkpoint() {
    pause_arriving_before_capture_retry(true, false);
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

/// A State goes out again when it changed, not because a song moved on or a station kept
/// its distance from live: a seek, a rewind or going live does.
#[test]
fn a_station_goes_out_again_when_its_distance_from_live_jumps_not_as_it_wobbles() {
    let station = |live, behind_ms, playing| State {
        device: Device { id: "mac".into(), name: "Mac".into(), kind: DeviceKind::Mac },
        playing,
        position_ms: 0,
        sent_at_ms: 1_000,
        duration_ms: 0,
        track: None,
        upcoming: Vec::new(),
        current_index: None,
        context_name: None,
        repeat: Default::default(),
        shuffle: false,
        dj_mode: false,
        radio: Some(ytm_core::handoff::Radio { station_id: "https://stream.example/live".into(), station_name: "Kiosk".into(), live, logo: None, behind_ms }),
        idle: false,
    };
    let sent = station(false, Some(30_000), true);
    assert!(!moved(&sent, &station(false, Some(31_500), true), 4_000), "it wobbles");
    assert!(moved(&sent, &station(false, Some(60_000), true), 4_000), "rewound");
    assert!(moved(&sent, &station(true, None, true), 4_000), "live");
    assert!(moved(&station(true, None, true), &sent, 4_000), "back from live");
    assert!(!moved(&station(true, None, true), &station(true, None, true), 4_000));
    // Paused, it falls behind as live goes on: that's as sent.
    let paused = station(false, Some(30_000), false);
    assert!(!moved(&paused, &station(false, Some(33_000), false), 4_000));
    assert!(moved(&paused, &station(false, Some(30_000), false), 9_000), "went back while paused");
}
