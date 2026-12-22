//! Every registry name is classified, and both independent signature tables
//! agree with each other and with the registry.

use std::collections::BTreeSet;

use shamir_lang::sem::{ScalarStatus, ScalarType, SCALAR_LEDGER, SCALAR_SIGNATURES};
use shamir_types::types::value::QueryValue;

use crate::builtin::builtin_scalars;
use crate::builtin::scalar_call::{ScalarKind, ALLOWED_SCALARS};

fn language_type(kind: ScalarKind) -> ScalarType {
    match kind {
        ScalarKind::Str => ScalarType::String,
        ScalarKind::Int => ScalarType::I64,
        ScalarKind::Bool => ScalarType::Bool,
    }
}

fn sample(kind: ScalarType) -> QueryValue {
    match kind {
        ScalarType::String => QueryValue::Str("a".to_string()),
        ScalarType::I64 => QueryValue::Int(2),
        ScalarType::Bool => QueryValue::Bool(true),
    }
}

/// A value the function must refuse in place of `kind`.
fn wrong_sample(kind: ScalarType) -> QueryValue {
    match kind {
        ScalarType::String => QueryValue::Int(1),
        ScalarType::I64 | ScalarType::Bool => QueryValue::Str("x".to_string()),
    }
}

fn has_kind(value: &QueryValue, kind: ScalarType) -> bool {
    matches!(
        (kind, value),
        (ScalarType::String, QueryValue::Str(_))
            | (ScalarType::I64, QueryValue::Int(_))
            | (ScalarType::Bool, QueryValue::Bool(_))
    )
}

#[test]
fn every_registry_name_is_classified() {
    let mut listed: BTreeSet<String> = SCALAR_SIGNATURES
        .iter()
        .map(|entry| entry.name.to_string())
        .collect();
    for group in SCALAR_LEDGER {
        for name in group.names {
            listed.insert(format!("{}/{name}", group.folder));
        }
    }
    let registered: BTreeSet<String> = builtin_scalars()
        .names()
        .into_iter()
        .map(str::to_string)
        .collect();
    let unclassified: Vec<_> = registered.difference(&listed).collect();
    assert!(
        unclassified.is_empty(),
        "classify these registry functions as enabled, staged or excluded: {unclassified:?}"
    );
    let stale: Vec<_> = listed.difference(&registered).collect();
    assert!(stale.is_empty(), "listed but not registered: {stale:?}");
}

#[test]
fn enabled_entries_match_registry_arity_and_purity() {
    for signature in SCALAR_SIGNATURES {
        let entry = builtin_scalars()
            .get(signature.name)
            .unwrap_or_else(|| panic!("{} is not registered", signature.name));
        assert!(entry.pure && entry.deterministic, "{}", signature.name);
        assert_eq!(entry.min_args, signature.params.len(), "{}", signature.name);
        assert_eq!(
            entry.max_args,
            Some(signature.params.len()),
            "{}",
            signature.name
        );
    }
}

#[test]
fn impure_or_nondeterministic_functions_are_excluded() {
    for name in builtin_scalars().names() {
        let entry = builtin_scalars().get(name).expect("listed name");
        if entry.pure && entry.deterministic {
            continue;
        }
        let excluded = SCALAR_LEDGER.iter().any(|group| {
            group.status == ScalarStatus::Excluded
                && name.split_once('/').is_some_and(|(folder, plain)| {
                    folder == group.folder && group.names.contains(&plain)
                })
        });
        assert!(excluded, "{name} is impure and must be excluded");
    }
}

#[test]
fn host_allowlist_equals_the_compiler_table() {
    let host: Vec<(&str, Vec<ScalarType>, ScalarType)> = ALLOWED_SCALARS
        .iter()
        .map(|entry| {
            let params = entry.params.iter().copied().map(language_type).collect();
            (entry.name, params, language_type(entry.result))
        })
        .collect();
    let compiler: Vec<(&str, Vec<ScalarType>, ScalarType)> = SCALAR_SIGNATURES
        .iter()
        .map(|entry| (entry.name, entry.params.to_vec(), entry.result))
        .collect();
    assert_eq!(host, compiler);
}

#[test]
fn registry_behaviour_matches_the_declared_types() {
    for signature in SCALAR_SIGNATURES {
        let good: Vec<QueryValue> = signature.params.iter().copied().map(sample).collect();
        let value = builtin_scalars()
            .call(signature.name, &good)
            .unwrap_or_else(|error| panic!("{}: {error}", signature.name));
        assert!(
            has_kind(&value, signature.result),
            "{}: {value:?}",
            signature.name
        );
        for (position, &kind) in signature.params.iter().enumerate() {
            let mut bad = good.clone();
            bad[position] = wrong_sample(kind);
            assert!(
                builtin_scalars().call(signature.name, &bad).is_err(),
                "{} accepts a wrong argument {position}",
                signature.name
            );
        }
    }
}
