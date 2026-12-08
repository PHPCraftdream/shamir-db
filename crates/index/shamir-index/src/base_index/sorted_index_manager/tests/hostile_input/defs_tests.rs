//! Hostile-input tests for `inner.rs::load` (defs blob, four-tier decode),
//! plus the three defs strict refusal tests (trailing bytes, damaged state
//! tag, inflated covering length). Split from the former monolithic
//! `hostile_input.rs`; shared helpers live in `super::support`.

use super::support::*;

#[test]
fn hostile_sorted_defs_pre_f71_covering_legacy_roundtrip() {
    #[derive(Serialize)]
    struct HistoricalCoveringDef {
        name_interned: u64,
        field_path: Vec<u64>,
        included_fields: Vec<Vec<String>>,
    }

    let historical = vec![HistoricalCoveringDef {
        name_interned: 0x10,
        field_path: vec![0x20],
        included_fields: vec![vec!["a".to_string()]],
    }];
    let bytes = bincode::serialize(&historical).expect("serialize historical covering shape");
    assert_eq!(bytes.len(), 57, "historical one-def encoding drifted");

    let defs = defs_loader()(&bytes).expect("load historical covering definitions");
    assert_eq!(defs.len(), 1);
    assert_eq!(defs[0].name_interned, 0x10);
    assert_eq!(defs[0].field_path, vec![0x20]);
    assert_eq!(defs[0].included_fields, vec![vec!["a".to_string()]]);
    assert_eq!(defs[0].ready_at_version, 0);
    assert_eq!(defs[0].state, IndexState::Ready);
}

// --- // inner.rs::load (defs blob, three-tier decode) ---

/// Encoder layout controls for the 69-byte covering-def seed: vec len at
/// 0..8, name at 8..16, field_path len at 16..24, included_fields len at
/// 32..40, ready_at_version at 57..65, state tag at 65..69 (u32 LE,
/// Building = 1). Asserted here so every rewrite below sits where the
/// ENCODER puts the field.
#[test]
fn hostile_sorted_defs_accepted_seed_roundtrip() {
    run_case("sorted defs accepted-seed control roundtrip", || {
        let (bytes, value) = produce_defs_seed();
        assert_eq!(u64::from_le_bytes(bytes[0..8].try_into().expect("hdr")), 1);
        assert_eq!(
            u64::from_le_bytes(bytes[16..24].try_into().expect("path len")),
            1
        );
        assert_eq!(
            u64::from_le_bytes(bytes[32..40].try_into().expect("incl len")),
            1
        );
        assert_eq!(
            u64::from_le_bytes(bytes[57..65].try_into().expect("ready")),
            7
        );
        assert_eq!(
            u32::from_le_bytes(bytes[65..69].try_into().expect("state tag")),
            1,
            "Building tag not where the encoder puts it"
        );
        assert_seed_roundtrip(
            "sorted defs",
            &defs_loader(),
            &bytes,
            &value,
            MAX_DEFS_ALLOC_BYTES,
        );
    });
}

#[test]
fn hostile_sorted_defs_empty_is_documented_ok() {
    run_case(
        "sorted defs empty bytes and absent key are Ok(no defs)",
        || {
            let load = defs_loader();
            // Empty stored value is documented Ok (inner.rs is_empty branch).
            assert!(
                load(&[]).expect("empty bytes").is_empty(),
                "empty bytes must load zero definitions"
            );
            // Absent key (fresh store) is documented Ok (NotFound branch).
            let store = Arc::new(InMemoryStore::new()) as Arc<dyn Store>;
            assert!(
                block_on(SortedIndexManager::new(store))
                    .expect("fresh manager")
                    .iter_indexes()
                    .is_empty(),
                "absent key must load zero definitions"
            );
        },
    );
}

#[test]
fn hostile_sorted_defs_proper_prefixes() {
    run_case(
        "sorted defs every proper prefix: refusal or stable legacy lift",
        || {
            let (bytes, value) = produce_defs_seed();
            let load = defs_loader();
            // The legacy fallback tiers legitimately accept prefixes that fully
            // contain an older tier's shape (V1 needs 32 B, NoState 57 B of the
            // 69-byte record) — each acceptance is asserted to differ from the
            // seed and to be stable under re-encode, never discarded.
            run_prefix_cases("sorted defs", &load, &bytes, value, MAX_DEFS_ALLOC_BYTES);
        },
    );
}

