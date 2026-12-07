//! Hostile-input tests for `FtsRankedBackend::scan_token_with_values`
//! (task #2171, group E). The decoder reads bincode posting payloads
//! (`FtsPostingValue { tf, doc_len }`, fixed 8 bytes) back from the store,
//! so every stored byte is adversary-chosen through a damaged data dir.
//!
//! Seeds come ONLY from the crate's own producer path: `plan_insert` on a
//! deterministic record (`RecordId::from_ts_seq`), persisted through the
//! real `apply_index_ops` into `InMemoryStore`; the hostile bytes then
//! overwrite the exact key the producer emitted, and the public
//! `IndexBackend::lookup` path reaches the private scan decoder. No
//! hand-made bincode payloads, no guessed key bytes.
//!
//! Oracles: a typed `IndexError::Backend` refusal (variant, never Display)
//! or a documented `Ok`. For an 8-byte mutated payload the outcome is fully
//! determined by the two LE `u32`s the bytes parse to (the real wire
//! layout, verified by the control test): valid invariants -> `Ok` whose
//! row score equals the crate's own `bm25::term_score` over those values
//! (decode/re-encode stability), invalid -> `Backend` refusal. A nonempty
//! producer value always has len != 8 or a bad payload after any real
//! change, so a decode equal to the seed after a byte change is impossible
//! here; the trailing-byte leniency instead manifests as the length guard
//! refusing, asserted as its own case.
//!
//! Allocation bound derivation: `scan_token_with_values` reserves
//! `Vec::with_capacity(16)` postings (~16 * 24 B = 384 B) plus key/prefix
//! scratch; the bincode payload is fixed 8 B with NO input-driven
//! reservation; the rest is futures plumbing. 64 KiB leaves two orders of
//! margin and is derived, not guessed. The crate's single
//! `#[global_allocator]` counting allocator
//! (`src/tests/support/allocation_counter.rs`) counts requested bytes on
//! the measuring thread only; never a second allocator here.
//!
//! Watchdog: each case runs on its own worker thread with a 32 MiB stack
//! and a 2 s join timeout. A CPU loop that never awaits CANNOT be
//! preempted by it — an expiry just names the non-terminating case.

use bytes::Bytes;
use futures::executor::block_on;
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::Store;
use shamir_types::core::interner::{Interner, InternerKey, TouchInd};
use shamir_types::types::common::new_map_wc;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;
use smallvec::SmallVec;
use std::sync::mpsc;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use crate::backend::{FtsMode, IndexBackend, IndexError, IndexQuery, IndexResult};
use crate::bm25::{idf, term_score, Bm25Params, FtsPostingValue};
use crate::descriptor::IndexDescriptor;
use crate::kind::{IndexKind, TokenizerKind};
use crate::model::runtime::write_ops::IndexWriteOp;
use crate::tests::support::allocation_counter::Window;
use crate::tokenizer::token_identity;

/// Derived cap, see module doc.
const MAX_ALLOC_BYTES: usize = 64 * 1024;
const WATCHDOG: Duration = Duration::from_secs(2);
const WORKER_STACK: usize = 32 * 1024 * 1024;
const MUTANT_BYTES: [u8; 4] = [0x00, 0xff, 0x7f, 0x80];
const BASE_TS: i64 = 1_700_000_000_000_000;

fn intern(i: &Interner, s: &str) -> u64 {
    match i.touch_ind(s).unwrap() {
        TouchInd::Exists(k) | TouchInd::New(k) => k.id(),
    }
}

fn make_rec(interner: &Interner, body: &str) -> InnerValue {
    let mut m = new_map_wc(1);
    m.insert(
        InternerKey::new(intern(interner, "body")),
        InnerValue::Str(body.into()),
    );
    InnerValue::Map(m)
}

fn make_backend(
    interner: &Interner,
    store: Arc<dyn Store>,
) -> crate::fts_ranked_backend::FtsRankedBackend {
    let desc = IndexDescriptor::new(
        20,
        "body_fts_ranked",
        intern(interner, "body_fts_ranked"),
        SmallVec::new(),
        IndexKind::Fts {
            tokenizer: TokenizerKind::Whitespace,
            language: None,
        },
    );
    crate::fts_ranked_backend::FtsRankedBackend::new(desc, vec![intern(interner, "body")], store)
}

