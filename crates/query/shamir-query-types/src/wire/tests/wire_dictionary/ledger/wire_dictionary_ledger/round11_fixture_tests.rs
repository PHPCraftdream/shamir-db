use crate::wire::tests::wire_dictionary::ledger::wire_dictionary_ledger::{
    converted_types_from_sources, statuses_from_shards_classified,
    validate_named_only_helper_source, validate_named_only_helper_state,
    validate_plain_struct_drift_proof_evidence, validate_plain_struct_drift_proofs_for, Status,
};
use crate::wire::tests::wire_dictionary::scan::wire_dictionary_scan_tests::corpus;
use crate::wire::tests::wire_dictionary::scan::wire_dictionary_scan_typegraph::{
    source_impl_kind_from_source, SourceImplKind,
};
use std::collections::{BTreeMap, BTreeSet};

#[test]
fn secret_string_terminal_is_named_and_cannot_remain_pending() {
    let named = BTreeSet::from(["SecretString".to_string()]);
    let state = statuses_from_shards_classified(&[], &["SecretString"], &[], &[], &[], &named)
        .expect("named terminal");
    assert!(state.contains_key("SecretString"));

    let collision = statuses_from_shards_classified(
        &[("step_5", &["SecretString"])],
        &["SecretString"],
        &[],
        &[],
        &[],
        &named,
    )
    .expect_err("terminal cannot also be pending");
    assert!(collision.contains("SecretString") && collision.contains("step_5.txt"));

    let unnamed =
        statuses_from_shards_classified(&[], &["SecretString"], &[], &[], &[], &BTreeSet::new())
            .expect_err("terminal must name a snapshot type");
    assert!(unnamed.contains("SecretString") && unnamed.contains("not a named snapshot type"));
}

#[test]
fn named_only_helper_rejects_serialize_owner_omission_and_ledger_overlap() {
    let owner = "impl Deserialize for BatchOp { fn deserialize(&self) { CancelRequestWire::deserialize(); } }";
    let source = "#[derive(Deserialize)] struct CancelRequestWire;";
    assert!(
        validate_named_only_helper_source("CancelRequestWire", "BatchOp", source, owner).is_ok()
    );

    let derives_serialize = "#[derive(Deserialize, Serialize)] struct CancelRequestWire;";
    assert!(validate_named_only_helper_source(
        "CancelRequestWire",
        "BatchOp",
        derives_serialize,
        owner
    )
    .expect_err("Serialize derive rejected")
    .contains("must not derive Serialize"));

    assert!(validate_named_only_helper_source(
        "CancelRequestWire",
        "BatchOp",
        source,
        "impl Deserialize for BatchOp {}"
    )
    .expect_err("owner omits helper")
    .contains("does not reference helper"));

    assert!(validate_named_only_helper_source(
        "CancelRequestWire",
        "BatchOp",
        source,
        "impl Deserialize for BatchOp { fn deserialize(&self) { #[cfg(test)] { CancelRequestWire::deserialize(); } } }"
    )
    .expect_err("owner helper mention only under cfg(test)")
    .contains("does not reference helper"));

    let cfg_test_mod_definition = r#"
        #[cfg(test)]
        mod tests {
            #[derive(Deserialize, Serialize)]
            struct CancelRequestWire;
        }
    "#;
    let cfg_test_mod_error = validate_named_only_helper_source(
        "CancelRequestWire",
        "BatchOp",
        cfg_test_mod_definition,
        owner,
    )
    .expect_err("helper definition only in cfg(test) module is not production evidence");
    assert!(cfg_test_mod_error.contains("must have exactly one definition"));

    let cfg_test_mod_owner = r#"
        impl Deserialize for BatchOp {
            fn deserialize(&self) {}
        }
        #[cfg(test)]
        mod tests {
            impl Deserialize for BatchOp {
                fn deserialize(&self) { CancelRequestWire::deserialize(); }
            }
        }
    "#;
    assert!(validate_named_only_helper_source(
        "CancelRequestWire",
        "BatchOp",
        source,
        cfg_test_mod_owner
    )
    .expect_err("owner helper mention only in cfg(test) module")
    .contains("does not reference helper"));

    let pending = statuses_from_shards_classified(
        &[("step_4", &["CancelRequestWire"])],
        &[],
        &[("CancelRequestWire", "BatchOp")],
        &[],
        &[],
        &BTreeSet::from(["CancelRequestWire".to_string()]),
    )
    .expect_err("helper cannot overlap pending");
    assert!(pending.contains("CancelRequestWire") && pending.contains("step_4.txt"));

    let states = BTreeMap::from([("CancelRequestWire".to_string(), Status::Classified)]);
    assert!(validate_named_only_helper_state(
        "CancelRequestWire",
        &states,
        &BTreeSet::from(["CancelRequestWire".to_string()])
    )
    .expect_err("helper cannot overlap converted")
    .contains("also detected as converted"));
}

