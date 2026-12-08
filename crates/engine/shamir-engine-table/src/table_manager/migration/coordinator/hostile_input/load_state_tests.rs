//! Hostile reopen tests for `MigrationCoordinator::load_state`
//! (inventory row I:263, task #2191 lane 5).
//!
//! Consumer: `crates/engine/shamir-engine-table/src/table_manager/migration/
//! coordinator.rs:264` `load_state` (pub; called with the real writer's
//! stored bytes under the real state key). Producer: `bincode::serialize`
//! of a `MigrationState` — the exact encoder `persist_state` uses
//! (coordinator.rs:251-258); the key comes from the private `state_key`
//! (child module, visibility NOT widened). Oracle: a damaged persisted
//! migration state must end in the typed `DbError::Codec` refusal and must
//! NOT replace the last good state — the untouched bytes in the store still
//! decode to the original value after every refusal, and a sibling record
//! is preserved.

use bytes::Bytes;
use shamir_storage::error::DbError;
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::Store;
use std::sync::Arc;

use super::prng::{hex_head, Xorshift};
use super::watchdog::run_case;
// `MigrationCoordinator` is a pub struct on the production module; this
// module is its grandchild, so the crate path is used (no widening).
use crate::table_manager::migration::coordinator::MigrationCoordinator;
use crate::table_manager::migration::coordinator::MigrationState;

async fn load_state(store: &Arc<dyn Store>, id: &str) -> Result<Option<MigrationState>, DbError> {
    MigrationCoordinator::load_state(store, id).await
}

fn state_key(id: &str) -> shamir_storage::types::RecordKey {
    MigrationCoordinator::state_key(id)
}

fn fail(case: &str, input: &[u8], why: &str) -> ! {
    panic!(
        "case '{case}': {why}; len={}; hex(head)={}",
        input.len(),
        hex_head(input)
    )
}

fn seed_state() -> MigrationState {
    MigrationState::new(
        "hostile-coord".into(),
        "t1".into(),
        "src".into(),
        "dst".into(),
        "memory".into(),
        None,
    )
}

fn seed_bytes() -> Vec<u8> {
    bincode::serialize(&seed_state()).expect("producer bincode::serialize")
}

/// The expected seed VALUE is DERIVED FROM THE EXACT CAPTURED PRODUCER
/// BYTES passed by the caller, decoded with the production decoder's own
/// codec - never from a fresh `MigrationState::new`: `new` stamps
/// `started_at_ns` from the wall clock (coordinator.rs:65), so two calls
/// never compare equal.
fn seed_value_from(captured_seed_bytes: &[u8]) -> MigrationState {
    bincode::deserialize(captured_seed_bytes).expect("captured seed bytes must decode")
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("current-thread runtime")
}

fn codec_error(error: DbError) -> Result<(), String> {
    match error {
        DbError::Codec(_) => Ok(()),
        other => Err(format!("wrong error variant {other}")),
    }
}

/// Full-field state equality (no Eq derive on MigrationState): every pub
/// field, not just the id.
fn states_equal(a: &MigrationState, b: &MigrationState) -> bool {
    a.id == b.id
        && a.phase == b.phase
        && a.table_name == b.table_name
        && a.src_repo == b.src_repo
        && a.dst_repo == b.dst_repo
        && a.dst_engine == b.dst_engine
        && a.dst_path == b.dst_path
        && a.snapshot_lsn == b.snapshot_lsn
        && a.last_lsn_applied == b.last_lsn_applied
        && a.started_at_ns == b.started_at_ns
        && a.records_copied == b.records_copied
}

/// Accepted-mutation stability: producer re-encode (bincode::serialize,
/// the persist_state codec) -> decode gives the same full state. Runs on
/// the CALLER's already-entered runtime (no nested runtime).
fn assert_state_stable(case: &str, loaded: &MigrationState, input: &[u8]) {
    let reencoded = bincode::serialize(loaded)
        .unwrap_or_else(|error| panic!("{case}: producer re-encode failed: {error}"));
    let store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let reencoded = Bytes::from(reencoded);
    let again = futures::executor::block_on(async move {
        store
            .set(state_key("stable-check"), reencoded)
            .await
            .expect("write re-encoded state");
        load_state(&store, "stable-check")
            .await
            .expect("re-decode failed")
            .expect("re-decoded row vanished")
    });
    assert!(
        states_equal(&again, loaded),
        "{case}: decode -> producer re-encode -> decode is not stable; input hex(head)={}",
        hex_head(input)
    );
}