/// Parses the two LE u32 fields of a producer posting payload — the real
/// bincode wire layout of `FtsPostingValue`, asserted by the control test.
fn parse_payload(payload: &[u8]) -> (u32, u32) {
    (
        u32::from_le_bytes(payload[0..4].try_into().unwrap()),
        u32::from_le_bytes(payload[4..8].try_into().unwrap()),
    )
}

fn valid_posting(tf: u32, doc_len: u32) -> bool {
    tf != 0 && doc_len != 0 && tf <= doc_len
}

/// Producer + persist path: one doc "alpha beta alpha", fixed seed id.
/// Returns the exact `SetPosting` key/value bytes `plan_insert` emitted.
fn produce_seed() -> (Vec<u8>, Vec<u8>, RecordId) {
    let interner = Interner::new();
    let store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let backend = make_backend(&interner, Arc::clone(&store));
    let rid = RecordId::from_ts_seq(BASE_TS, 7);
    let ops = block_on(backend.plan_insert(rid, &make_rec(&interner, "alpha beta alpha")))
        .expect("plan_insert seed");
    let (key, value) = ops
        .iter()
        .find_map(|op| match op {
            IndexWriteOp::SetPosting { key, value, .. } => Some((key.to_vec(), value.to_vec())),
            _ => None,
        })
        .expect("plan_insert emitted a SetPosting");
    block_on(crate::apply_index_ops(&ops, &store, &backend)).expect("apply seed ops");
    (key, value, rid)
}

fn lookup_alpha(
    backend: &crate::fts_ranked_backend::FtsRankedBackend,
) -> Result<Vec<(RecordId, f32)>, IndexError> {
    let query = IndexQuery::Fts {
        tokens: vec![token_identity("alpha")],
        mode: FtsMode::OrAny,
        limit: None,
    };
    match block_on(backend.lookup(query))? {
        IndexResult::Ranked(rows) => Ok(rows),
        other => panic!("expected Ranked, got {other:?}"),
    }
}

fn hex_head(bytes: &[u8]) -> String {
    let end = bytes.len().min(128);
    let mut out = String::new();
    for b in &bytes[..end] {
        out.push_str(&format!("{b:02x}"));
    }
    if bytes.len() > end {
        out.push_str("...");
    }
    out
}

/// Runs one case on a watchdog worker thread; a panic or a 2 s expiry fails
/// the test with the case name. A never-awaiting CPU loop cannot be
/// preempted by this.
fn run_case(name: &str, case: impl FnOnce() + Send + 'static) {
    let (tx, rx) = mpsc::channel::<String>();
    let label = name.to_string();
    thread::Builder::new()
        .name(label.clone())
        .stack_size(WORKER_STACK)
        .spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(case));
            let _ = tx.send(match result {
                Ok(()) => String::new(),
                Err(_) => format!("case {label} panicked"),
            });
        })
        .expect("spawn watchdog worker");
    match rx.recv_timeout(WATCHDOG) {
        Ok(msg) if msg.is_empty() => {}
        Ok(msg) => panic!("{msg}"),
        Err(_) => panic!("case {name} did not terminate within {WATCHDOG:?}"),
    }
}