#[test]
fn plain_struct_drift_proof_requires_struct_plain_derive_and_textual_test_evidence() {
    let source = "#[derive(Serialize, Deserialize)] struct Synthetic { field: u8 }";
    let kind = source_impl_kind_from_source(source, "Synthetic").expect("source classification");
    assert_eq!(kind, SourceImplKind::PlainDerived);
    assert!(validate_plain_struct_drift_proof_evidence(
        "Synthetic",
        "wire/tests/synthetic.rs",
        "struct",
        kind,
        true,
        Some(
            "fn check(value: Synthetic) { let _ = wire_encode(&value); let _ = wire_decode::<Synthetic>(&[]); }",
        )
    )
    .is_ok());

    assert!(validate_plain_struct_drift_proof_evidence(
        "Synthetic",
        "missing.rs",
        "struct",
        kind,
        false,
        None
    )
    .expect_err("missing active test path")
    .contains("missing"));

    for text in [
        "fn check(v: u8) { let _ = wire_encode(&v); let _ = wire_decode::<u8>(&[]); }",
        "fn check(value: Synthetic) { let _ = wire_decode::<Synthetic>(&[]); }",
        "fn check(value: Synthetic) { let _ = wire_encode(&value); }",
    ] {
        assert!(validate_plain_struct_drift_proof_evidence(
            "Synthetic",
            "wire/tests/synthetic.rs",
            "struct",
            kind,
            true,
            Some(text)
        )
        .is_err());
    }

    let enum_kind = source_impl_kind_from_source(
        "#[derive(Serialize, Deserialize)] enum Synthetic { A }",
        "Synthetic",
    )
    .expect("enum classification");
    assert!(validate_plain_struct_drift_proof_evidence(
        "Synthetic",
        "wire/tests/synthetic.rs",
        "enum",
        enum_kind,
        true,
        Some(
            "fn check(value: Synthetic) { let _ = wire_encode(&value); let _ = wire_decode::<Synthetic>(&[]); }",
        )
    )
    .expect_err("enum cannot be listed as struct proof")
    .contains("snapshot kind struct"));

    let parse_error = validate_plain_struct_drift_proof_evidence(
        "Synthetic",
        "wire/tests/synthetic.rs",
        "struct",
        kind,
        true,
        Some("fn broken() {"),
    )
    .expect_err("malformed test text fails closed");
    assert!(parse_error.contains("test file does not parse as Rust"));
}

#[test]
fn wire_mode_manual_proof_ignores_nested_cfg_test_and_keeps_production() {
    let selected = "src/ops/example.rs";
    let fixtures = [
        ("impl Serialize for Synthetic { #[cfg(test)] fn serialize(&self) { is_wire_mode(); } } impl Deserialize for Synthetic { fn deserialize(&self) {} }", false),
        ("impl Serialize for Synthetic { fn serialize(&self) { is_wire_mode(); } } impl Deserialize for Synthetic { fn deserialize(&self) { is_wire_mode(); } }", true),
        ("impl Serialize for Synthetic { fn serialize(&self) { #[cfg(not(test))] { is_wire_mode(); } } } impl Deserialize for Synthetic { fn deserialize(&self) { #[cfg(not(test))] { is_wire_mode(); } } }", true),
        ("impl Serialize for Synthetic { fn serialize(&self) { #[cfg(test)] { is_wire_mode(); } } } impl Deserialize for Synthetic { fn deserialize(&self) { #[cfg(test)] { is_wire_mode(); } } }", false),
        ("impl Serialize for Synthetic { fn serialize(&self) { let _ = { #[cfg(test)] is_wire_mode() }; } } impl Deserialize for Synthetic { fn deserialize(&self) {} }", false),
    ];
    for (source, expected) in fixtures {
        let result = converted_types_from_sources(&[(selected, source)], selected, "Synthetic");
        assert_eq!(
            result.is_ok_and(|converted| converted),
            expected,
            "{source}"
        );
    }
}

#[test]
fn inactive_proof_list_does_not_require_sibling_test_file() {
    validate_plain_struct_drift_proofs_for(corpus(), &[])
        .expect("empty/inactive proof list does not resolve a sibling path");
}