#[test]
fn hostile_sorted_defs_single_byte_replacements() {
    run_case("sorted defs single-byte replacement matrix", || {
        let (bytes, value) = produce_defs_seed();
        let load = defs_loader();
        // Stride 2 on the 69-byte seed keeps the per-case manager build
        // inside the ~5 s budget while covering every second offset for all
        // four replacement bytes.
        run_mutation_matrix(
            "sorted defs replacement",
            &load,
            &value,
            &bytes,
            2,
            MAX_DEFS_ALLOC_BYTES,
        );
    });
}

#[test]
fn hostile_sorted_defs_inflated_declared_lengths() {
    run_case(
        "sorted defs inflated declared lengths are typed refusals",
        || {
            let (bytes, _) = produce_defs_seed();
            let load = defs_loader();
            // Real vec header (bytes 0..8): one above what the input supports
            // (the producer seed holds ONE definition, but the valid trailing
            // handling of the header=2 blob makes bincode consume a SECOND
            // definition from the existing bytes — so 2 is a valid decode and
            // not above the buffer; the first attack is len+1, verified to
            // exceed the producer count of 1).
            let attack = u64::try_from(bytes.len())
                .expect("input length fits u64")
                .checked_add(1)
                .expect("input length + 1 fits u64");
            assert!(attack > 1, "attack must exceed the producer def count");
            for len in [attack, u32::MAX as u64, u64::MAX] {
                let mutated = set_u64(&bytes, 0, len);
                assert_codec_refusal(
                    "sorted defs",
                    &format!("declared vec len {len}"),
                    &mutated,
                    load(&mutated),
                );
            }
            // Inflated field_path length (bytes 16..24 per the encoder layout,
            // asserted in the roundtrip control) — every tier reads it, so all
            // three must refuse.
            let mutated = set_u64(&bytes, 16, u64::MAX);
            assert_codec_refusal(
                "sorted defs",
                "declared field_path len u64::MAX",
                &mutated,
                load(&mutated),
            );
            // Inflated lengths INSIDE included_fields (bytes 32..48) are
            // asserted separately: the V1 tier ignores everything from byte
            // 32 on, so such a damaged blob must be refused instead of
            // silently dropping the covering projection — see
            // `hostile_sorted_defs_covering_len_refused`.
        },
    );
}

#[test]
fn hostile_sorted_defs_random_and_nesting_payloads() {
    run_case("sorted defs pseudo-random and nesting payloads", || {
        let load = defs_loader();
        assert_random_and_bomb("sorted defs", &load, 96);
    });
}

#[test]
fn hostile_sorted_defs_refusal_preserves_state() {
    run_case(
        "sorted defs refusal leaves the stored blob untouched",
        || {
            let (bytes, value) = produce_defs_seed();
            let store = Arc::new(InMemoryStore::new()) as Arc<dyn Store>;
            block_on(store.set(defs_key(), Bytes::from(bytes.clone())))
                .expect("seed defs store set");
            // Valid control on the SAME store instance.
            let ok = block_on(SortedIndexManager::new(Arc::clone(&store)))
                .expect("valid control")
                .iter_indexes();
            assert_eq!(ok, value);
            // Hostile overwrite (inflated vec header, u64::MAX at bytes 0..8 per
            // the encoder layout): refused by ALL three tiers.
            let hostile = set_u64(&bytes, 0, u64::MAX);
            block_on(store.set(defs_key(), Bytes::from(hostile.clone())))
                .expect("tamper stored value");
            let err = block_on(SortedIndexManager::new(Arc::clone(&store)))
                .err()
                .expect("tampered defs must refuse");
            assert!(
                matches!(err, DbError::Codec(_)),
                "expected DbError::Codec, got {err}"
            );
            // Observable state after the refusal: the raw record is exactly the
            // hostile bytes — load neither rewrote nor deleted anything.
            let after = block_on(store.get(defs_key())).expect("record still present");
            assert_eq!(
                after.as_ref(),
                hostile.as_slice(),
                "failed load mutated or deleted the stored defs blob"
            );
            // Valid control again on the same store after restoring the seed.
            block_on(store.set(defs_key(), Bytes::from(bytes))).expect("restore");
            let back = block_on(SortedIndexManager::new(store))
                .expect("restored decode")
                .iter_indexes();
            assert_eq!(back, value, "same store no longer decodes valid input");
        },
    );
}

