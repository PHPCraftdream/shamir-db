use std::collections::{BTreeMap, BTreeSet};

use super::super::wire_dictionary_ledger::{
    adapter_lint_records, is_covered, statuses, statuses_from_shards, validate_hooks,
    validate_named_set, validate_stale_pending, Status,
};

#[test]
fn omitted_named_type_fails_production_ledger_validation() {
    let statuses = statuses().expect("checked-in shards are valid");
    let names = BTreeSet::from(["DbRequest".to_string(), "AbsentFixtureType".to_string()]);
    let error = validate_named_set(&names, &statuses).expect_err("omitted named type must fail");
    assert!(
        error.contains("AbsentFixtureType"),
        "diagnostic identifies missing type: {error}"
    );
}

#[test]
fn duplicate_shards_fail_for_same_and_cross_shard_owner() {
    let named = BTreeSet::from(["X".to_string()]);
    let same = statuses_from_shards(&[("step_3", &["X", "X"])], &[], &named)
        .expect_err("intra-shard duplicate must fail");
    assert!(
        same.contains("X") && same.contains("step_3"),
        "diagnostic identifies duplicate and shard: {same}"
    );
    let cross = statuses_from_shards(&[("step_3", &["X"]), ("step_4", &["X"])], &[], &named)
        .expect_err("cross-shard duplicate must fail");
    assert!(
        cross.contains("X") && cross.contains("step_4"),
        "diagnostic identifies duplicate and owner shard: {cross}"
    );
}

#[test]
fn scanner_converted_proof_rejects_stale_pending_entry() {
    let states = statuses().expect("checked-in shards are valid");
    let scanner_converted = BTreeSet::from(["DbRequest".to_string()]);
    let error = validate_stale_pending(&states, &scanner_converted)
        .expect_err("converted proof cannot remain pending");
    assert!(
        error.contains("DbRequest") && error.contains("stale pending"),
        "diagnostic names stale type: {error}"
    );
}

#[test]
fn adapter_lint_uses_production_path_filter_and_rejects_forbidden_source() {
    let error = adapter_lint_records(&[("ops/example.rs", "fn f() { IndexedKeys(x); }")])
        .expect_err("adapter use outside codec must fail");
    assert!(
        error.contains("ops/example.rs") && error.contains("IndexedKeys("),
        "diagnostic identifies path and token: {error}"
    );
    assert!(adapter_lint_records(&[("wire/codec/example.rs", "fn f() { StrictIds(x); }")]).is_ok());
}

#[test]
fn unknown_hook_fails_closed_through_production_registry() {
    let error = validate_hooks(&[("Example.field", "mystery_codec")])
        .expect_err("unknown hook must fail closed");
    assert!(
        error.contains("mystery_codec") && error.contains("Example.field"),
        "diagnostic identifies hook and owner: {error}"
    );
}

#[test]
fn converted_and_classified_states_are_distinct() {
    let states = BTreeMap::from([
        ("Named".to_string(), Status::Classified),
        ("Ghost".to_string(), Status::Converted),
    ]);
    let (covered, highest) =
        is_covered(&states, &["Named", "Ghost"]).expect("all descendants resolved");
    assert!(covered && highest.is_none());
    assert!(is_covered(&states, &["Unlisted"]).is_err());
}
