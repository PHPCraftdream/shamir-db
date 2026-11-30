use syn::DeriveInput;

fn check(source: &str) -> Result<super::analyze::Model, syn::Error> {
    super::analyze::analyze(syn::parse_str::<DeriveInput>(source).expect("valid derive input"))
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
    rejects(
        r#"#[serde(remote = "Self", untagged, tag = "op")] enum Both { V(u8) }"#,
        "Both",
        "<enum>",
        "untagged together with tag",
    );
    rejects(
        r#"#[serde(remote = "Self")] enum Plain { V(u8) }"#,
        "Plain",
        "<enum>",
        "tag",
    );
    rejects(
        r#"#[serde(remote = "Self", tag = "op", flatten)] enum Flatten { V }"#,
        "Flatten",
        "<enum>",
        "flatten",
    );
    rejects(
        r#"#[serde(remote = "Self", tag = "op", transparent)] enum Transparent { V }"#,
        "Transparent",
        "<enum>",
        "transparent",
    );
    rejects(
        r#"#[serde(remote = "Self", tag = "op", from = "String")] enum From { V }"#,
        "From",
        "<enum>",
        "from",
    );
    rejects(
        r#"#[serde(remote = "Self", tag = "op", try_from = "String")] enum TryFrom { V }"#,
        "TryFrom",
        "<enum>",
        "try_from",
    );
    rejects(
        r#"#[serde(remote = "Self", tag = "op", into = "String")] enum Into { V }"#,
        "Into",
        "<enum>",
        "into",
    );
    rejects(
        r#"#[serde(tag = "op")] enum NoRemote { V }"#,
        "NoRemote",
        "<enum>",
        "remote = \"Self\"",
    );
    rejects(
        r#"#[serde(remote = "Other", tag = "op")] enum WrongRemote { V }"#,
        "WrongRemote",
        "<enum>",
        "remote",
    );
    rejects(
        r#"#[serde(remote = "Self")] enum NoTag { V }"#,
        "NoTag",
        "<enum>",
        "tag",
    );
    rejects(
        r#"#[serde(remote = "Self", tag = "op", bound = "T")] enum Bound { V }"#,
        "Bound",
        "<enum>",
        "bound",
    );
}

#[test]
fn rejects_direct_self_recursive_newtype_payloads() {
    rejects(
        r#"#[serde(remote = "Self", tag = "op")] enum Loop { Direct(Loop) }"#,
        "Loop",
        "Direct",
        "newtype payload",
    );
    rejects(
        r#"#[serde(remote = "Self", tag = "op")] enum Loop { Boxed(Box<Loop>) }"#,
        "Loop",
        "Boxed",
        "newtype payload",
    );
    rejects(
        r#"#[serde(remote = "Self", tag = "op")] enum Loop { Optional(Option<Loop>) }"#,
        "Loop",
        "Optional",
        "newtype payload",
    );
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
