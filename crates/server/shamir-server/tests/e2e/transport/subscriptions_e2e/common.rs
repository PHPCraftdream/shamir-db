//! Shared fixtures for the subscriptions e2e tests: push capture, sessions,
//! in-memory dbs, request codecs and push-frame helpers.

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};
use tokio::time::timeout;

use shamir_connect::common::types::{BindingMode, TransportKind};
use shamir_connect::server::conn_services::{ConnectionServices, PushRejected, PushSink};
use shamir_connect::server::session::{Session, SessionPermissions};
use shamir_query_types::subscription_wire::{decode_push, PushKind, SubscriptionPush};

use shamir_db::engine::repo::{BoxRepoFactory, RepoConfig};
use shamir_db::engine::table::TableConfig;
use shamir_db::ShamirDb;

use shamir_query_types::batch::{BatchOp, BatchRequest};
use shamir_query_types::subscription_wire::{CheckedGrant, ExpectedGrant, GrantSlot};
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_server::db_handler::{DbRequest, DbResponse};
use shamir_server::subscriptions::SubscriptionRegistry;

// ---------- capture-push: drains frames into an mpsc channel ----------

struct CapturePush {
    tx: UnboundedSender<Vec<u8>>,
}

impl PushSink for CapturePush {
    fn try_push(&self, frame: Vec<u8>) -> Result<(), PushRejected> {
        // If the receiver is dropped the test is over — ignore.
        let _ = self.tx.send(frame);
        Ok(())
    }
}

pub(crate) fn capture() -> (Arc<dyn PushSink>, UnboundedReceiver<Vec<u8>>) {
    let (tx, rx) = unbounded_channel();
    (Arc::new(CapturePush { tx }), rx)
}

// ---------- session / db fixtures ----------

pub(crate) fn user_session() -> Session {
    let mut s = Session::new(
        [0xAB; 16],
        "alice".into(),
        SessionPermissions::from_roles(vec!["read_write".into()]),
        TransportKind::Tcp,
        BindingMode::TlsExporter,
        [0u8; 32],
        1_000_000,
    );
    s.session_id = [0x11; 32];
    s
}

pub(crate) async fn make_db_one_repo(db: &str, repo: &str, table: &str) -> Arc<ShamirDb> {
    let shamir = ShamirDb::init_memory().await.expect("init shamir");
    shamir.create_db(db).await.expect("create_db");
    let cfg = RepoConfig::new(repo, BoxRepoFactory::in_memory()).add_table(TableConfig::new(table));
    shamir.add_repo(db, cfg).await.expect("add repo");
    // G.4c: new objects default to enforced (0o700, System). These tests run
    // subscribe/insert ops as a non-superuser user session (Actor::User), so
    // open the db + repo + table so the user can traverse and read/write.
    // The tests are about subscription semantics, not access control.
    let open = shamir_types::access::ResourceMeta::open();
    shamir
        .set_resource_meta(&shamir_types::access::ResourcePath::database(db), &open)
        .await
        .unwrap();
    shamir
        .set_resource_meta(&shamir_types::access::ResourcePath::store(db, repo), &open)
        .await
        .unwrap();
    shamir
        .set_resource_meta(
            &shamir_types::access::ResourcePath::table(db, repo, table),
            &open,
        )
        .await
        .unwrap();
    Arc::new(shamir)
}

pub(crate) async fn make_db_two_repos(
    db: &str,
    repo_a: &str,
    table_a: &str,
    repo_b: &str,
    table_b: &str,
) -> Arc<ShamirDb> {
    let shamir = ShamirDb::init_memory().await.expect("init shamir");
    shamir.create_db(db).await.expect("create_db");
    let cfg_a =
        RepoConfig::new(repo_a, BoxRepoFactory::in_memory()).add_table(TableConfig::new(table_a));
    shamir.add_repo(db, cfg_a).await.expect("add repo a");
    let cfg_b =
        RepoConfig::new(repo_b, BoxRepoFactory::in_memory()).add_table(TableConfig::new(table_b));
    shamir.add_repo(db, cfg_b).await.expect("add repo b");
    // G.4c: open the db + both repos + both tables so the non-superuser user
    // session can traverse them (these tests are about subscription semantics).
    let open = shamir_types::access::ResourceMeta::open();
    shamir
        .set_resource_meta(&shamir_types::access::ResourcePath::database(db), &open)
        .await
        .unwrap();
    shamir
        .set_resource_meta(
            &shamir_types::access::ResourcePath::store(db, repo_a),
            &open,
        )
        .await
        .unwrap();
    shamir
        .set_resource_meta(
            &shamir_types::access::ResourcePath::store(db, repo_b),
            &open,
        )
        .await
        .unwrap();
    shamir
        .set_resource_meta(
            &shamir_types::access::ResourcePath::table(db, repo_a, table_a),
            &open,
        )
        .await
        .unwrap();
    shamir
        .set_resource_meta(
            &shamir_types::access::ResourcePath::table(db, repo_b, table_b),
            &open,
        )
        .await
        .unwrap();
    Arc::new(shamir)
}

