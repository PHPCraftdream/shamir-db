use shamir_connect::common::envelope::ResponseEnvelope;
use shamir_query_types::subscription_wire::{decode_push, PushKind, SubscriptionPush};

use crate::numeric::native_wire::RawNative;

#[derive(Clone)]
pub(super) enum Frame {
    Reply { rid: u64, res: Vec<u8> },
    Push(SubscriptionPush),
}

pub(super) type NumericPush = SubscriptionPush;
pub(super) type Stash = Vec<(Vec<u8>, Frame)>;

pub(super) fn numeric_push_frame(push: &SubscriptionPush) -> Vec<u8> {
    rmp_serde::to_vec(&(3u8, push)).expect("encode numeric push role envelope")
}

fn classify(payload: &[u8]) -> Result<Frame, String> {
    if let Ok(response) = ResponseEnvelope::from_msgpack(payload) {
        return Ok(Frame::Reply {
            rid: u64::from(response.request_id.ok_or("response rid missing")?),
            res: response.res,
        });
    }
    let (role, body): (u8, serde_bytes::ByteBuf) =
        rmp_serde::from_slice(payload).map_err(|error| format!("push envelope decode: {error}"))?;
    if role != 3 {
        return Err(format!("unexpected envelope role {role}"));
    }
    let push = decode_push(&body).map_err(|error| format!("numeric push decode: {error}"))?;
    Ok(Frame::Push(push))
}

pub(super) fn next_frame(
    raw: &mut RawNative,
    stash: &mut Stash,
) -> Result<(Vec<u8>, Frame), String> {
    if !stash.is_empty() {
        return Ok(stash.remove(0));
    }
    let payload = raw.recv_frame()?;
    let frame = classify(&payload)?;
    Ok((payload, frame))
}

pub(super) fn next_reply(
    raw: &mut RawNative,
    stash: &mut Stash,
    rid: u32,
) -> Result<Vec<u8>, String> {
    loop {
        let (payload, frame) = next_frame(raw, stash)?;
        match frame {
            Frame::Reply { rid: got, res } if got == u64::from(rid) => return Ok(res),
            Frame::Reply { rid: got, .. } => {
                return Err(format!("reply rid {got}, expected {rid}"))
            }
            Frame::Push(_) => stash.push((payload, frame)),
        }
    }
}

pub(super) fn next_push(
    raw: &mut RawNative,
    stash: &mut Stash,
    sub: u64,
) -> Result<(Vec<u8>, NumericPush), String> {
    let (payload, frame) = next_frame(raw, stash)?;
    match frame {
        Frame::Push(push) if push.sub == sub => Ok((payload, push)),
        Frame::Push(push) => Err(format!(
            "push for sub {} (expected {sub}), kind {:?}",
            push.sub, push.kind
        )),
        Frame::Reply { rid, .. } => Err(format!("unexpected reply rid {rid} while awaiting push")),
    }
}

pub(super) fn assert_event_frame(
    payload: &[u8],
    push: &NumericPush,
    seq: u64,
    marker: &str,
    version: u64,
) {
    assert_eq!(push.kind, PushKind::Event);
    assert_eq!(push.seq, seq);
    assert_eq!(payload, numeric_push_frame(push));
    let data = push.data.as_deref().expect("event carries data");
    let decoded = shamir_query_types::subscription_wire::decode_subscription_data(data)
        .expect("typed event data");
    let shamir_query_types::subscription_wire::SubscriptionData::Records(record) = decoded else {
        panic!("expected record event");
    };
    assert_eq!(record.table, "items");
    assert_eq!(
        record.op,
        shamir_query_types::subscription_wire::SubscriptionDataOp::Put
    );
    assert_eq!(record.commit_version, version);
    assert_eq!(
        record
            .value
            .as_ref()
            .and_then(|value| value.get("marker"))
            .and_then(shamir_types::types::value::Value::as_str),
        Some(marker)
    );
}

pub(super) fn assert_numeric_reply(rid: u32, response: &[u8], frame: &[u8]) {
    let decoded = ResponseEnvelope::from_msgpack(frame).expect("numeric response envelope");
    assert_eq!(decoded.request_id, Some(rid));
    assert_eq!(decoded.res, response);
}

pub(super) fn assert_control_frame(frame: &[u8], push: &NumericPush, kind: &str) {
    let expected_kind = match kind {
        "ready" => PushKind::Ready,
        "closed" => PushKind::Closed,
        "slow_consumer" => PushKind::SlowConsumer,
        _ => panic!("unknown control kind {kind}"),
    };
    assert_eq!(push.kind, expected_kind);
    assert!(push.data.is_none(), "control push carries no data");
    assert_eq!(frame, numeric_push_frame(push));
}