/// Control: the writer's bytes under the writer's key decode to the seed
/// value; a missing row decodes to `Ok(None)`.
#[test]
fn control_valid_state_reads_back() {
    let seed = seed_bytes();
    let diag = seed.clone(); // diagnostic clone: run_case borrows, closure moves
    run_case("control", &diag, move || {
        let runtime = runtime();
        runtime.block_on(async move {
            let store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
            store
                .set(state_key("hostile-coord"), Bytes::from(seed.clone()))
                .await
                .expect("seed the store");
            let decoded = load_state(&store, "hostile-coord")
                .await
                .unwrap_or_else(|error| panic!("accepted seed must decode: {error}"));
            let loaded = decoded.expect("row must exist");
            assert_eq!(loaded.id, "hostile-coord", "decoded id must equal the seed");
            assert_eq!(loaded.table_name, "t1", "decoded table must equal the seed");
            let missing = load_state(&store, "no-such-id").await.expect("missing ok");
            assert!(missing.is_none(), "missing row must be Ok(None)");
        });
    });
}

/// Empty input and every proper prefix: typed `DbError::Codec` refusal.
/// The store keeps the untouched seed bytes; after the refusals the same
/// row still decodes to the original value (last good state not replaced).
#[test]
fn prefixes_refuse_and_last_good_state_survives() {
    let seed = seed_bytes();
    // Each prefix is its own named watchdog case with its own runtime and
    // store; the last-good restoration runs on the SAME store instance as
    // its refusal (lesson 14) inside that case.
    for cut in 0..seed.len() {
        let input = seed[..cut].to_vec();
        let case = format!("prefix@{cut}");
        let seed_full = seed.clone();
        let seed_prefix = input.clone();
        let snapshot = seed_prefix.clone();
        // The closure moves its own `case` copy (a borrowed `&str` would
        // not satisfy `+ 'static`); run_case borrows the original.
        let case_arg = case.clone();
        run_case(&case_arg, &snapshot, move || {
            let runtime = runtime();
            runtime.block_on(async move {
                let store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
                store
                    .set(state_key("hostile-coord"), Bytes::from(seed_prefix.clone()))
                    .await
                    .expect("write damaged bytes");
                match load_state(&store, "hostile-coord").await {
                    Err(error) => {
                        if let Err(why) = codec_error(error) {
                            fail(&case, &seed_prefix, &why);
                        }
                    }
                    Ok(_) => fail(
                        &case,
                        &seed_prefix,
                        &format!("truncated state of len {} accepted", seed_prefix.len()),
                    ),
                }
                // Lesson 14: restore the producer bytes on the SAME store;
                // the last good state must decode in every field.
                store
                    .set(state_key("hostile-coord"), Bytes::from(seed_full.clone()))
                    .await
                    .expect("restore");
                let restored = load_state(&store, "hostile-coord")
                    .await
                    .expect("valid restore")
                    .expect("row exists");
                let expected = seed_value_from(&seed_full);
                assert!(
                    states_equal(&restored, &expected),
                    "last good state must survive the refusal in every field; \
                     input hex(head)={}",
                    hex_head(&seed_prefix)
                );
            });
        });
    }
}

