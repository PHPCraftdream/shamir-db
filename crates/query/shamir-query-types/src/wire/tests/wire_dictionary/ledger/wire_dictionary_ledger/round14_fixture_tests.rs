//! Round-14 fixtures: an owner mention of a named-only helper also counts
//! when it appears inside the inline module named by the owner's own
//! `#[wire_codec(named_with = "<module>")]` attribute. As everywhere else in
//! this round, every independent case is recorded into one aggregate message
//! and every rejection asserts the exact production error text.

use crate::wire::tests::wire_dictionary::ledger::wire_dictionary_ledger::validate_named_only_helper_source;

/// Aggregate every independent fixture outcome into one message: a failure is
/// only a recorded `String`, never an early panic.
fn record(failures: &mut Vec<String>, label: &str, outcome: &Result<(), String>) {
    if let Err(error) = outcome {
        failures.push(format!("{label}: {error}"));
    }
}

fn record_rejection<T>(
    failures: &mut Vec<String>,
    label: &str,
    outcome: Result<T, String>,
    expected: &str,
) {
    match outcome {
        Ok(_) => failures.push(format!("{label}: unexpectedly accepted")),
        Err(error) => {
            if error != expected {
                failures.push(format!(
                    "{label}: error {error:?} is not exactly {expected:?}"
                ));
            }
        }
    }
}

/// Exact production strings, emitted in
/// `core/named_only/helper_checks.rs::validate_named_only_helper_source`
/// ("must not derive Serialize" at line 403, "does not reference helper" at
/// line 413 — confirmed against the current file before these edits).
const NO_OWNER_REFERENCE: &str =
    "named-only owner BatchOp does not reference helper CancelRequestWire";
const HELPER_SERIALIZES: &str = "named-only helper CancelRequestWire must not derive Serialize";
fn helper_source() -> &'static str {
    "#[derive(Deserialize)] struct CancelRequestWire;"
}

/// Complete literal copy of the real batch shape that failed in integration:
/// the owner enum keeps `#[derive(WireCodec)]` plus
/// `#[wire_codec(crate = "crate", named_with = "named_form")]`, the hand
/// written named path lives in a private inline module `named_form` with
/// `serialize` and `deserialize` free functions, and the private helper
/// struct deriving `Deserialize` with `deny_unknown_fields` is declared
/// inside that module, called as `CancelRequestWire::deserialize(...)`. The
/// ACCEPT and REJECT variants are each a full, self-contained source text
/// (no interpolation), so both parse as valid Rust.
fn batch_shape_accept_source() -> &'static str {
    r#"
#[derive(WireCodec)]
#[wire_codec(crate = "crate", named_with = "named_form")]
enum BatchOp {
    Read(u8),
    CancelRequest(u64),
}

mod named_form {
    use super::*;

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct CancelRequestWire {
        cancel_request: u64,
    }

    pub fn serialize<S>(value: &BatchOp, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        match value {
            BatchOp::Read(inner) => inner.serialize(serializer),
            BatchOp::CancelRequest(inner) => inner.serialize(serializer),
        }
    }

    pub fn deserialize<D>(deserializer: D) -> Result<BatchOp, D::Error>
    where
        D: Deserializer<'de>,
    {
        let kind = u8::deserialize(deserializer)?;
        match kind {
            0 => Ok(BatchOp::Read(0)),
            1 => CancelRequestWire::deserialize(deserializer)
                .map(|value| BatchOp::CancelRequest(value.cancel_request)),
            _ => Err(D::Error::custom("unknown kind")),
        }
    }
}
"#
}

/// The identical shape with the helper call removed; also a complete,
/// self-contained, parseable source text.
fn batch_shape_reject_source() -> &'static str {
    r#"
#[derive(WireCodec)]
#[wire_codec(crate = "crate", named_with = "named_form")]
enum BatchOp {
    Read(u8),
    CancelRequest(u64),
}

mod named_form {
    use super::*;

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct CancelRequestWire {
        cancel_request: u64,
    }

    pub fn serialize<S>(value: &BatchOp, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        match value {
            BatchOp::Read(inner) => inner.serialize(serializer),
            BatchOp::CancelRequest(inner) => inner.serialize(serializer),
        }
    }

    pub fn deserialize<D>(deserializer: D) -> Result<BatchOp, D::Error>
    where
        D: Deserializer<'de>,
    {
        let kind = u8::deserialize(deserializer)?;
        match kind {
            0 => Ok(BatchOp::Read(0)),
            1 => Ok(BatchOp::CancelRequest(0)),
            _ => Err(D::Error::custom("unknown kind")),
        }
    }
}
"#
}