// ---------- request encoding helpers ----------

pub(crate) fn encode(req: &DbRequest) -> Vec<u8> {
    wire_encode(req).expect("encode req")
}
pub(crate) fn decode(request: &DbRequest, bytes: &[u8]) -> DbResponse {
    let expected = expected_grant_slots(request);
    let decoded = splice_checked_grants(bytes, &expected);
    wire_decode(&decoded).expect("decode response")
}

fn expected_grant_slots(request: &DbRequest) -> Vec<(String, ExpectedGrant)> {
    let batch = match request {
        DbRequest::Execute { batch, .. } | DbRequest::TxExecute { batch, .. } => batch,
        _ => return Vec::new(),
    };
    batch
        .queries
        .iter()
        .filter_map(|(alias, entry)| {
            if !entry.return_result {
                return None;
            }
            let expected = match &entry.op {
                BatchOp::Subscribe(op) => ExpectedGrant::Subscribe {
                    sources_count: op.subscribe.len() as u64,
                },
                BatchOp::Unsubscribe(op) => ExpectedGrant::Unsubscribe {
                    sub_id: op.unsubscribe,
                },
                _ => return None,
            };
            Some((alias.clone(), expected))
        })
        .collect()
}

fn splice_checked_grants(bytes: &[u8], expected: &[(String, ExpectedGrant)]) -> Vec<u8> {
    if expected.is_empty() || classify_root(bytes) != RootClass::NumericMap {
        return bytes.to_vec();
    }
    let Some(results) = batch_results_span(bytes) else {
        return bytes.to_vec();
    };
    let mut replacements = Vec::new();
    for (alias, expected) in expected {
        let Some(query_result) = map_member(results, MemberKey::Str(alias)).ok().flatten() else {
            continue;
        };
        let Some(value) = map_member(query_result, MemberKey::Id(QUERY_VALUE_ID))
            .ok()
            .flatten()
        else {
            continue;
        };
        let grant = GrantSlot::new(alias, value, expected.clone())
            .read()
            .unwrap_or_else(|error| panic!("invalid grant for alias {alias:?}: {error}"));
        let projection = match grant {
            CheckedGrant::Subscribe(grant) => grant.to_named_value(),
            CheckedGrant::Unsubscribe(grant) => grant.to_named_value(),
        };
        let start = value.as_ptr() as usize - bytes.as_ptr() as usize;
        let len = skip_value(value, 1).expect("checked grant value span");
        let projection =
            rmp_serde::to_vec_named(&projection).expect("encode named grant projection");
        replacements.push((start, len, projection));
    }
    replacements.sort_by_key(|(start, _, _)| std::cmp::Reverse(*start));
    let mut decoded = bytes.to_vec();
    for (start, len, replacement) in replacements {
        decoded.splice(start..start + len, replacement);
    }
    decoded
}

const BATCH_ROOT_ID: u64 = 3;
const TX_BATCH_ROOT_ID: u64 = 16;
const BATCH_RESULTS_ID: u64 = 1;
const QUERY_VALUE_ID: u64 = 4;

fn batch_results_span(body: &[u8]) -> Option<&[u8]> {
    for root_id in [BATCH_ROOT_ID, TX_BATCH_ROOT_ID] {
        let Some(payload) = map_member(body, MemberKey::Id(root_id)).ok().flatten() else {
            continue;
        };
        let batch_response = map_member(payload, MemberKey::Id(0))
            .ok()
            .flatten()
            .unwrap_or(payload);
        if let Some(results) = map_member(batch_response, MemberKey::Id(BATCH_RESULTS_ID))
            .ok()
            .flatten()
        {
            return Some(results);
        }
    }
    None
}