/// Single-byte replacements by 00/ff/7f/80 at every offset: typed refusal
/// or a decoded value that DIFFERS from the seed (never the seed back).
#[test]
fn single_byte_replacements_refuse_or_differ() {
    let seed = seed_bytes();
    for offset in 0..seed.len() {
        for &byte in &[0x00u8, 0xff, 0x7f, 0x80] {
            let mut input = seed.clone();
            if input[offset] == byte {
                continue; // mutation changed nothing: skip no-op flips
            }
            input[offset] = byte;
            let case = format!("repl@{offset}:{byte:02x}");
            let snapshot = input.clone();
            let unmutated_seed = seed.clone();
            // Borrow the un-moved `input` for the diagnostic argument; the
            // closure moves its own `snapshot` copy (E0505).
            run_case(&case, &input, move || {
                let runtime = runtime();
                runtime.block_on(async move {
                    let store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
                    store
                        .set(state_key("hostile-coord"), Bytes::from(snapshot.clone()))
                        .await
                        .expect("write damaged bytes");
                    match load_state(&store, "hostile-coord").await {
                        Err(error) => {
                            if let Err(why) = codec_error(error) {
                                fail("single_byte_replacement", &snapshot, &why);
                            }
                        }
                        Ok(Some(loaded)) => {
                            let expected = seed_value_from(&unmutated_seed);
                            assert!(
                                !states_equal(&loaded, &expected),
                                "replaced byte at {offset} decoded to the seed: byte ignored; \
                                 input hex(head)={}",
                                hex_head(&snapshot)
                            );
                            assert_state_stable("single_byte_replacement", &loaded, &snapshot);
                        }
                        Ok(None) => {
                            fail("single_byte_replacement", &snapshot, "damaged row vanished")
                        }
                    }
                });
            });
        }
    }
}

/// Declared-length inflation derived from the encoder: bincode serialises
/// the first field (`id: String`) as u64-LE length + bytes, so the
/// declared id length sits at bytes 0..8 of the stored value and must
/// currently equal `id.len()` (asserted). Inflating it must end in the
/// typed refusal. VERIFIED against the pinned bincode 1.3.3 source: the
/// slice reader's `forward_read_str` calls `get_byte_slice`
/// (de/read.rs:47-56) which checks `length > self.slice.len()` BEFORE any
/// allocation, so even a 16 MiB claim allocates NOTHING proportional to
/// it — both claims therefore take the same bounded refusal path (a
/// u64::MAX claim would follow the same check-before-copy path; the value
/// is capped here at 1 << 24 out of caution). Watchdog call (lesson 23):
/// the 2 s watchdog is CORRECT here — bincode 1.3.3's `SliceReader::forward_read_str`
/// (de/read.rs:111-125) resolves to `get_byte_slice`, which on a length
/// above the remaining slice errors out BEFORE any copy or allocation, and
/// on the success path borrows the checked slice without copying it
/// (`str::from_utf8` + `visit_borrowed_str`), so there is NO megabyte
/// allocation or decode work for the 16 MiB claim and no 20 s heavy
/// watchdog is needed. An allocation meter IS installed in this crate's
/// test binary (the `CountingAlloc` `#[global_allocator]` in
/// `shadow_log/hostile_input/alloc.rs`) but is NOT armed here; the bound
/// claim above is derived from the pinned source, not measured.
#[test]
fn inflated_declared_id_length() {
    let seed = seed_bytes();
    let declared = u64::from_le_bytes(seed[0..8].try_into().expect("len slice"));
    assert_eq!(
        declared,
        "hostile-coord".len() as u64,
        "located region must hold the declared id length (encoder-derived offset)"
    );
    let mut small = seed.clone();
    small[0..8].copy_from_slice(&("hostile-coord".len() as u64 + 1).to_le_bytes());
    let small_snapshot = small.clone();
    let small_diag = small_snapshot.clone(); // diagnostic clone, see `control`
    run_case("id_len_claim=plus_one", &small_diag, move || {
        decode_expect_refusal(&small_snapshot);
    });
    let mut big = seed.clone();
    big[0..8].copy_from_slice(&(1u64 << 24).to_le_bytes());
    let big_snapshot = big.clone();
    let big_diag = big_snapshot.clone(); // diagnostic clone, see `control`
    run_case("id_len_claim=16mib", &big_diag, move || {
        decode_expect_refusal(&big_snapshot);
    });
}

/// Shared refusal body for the declared-id-length cases.
fn decode_expect_refusal(snapshot: &[u8]) {
    let runtime = runtime();
    runtime.block_on(async move {
        let store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
        store
            .set(state_key("hostile-coord"), Bytes::from(snapshot.to_vec()))
            .await
            .expect("write damaged bytes");
        match load_state(&store, "hostile-coord").await {
            Err(error) => {
                if let Err(why) = codec_error(error) {
                    fail("inflated_id_length", snapshot, &why);
                }
            }
            Ok(_) => fail(
                "inflated_id_length",
                snapshot,
                "inflated id length accepted",
            ),
        }
    });
}

