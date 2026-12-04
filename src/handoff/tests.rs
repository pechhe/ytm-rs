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
    let mut mac = Mac::with_store(device, store, &ctx);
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
