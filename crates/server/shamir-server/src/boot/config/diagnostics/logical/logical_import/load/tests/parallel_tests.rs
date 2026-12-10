//! Parallel record-load unit tests: the load-phase order/duplicate refusal
//! that spans chunk boundaries (task #2201).

use super::super::super::LogicalImportError;
use super::super::record::check_record_order;

fn key(seed: u8) -> Vec<u8> {
    // 16-byte record ids whose low byte carries the ordering; the leading
    // bytes stand in for the big-endian timestamp prefix.
    let mut key = vec![0_u8; 16];
    key[15] = seed;
    key
}

/// RED: a duplicate raw key repeated in a LATER chunk must be refused. The
/// counterfactual is a per-chunk check — a check whose state resets at every
/// chunk boundary accepts both chunks here (demonstrated explicitly below),
/// so only the stream-spanning state in `LoadCaches` can catch the straddle.
#[test]
fn duplicate_key_in_a_later_chunk_is_refused() {
    let mut stream = std::collections::BTreeMap::new();
    check_record_order(&mut stream, "main", "rows", &key(1)).unwrap();
    check_record_order(&mut stream, "main", "rows", &key(2)).unwrap();
    let error = check_record_order(&mut stream, "main", "rows", &key(2)).unwrap_err();
    match error {
        LogicalImportError::DuplicateRecordKey {
            repository,
            table,
            raw_key_len,
            ..
        } => {
            assert_eq!(repository, "main");
            assert_eq!(table, "rows");
            assert_eq!(raw_key_len, 16);
        }
        other => panic!("expected the duplicate-key refusal, got {other:?}"),
    }
    // The counterfactual: per-chunk state (fresh map for the second chunk)
    // happily accepts the same duplicate.
    let mut per_chunk = std::collections::BTreeMap::new();
    assert!(check_record_order(&mut per_chunk, "main", "rows", &key(2)).is_ok());
}

/// RED: an out-of-order key in a later chunk (smaller than the highest key
/// of earlier chunks) is refused; a strictly increasing stream across many
/// chunk boundaries is accepted.
#[test]
fn out_of_order_key_across_chunk_boundary_is_refused_and_ascending_passes() {
    let mut stream = std::collections::BTreeMap::new();
    for seed in [1_u8, 5, 9] {
        check_record_order(&mut stream, "cold", "events", &key(seed)).unwrap();
    }
    let error = check_record_order(&mut stream, "cold", "events", &key(3)).unwrap_err();
    match error {
        LogicalImportError::OutOfOrderRecordKey { table, .. } => assert_eq!(table, "events"),
        other => panic!("expected the out-of-order refusal, got {other:?}"),
    }
    let mut ascending = std::collections::BTreeMap::new();
    for seed in 1_u8..=64 {
        check_record_order(&mut ascending, "bulk", "many", &key(seed)).unwrap();
    }
}

/// Different tables (and repositories) keep independent order state: the
/// dump interleaves tables sequentially, so a new table's first chunk starts
/// fresh and never collides with the previous table's keys.
#[test]
fn order_state_is_per_table() {
    let mut stream = std::collections::BTreeMap::new();
    check_record_order(&mut stream, "main", "rows", &key(9)).unwrap();
    check_record_order(&mut stream, "main", "users", &key(1)).unwrap();
    check_record_order(&mut stream, "cold", "events", &key(9)).unwrap();
}