/// RED ORACLE (suspected production defect, kept red on purpose).
///
/// `bincode::deserialize` in `load_state` (coordinator.rs:264-271) is
/// suspected to IGNORE trailing bytes after a complete state value:
/// bincode 1.3.3's slice deserializer never checks `is_finished` after the
/// value, so the canonical persisted state plus one trailing byte would
/// load to the SAME state — two different byte strings accepted for one
/// persisted migration state (production file and line:
/// coordinator.rs:264-271). The production writer is canonical
/// (`persist_state`, coordinator.rs:251-258, writes exactly
/// `bincode::serialize` output), so a trailing byte MUST be a typed
/// refusal. If this test fails in CI (it is expected to stay red), the
/// leniency is the finding; do not weaken this test.
#[test]
fn red_trailing_byte_must_refuse() {
    let seed = seed_bytes();
    let mut input = seed.clone();
    input.push(0xff); // one trailing byte
    let diag = input.clone(); // diagnostic clone, see `control`
    run_case("red_trailing", &diag, move || {
        let runtime = runtime();
        runtime.block_on(async move {
            let store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
            store
                .set(state_key("hostile-coord"), Bytes::from(input.clone()))
                .await
                .expect("write trailing mutant");
            match load_state(&store, "hostile-coord").await {
                Err(error) => {
                    if let Err(why) = codec_error(error) {
                        panic!(
                            "red oracle: trailing byte refused but with the WRONG \
                             error variant: {why}; input hex(head)={}",
                            hex_head(&input)
                        );
                    }
                }
                Ok(Some(loaded)) => panic!(
                    "RED ORACLE TRIGGERED: trailing byte accepted by load_state \
                     (coordinator.rs:264-271), loaded {loaded:?}"
                ),
                Ok(None) => panic!("RED ORACLE: row vanished"),
            }
        });
    });
}

/// 64 pseudo-random byte strings from the fixed-seed xorshift, written to
/// the real key: typed refusal only, never a panic; a sibling row written
/// before the hostile writes still reads back unchanged. Expected values
/// are decoded from the exact captured sibling bytes (wall-clock-safe).
#[test]
fn random_inputs_refuse_sibling_preserved() {
    let mut rng = Xorshift::new(0x5EED_0263);
    let sibling = seed_bytes();
    for n in 0..64u32 {
        let len = (rng.next_u64() as usize % 96) + 1;
        let input = rng.pseudo_bytes(len);
        let case = format!("rand#{n}");
        let sibling = sibling.clone();
        let diag = input.clone(); // diagnostic clone, see `control`
        run_case(&case, &diag, move || {
            let runtime = runtime();
            runtime.block_on(async move {
                let store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
                store
                    .set(state_key("sibling"), Bytes::from(sibling.clone()))
                    .await
                    .expect("write sibling");
                store
                    .set(state_key("hostile-coord"), Bytes::from(input.clone()))
                    .await
                    .expect("write damaged bytes");
                match load_state(&store, "hostile-coord").await {
                    Err(error) => {
                        if let Err(why) = codec_error(error) {
                            fail("pseudo_random", &input, &why);
                        }
                    }
                    Ok(Some(loaded)) => {
                        let expected = seed_value_from(&sibling);
                        assert!(
                            !states_equal(&loaded, &expected),
                            "random input decoded to the seed state; input hex(head)={}",
                            hex_head(&input)
                        );
                        assert_state_stable("pseudo_random", &loaded, &input);
                    }
                    Ok(None) => fail("pseudo_random", &input, "row vanished"),
                }
                let sibling_back = load_state(&store, "sibling")
                    .await
                    .expect("sibling read")
                    .expect("sibling preserved");
                assert_eq!(
                    sibling_back.id, "hostile-coord",
                    "sibling row must be untouched by the hostile write"
                );
            });
        });
    }
}
