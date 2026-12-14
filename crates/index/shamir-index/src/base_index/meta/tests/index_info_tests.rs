use std::collections::BTreeMap;
use std::sync::Arc;

use serde::Serialize;

use super::IndexInfo;
use crate::base_index::index_definition::IndexDefinition;
use crate::base_index::index_info_item::IndexInfoItem;

#[derive(Serialize)]
struct LegacyDefinition {
    name_interned: u64,
    paths: Vec<IndexInfoItem>,
}

#[test]
fn constructors_deserializers_and_clone_share_cached_topology() {
    let expected = shamir_numa::detect_cached();
    let empty = IndexInfo::new();
    let from = IndexInfo::from_definitions([IndexDefinition::new(7, Vec::new())]);
    let cloned = from.clone();
    let bytes = from.encode_bytes().expect("crate encoder");
    let decoded = IndexInfo::decode_bytes(&bytes).expect("crate encoder round-trip");
    for info in [&empty, &from, &cloned, &decoded] {
        assert!(Arc::ptr_eq(info.indexes.topology(), &expected));
    }
}

/// The state-less pre-`state` shape is a `bincode`-era record: it must be
/// refused, not lifted to `Ready` (its bytes are also indistinguishable from a
/// truncated current-shape record, which is why the framing — not byte
/// position — is the discriminator now).
#[test]
fn decode_bytes_refuses_state_less_legacy_blob() {
    let legacy = BTreeMap::from([(
        7_u64,
        LegacyDefinition {
            name_interned: 7,
            paths: Vec::new(),
        },
    )]);
    let legacy_bytes = bincode::serialize(&legacy).expect("legacy fixture");
    let err = IndexInfo::decode_bytes(&legacy_bytes)
        .expect_err("state-less IndexInfo bytes must be refused, not lifted to Ready");
    assert!(
        err.to_string().contains("unsupported old format"),
        "refusal must name the unsupported old format, got {err}"
    );
}

#[test]
fn decode_bytes_refuses_trailing_byte() {
    let from = IndexInfo::from_definitions([IndexDefinition::new(7, Vec::new())]);
    // Valid current control: the current encoder's bytes decode cleanly.
    let bytes = from.encode_bytes().expect("crate encoder");
    let decoded = IndexInfo::decode_bytes(&bytes).expect("current bytes decode");
    for info in [&decoded, &from] {
        assert!(Arc::ptr_eq(
            info.indexes.topology(),
            from.indexes.topology()
        ));
    }
    assert_eq!(decoded.len(), 1);
    // Hostile: appending exactly one byte to the valid persisted bytes must
    // be refused (strict full-consumption decode; no silent suffix ignore).
    let mut hostile = bytes.to_vec();
    hostile.push(0xa5);
    assert_eq!(hostile.len(), bytes.len() + 1);
    assert!(
        IndexInfo::decode_bytes(&hostile).is_err(),
        "trailing byte must be refused by IndexInfo::decode_bytes; actual {} bytes, \
         expected {}, first differing offset {}",
        hostile.len(),
        bytes.len(),
        bytes.len()
    );
}
