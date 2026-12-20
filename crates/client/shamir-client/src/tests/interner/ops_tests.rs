use shamir_types::mpack;
use shamir_types::types::value::Value;

use shamir_query_types::admin::DictionaryDumpReceipt;

use super::{apply_dump_to_field_map, try_deintern_map, validate_bijection};
use crate::interner_cache::FieldMap;

#[test]
fn malformed_id_rows_are_not_partial_records() {
    let fields = FieldMap::new();
    fields.insert_entry("first", 1);
    fields.insert_entry("second", 2);
    let malformed: &[&[u8]] = &[
        &[0x81],
        &[0x82, 0xc4, 1, 1, 42],
        &[0x81, 0xc4, 1, 1, 0x81, 0xc4, 1, 2],
        // Nested array and map headers promise more elements than supplied.
        &[0x81, 0xc4, 1, 1, 0x92, 42],
        &[0x81, 0xc4, 1, 1, 0x82, 0xc4, 1, 2, 42],
        // A complete nested map with a non-canonical three-byte id key.
        &[0x81, 0xc4, 1, 1, 0x81, 0xc4, 3, 1, 2, 3, 42],
        &[0x81, 0xc4, 1, 1, 0x91, 0x81, 0xa1, b'x', 1],
        &[0x81, 0xc4, 1, 1, 42, 0xc0],
        &[0x82, 0xc4, 1, 1, 42, 0xc4, 1, 1, 43],
    ];
    for bytes in malformed {
        assert!(try_deintern_map(bytes, &fields).is_err(), "{bytes:?}");
    }
    let row = try_deintern_map(&[0x81, 0xc4, 1, 1, 42], &fields)
        .unwrap()
        .unwrap();
    assert_eq!(row.get("first"), Some(&Value::Int(42)));
    let nested = [0x81, 0xc4, 1, 1, 0x91, 0x81, 0xc4, 1, 2, 42];
    let row = try_deintern_map(&nested, &fields).unwrap().unwrap();
    assert_eq!(row, mpack!({ "first": [ { "second": 42 } ] }));
    assert!(try_deintern_map(&[0x81, 0xc4, 1, 2, 42], &FieldMap::new())
        .unwrap()
        .is_none());
}

fn dump_receipt(watermark: u64, entries: &[(u64, &str)]) -> DictionaryDumpReceipt {
    DictionaryDumpReceipt {
        incarnation: [7; 16],
        watermark,
        entries: entries
            .iter()
            .map(|(id, name)| (*id, (*name).to_owned()))
            .collect(),
    }
}

#[test]
fn field_map_clear_discards_both_directions_and_watermarks() {
    let fm = FieldMap::new();
    fm.insert_entry("alpha", 3);
    fm.set_complete_epoch(5);
    fm.set_observed_epoch(7);
    assert_eq!(fm.id_of("alpha"), Some(3));
    assert_eq!(fm.name_of(3).as_deref(), Some("alpha"));
    fm.clear();
    assert_eq!(fm.id_of("alpha"), None, "name direction discarded");
    assert_eq!(fm.name_of(3), None, "id direction discarded");
    assert_eq!(fm.complete_epoch(), 0, "completeness watermark discarded");
    assert_eq!(fm.epoch(), 0);
    assert_eq!(fm.observed_epoch(), 0, "observed high discarded");
}

#[test]
fn delta_refresh_refuses_watermark_regression() {
    let fm = FieldMap::new();
    let err = apply_dump_to_field_map(&fm, &dump_receipt(4, &[(4, "old")]), Some(5))
        .expect_err("watermark below requested since must be refused");
    assert!(
        matches!(&err, crate::error::ClientError::Protocol(m) if m.contains("regressed")),
        "{err}"
    );
    assert_eq!(fm.id_of("old"), None, "nothing merged on refusal");
}

#[test]
fn delta_refresh_refuses_entry_outside_requested_interval() {
    let fm = FieldMap::new();
    let err = apply_dump_to_field_map(&fm, &dump_receipt(6, &[(5, "edge")]), Some(5))
        .expect_err("entry at or below since is outside the interval");
    assert!(
        matches!(&err, crate::error::ClientError::Protocol(m) if m.contains("outside the requested interval")),
        "{err}"
    );
    assert_eq!(fm.id_of("edge"), None, "nothing merged on refusal");
}

#[test]
fn delta_refresh_applies_interval_entries_and_advances_watermark() {
    let fm = FieldMap::new();
    apply_dump_to_field_map(&fm, &dump_receipt(6, &[(6, "fresh")]), Some(5))
        .expect("in-interval delta applies");
    assert_eq!(fm.id_of("fresh"), Some(6));
    assert_eq!(fm.complete_epoch(), 6);
}

#[test]
fn merge_refuses_name_rebound_to_different_id_and_leaves_cache_untouched() {
    let fm = FieldMap::new();
    fm.insert_entry("a", 1);
    let err = apply_dump_to_field_map(&fm, &dump_receipt(2, &[(1, "a"), (2, "a")]), None)
        .expect_err("name bound to a different id must be refused");
    let crate::error::ClientError::Protocol(message) = &err else {
        panic!("expected Protocol error, got {err:?}");
    };
    assert!(
        message.contains('a') && message.contains('1') && message.contains('2'),
        "error must name both sides: {message}"
    );
    assert_eq!(fm.id_of("a"), Some(1), "existing binding kept");
    assert_eq!(fm.name_of(2), None, "conflicting pair not applied");
    assert_eq!(fm.complete_epoch(), 0, "watermark not advanced on refusal");
}

#[test]
fn merge_refuses_id_rebound_to_different_name_and_leaves_cache_untouched() {
    let fm = FieldMap::new();
    fm.insert_entry("a", 1);
    let err = apply_dump_to_field_map(&fm, &dump_receipt(2, &[(1, "b")]), None)
        .expect_err("id bound to a different name must be refused");
    let crate::error::ClientError::Protocol(message) = &err else {
        panic!("expected Protocol error, got {err:?}");
    };
    assert!(
        message.contains('1') && message.contains('a') && message.contains('b'),
        "error must name both sides: {message}"
    );
    assert_eq!(fm.name_of(1).as_deref(), Some("a"), "existing binding kept");
    assert_eq!(fm.id_of("b"), None, "conflicting pair not applied");
}

#[test]
fn merge_refuses_intra_batch_conflict_atomically() {
    let fm = FieldMap::new();
    let err = apply_dump_to_field_map(&fm, &dump_receipt(3, &[(1, "a"), (1, "b")]), None)
        .expect_err("one id bound to two names in one reply must be refused");
    let crate::error::ClientError::Protocol(message) = &err else {
        panic!("expected Protocol error, got {err:?}");
    };
    assert!(
        message.contains('1') && message.contains('a') && message.contains('b'),
        "error must name both sides: {message}"
    );
    assert_eq!(fm.len(), 0, "atomic: whole batch refused before any apply");
    assert_eq!(fm.complete_epoch(), 0);
}

#[test]
fn validate_bijection_accepts_consistent_pairs_and_repeats() {
    let fm = FieldMap::new();
    let pairs = vec![(1u64, "a".to_owned()), (2u64, "b".to_owned())];
    validate_bijection(&fm, &pairs).expect("distinct name/id pairs are a bijection");
    validate_bijection(&fm, &pairs).expect("replaying the same pairs stays a bijection");
    fm.insert_entry("a", 1);
    validate_bijection(&fm, &pairs).expect("already-cached identical pair is not a conflict");
}
