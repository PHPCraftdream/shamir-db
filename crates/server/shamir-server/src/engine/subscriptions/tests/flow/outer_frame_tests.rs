//! Byte oracles for the single outer frame encoder (`encode_outer_frame`)
//! across all five kinds, both codecs: numeric frames must equal the frozen
//! `SubscriptionPush` vectors (report 451 §1), named frames must stay
//! byte-identical to the historical named envelope, and repeated encodes of
//! the same frame must be identical (the retry path re-pushes one `Vec`).

use shamir_connect::common::push_envelope::{PushEnvelope, PushKind};
use shamir_query_types::subscription_wire::{decode_push, PushKind as WirePushKind};
use shamir_query_types::wire::preflight::BodyCodec;

use crate::subscriptions::push::encode_outer_frame;

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[test]
fn numeric_event_matches_frozen_vector() {
    let frame = encode_outer_frame(
        PushKind::Event,
        1,
        2,
        Some(&[1, 2, 3]),
        None,
        BodyCodec::Numeric,
    )
    .expect("numeric event encode");
    assert_eq!(hex(&frame), "8400000101020203c403010203");
    let push = decode_push(&frame).unwrap();
    assert_eq!(push.kind, WirePushKind::Event);
    assert_eq!(push.sub, 1);
    assert_eq!(push.seq, 2);
    assert_eq!(push.data.as_deref(), Some(&[1u8, 2, 3][..]));
    assert_eq!(push.gap_at, None);
}

#[test]
fn numeric_gap_and_controls_match_frozen_vectors() {
    let gap_at = encode_outer_frame(PushKind::Gap, 1, 100, None, Some(50), BodyCodec::Numeric)
        .expect("numeric gap encode");
    assert_eq!(hex(&gap_at), "840001010102640432");
    let gap_unknown = encode_outer_frame(PushKind::Gap, 1, 100, None, None, BodyCodec::Numeric)
        .expect("numeric gap encode");
    assert_eq!(hex(&gap_unknown), "83000101010264");
    for (kind, expected) in [
        (PushKind::SlowConsumer, "83000201010202"),
        (PushKind::Ready, "83000301010202"),
        (PushKind::Closed, "83000401010202"),
    ] {
        let frame = encode_outer_frame(kind.clone(), 1, 2, None, None, BodyCodec::Numeric)
            .expect("numeric control encode");
        assert_eq!(hex(&frame), expected, "{kind:?}");
        let push = decode_push(&frame).unwrap();
        assert_eq!(push.data, None);
        assert_eq!(push.gap_at, None);
    }
}

#[test]
fn named_frames_stay_byte_identical_to_the_named_envelope() {
    for (kind, data, gap_at) in [
        (PushKind::Event, Some(b"data".as_slice()), None),
        (PushKind::Gap, None, Some(19)),
        (PushKind::Gap, None, None),
        (PushKind::SlowConsumer, None, None),
        (PushKind::Ready, None, None),
        (PushKind::Closed, None, None),
    ] {
        let frame = encode_outer_frame(kind.clone(), 1, 2, data, gap_at, BodyCodec::Named)
            .expect("named frame encode");
        let envelope = PushEnvelope {
            push: kind.clone(),
            sub: 1,
            seq: 2,
            data: data.map(<[u8]>::to_vec),
            gap_at,
        };
        assert_eq!(
            frame,
            rmp_serde::to_vec_named(&envelope).expect("named envelope"),
            "named twin of {kind:?} drifted"
        );
    }
}

#[test]
fn repeated_encodes_of_one_frame_are_identical() {
    let first = encode_outer_frame(
        PushKind::Event,
        7,
        3,
        Some(&[9, 8]),
        None,
        BodyCodec::Numeric,
    )
    .expect("numeric event encode");
    let second = encode_outer_frame(
        PushKind::Event,
        7,
        3,
        Some(&[9, 8]),
        None,
        BodyCodec::Numeric,
    )
    .expect("numeric event encode");
    assert_eq!(first, second, "accepted-retry bytes must be identical");
    assert_eq!(
        encode_outer_frame(PushKind::Closed, 7, 3, None, None, BodyCodec::Named)
            .expect("named control encode"),
        encode_outer_frame(PushKind::Closed, 7, 3, None, None, BodyCodec::Named)
            .expect("named control encode")
    );
}
