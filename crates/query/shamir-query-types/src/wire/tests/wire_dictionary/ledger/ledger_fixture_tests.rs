use crate::wire::tests::wire_dictionary::ledger::wire_dictionary_ledger::{
    adapter_lint_test_records, adapter_lint_workspace, converted_types_from_source, is_covered,
    report, statuses, statuses_from_shards, validate_hooks, validate_named_set,
    validate_stale_pending, Status, EXPECTED_HOOK_COUNT,
};
use crate::wire::tests::wire_dictionary::scan::wire_dictionary_scan_tests::corpus;
use std::collections::{BTreeMap, BTreeSet};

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
fn converted_shard_state_is_three_way_and_reports_stale_file() {
    let named = BTreeSet::from(["Synthetic".to_string()]);
    let converted = BTreeSet::from(["Synthetic".to_string()]);
    let pending =
        statuses_from_shards(&[("step_3", &["Synthetic"])], &[], &named).expect("pending row");
    let error = validate_stale_pending(&pending, &converted).expect_err("stale row");
    assert!(
        error.contains("Synthetic") && error.contains("step_3.txt"),
        "{error}"
    );

    let mut removed = statuses_from_shards(&[], &[], &named).expect("removed row");
    removed.insert("Synthetic".to_string(), Status::Converted);
    validate_named_set(&named, &removed).expect("converted without shard passes");

    let unlisted = statuses_from_shards(&[], &[], &named).expect("no shard row");
    assert!(validate_named_set(&named, &unlisted)
        .expect_err("unconverted no-shard named type fails")
        .contains("Synthetic"));
}

#[test]
fn scanner_detects_converted_types_from_source_ast_forms() {
    for source in [
        "// is_wire_mode()",
        "const S: &str = \"is_wire_mode()\";",
        "#[cfg(test)] mod t { fn f(){ is_wire_mode(); } }",
        "impl Other for Synthetic { fn f(&self){ is_wire_mode(); } }",
        "fn is_wire_mode() {} impl Serialize for Synthetic { fn serialize(&self){} }",
    ] {
        assert!(
            !converted_types_from_source(source, "Synthetic").expect("parse"),
            "{source}"
        );
    }
    for source in [
        "#[derive(prefix::WireCodec)] struct Synthetic;",
        "#[cfg_attr(feature=\"x\", derive(prefix::WireCodec))] struct Synthetic;",
        "impl Serialize for Synthetic { fn serialize(&self){ module::is_wire_mode(); } }",
        "const _: () = { impl Deserialize for Synthetic { fn deserialize(&self){ module::is_wire_mode(); } } };",
        "external_enum!(Synthetic => SyntheticWire { Variant = 4 });",
    ] {
        assert!(converted_types_from_source(source, "Synthetic").expect("parse"), "{source}");
    }
    assert!(
        converted_types_from_source("#[derive(WireCodec)] struct Synthetic;", "Other")
            .is_ok_and(|converted| !converted)
    );
    assert!(converted_types_from_source(
        "#[cfg_attr(x, derive(WireCodec))] struct Synthetic;",
        "Synthetic"
    )
    .is_ok());
    assert!(
        converted_types_from_source("#[derive(WireCodec)] struct Synthetic {", "Synthetic")
            .is_err()
    );
}

#[test]
fn adapter_lint_uses_ast_path_filter_and_detects_constructor_forms() {
    for (path, source) in [
        ("ops/example.rs", "fn f(){ IndexedKeys (x); }"),
        ("ops/example.rs", "fn f(){ IndexedKeys { inner: x }; }"),
        (
            "ops/example.rs",
            "use crate::IndexedKeys as K; fn f(){ K(x); }",
        ),
        ("ops/example.rs", "fn f(){ StrictIds::<D>::new(d); }"),
        ("ops/example.rs", "fn f(){ StrictIds::<_>::new(d); }"),
    ] {
        let error = adapter_lint_test_records(&[(path, source)]).expect_err("adapter constructor");
        assert!(error.contains(path), "{error}");
    }
    adapter_lint_test_records(&[(
        "src/wire/codec/example.rs",
        "fn f(){ StrictIds::<D>::new(d); }",
    )])
    .expect("approved codec source");
    adapter_lint_workspace().expect("workspace AST lint passes");
}

#[test]
fn scanner_hook_count_and_ledger_report_are_asserted_in_ci() {
    let report = report(corpus()).expect("production ledger report validates all inventories");
    assert_eq!(
        report.pending_by_step,
        BTreeMap::from([(3, 14usize), (4, 5), (5, 13), (6, 2), (7, 16)])
    );
    assert_eq!(report.named, 55);
    assert_eq!(report.classified, 5);
    assert_eq!(report.hooks, EXPECTED_HOOK_COUNT);
    assert_eq!(report.containers, 44);
    assert_eq!(report.named_descendants, 35);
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

#[test]
fn unsupported_scanner_hooks_fail_closed() {
    let remote = crate::wire::tests::wire_dictionary::scan::wire_dictionary_scan_source::validate_source_fixture(
        "#[serde(remote = \"ForeignType\")] struct RemoteFixture { value: u32 }",
    )
    .expect_err("remote foreign is rejected by the source scanner");
    assert!(
        remote.contains("remote") && remote.contains("RemoteFixture"),
        "{remote}"
    );
    let unknown = crate::wire::tests::wire_dictionary::scan::wire_dictionary_scan_source::validate_source_fixture(
        "#[serde(unknown_wire_hook)] struct UnknownFixture { value: u32 }",
    )
    .expect_err("unknown serde key is rejected by the source scanner");
    assert!(unknown.contains("unknown_wire_hook"), "{unknown}");

    let flatten = crate::wire::tests::wire_dictionary::scan::wire_dictionary_scan_source::validate_source_fixture(
        "#[serde(flatten)] struct FlattenFixture { value: u32 }",
    )
    .expect_err("unsupported container hook is rejected by the source scanner");
    assert!(
        flatten.contains("flatten") && flatten.contains("FlattenFixture"),
        "{flatten}"
    );
}
