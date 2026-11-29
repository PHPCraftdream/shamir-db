use std::collections::{BTreeMap, BTreeSet};

use super::wire_dictionary_ledger::{
    adapter_lint_records, converted_types_from_source, is_covered, report, statuses,
    statuses_from_shards, validate_hooks, validate_named_set, validate_stale_pending, Status,
    EXPECTED_HOOK_COUNT,
};
use crate::wire::tests::wire_dictionary::scan::wire_dictionary_scan_tests::corpus;

#[test]
fn omitted_named_type_fails_production_ledger_validation() {
    let states = statuses().expect("checked-in shards are valid");
    let names = BTreeSet::from(["DbRequest".to_string(), "AbsentFixtureType".to_string()]);
    let error = validate_named_set(&names, &states).expect_err("omitted named type must fail");
    assert!(error.contains("AbsentFixtureType"), "{error}");
}
#[test]
fn duplicate_shards_fail_for_same_and_cross_shard_owner() {
    let named = BTreeSet::from(["X".to_string()]);
    let same =
        statuses_from_shards(&[("step_3", &["X", "X"])], &[], &named).expect_err("duplicate");
    assert!(same.contains("X") && same.contains("step_3"));
    let cross = statuses_from_shards(&[("step_3", &["X"]), ("step_4", &["X"])], &[], &named)
        .expect_err("duplicate");
    assert!(cross.contains("X") && cross.contains("step_4"));
}
#[test]
fn production_wire_mode_detector_rejects_stale_pending() {
    let converted = converted_types_from_source(
        "impl Serialize for DbRequest { fn serialize(&self) { is_wire_mode(); } }",
        "DbRequest",
    )
    .expect("production detector parse");
    let converted = BTreeSet::from_iter(converted.then_some("DbRequest".to_string()));
    let states = BTreeMap::from([("DbRequest".to_string(), Status::Pending(3))]);
    let error = validate_stale_pending(&states, &converted).expect_err("stale proof");
    assert!(
        error.contains("DbRequest") && error.contains("step_3"),
        "{error}"
    );
}
#[test]
fn adapter_lint_rejects_forbidden_source() {
    let error = adapter_lint_records(&[("ops/example.rs", "fn f() { IndexedKeys(x); }")])
        .expect_err("adapter");
    assert!(error.contains("ops/example.rs") && error.contains("IndexedKeys("));
    assert!(adapter_lint_records(&[("wire/codec/example.rs", "StrictIds(x);")]).is_ok());
}
#[test]
fn unknown_hook_fails_closed_through_production_registry() {
    let error = validate_hooks(&[("Example.field", "mystery_codec")]).expect_err("hook");
    assert!(error.contains("mystery_codec") && error.contains("Example.field"));
}
#[test]
fn scanner_hook_count_and_ledger_report_are_asserted_in_ci() {
    let corpus = corpus();
    let report = report(corpus).expect("production ledger report validates all inventories");
    assert_eq!(
        report.pending_by_step,
        BTreeMap::from([(3, 14usize), (4, 5), (5, 13), (6, 2), (7, 16)])
    );
    assert_eq!(report.named, 55);
    assert_eq!(report.classified, 5);
    assert_eq!(report.hooks, EXPECTED_HOOK_COUNT);
    assert_eq!(report.containers, 44);
    assert_eq!(report.named_descendants, 35);
    eprintln!(
        "wire ratchet asserted: pending={:?} terminals={} hooks={} containers={} descendants={}",
        report.pending_by_step,
        report.classified,
        report.hooks,
        report.containers,
        report.named_descendants
    );
}
#[test]
fn converted_and_classified_states_are_distinct() {
    let states = BTreeMap::from([
        ("Named".to_string(), Status::Classified),
        ("Ghost".to_string(), Status::Converted),
    ]);

    let (covered, highest) = is_covered(&states, &["Named", "Ghost"]).expect("resolved");
    assert!(covered && highest.is_none());
    assert!(is_covered(&states, &["Unlisted"]).is_err());
}