#[test]
fn named_module_mention_is_accepted_and_preserved_rejections_hold() {
    let mut failures = Vec::new();
    let helper = "CancelRequestWire";
    let owner = "BatchOp";
    let source = helper_source();

    record(
        &mut failures,
        "enum owner with named_with module mentioning the helper is accepted",
        &validate_named_only_helper_source(
            helper,
            owner,
            source,
            r#"
        #[derive(WireCodec)]
        #[wire_codec(named_with = "named_form")]
        enum BatchOp { Read(u8) }

        mod named_form {
            use super::*;
            fn decode(value: u8) -> u8 { CancelRequestWire::deserialize(value) }
        }
    "#,
        ),
    );

    record_rejection(
        &mut failures,
        "same source without the named_with attribute is rejected",
        validate_named_only_helper_source(
            helper,
            owner,
            source,
            r#"
        enum BatchOp { Read(u8) }

        mod named_form {
            use super::*;
            fn decode(value: u8) -> u8 { CancelRequestWire::deserialize(value) }
        }
    "#,
        ),
        NO_OWNER_REFERENCE,
    );

    record_rejection(
        &mut failures,
        "attribute naming a different module than the one mentioning the helper is rejected",
        validate_named_only_helper_source(
            helper,
            owner,
            source,
            r#"
        #[wire_codec(named_with = "named_form")]
        enum BatchOp { Read(u8) }

        mod named_form {
            use super::*;
            fn decode(value: u8) -> u8 { value }
        }

        mod other_form {
            use super::*;
            fn decode(value: u8) -> u8 { CancelRequestWire::deserialize(value) }
        }
    "#,
        ),
        NO_OWNER_REFERENCE,
    );

    record_rejection(
        &mut failures,
        "mention inside a cfg(test) module with the right name is rejected",
        validate_named_only_helper_source(
            helper,
            owner,
            source,
            r#"
        #[wire_codec(named_with = "named_form")]
        enum BatchOp { Read(u8) }

        impl Deserialize for BatchOp { fn deserialize(&self) {} }

        #[cfg(test)]
        mod named_form {
            use super::*;
            fn decode(value: u8) -> u8 { CancelRequestWire::deserialize(value) }
        }
    "#,
        ),
        NO_OWNER_REFERENCE,
    );

    record_rejection(
        &mut failures,
        "helper deriving Serialize is rejected even when mentioned from the named module",
        validate_named_only_helper_source(
            helper,
            owner,
            "#[derive(Deserialize, Serialize)] struct CancelRequestWire;",
            r#"
        #[derive(WireCodec)]
        #[wire_codec(named_with = "named_form")]
        enum BatchOp { Read(u8) }

        mod named_form {
            use super::*;
            fn decode(value: u8) -> u8 { CancelRequestWire::deserialize(value) }
        }
    "#,
        ),
        HELPER_SERIALIZES,
    );

    record(
        &mut failures,
        "struct owner with named_with is accepted the same way",
        &validate_named_only_helper_source(
            helper,
            owner,
            source,
            r#"
        #[derive(WireCodec)]
        #[wire_codec(named_with = "named_form")]
        struct BatchOp { read: u8 }

        mod named_form {
            use super::*;
            fn decode(value: u8) -> u8 { CancelRequestWire::deserialize(value) }
        }
    "#,
        ),
    );

    record(
        &mut failures,
        "named_with without any WireCodec derive is accepted independently of the derive",
        &validate_named_only_helper_source(
            helper,
            owner,
            source,
            r#"
        #[wire_codec(named_with = "named_form")]
        enum BatchOp { Read(u8) }

        mod named_form {
            use super::*;
            fn decode(value: u8) -> u8 { CancelRequestWire::deserialize(value) }
        }
    "#,
        ),
    );

    record(
        &mut failures,
        "named_with inside cfg_attr is accepted",
        &validate_named_only_helper_source(
            helper,
            owner,
            source,
            r#"
        #[derive(WireCodec)]
        #[cfg_attr(feature = "wire", wire_codec(named_with = "named_form"))]
        enum BatchOp { Read(u8) }

        mod named_form {
            use super::*;
            fn decode(value: u8) -> u8 { CancelRequestWire::deserialize(value) }
        }
    "#,
        ),
    );

    assert!(
        failures.is_empty(),
        "round-14 named-module fixture failures:\n{}",
        failures.join("\n")
    );
}