/// One hostile value case on a fresh store/backend: valid control on the
/// SAME instance, then the hostile value under the allocation window.
fn run_value_case(name: String, hostile: Vec<u8>, expect_refusal: Option<&'static str>) {
    let case_name = name.clone();
    run_case(&case_name, move || {
        let interner = Interner::new();
        let store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
        let backend = make_backend(&interner, Arc::clone(&store));
        let (key, seed, rid) = produce_seed();
        // Control on the same instance: the producer value decodes to the
        // seeded posting.
        {
            block_on(store.set(key.clone().into(), Bytes::from(seed.clone())))
                .expect("control set");
            let rows = lookup_alpha(&backend).expect("control lookup of seed");
            assert_eq!(rows.len(), 1, "case {name}: control rows");
            assert_eq!(rows[0].0, rid, "case {name}: control rid");
        }
        let window = Window::start();
        block_on(store.set(key.into(), Bytes::from(hostile.clone()))).expect("hostile set");
        let result = lookup_alpha(&backend);
        let used = window.finish();
        assert!(
            used <= MAX_ALLOC_BYTES,
            "case {name}: allocated {used} B, input {}",
            hex_head(&hostile)
        );
        let (tf, doc_len) = if hostile.len() == 8 {
            parse_payload(&hostile)
        } else {
            (0, 0)
        };
        match (result, valid_posting(tf, doc_len)) {
            (Err(IndexError::Backend(_)), false) => {}
            (Err(IndexError::Backend(e)), true) => panic!(
                "case {name}: refused a valid payload ({tf}, {doc_len}): {e}, input {}",
                hex_head(&hostile)
            ),
            (Err(e), _) => panic!(
                "case {name}: non-Backend error {e}, input {}",
                hex_head(&hostile)
            ),
            (Ok(rows), true) => {
                let params = Bm25Params::default();
                let expected = term_score(&params, tf, doc_len, 3.0, idf(1, 1)) as f32;
                assert_eq!(
                    rows.len(),
                    1,
                    "case {name}: stable decode must surface the posting, input {}",
                    hex_head(&hostile)
                );
                assert_eq!(
                    rows[0].0,
                    rid,
                    "case {name}: rid, input {}",
                    hex_head(&hostile)
                );
                assert_eq!(
                    rows[0].1,
                    expected,
                    "case {name}: decoded value not stable under re-encode, input {}",
                    hex_head(&hostile)
                );
            }
            (Ok(rows), false) => panic!(
                "case {name}: accepted an invalid payload ({tf}, {doc_len}) as {rows:?}, \
                 expected {expect_refusal:?} refusal, input {}",
                hex_head(&hostile)
            ),
        }
    });
}

/// GREEN control: the producer seed is accepted, its wire layout parses to
/// the seeded `(tf=2, doc_len=3)` and re-encodes to the identical bytes
/// (bincode u32 is canonical fixed 4-byte LE), and the public lookup path
/// surfaces the seeded record with the crate's own BM25 score. Also the
/// refusal-state oracle: nothing observable advanced on a refused lookup.
#[test]
fn seed_control_accepted_layout_canonical_and_score_stable() {
    run_case(
        "seed_control_accepted_layout_canonical_and_score_stable",
        || {
            let interner = Interner::new();
            let store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
            let backend = make_backend(&interner, Arc::clone(&store));
            let (key, seed, rid) = produce_seed();
            assert_eq!(seed.len(), 8, "producer value must be the 8-byte payload");
            let (tf, doc_len) = parse_payload(&seed);
            assert_eq!(
                (tf, doc_len),
                (2, 3),
                "producer layout must be (tf, doc_len) LE u32s"
            );
            let re = bincode::serialize(&FtsPostingValue { tf, doc_len }).expect("re-encode");
            assert_eq!(re, seed, "producer encoding must be canonical");
            let rows = lookup_alpha(&backend).expect("seed lookup");
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].0, rid);
            let expected = term_score(&Bm25Params::default(), 2, 3, 3.0, idf(1, 1)) as f32;
            assert_eq!(rows[0].1, expected);
            let before = backend.doc_count();
            // Refused lookup must not advance observable state.
            block_on(store.set(key.into(), Bytes::new())).expect("empty value set");
            assert!(lookup_alpha(&backend).is_err());
            assert_eq!(backend.doc_count(), before, "refusal leaked state");
            assert_eq!(backend.sum_doc_len(), 3, "refusal leaked state");
        },
    );
}

/// Every proper prefix of the real producer value, including the EMPTY
/// value: each hits the length guard and is refused as `Backend`.
#[test]
fn every_prefix_refused_as_backend() {
    let (_key, seed, _rid) = produce_seed();
    for len in 0..seed.len() {
        let name = format!("prefix len {len} refused");
        let prefix = seed[..len].to_vec();
        run_value_case(name, prefix, Some("length guard"));
    }
}

/// Single-byte replacement by 00, ff, 7f, 80 at every offset of the real
/// producer payload. No-op replacements are skipped. Oracle: valid parsed
/// invariants -> stable `Ok`, invalid -> `Backend` refusal.
#[test]
fn single_byte_replacements_refuse_or_stable() {
    let (_key, seed, _rid) = produce_seed();
    for offset in 0..seed.len() {
        for byte in MUTANT_BYTES {
            if seed[offset] == byte {
                continue;
            }
            let mut hostile = seed.clone();
            hostile[offset] = byte;
            let name = format!("replace offset {offset} with {byte:#04x}");
            run_value_case(name, hostile, Some("invariant refusal"));
        }
    }
}

