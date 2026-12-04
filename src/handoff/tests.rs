use super::*;
use ytm_core::handoff::{CodeJoiner, Command};

fn paired() -> (FrameCodec, FrameCodec) {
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
    (
        FrameCodec::new(&mac, &pair_mac.pairing.unwrap(), pair_mac.initial_checkpoint.unwrap()).unwrap(),
        FrameCodec::new(&phone, &pair_phone.pairing.unwrap(), pair_phone.initial_checkpoint.unwrap()).unwrap(),
    )
}

#[test]
fn checkpoint_commit_precedes_wire_and_dispatch() {
    let (mut mac, mut phone) = paired();
    let original = mac.checkpoint();
    let mut persisted = None;
    let msg = Message::Command(Command::Pause);
    let outbound = committed(
        &mut mac,
        |codec| codec.seal(msg.clone(), 100),
        |checkpoint| {
            persisted = Some(checkpoint);
            Ok(())
        },
    )
    .unwrap()
    .unwrap();
    assert_eq!(persisted, Some(mac.checkpoint()));
    assert_ne!(persisted, Some(original));
    let fail = |_| anyhow::bail!("fixture storage failure");
    assert!(committed(&mut mac, |codec| codec.seal(msg.clone(), 100), fail).is_err());
    assert!(committed(&mut phone, |codec| codec.open(&outbound, 100), fail).is_err());
    let duplicate = committed(&mut phone, |codec| codec.open(&outbound, 100), |_| panic!("replay must not write")).unwrap();
    assert!(duplicate.is_none());
}

#[test]
fn authenticated_frame_over_two_links_commits_only_once() {
    let (mut mac, mut phone) = paired();
    let message = Message::Command(Command::SeekTo(5_000));
    let bytes = phone.seal(message.clone(), 500).unwrap();
    let mut writes = 0;
    let mut write = |_| {
        writes += 1;
        Ok(())
    };
    let accepted = committed(&mut mac, |codec| codec.open(&bytes, 500), &mut write).unwrap();
    let duplicate = committed(&mut mac, |codec| codec.open(&bytes, 501), &mut write).unwrap();
    assert_eq!(accepted, Some(message));
    assert_eq!(duplicate, None);
    assert_eq!(writes, 1);
}