#[test]
fn real_batch_shape_named_module_mention_is_accepted() {
    let mut failures = Vec::new();
    let helper = "CancelRequestWire";
    let owner = "BatchOp";

    // In production both pinned names resolve to the same defining file, so
    // the identical full batch-shape source is passed as BOTH the helper
    // source and the owner source; the helper definition inside the module
    // is therefore counted exactly once from that same text.
    let source = batch_shape_accept_source();

    record(
        &mut failures,
        "faithful reduced batch shape is accepted",
        &validate_named_only_helper_source(helper, owner, source, source),
    );

    let source_without_call = batch_shape_reject_source();
    record_rejection(
        &mut failures,
        "the same shape without the helper call is rejected",
        validate_named_only_helper_source(helper, owner, source_without_call, source_without_call),
        NO_OWNER_REFERENCE,
    );

    assert!(
        failures.is_empty(),
        "round-14 real-shape fixture failures:\n{}",
        failures.join("\n")
    );
}

#[test]
fn named_with_module_resolves_at_owner_lexical_scope_and_skips_cfg_test_arms() {
    let mut failures = Vec::new();
    let helper = "CancelRequestWire";
    let owner = "BatchOp";
    let source = helper_source();

    // (a) A nested same-name module inside an unrelated earlier module
    // mentions the helper, but the real direct sibling `named_form` at the
    // owner's own scope does not. The checker must resolve `named_with`
    // at the owner's exact lexical parent scope, so this is rejected.
    record_rejection(
        &mut failures,
        "nested unrelated same-name module cannot satisfy the owner's named_with",
        validate_named_only_helper_source(
            helper,
            owner,
            source,
            r#"
        #[derive(WireCodec)]
        #[wire_codec(named_with = "named_form")]
        enum BatchOp { Read(u8) }

        mod unrelated {
            mod named_form {
                fn decode(value: u8) -> u8 { CancelRequestWire::deserialize(value) }
            }
        }

        mod named_form {
            fn decode(value: u8) -> u8 { value }
        }
    "#,
        ),
        NO_OWNER_REFERENCE,
    );

    // (b) The same decoy nested module still exists, but now the real
    // direct sibling `named_form` at the owner's scope mentions the helper,
    // so the owner is accepted.
    record(
        &mut failures,
        "real sibling named module mention is accepted despite the nested decoy",
        &validate_named_only_helper_source(
            helper,
            owner,
            source,
            r#"
        #[derive(WireCodec)]
        #[wire_codec(named_with = "named_form")]
        enum BatchOp { Read(u8) }

        mod unrelated {
            mod named_form {
                fn decode(value: u8) -> u8 { value }
            }
        }

        mod named_form {
            fn decode(value: u8) -> u8 { CancelRequestWire::deserialize(value) }
        }
    "#,
        ),
    );

    // (c) The only helper mention sits on a `#[cfg(test)]` match arm inside
    // the real sibling named module; cfg(test) arms must be skipped, so this
    // is rejected with the owner-reference error.
    record_rejection(
        &mut failures,
        "helper mention only on a cfg(test) match arm is rejected",
        validate_named_only_helper_source(
            helper,
            owner,
            source,
            r#"
        #[derive(WireCodec)]
        #[wire_codec(named_with = "named_form")]
        enum BatchOp { Read(u8) }

        mod named_form {
            fn decode(value: u8) -> u8 {
                match value {
                    #[cfg(test)]
                    1 => CancelRequestWire::deserialize(value),
                    _ => value,
                }
            }
        }
    "#,
        ),
        NO_OWNER_REFERENCE,
    );

    // The existing expression-level cfg(test) skipping stays effective: the
    // only mention is a `#[cfg(test)]`-attributed block expression used as a
    // match arm body (the arm itself carries no attributes).
    record_rejection(
        &mut failures,
        "helper mention only in a cfg(test)-attributed block expression is rejected",
        validate_named_only_helper_source(
            helper,
            owner,
            source,
            r#"
        #[derive(WireCodec)]
        #[wire_codec(named_with = "named_form")]
        enum BatchOp { Read(u8) }

        mod named_form {
            fn decode(value: u8) -> u8 {
                match value {
                    1 => #[cfg(test)] { CancelRequestWire::deserialize(value) },
                    _ => value,
                }
            }
        }
    "#,
        ),
        NO_OWNER_REFERENCE,
    );

    assert!(
        failures.is_empty(),
        "round-14 lexical-scope fixture failures:\n{}",
        failures.join("\n")
    );
}