/// Trailing bytes appended to the real producer value: the length guard
/// (documented leniency of this format is refusal, not prefix tolerance)
/// rejects every such value as `Backend`.
#[test]
fn trailing_bytes_refused_as_backend() {
    let (_key, seed, _rid) = produce_seed();
    let mut one = seed.clone();
    one.push(0x00);
    run_value_case(
        "trailing one zero byte refused".to_string(),
        one,
        Some("length guard"),
    );
    let mut eight = seed.clone();
    eight.extend_from_slice(&[0u8; 8]);
    run_value_case(
        "trailing eight zero bytes refused".to_string(),
        eight,
        Some("length guard"),
    );
    let mut ffs = seed.clone();
    ffs.extend_from_slice(&[0xffu8; 8]);
    run_value_case(
        "trailing eight ff bytes refused".to_string(),
        ffs,
        Some("length guard"),
    );
}

/// GREEN: a 300-byte token stored by the real producer is retrievable over
/// the real public query path (`tokenize_query` yields the digest identity
/// as the scan's canonical input), with the seeded tf/doc_len.
#[test]
fn long_token_digest_query_returns_seed_posting() {
    run_case("long_token_digest_query_returns_seed_posting", || {
        let interner = Interner::new();
        let store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
        let backend = make_backend(&interner, Arc::clone(&store));
        let rid = RecordId::from_ts_seq(BASE_TS, 9);
        let long = "z".repeat(300);
        let ops = block_on(backend.plan_insert(rid, &make_rec(&interner, &long)))
            .expect("plan_insert long token");
        block_on(crate::apply_index_ops(&ops, &store, &backend)).expect("apply long ops");
        let query = IndexQuery::Fts {
            tokens: vec![token_identity(&long)],
            mode: FtsMode::OrAny,
            limit: None,
        };
        let rows = match block_on(backend.lookup(query)).expect("digest query lookup") {
            IndexResult::Ranked(rows) => rows,
            other => panic!("expected Ranked, got {other:?}"),
        };
        assert_eq!(rows.len(), 1, "digest query must reach the long posting");
        assert_eq!(rows[0].0, rid);
        let expected = term_score(&Bm25Params::default(), 1, 1, 1.0, idf(1, 1)) as f32;
        assert_eq!(rows[0].1, expected);
    });
}

/// RED ORACLE (suspected production defect, kept red on purpose).
/// `scan_token_with_values` (`src/backends/fts_ranked_backend.rs:198-201`)
/// only accepts digest-form postings whose value tail equals the scan's
/// canonical input, but the producer (`plan_insert`,
/// `src/backends/fts_ranked_backend.rs:276-278`) appends the 33-byte
/// DIGEST identity as the tail, never the canonical token — and a raw
/// canonical token longer than `INLINE_MAX` is never equal to it. Through
/// the real producer + persist path a long-token posting therefore exists
/// in the store but is silently SKIPPED (typed nothing) on a raw canonical
/// query: `lookup` returns an empty `Ranked` instead of the stored posting.
/// Desired oracle: the posting is retrievable (non-empty row for the seed
/// rid). Today this test fails with "silently skipped", which is the
/// evidence; it goes GREEN if the tail contract is made consistent.
#[test]
fn long_token_raw_canonical_query_returns_seed_posting() {
    run_case(
        "long_token_raw_canonical_query_returns_seed_posting",
        || {
            let interner = Interner::new();
            let store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
            let backend = make_backend(&interner, Arc::clone(&store));
            let rid = RecordId::from_ts_seq(BASE_TS, 9);
            let long = "z".repeat(300);
            let ops = block_on(backend.plan_insert(rid, &make_rec(&interner, &long)))
                .expect("plan_insert long token");
            block_on(crate::apply_index_ops(&ops, &store, &backend)).expect("apply long ops");
            let query = IndexQuery::Fts {
                tokens: vec![long.into_bytes()],
                mode: FtsMode::OrAny,
                limit: None,
            };
            let rows = match block_on(backend.lookup(query)).expect("raw canonical lookup") {
                IndexResult::Ranked(rows) => rows,
                other => panic!("expected Ranked, got {other:?}"),
            };
            assert!(
                rows.iter().any(|(r, _)| *r == rid),
                "long-token posting persisted by plan_insert is silently skipped by \
             scan_token_with_values (fts_ranked_backend.rs:199) — found rows {rows:?}"
            );
        },
    );
}
