use syn::DeriveInput;

fn check(source: &str) -> Result<super::super::analyze::Model, syn::Error> {
    super::super::analyze::analyze(
        syn::parse_str::<DeriveInput>(source).expect("valid derive input"),
    )
}

fn rejects(source: &str, enum_name: &str, variant: &str, marker: &str) {
    let Err(error) = check(source) else {
        panic!("unsupported shape must be rejected");
    };
    let error = error.to_string();
    assert!(error.contains(enum_name), "{error}");
    assert!(error.contains(variant), "{error}");
    assert!(error.contains(marker), "{error}");
}

#[test]
fn accepts_and_preserves_container_attribute_contract() {
    let internal = check(r#"#[serde(remote = "Self", tag = "op", rename_all = "snake_case", deny_unknown_fields)] enum A { Unit, New(String), Pair { #[serde(default, skip_serializing_if = "Option::is_none", alias = "old")] value: Option<u8> } }"#).unwrap();
    assert_eq!(internal.name, "A");
    assert!(internal.deny_unknown_fields);
    for expected in ["tag", "rename_all", "deny_unknown_fields"] {
        assert!(internal
            .remote_attrs
            .iter()
            .any(|meta| meta.path().is_ident(expected)));
    }
    let adjacent = check(r#"#[serde(remote = "Self", tag = "kind", content = "value", rename_all = "snake_case")] enum B { Unit, New(String) }"#).unwrap();
    assert!(adjacent
        .remote_attrs
        .iter()
        .any(|meta| meta.path().is_ident("content")));
    let overridden = check(
        r#"#[serde(remote = "Self", tag = "op")] #[wire_codec(crate = "crate")] enum C { Unit }"#,
    )
    .unwrap();
    assert_eq!(overridden.crate_path, syn::parse_quote!(crate));
}

#[test]
fn accepts_an_untagged_container_and_keeps_the_attribute_for_the_named_path() {
    let model = check(
        r#"#[serde(remote = "Self", untagged)] enum Leaf { Unit, Number(u8), Pair { left: u8 } }"#,
    )
    .unwrap();
    assert!(model
        .remote_attrs
        .iter()
        .any(|meta| meta.path().is_ident("untagged")));
}

#[test]
fn rejects_generics_and_lifetimes() {
    rejects(
        r#"#[serde(remote = "Self", tag = "op")] enum Generic<T> { V(T) }"#,
        "Generic",
        "<enum>",
        "generics/lifetimes",
    );
    rejects(
        r#"#[serde(remote = "Self", tag = "op")] enum Borrowed<'a> { V(&'a str) }"#,
        "Borrowed",
        "<enum>",
        "generics/lifetimes",
    );
}

#[test]
fn rejects_unsupported_container_forms_and_conversions() {
    for (source, attribute) in [
        (
            r#"#[serde(remote = "Self", tag = "op", untagged)] enum Untagged { V(u8) }"#,
            "untagged",
        ),
        (
            r#"#[serde(remote = "Self", tag = "op", flatten)] enum Flatten { V }"#,
            "flatten",
        ),
        (
            r#"#[serde(remote = "Self", tag = "op", transparent)] enum Transparent { V }"#,
            "transparent",
        ),
        (
            r#"#[serde(remote = "Self", tag = "op", from = "String")] enum From { V }"#,
            "from",
        ),
        (
            r#"#[serde(remote = "Self", tag = "op", try_from = "String")] enum TryFrom { V }"#,
            "try_from",
        ),
        (
            r#"#[serde(remote = "Self", tag = "op", into = "String")] enum Into { V }"#,
            "into",
        ),
        (
            r#"#[serde(remote = "Self", tag = "op", bound = "T")] enum Bound { V }"#,
            "bound",
        ),
    ] {
        let error = check(source).unwrap_err().to_string();
        assert!(error.contains(attribute), "{error}");
    }
    let error = check(r#"#[serde(tag = "op")] enum NoRemote { V }"#).unwrap_err();
    assert_eq!(
        error.to_string(),
        "WireCodec rejects enum `NoRemote`, variant `<enum>`, attribute/shape `remote = \"Self\"`"
    );
    let error =
        check(r#"#[serde(remote = "Other", tag = "op")] enum WrongRemote { V }"#).unwrap_err();
    assert_eq!(
        error.to_string(),
        "WireCodec rejects enum `WrongRemote`, variant `<enum>`, attribute/shape `remote`"
    );
    let error = check(r#"#[serde(remote = "Self")] enum NoTag { V }"#).unwrap_err();
    assert_eq!(
        error.to_string(),
        "WireCodec rejects enum `NoTag`, variant `<enum>`, attribute/shape `tag`"
    );
    let error = check(r#"#[serde(remote = "Self", content = "value")] enum ContentOnly { V }"#)
        .unwrap_err();
    // `content` without `tag` is reported as the missing `tag`.
    assert_eq!(
        error.to_string(),
        "WireCodec rejects enum `ContentOnly`, variant `<enum>`, attribute/shape `tag`"
    );
}

#[test]
fn rejects_direct_self_recursive_newtype_payloads() {
    for source in [
        r#"#[serde(remote = "Self", tag = "op")] enum Loop { Direct(Loop) }"#,
        r#"#[serde(remote = "Self", tag = "op")] enum Loop { Boxed(Box<Loop>) }"#,
        r#"#[serde(remote = "Self", tag = "op")] enum Loop { Optional(Option<Loop>) }"#,
        r#"#[serde(remote = "Self", tag = "op")] enum Loop { Direct(Self) }"#,
        r#"#[serde(remote = "Self", tag = "op")] enum Loop { Boxed(Box<Self>) }"#,
        r#"#[serde(remote = "Self", tag = "op")] enum Loop { Optional(Option<Self>) }"#,
    ] {
        let error = check(source).unwrap_err().to_string();
        assert!(error.contains("Loop"), "{error}");
        assert!(error.contains("newtype payload"), "{error}");
    }
}

#[test]
fn rejects_variant_shapes_and_attributes_with_enum_variant_and_attribute_in_error() {
    rejects(
        r#"#[serde(remote = "Self", tag = "op")] enum Other { #[serde(other)] V }"#,
        "Other",
        "V",
        "other",
    );
    rejects(
        r#"#[serde(remote = "Self", tag = "op")] enum Tuple { Values(u8, u8) }"#,
        "Tuple",
        "Values",
        "tuple variant shape",
    );
    rejects(
        r#"#[serde(remote = "Self", tag = "op")] enum Variant { #[serde(skip)] V }"#,
        "Variant",
        "V",
        "skip",
    );
    rejects(
        r#"#[serde(remote = "Self", tag = "op")] enum Field { V { #[serde(flatten)] value: u8 } }"#,
        "Field",
        "V",
        "flatten",
    );
    for attribute in ["skip_serializing", "skip_deserializing", "borrow"] {
        rejects(
            &format!(
                r#"#[serde(remote = "Self", tag = "op")] enum Skipped {{ V {{ #[serde({attribute})] value: u8 }} }}"#
            ),
            "Skipped",
            "V",
            attribute,
        );
    }
    rejects(
        r#"#[serde(remote = "Self", tag = "op")] enum Rename { #[serde(untagged)] V(u8) }"#,
        "Rename",
        "V",
        "untagged",
    );
}

#[test]
fn rejects_every_serde_attribute_on_a_newtype_payload_field() {
    for attribute in [
        r#"with = "serde_bytes""#,
        r#"deserialize_with = "check""#,
        r#"serialize_with = "check""#,
        "default",
        r#"rename = "x""#,
    ] {
        rejects(
            &format!(
                r#"#[serde(remote = "Self", tag = "op", content = "v")] enum Payload {{ Value(#[serde({attribute})] Vec<u8>) }}"#
            ),
            "Payload",
            "Value",
            "newtype payload attribute",
        );
    }
    check(r#"#[serde(remote = "Self", tag = "op", content = "v")] enum Plain { Value(Vec<u8>) }"#)
        .unwrap();
}

#[test]
fn named_with_acceptance_and_rejection_matrix() {
    let model = check(
        r#"#[wire_codec(named_with = "crate::handwritten")] enum Custom { Unit, Value(String), Struct { value: u8 } }"#,
    )
    .unwrap();
    assert_eq!(model.name, "Custom");
    assert_eq!(
        model.named_with,
        Some(syn::parse_quote!(crate::handwritten))
    );
    assert!(model.remote_attrs.is_empty());

    for (serde_attr, conflict) in [
        (r#"remote = "Self""#, "remote"),
        (r#"tag = "kind""#, "tag"),
        (r#"content = "value""#, "content"),
        ("untagged", "untagged"),
    ] {
        let source = format!(
            r#"#[serde({serde_attr})] #[wire_codec(named_with = "crate::handwritten")] enum Conflict {{ Unit }}"#
        );
        let error = check(&source).unwrap_err().to_string();
        assert_eq!(
            error,
            format!("WireCodec rejects enum `Conflict`: `named_with` cannot be combined with `{conflict}`")
        );
    }

    for (source, expected) in [
        (
            r#"#[wire_codec(named_with = "crate::first", named_with = "crate::second")] enum Duplicate { Unit }"#,
            "WireCodec rejects enum `Duplicate`: `named_with` may be specified only once",
        ),
        (
            r#"#[wire_codec(named_with)] enum MissingValue { Unit }"#,
            "WireCodec rejects enum `MissingValue`: `named_with` must be a string literal containing a module path",
        ),
        (
            r#"#[wire_codec(named_with = 7)] enum NonString { Unit }"#,
            "WireCodec rejects enum `NonString`: `named_with` must be a string literal containing a module path",
        ),
        (
            r#"#[wire_codec(named_with = "crate::not-a-path")] enum BadPath { Unit }"#,
            "WireCodec rejects enum `BadPath`: `named_with` must be a string literal containing a module path",
        ),
    ] {
        assert_eq!(check(source).unwrap_err().to_string(), expected);
    }
    let duplicate = check(
        r#"#[wire_codec(named_with = "crate::one")] #[wire_codec(named_with = "crate::two")] enum DuplicateAttrs { Unit }"#,
    )
    .unwrap_err()
    .to_string();
    assert_eq!(
        duplicate,
        "WireCodec rejects enum `DuplicateAttrs`: `named_with` may be specified only once"
    );

    for (source, expected) in [
        (
            r#"#[wire_codec(named_with = "crate::named")] struct NotEnum { value: u8 }"#,
            "WireCodec rejects enum `NotEnum`, variant `<enum>`, attribute/shape `non-enum input`",
        ),
        (
            r#"#[wire_codec(named_with = "crate::named")] enum Tuple { Values(u8, u8) }"#,
            "WireCodec rejects enum `Tuple`, variant `Values`, attribute/shape `tuple variant shape`",
        ),
    ] {
        assert_eq!(check(source).unwrap_err().to_string(), expected);
    }
}

#[test]
fn default_mode_assigns_declaration_indexes() {
    let model = check(
        r#"#[serde(remote = "Self", tag = "op")] enum Indexed { Unit, New(u8), Named { value: u8 } }"#,
    )
    .unwrap();
    assert_eq!(model.variant_ids, vec![0, 1, 2]);
    assert!(model.reserved_ids.is_empty());
}

#[test]
fn explicit_ids_accept_reserved_and_combine_with_existing_attributes() {
    let model = check(
        r#"#[serde(remote = "Self", tag = "op")] #[wire_codec(crate = "crate", explicit_ids)] #[wire_codec(reserved(13, 14, 15, 16))] enum Explicit { #[wire_codec(id = 2)] Unit, #[wire_codec(id = 40)] New(u8), #[wire_codec(id = 100)] Named { value: u8 } }"#,
    )
    .unwrap();
    assert_eq!(model.crate_path, syn::parse_quote!(crate));
    assert_eq!(model.variant_ids, vec![2, 40, 100]);
    assert_eq!(model.reserved_ids, vec![13, 14, 15, 16]);

    let named = check(
        r#"#[wire_codec(named_with = "crate::handwritten")] #[wire_codec(explicit_ids, reserved(15, 16))] enum Named { #[wire_codec(id = 7)] Unit, #[wire_codec(id = 9)] New(u8) }"#,
    )
    .unwrap();
    assert_eq!(
        named.named_with,
        Some(syn::parse_quote!(crate::handwritten))
    );
    assert_eq!(named.variant_ids, vec![7, 9]);
    assert_eq!(named.reserved_ids, vec![15, 16]);
}

#[test]
fn rejects_invalid_explicit_id_configurations() {
    let error = check(
        r#"#[serde(remote = "Self", tag = "op")] #[wire_codec(explicit_ids)] enum Missing { #[wire_codec(id = 1)] A, B }"#,
    )
    .unwrap_err()
    .to_string();
    assert_eq!(
        error,
        "WireCodec rejects enum `Missing`, variant `B`, attribute/shape `missing variant id`"
    );
    rejects(
        r#"#[serde(remote = "Self", tag = "op")] #[wire_codec(explicit_ids)] enum Duplicate { #[wire_codec(id = 1)] A, #[wire_codec(id = 1)] B }"#,
        "Duplicate",
        "B",
        "duplicate variant id",
    );
    rejects(
        r#"#[serde(remote = "Self", tag = "op")] #[wire_codec(explicit_ids, reserved(7))] enum Collision { #[wire_codec(id = 7)] V }"#,
        "Collision",
        "V",
        "variant id collides with reserved id",
    );
    rejects(
        r#"#[serde(remote = "Self", tag = "op")] #[wire_codec(explicit_ids, reserved(1, 2, 1))] enum DuplicateReserved { #[wire_codec(id = 3)] V }"#,
        "DuplicateReserved",
        "<enum>",
        "duplicate reserved id",
    );
    rejects(
        r#"#[serde(remote = "Self", tag = "op")] #[wire_codec(explicit_ids, reserved(1, 2))] #[wire_codec(reserved(2))] enum DuplicateAcrossAttrs { #[wire_codec(id = 3)] V }"#,
        "DuplicateAcrossAttrs",
        "<enum>",
        "duplicate reserved id",
    );
    rejects(
        r#"#[serde(remote = "Self", tag = "op")] enum NoOptIn { #[wire_codec(id = 1)] V }"#,
        "NoOptIn",
        "V",
        "id without explicit_ids",
    );
    rejects(
        r#"#[serde(remote = "Self", tag = "op")] #[wire_codec(reserved(13))] enum NoOptInReserved { V }"#,
        "NoOptInReserved",
        "<enum>",
        "reserved without explicit_ids",
    );
}

#[test]
fn rejects_malformed_id_and_reserved_values() {
    for id in [
        r#"id = "one""#,
        "id",
        "id = -1",
        "id = 1.0",
        "id = 18446744073709551616",
    ] {
        let source = format!(
            r#"#[serde(remote = "Self", tag = "op")] #[wire_codec(explicit_ids)] enum BadId {{ #[wire_codec({id})] V }}"#
        );
        rejects(&source, "BadId", "V", "malformed id");
    }
    for reserved in [
        "reserved",
        "reserved()",
        r#"reserved("13")"#,
        "reserved(13 14)",
        "reserved(1.0)",
        "reserved(-1)",
        "reserved(18446744073709551616)",
        r#"reserved = "13""#,
    ] {
        let source = format!(
            r#"#[serde(remote = "Self", tag = "op")] #[wire_codec(explicit_ids, {reserved})] enum BadReserved {{ #[wire_codec(id = 1)] V }}"#
        );
        rejects(&source, "BadReserved", "<enum>", "malformed reserved");
    }
    for explicit in ["explicit_ids = true", "explicit_ids(true)"] {
        let source = format!(
            r#"#[serde(remote = "Self", tag = "op")] #[wire_codec({explicit})] enum BadExplicit {{ V }}"#
        );
        rejects(&source, "BadExplicit", "<enum>", "malformed explicit_ids");
    }
}
