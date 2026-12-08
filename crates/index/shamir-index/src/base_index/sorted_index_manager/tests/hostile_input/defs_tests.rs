//! Hostile-input tests for `inner.rs::load` (defs blob, three-tier decode),
//! plus the three defs strict refusal tests (trailing bytes, damaged state
//! tag, inflated covering length). Split from the former monolithic
//! `hostile_input.rs`; shared helpers live in `super::support`.

use super::support::*;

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

/// RED ORACLE (suspected production defect, kept red on purpose).
///
/// Ambiguity: the exact 65-byte input here — the 69-byte producer covering
/// record truncated at the pre-state length (before the 4-byte `IndexState`
/// tag at bytes 65..69) — is at once (a) a CURRENT record truncated exactly
/// before its state field, and (b) a complete valid `SortedIndexDefinitionNoState`
/// legacy record that the strict decoder fully consumes (name at 8..16,
/// field_path at 16..32, included_fields at 32..57, ready_at_version at
/// 57..65 = exactly 65 bytes). No discriminator can resolve this without
/// changing the frozen on-disk format: epoch-1 bytes carry no version or
/// shape tag, so any decoder strict enough to reject the truncated-current
/// reading would also reject the pre-covering legacy fixture that shares
/// the identical byte string.
///
/// This acceptance is UNAVOIDABLE and AMBIGUOUS under the frozen epoch-1
/// byte format — not an accidentally untested bug: the loader cannot tell
/// an old valid NoState record from a truncated current row, so it accepts
/// via the NoState tier and LIFTS the state to `Ready`. The full 69-byte
/// record with a DAMAGED state tag IS refused — see the GREEN test
/// `hostile_sorted_defs_damaged_state_tag_refused`; the loss only appears
/// for the exact overlapping 65-byte prefix.
#[test]
fn red_hostile_sorted_defs_damaged_state_tag_fallback_accepted() {
    run_case(
        "RED oracle: 65-byte pre-state truncation NoState-accepted and lifted to Ready",
        || {
            let load = defs_loader();
            let (bytes, seed) = produce_defs_seed();
            assert_eq!(bytes.len(), 69, "producer seed layout drifted");
            // Layout controls: the state tag sits exactly at 65..69.
            assert_eq!(
                u32::from_le_bytes(bytes[65..69].try_into().expect("tag")),
                1,
                "Building tag not where the encoder puts it"
            );
            let truncated: Vec<u8> = bytes[..65].to_vec();
            assert_eq!(truncated.len(), 65);
            let truncated_hex = hex_head(&truncated);
            // The strict NoState decoder fully consumes these exact 65 bytes
            // and lifts the stateless record to Ready.
            let decoded = match load(&truncated) {
                Ok(v) => v,
                Err(e) => panic!(
                    "RED ORACLE FINDING: expected the ambiguous 65-byte blob to be \
                     NoState-accepted, got refusal {e}, input {truncated_hex}"
                ),
            };
            assert_eq!(
                decoded.len(),
                1,
                "RED ORACLE: one lifted definition, input {truncated_hex}"
            );
            let def = &decoded[0];
            assert_eq!(def.name_interned, seed[0].name_interned);
            assert_eq!(def.field_path, seed[0].field_path);
            assert_eq!(
                def.included_fields, seed[0].included_fields,
                "NoState tier must keep the fields it reads, input {truncated_hex}"
            );
            assert_eq!(
                def.state,
                IndexState::Ready,
                "RED ORACLE: truncated current record lifted from Building to Ready, \
                 input {truncated_hex}"
            );
            assert_ne!(
                decoded, seed,
                "the lifted decode must differ from the Building seed, input {truncated_hex}"
            );
            panic!(
                "RED ORACLE FINDING (suspected production defect, kept red on purpose): \
                 the loader accepted via the NoState tier the exact 65-byte prefix that \
                 is equally a CURRENT record truncated before its state tag, lifting \
                 Building to Ready — unavoidable and ambiguous under the frozen epoch-1 \
                 bytes (no discriminator exists without changing the on-disk format), \
                 input {truncated_hex}"
            );
        },
    );
}

/// RED ORACLE (suspected production defect, kept red on purpose).
///
/// Ambiguity: the exact 32-byte input here — the 69-byte producer covering
/// record truncated to the V1 shape's extent (outer vec length at 0..8,
/// name at 8..16, field_path length at 16..24, the path u64 at 24..32) — is
/// at once (a) a CURRENT covering record truncated mid-definition, and (b) a
/// complete valid pre-covering `Vec<SortedIndexDefinitionV1>` legacy blob
/// that the strict decoder fully consumes. No discriminator can resolve
/// this without changing the frozen on-disk format: epoch-1 bytes carry no
/// version or shape tag, so any byte pattern admitting the legacy V1 blob
/// also admits the truncated current row — rejecting one necessarily
/// rejects the other.
///
/// This acceptance is UNAVOIDABLE and AMBIGUOUS under the frozen epoch-1
/// byte format — not an accidentally untested bug: the loader cannot tell
/// an old valid V1 record from a truncated current covering definition, so
/// it accepts via the V1 tier and DROPS the covering projection
/// (`included_fields = []`). The full record with an INFLATED
/// included_fields length IS refused — see the GREEN test
/// `hostile_sorted_defs_covering_len_refused`; the loss only appears for
/// the exact overlapping 32-byte prefix.
#[test]
fn red_hostile_sorted_defs_covering_len_v1_fallback_drops_included() {
    run_case(
        "RED oracle: 32-byte V1-shape truncation accepted with included_fields dropped",
        || {
            let load = defs_loader();
            let (bytes, seed) = produce_defs_seed();
            assert_eq!(bytes.len(), 69, "producer seed layout drifted");
            // Layout controls: V1 needs exactly the first 32 bytes.
            assert_eq!(u64::from_le_bytes(bytes[0..8].try_into().expect("hdr")), 1);
            assert_eq!(
                u64::from_le_bytes(bytes[16..24].try_into().expect("path len")),
                1
            );
            let truncated: Vec<u8> = bytes[..32].to_vec();
            assert_eq!(truncated.len(), 32);
            let truncated_hex = hex_head(&truncated);
            // The strict V1 decoder fully consumes these exact 32 bytes and
            // drops the covering projection.
            let decoded = match load(&truncated) {
                Ok(v) => v,
                Err(e) => panic!(
                    "RED ORACLE FINDING: expected the ambiguous 32-byte blob to be \
                     V1-accepted, got refusal {e}, input {truncated_hex}"
                ),
            };
            assert_eq!(
                decoded.len(),
                1,
                "RED ORACLE: one V1 definition, input {truncated_hex}"
            );
            let def = &decoded[0];
            assert_eq!(def.name_interned, seed[0].name_interned);
            assert_eq!(def.field_path, seed[0].field_path);
            assert!(
                def.included_fields.is_empty(),
                "RED ORACLE: V1 fallback dropped the covering projection, input {truncated_hex}"
            );
            assert_ne!(
                decoded, seed,
                "the V1 decode must differ from the covering seed, input {truncated_hex}"
            );
            panic!(
                "RED ORACLE FINDING (suspected production defect, kept red on purpose): \
                 the loader accepted via the V1 tier the exact 32-byte prefix that is \
                 equally a CURRENT covering record truncated mid-definition, silently \
                 dropping included_fields — unavoidable and ambiguous under the frozen \
                 epoch-1 bytes (no format tag can distinguish them without changing the \
                 on-disk format), input {truncated_hex}"
            );
        },
    );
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