/// Strict full consumption: the three-tier defs decode (`inner.rs:673-702`)
/// refuses a producer seed with a nonempty trailing suffix appended.
#[test]
fn hostile_sorted_defs_trailing_bytes_refused() {
    run_case("sorted defs seed + trailing byte must be refused", || {
        let (seed_bytes, _seed) = produce_defs_seed();
        let mut input = seed_bytes.clone();
        input.push(0xa5);
        assert_eq!(input.len(), seed_bytes.len() + 1);
        assert!(input.ends_with(&[0xa5]) && input[..seed_bytes.len()] == seed_bytes[..]);
        let input_hex = hex_head(&input);
        let window = Window::start();
        let result = defs_loader()(&input);
        let used = window.finish();
        assert!(
            used <= MAX_DEFS_ALLOC_BYTES,
            "trailing byte allocated {used} B"
        );
        assert!(
            matches!(result, Err(DbError::Codec(_))),
            "trailing byte must be refused with DbError::Codec, input {input_hex}"
        );
    });
}

/// A damaged CURRENT record — the `IndexState` enum tag (u32 LE at bytes
/// 65..69 of the encoder layout, asserted in the control) replaced by the
/// invalid ordinal 3 — must be refused by the strict three-tier decode,
/// NOT silently lifted to `state = Ready` by the
/// `SortedIndexDefinitionNoState` tier (inner.rs:676-690), which reads only
/// the first four fields and ignores the rest. A lift would make the
/// planner serve an index whose durable record says Building.
#[test]
fn hostile_sorted_defs_damaged_state_tag_refused() {
    run_case(
        "damaged state tag must be refused, not lifted to Ready",
        || {
            let load = defs_loader();
            let (bytes, seed) = produce_defs_seed();
            let mut damaged = bytes.clone();
            // Control: the state tag is exactly where the encoder puts it.
            assert_eq!(
                u32::from_le_bytes(damaged[65..69].try_into().expect("tag")),
                1,
                "Building tag not where the encoder puts it"
            );
            damaged[65..69].copy_from_slice(&3u32.to_le_bytes());
            let damaged_hex = hex_head(&damaged);
            let window = Window::start();
            let result = load(&damaged);
            let used = window.finish();
            assert!(
                used <= MAX_DEFS_ALLOC_BYTES,
                "damaged tag allocated {used} B"
            );
            assert!(
                matches!(result, Err(DbError::Codec(_))),
                "damaged state tag must be refused with DbError::Codec, \
                 input {damaged_hex}"
            );
            // Fixture check kept green: the UNDAMAGED seed still decodes to
            // the producer value (mutation explained by the layout controls).
            let ok = load(&bytes).expect("undamaged seed decodes");
            assert_eq!(ok, seed);
        },
    );
}

