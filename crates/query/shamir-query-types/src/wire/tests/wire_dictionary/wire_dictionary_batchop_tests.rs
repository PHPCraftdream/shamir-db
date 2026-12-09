//! Structured BatchOp pinning test. The snapshot `ops` array is compared with
//! the `corpus()` declaration order and the AST-parsed `define_op_kinds!`
//! invocation. All snapshot reads share the authorization scanner's cached
//! JSON document, and the macro source is located by its invocation AST.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::Deserialize;
use syn::parse::{Parse, ParseStream};
use syn::visit::Visit;

use super::scan::wire_dictionary_scan_authorization::{batchop_macro_path, snapshot_json};
use super::scan::wire_dictionary_scan_tests::batch_op_variant_payload_types;

#[derive(Deserialize, Debug, Clone)]
struct BatchOpEntry {
    variant: String,
    keys: Vec<String>,
    payload: String,
}

fn snapshot_path() -> PathBuf {
    super::scan::wire_dictionary_scan_authorization::snapshot_file().expect("wire snapshot path")
}

fn load_ops() -> Vec<BatchOpEntry> {
    let snapshot = snapshot_json().expect("wire snapshot parses");
    let ops = snapshot
        .get("types")
        .and_then(|types| types.get("BatchOp"))
        .and_then(|batch_op| batch_op.get("ops"))
        .cloned()
        .unwrap_or_else(|| {
            panic!(
                "snapshot {} has no BatchOp ops array",
                snapshot_path().display()
            )
        });
    serde_json::from_value(ops).unwrap_or_else(|error| {
        panic!(
            "cannot decode BatchOp ops array from {}: {error}",
            snapshot_path().display()
        )
    })
}

fn scan_batch_op_ops() -> Vec<(String, String)> {
    batch_op_variant_payload_types()
}

fn macro_op_key_pairs() -> Vec<(String, String)> {
    let macro_source =
        batchop_macro_path().expect("BatchOp pin identifies the define_op_kinds! source");
    let source = std::fs::read_to_string(&macro_source)
        .unwrap_or_else(|error| panic!("cannot read {}: {error}", macro_source.display()));
    let ast = syn::parse_file(&source)
        .unwrap_or_else(|error| panic!("cannot parse {}: {error}", macro_source.display()));
    let mut invocation = DefineOpKindsInvocation::default();
    invocation.visit_file(&ast);
    invocation.arms.unwrap_or_else(|| {
        panic!(
            "no define_op_kinds! invocation in {}",
            macro_source.display()
        )
    })
}

#[derive(Default)]
struct DefineOpKindsInvocation {
    arms: Option<Vec<(String, String)>>,
}

impl<'ast> Visit<'ast> for DefineOpKindsInvocation {
    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        if mac.path.is_ident("define_op_kinds") {
            assert!(
                self.arms.is_none(),
                "define_op_kinds! invoked more than once"
            );
            self.arms = Some(
                syn::parse2::<DefineOpKindsInput>(mac.tokens.clone())
                    .expect("define_op_kinds! arms match the pinned macro grammar")
                    .arms,
            );
        }
        syn::visit::visit_macro(self, mac);
    }
}

struct DefineOpKindsInput {
    arms: Vec<(String, String)>,
}

impl Parse for DefineOpKindsInput {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        let mut arms = Vec::new();
        while !input.is_empty() {
            let variant: syn::Ident = input.parse()?;
            input.parse::<syn::Token![=>]>()?;
            let key: syn::LitStr = input.parse()?;
            arms.push((variant.to_string(), key.value()));
            if input.is_empty() {
                break;
            }
            input.parse::<syn::Token![,]>()?;
        }
        Ok(Self { arms })
    }
}

fn compare_batch_op_ops(
    scan_ops: &[(String, String)],
    json_ops: &[BatchOpEntry],
    macro_pairs: &[(String, String)],
) -> Result<(), String> {
    if json_ops.len() != scan_ops.len() {
        return Err(format!(
            "wire type BatchOp ops array length: expected {} (declaration order), actual {} — protocol version change required",
            scan_ops.len(),
            json_ops.len()
        ));
    }
    for (index, ((scan_variant, scan_payload), entry)) in scan_ops.iter().zip(json_ops).enumerate()
    {
        if &entry.variant != scan_variant || entry.payload != *scan_payload {
            return Err(format!(
                "wire type BatchOp ops entry #{index}: expected (variant `{scan_variant}`, payload `{scan_payload}`), actual (variant `{}`, payload `{}`) — protocol version change required",
                entry.variant, entry.payload
            ));
        }
    }

    let macro_by_variant: BTreeMap<&str, &str> = macro_pairs
        .iter()
        .map(|(variant, key)| (variant.as_str(), key.as_str()))
        .collect();
    if macro_pairs.len() != macro_by_variant.len() {
        return Err(format!(
            "wire type BatchOp: define_op_kinds! declares {} arms but only {} distinct variants — duplicate match arms — protocol version change required",
            macro_pairs.len(),
            macro_by_variant.len()
        ));
    }
    for entry in json_ops {
        let expected = macro_by_variant.get(entry.variant.as_str()).ok_or_else(|| {
            format!(
                "wire type BatchOp ops entry (`{}`): no define_op_kinds! arm declares this variant — protocol version change required",
                entry.variant
            )
        })?;
        if entry.keys.len() != 1 || &entry.keys[0] != expected {
            return Err(format!(
                "wire type BatchOp ops entry (`{}`) discriminator keys: expected [\"{expected}\"] from define_op_kinds!, actual {:?} — protocol version change required",
                entry.variant, entry.keys
            ));
        }
    }
    for (variant, _) in macro_pairs {
        if !json_ops.iter().any(|entry| &entry.variant == variant) {
            return Err(format!(
                "wire type BatchOp: define_op_kinds! arm `{variant}` has no ops-array entry — protocol version change required"
            ));
        }
    }
    Ok(())
}

#[test]
fn batchop_ops_array_matches_scan_order_and_macro_keys() {
    compare_batch_op_ops(&scan_batch_op_ops(), &load_ops(), &macro_op_key_pairs())
        .unwrap_or_else(|error| panic!("{error}"));
}

#[test]
fn batchop_compare_is_non_vacuous() {
    let scan_ops = scan_batch_op_ops();
    let json_ops = load_ops();
    assert_eq!(json_ops.len(), scan_ops.len());
    assert!(
        json_ops.len() > 50,
        "BatchOp ops array is implausibly small"
    );

    let macro_pairs = macro_op_key_pairs();
    let mut mutated = json_ops.clone();
    let flip = mutated[0].keys[0].clone();
    mutated[0].keys[0] = format!("{flip}-mutated");
    let error = compare_batch_op_ops(&scan_ops, &mutated, &macro_pairs)
        .expect_err("a mutated discriminator key must fail the compare");
    assert!(
        error.contains("protocol version change required") && error.contains(&mutated[0].variant),
        "mutation failure must name the entry, got: {error}"
    );

    let mut truncated = json_ops;
    truncated.pop();
    assert!(compare_batch_op_ops(&scan_ops, &truncated, &macro_pairs).is_err());
}
