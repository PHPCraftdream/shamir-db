use crate::wire::codec::tests::derive::typed_error_contract;
use serde::{Deserialize, Serialize};
use shamir_wire_derive::WireCodec;

fn deserialize_number<'de, D: serde::Deserializer<'de>>(d: D) -> Result<u8, D::Error> {
    u8::deserialize(d)
}
fn never_skip<T>(_: &T) -> bool {
    false
}
// Serde cannot serialize an internally tagged newtype variant that holds a primitive, so every
// toy carries a struct payload, which is also what the real tagged enums carry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct ToyPayload {
    n: u8,
}
mod maybe_option {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    pub fn serialize<S: Serializer>(value: &Option<u8>, serializer: S) -> Result<S::Ok, S::Error> {
        value.serialize(serializer)
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<u8>, D::Error> {
        Option::<u8>::deserialize(deserializer)
    }
}

macro_rules! tagged_toy {
    ($test:ident, $name:ident, $twin:ident, [$($container:meta),*], [$($field_attr:meta),*],
     $field_ty:ty, $field_value:expr, $field_wire:expr, $deny:expr) => {
        #[derive(Debug, Clone, PartialEq, WireCodec)]
        #[serde(remote = "Self", $($container),*)]
        #[wire_codec(crate = "crate")]
        enum $name {
            Unit,
            Newtype(ToyPayload),
            Struct {
                $(#[serde($field_attr)])*
                field: $field_ty,
                #[serde(default, skip_serializing_if = "Option::is_none")]
                child: Option<Box<$name>>,
                #[serde(default, skip_serializing_if = "Vec::is_empty")]
                children: Vec<$name>,
            },
            #[serde(rename = "renamed")]
            Renamed,
        }
        #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
        #[serde($($container),*)]
        enum $twin {
            Unit,
            Newtype(ToyPayload),
            Struct {
                $(#[serde($field_attr)])*
                field: $field_ty,
                #[serde(default, skip_serializing_if = "Option::is_none")]
                child: Option<Box<$twin>>,
                #[serde(default, skip_serializing_if = "Vec::is_empty")]
                children: Vec<$twin>,
            },
            #[serde(rename = "renamed")]
            Renamed,
        }
        #[test]
        fn $test() {
            for (value, twin, expected) in [
                ($name::Unit, $twin::Unit, &[0x00][..]),
                (
                    $name::Newtype(ToyPayload { n: 7 }),
                    $twin::Newtype(ToyPayload { n: 7 }),
                    &[0x81, 0x01, 0x81, 0x00, 0x07][..],
                ),
                ($name::Renamed, $twin::Renamed, &[0x03][..]),
            ] {
                let named = rmp_serde::to_vec_named(&value).unwrap();
                assert_eq!(named, rmp_serde::to_vec_named(&twin).unwrap(), "named twin {}", stringify!($name));
                assert_eq!(crate::wire::codec::wire_encode(&value).unwrap(), expected);
                assert_eq!(crate::wire::codec::wire_decode::<$name>(expected).unwrap(), value);
            }
            let value = $name::Struct { field: $field_value, child: None, children: vec![] };
            let twin = $twin::Struct { field: $field_value, child: None, children: vec![] };
            let named = rmp_serde::to_vec_named(&value).unwrap();
            assert_eq!(named, rmp_serde::to_vec_named(&twin).unwrap(), "named twin {}", stringify!($name));
            let golden: &[u8] = $field_wire;
            assert_eq!(crate::wire::codec::wire_encode(&value).unwrap(), golden, "numeric oracle {}", stringify!($name));
            assert_eq!(crate::wire::codec::wire_decode::<$name>(golden).unwrap(), value);

            for &(bytes, expected) in typed_error_contract::CASES {
                let error = crate::wire::codec::wire_decode::<$name>(bytes).unwrap_err();
                assert!(typed_error_contract::matches(&error, expected), "{}: {error:?}", stringify!($name));
            }
            let positional_payload = [0x81, 0x02, 0x91, 0x07];
            assert!(crate::wire::codec::wire_decode::<$name>(&positional_payload).is_err());
            // The unknown member is built from the field's own bytes, so it is valid for every
            // field type: payload map of two entries, the field at id 0 and an unknown id 3.
            let mut unknown_member = vec![0x81, 0x02, 0x82, 0x00];
            unknown_member.extend_from_slice(&golden[4..]);
            unknown_member.extend_from_slice(&[0x03, 0xc0]);
            let decoded = crate::wire::codec::wire_decode::<$name>(&unknown_member);
            if $deny {
                assert!(decoded.is_err(), "{} must deny unknown payload members", stringify!($name));
            } else {
                assert!(matches!(decoded, Ok($name::Struct { .. })), "{} must ignore unknown payload members", stringify!($name));
            }

            let base = $field_value;
            let deep = (0..8).fold($name::Unit, |child, _| $name::Struct {
                field: base.clone(), child: Some(Box::new(child)), children: vec![],
            });
            let deep_twin = (0..8).fold($twin::Unit, |child, _| $twin::Struct {
                field: base.clone(), child: Some(Box::new(child)), children: vec![],
            });
            assert_eq!(rmp_serde::to_vec_named(&deep).unwrap(), rmp_serde::to_vec_named(&deep_twin).unwrap());
            let deep_bytes = crate::wire::codec::wire_encode(&deep).unwrap();
            assert_eq!(crate::wire::codec::wire_decode::<$name>(&deep_bytes).unwrap(), deep);
        }
    };
}

// GO table derived from the snapshot's 15 tagged enums. Every row has a behaviorally derived toy,
// a derive-only named twin, declaration-order byte constants, typed negatives, and depth-8 decode.
// DbRequest: tag+rename_all; default/skip/deserialize_with (plus the with case is shared below).
tagged_toy!(
    toy_db_request,
    ToyDbRequest,
    ToyDbRequestTwin,
    [tag = "op", rename_all = "snake_case"],
    [
        default,
        skip_serializing_if = "never_skip",
        deserialize_with = "deserialize_number"
    ],
    u8,
    7,
    &[0x81, 0x02, 0x81, 0x00, 0x07],
    false
);
// DbResponse: tag+rename_all+with; ReplResponse adds default+skip to the same with combination.
tagged_toy!(
    toy_db_response,
    ToyDbResponse,
    ToyDbResponseTwin,
    [tag = "kind", rename_all = "snake_case"],
    [with = "serde_bytes"],
    Vec<u8>,
    vec![7],
    &[0x81, 0x02, 0x81, 0x00, 0xc4, 0x01, 0x07],
    false
);
tagged_toy!(
    toy_repl_response,
    ToyReplResponse,
    ToyReplResponseTwin,
    [tag = "kind", rename_all = "snake_case"],
    [
        default,
        skip_serializing_if = "never_skip",
        with = "serde_bytes"
    ],
    Vec<u8>,
    vec![7],
    &[0x81, 0x02, 0x81, 0x00, 0xc4, 0x01, 0x07],
    false
);
// ReplRequest and ActivityRow: tag+rename_all; default+skip_serializing_if.
tagged_toy!(
    toy_repl_request,
    ToyReplRequest,
    ToyReplRequestTwin,
    [tag = "op", rename_all = "snake_case"],
    [default, skip_serializing_if = "Option::is_none"],
    Option<u8>,
    Some(7),
    &[0x81, 0x02, 0x81, 0x00, 0x07],
    false
);
tagged_toy!(
    toy_activity_row,
    ToyActivityRow,
    ToyActivityRowTwin,
    [tag = "type", rename_all = "snake_case"],
    [default, skip_serializing_if = "Option::is_none"],
    Option<u8>,
    Some(7),
    &[0x81, 0x02, 0x81, 0x00, 0x07],
    false
);
// VisibilityState and VisibilityWait: tag+rename_all+deny_unknown_fields.
tagged_toy!(
    toy_visibility,
    ToyVisibility,
    ToyVisibilityTwin,
    [
        tag = "state",
        rename_all = "snake_case",
        deny_unknown_fields
    ],
    [default],
    u8,
    7,
    &[0x81, 0x02, 0x81, 0x00, 0x07],
    true
);
// SelectItem: tag+rename_all+deny; variant rename; default+skip+deserialize_with.
tagged_toy!(
    toy_select_item,
    ToySelectItem,
    ToySelectItemTwin,
    [tag = "type", rename_all = "snake_case", deny_unknown_fields],
    [
        default,
        skip_serializing_if = "never_skip",
        deserialize_with = "deserialize_number"
    ],
    u8,
    7,
    &[0x81, 0x02, 0x81, 0x00, 0x07],
    true
);
// SelectExpr: tag+rename_all+deny with Box<Self>, Vec<Self>, Option<Self> field paths.
tagged_toy!(
    toy_select_expr,
    ToySelectExpr,
    ToySelectExprTwin,
    [tag = "op", rename_all = "snake_case", deny_unknown_fields],
    [default],
    u8,
    7,
    &[0x81, 0x02, 0x81, 0x00, 0x07],
    true
);
// Pagination: tag+deny; default+skip_serializing_if+with.
tagged_toy!(
    toy_pagination,
    ToyPagination,
    ToyPaginationTwin,
    [tag = "mode", deny_unknown_fields],
    [
        default,
        skip_serializing_if = "never_skip",
        with = "maybe_option"
    ],
    Option<u8>,
    Some(7),
    &[0x81, 0x02, 0x81, 0x00, 0x07],
    true
);
// Temporal: tag+rename_all+deny; default+skip_serializing_if.
tagged_toy!(
    toy_temporal,
    ToyTemporal,
    ToyTemporalTwin,
    [tag = "kind", rename_all = "snake_case", deny_unknown_fields],
    [default, skip_serializing_if = "Option::is_none"],
    Option<u8>,
    Some(7),
    &[0x81, 0x02, 0x81, 0x00, 0x07],
    true
);
// Filter: tag+rename_all; default+skip+deserialize_with and recursive alternatives.
tagged_toy!(
    toy_filter,
    ToyFilter,
    ToyFilterTwin,
    [tag = "op", rename_all = "snake_case"],
    [
        default,
        skip_serializing_if = "never_skip",
        deserialize_with = "deserialize_number"
    ],
    u8,
    7,
    &[0x81, 0x02, 0x81, 0x00, 0x07],
    false
);
// ListOp: tag+deny; renamed variant and default+skip fields.
tagged_toy!(
    toy_list_op,
    ToyListOp,
    ToyListOpTwin,
    [tag = "list", deny_unknown_fields],
    [default, skip_serializing_if = "Option::is_none"],
    Option<u8>,
    Some(7),
    &[0x81, 0x02, 0x81, 0x00, 0x07],
    true
);
// SchemaMigrationAdminOp and SchemaMigrationOp: adjacent tag+content+rename_all.
tagged_toy!(
    toy_migration_admin,
    ToyMigrationAdmin,
    ToyMigrationAdminTwin,
    [
        tag = "operation",
        content = "payload",
        rename_all = "snake_case"
    ],
    [default],
    u8,
    7,
    &[0x81, 0x02, 0x81, 0x00, 0x07],
    false
);
tagged_toy!(
    toy_migration,
    ToyMigration,
    ToyMigrationTwin,
    [
        tag = "operation",
        content = "payload",
        rename_all = "snake_case"
    ],
    [default],
    u8,
    7,
    &[0x81, 0x02, 0x81, 0x00, 0x07],
    false
);

#[test]
fn omitted_option_field_keeps_its_declaration_index() {
    // `field` (declaration index 0) is skipped because it is None, so `child` must still be
    // written under its own declaration index 1 and not shift down to 0.
    let value = ToyReplRequest::Struct {
        field: None,
        child: Some(Box::new(ToyReplRequest::Unit)),
        children: vec![],
    };
    assert_eq!(
        crate::wire::codec::wire_encode(&value).unwrap(),
        [0x81, 0x02, 0x81, 0x01, 0x00]
    );
    assert_eq!(
        crate::wire::codec::wire_decode::<ToyReplRequest>(&[0x81, 0x02, 0x81, 0x01, 0x00]).unwrap(),
        value
    );
}

#[derive(Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Closed {
    value: Option<u8>,
}
#[derive(Debug, Deserialize, PartialEq)]
struct Permissive {
    value: Option<u8>,
}

#[test]
fn permissive_struct_ignores_unknown_wire_member_while_closed_struct_rejects() {
    let bytes = [0x82, 0x00, 0xc0, 0x09, 0xc0];
    assert!(crate::wire::codec::wire_decode::<Closed>(&bytes).is_err());
    assert_eq!(
        crate::wire::codec::wire_decode::<Permissive>(&bytes).unwrap(),
        Permissive { value: None }
    );
}