/// The exact 65-byte prefix is both a complete `SortedIndexDefinitionNoState`
/// and a current definition truncated before its state. Frozen epoch-1 bytes
/// have no discriminator; the no-state interpretation is retained, lifting
/// the state to `Ready`. A format discriminator is a follow-up after 0.1.0.
/// The full damaged 69-byte record remains refused by
/// `hostile_sorted_defs_damaged_state_tag_refused`.
#[test]
fn ambiguous_hostile_sorted_defs_prefix_uses_no_state() {
    run_case(
        "ambiguous 65-byte prefix uses NoState interpretation",
        || {
            let load = defs_loader();
            let (bytes, seed) = produce_defs_seed();
            assert_eq!(bytes.len(), 69, "producer seed layout drifted");
            assert_eq!(
                u32::from_le_bytes(bytes[65..69].try_into().expect("tag")),
                1,
                "Building tag not where the encoder puts it"
            );
            let truncated: Vec<u8> = bytes[..65].to_vec();
            assert_eq!(truncated.len(), 65);
            let decoded = load(&truncated).expect("ambiguous prefix uses NoState");
            assert_eq!(decoded.len(), 1);
            let def = &decoded[0];
            assert_eq!(def.name_interned, seed[0].name_interned);
            assert_eq!(def.field_path, seed[0].field_path);
            assert_eq!(def.included_fields, seed[0].included_fields);
            assert_eq!(def.state, IndexState::Ready);
            assert_eq!(def.ready_at_version, seed[0].ready_at_version);
            assert_ne!(
                decoded, seed,
                "decoded Ready value differs from Building seed"
            );
        },
    );
}

/// The exact 32-byte prefix is both a valid pre-covering V1 definition and a
/// current covering definition truncated mid-record. Frozen epoch-1 bytes
/// have no discriminator; the V1 interpretation is retained, with no included
/// fields. A format discriminator is a follow-up after 0.1.0.
#[test]
fn ambiguous_hostile_sorted_defs_prefix_uses_v1() {
    run_case("ambiguous 32-byte prefix uses V1 interpretation", || {
        let load = defs_loader();
        let (bytes, seed) = produce_defs_seed();
        assert_eq!(bytes.len(), 69, "producer seed layout drifted");
        assert_eq!(u64::from_le_bytes(bytes[0..8].try_into().expect("hdr")), 1);
        assert_eq!(
            u64::from_le_bytes(bytes[16..24].try_into().expect("path len")),
            1
        );
        let truncated: Vec<u8> = bytes[..32].to_vec();
        assert_eq!(truncated.len(), 32);
        let decoded = load(&truncated).expect("ambiguous prefix uses V1");
        assert_eq!(decoded.len(), 1);
        let def = &decoded[0];
        assert_eq!(def.name_interned, seed[0].name_interned);
        assert_eq!(def.field_path, seed[0].field_path);
        assert!(def.included_fields.is_empty());
        assert_eq!(def.state, IndexState::Ready);
        assert_eq!(def.ready_at_version, 0);
        assert_ne!(decoded, seed, "V1 value differs from covering seed");
    });
}

/// An inflated `included_fields` length (u64::MAX rewritten into the REAL
/// header field at bytes 32..40 of the encoder layout, asserted in the
/// control) fails the tier-1 and tier-2 decodes and must also be refused
/// by the strict decode — NOT silently accepted by the
/// `SortedIndexDefinitionV1` tier (inner.rs:692-698), which reads only
/// `name_interned` + `field_path` and ignores the rest, reloading a
/// covering index with its covering projection DROPPED
/// (`included_fields = []`).
#[test]
fn hostile_sorted_defs_covering_len_refused() {
    run_case(
        "inflated included_fields length must be refused, not V1-dropped",
        || {
            let load = defs_loader();
            let (bytes, seed) = produce_defs_seed();
            let mut damaged = bytes.clone();
            // Control: the included_fields length is where the encoder puts it.
            assert_eq!(
                u64::from_le_bytes(damaged[32..40].try_into().expect("incl len")),
                1,
                "included_fields length not where the encoder puts it"
            );
            damaged[32..40].copy_from_slice(&u64::MAX.to_le_bytes());
            let damaged_hex = hex_head(&damaged);
            let window = Window::start();
            let result = load(&damaged);
            let used = window.finish();
            assert!(
                used <= MAX_DEFS_ALLOC_BYTES,
                "inflated incl len allocated {used} B"
            );
            assert!(
                matches!(result, Err(DbError::Codec(_))),
                "inflated included_fields length must be refused with DbError::Codec, \
                 input {damaged_hex}"
            );
            // Fixture check kept green: the UNDAMAGED seed still decodes with
            // its covering projection intact.
            let ok = load(&bytes).expect("undamaged seed decodes");
            assert_eq!(ok, seed);
        },
    );
}