fn classify_root(bytes: &[u8]) -> RootClass {
    let count_len = match bytes.first() {
        Some(0x80..=0x8f) => 1,
        Some(0xde) => 3,
        Some(0xdf) => 5,
        _ => return RootClass::NotNumericMap,
    };
    match bytes.get(count_len) {
        Some(0x00..=0x7f | 0xcc..=0xcf) => RootClass::NumericMap,
        _ => RootClass::NotNumericMap,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RootClass {
    NumericMap,
    NotNumericMap,
}

#[derive(Clone, Copy)]
enum MemberKey<'a> {
    Str(&'a str),
    Id(u64),
}

fn map_member<'a>(map: &'a [u8], wanted: MemberKey<'_>) -> Option<&'a [u8]> {
    let mut offset = match map.first()? {
        0x80..=0x8f => 1,
        0xde => 3,
        0xdf => 5,
        _ => return None,
    };
    let count = match map[0] {
        0x80..=0x8f => usize::from(map[0] & 0x0f),
        0xde => usize::from(u16::from_be_bytes([*map.get(1)?, *map.get(2)?])),
        0xdf => usize::try_from(u32::from_be_bytes([
            *map.get(1)?,
            *map.get(2)?,
            *map.get(3)?,
            *map.get(4)?,
        ]))
        .ok()?,
        _ => return None,
    };
    for _ in 0..count {
        let key_len = skip_value(&map[offset..], 1).ok()?;
        let key = &map[offset..offset + key_len];
        offset += key_len;
        let value_len = skip_value(&map[offset..], 1).ok()?;
        let value = &map[offset..offset + value_len];
        if key_matches(key, wanted) {
            return Some(value);
        }
        offset += value_len;
    }
    None
}

fn key_matches(key: &[u8], wanted: MemberKey<'_>) -> bool {
    match wanted {
        MemberKey::Str(wanted) => string_key(key).is_some_and(|key| key == wanted.as_bytes()),
        MemberKey::Id(wanted) => uint_key(key) == Some(wanted),
    }
}

fn string_key(key: &[u8]) -> Option<&[u8]> {
    match *key.first()? {
        0xa0..=0xbf => key.get(1..1 + usize::from(key[0] & 0x1f)),
        0xd9 => key.get(2..2 + usize::from(*key.get(1)?)),
        0xda => {
            let len = usize::from(u16::from_be_bytes([*key.get(1)?, *key.get(2)?]));
            key.get(3..3 + len)
        }
        0xdb => {
            let len = usize::try_from(u32::from_be_bytes([
                *key.get(1)?,
                *key.get(2)?,
                *key.get(3)?,
                *key.get(4)?,
            ]))
            .ok()?;
            key.get(5..5 + len)
        }
        _ => None,
    }
}

fn uint_key(key: &[u8]) -> Option<u64> {
    match *key.first()? {
        0x00..=0x7f => Some(u64::from(key[0])),
        0xcc => Some(u64::from(*key.get(1)?)),
        0xcd => Some(u64::from(u16::from_be_bytes([*key.get(1)?, *key.get(2)?]))),
        0xce => Some(u64::from(u32::from_be_bytes([
            *key.get(1)?,
            *key.get(2)?,
            *key.get(3)?,
            *key.get(4)?,
        ]))),
        0xcf => Some(u64::from_be_bytes([
            *key.get(1)?,
            *key.get(2)?,
            *key.get(3)?,
            *key.get(4)?,
            *key.get(5)?,
            *key.get(6)?,
            *key.get(7)?,
            *key.get(8)?,
        ])),
        _ => None,
    }
}

fn skip_value(data: &[u8], level: usize) -> Result<usize, ()> {
    if level > 256 {
        return Err(());
    }
    let marker = *data.first().ok_or(())?;
    let sized = |head: usize, width: usize| -> Result<usize, ()> {
        let len = data
            .get(head..head + width)
            .ok_or(())?
            .iter()
            .fold(0usize, |value, byte| (value << 8) | usize::from(*byte));
        head.checked_add(width)
            .and_then(|n| n.checked_add(len))
            .filter(|&n| n <= data.len())
            .ok_or(())
    };
    match marker {
        0x00..=0x7f | 0xe0..=0xff | 0xc0 | 0xc2..=0xc3 => Ok(1),
        0xcc | 0xd0 => data.get(1).map(|_| 2).ok_or(()),
        0xcd | 0xd1 => data.get(2).map(|_| 3).ok_or(()),
        0xce | 0xd2 => data.get(4).map(|_| 5).ok_or(()),
        0xcf | 0xd3 => data.get(8).map(|_| 9).ok_or(()),
        0xc4 | 0xd9 => sized(1, 1),
        0xc5 | 0xda => sized(1, 2),
        0xc6 | 0xdb => sized(1, 4),
        0xa0..=0xbf => data
            .get(usize::from(marker & 0x1f))
            .map(|_| usize::from(marker & 0x1f) + 1)
            .ok_or(()),
        0xd4..=0xd8 => {
            let len = (1usize << (marker - 0xd4)) + 2;
            (data.len() >= len).then_some(len).ok_or(())
        }
        0xc7 => sized(2, 1),
        0xc8 => sized(2, 2),
        0xc9 => sized(2, 4),
        0xca => data.get(4).map(|_| 5).ok_or(()),
        0xcb => data.get(8).map(|_| 9).ok_or(()),
        0x90..=0x9f | 0x80..=0x8f | 0xdc..=0xdf => {
            let (head, count) = match marker {
                0x90..=0x9f => (1, usize::from(marker & 0x0f)),
                0x80..=0x8f => (1, usize::from(marker & 0x0f) * 2),
                0xdc => (
                    3,
                    usize::from(u16::from_be_bytes([
                        *data.get(1).ok_or(())?,
                        *data.get(2).ok_or(())?,
                    ])),
                ),
                0xdd => (
                    5,
                    usize::try_from(u32::from_be_bytes([
                        *data.get(1).ok_or(())?,
                        *data.get(2).ok_or(())?,
                        *data.get(3).ok_or(())?,
                        *data.get(4).ok_or(())?,
                    ]))
                    .map_err(|_| ())?,
                ),
                0xde => (
                    3,
                    usize::from(u16::from_be_bytes([
                        *data.get(1).ok_or(())?,
                        *data.get(2).ok_or(())?,
                    ])) * 2,
                ),
                _ => (
                    5,
                    usize::try_from(u32::from_be_bytes([
                        *data.get(1).ok_or(())?,
                        *data.get(2).ok_or(())?,
                        *data.get(3).ok_or(())?,
                        *data.get(4).ok_or(())?,
                    ]))
                    .map_err(|_| ())?
                        * 2,
                ),
            };
            let mut offset = head;
            for _ in 0..count {
                offset += skip_value(data.get(offset..).ok_or(())?, level + 1)?;
            }
            Ok(offset)
        }
        _ => Err(()),
    }
}
pub(crate) fn execute_built(db: &str, batch: BatchRequest) -> DbRequest {
    DbRequest::Execute {
        query_version: shamir_server::version::CURRENT_QUERY_LANG_VERSION,
        db: db.to_string(),
        batch,
    }
}

pub(crate) fn conn_with(
    push: Arc<dyn PushSink>,
    registry: Arc<SubscriptionRegistry>,
) -> ConnectionServices {
    ConnectionServices {
        conn_id: 1,
        push: Some(push),
        extensions: Some(registry as Arc<dyn std::any::Any + Send + Sync>),
    }
}

/// Decode a `BatchResponse` from a successful `DbResponse::Batch` or panic.
pub(crate) fn unwrap_batch(resp: DbResponse) -> shamir_query_types::batch::BatchResponse {
    match resp {
        DbResponse::Batch { response } => response,
        other => panic!("expected DbResponse::Batch, got {:?}", other),
    }
}

/// Pull the `sub` id the server injected into `results[alias].value.sub`.
pub(crate) fn sub_id_of(resp: &shamir_query_types::batch::BatchResponse, alias: &str) -> u64 {
    use shamir_types::types::value::QueryValue;
    let qr = resp
        .results
        .get(alias)
        .unwrap_or_else(|| panic!("missing result for alias {alias}"));
    let v = qr.value.as_ref().expect("subscribe result has no `value`");
    match v {
        QueryValue::Map(m) => match m.get("sub") {
            Some(QueryValue::Int(id)) => *id as u64,
            other => panic!("subscribe result `sub` is not Int: {:?}", other),
        },
        other => panic!("subscribe result value is not Map: {:?}", other),
    }
}

/// Wait up to `dur` for a single push frame.
pub(crate) async fn next_push(
    rx: &mut UnboundedReceiver<Vec<u8>>,
    dur: Duration,
) -> Option<SubscriptionPush> {
    let frame = timeout(dur, rx.recv()).await.ok().flatten()?;
    Some(decode_push(&frame).expect("decode push envelope"))
}

/// Wait for the first `Event` frame for `sub_id`, draining other kinds
/// (`Ready`, `Gap`, `Closed`, `SlowConsumer`) up to `dur` total.
pub(crate) async fn next_event_for(
    rx: &mut UnboundedReceiver<Vec<u8>>,
    sub_id: u64,
    dur: Duration,
) -> Option<SubscriptionPush> {
    let deadline = tokio::time::Instant::now() + dur;
    loop {
        let now = tokio::time::Instant::now();
        if now >= deadline {
            return None;
        }
        let remaining = deadline - now;
        let env = next_push(rx, remaining).await?;
        if env.sub == sub_id && env.kind == PushKind::Event {
            return Some(env);
        }
        // Otherwise keep draining.
    }
}

/// Bridge tasks subscribe to the changefeed asynchronously after the
/// subscribe response is sent. Give them a moment to attach before the
/// next write batch fires events.
pub(crate) async fn settle() {
    tokio::time::sleep(Duration::from_millis(80)).await;
}
