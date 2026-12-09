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
    let bytes = bincode::serialize(&from).unwrap();
    let decoded: IndexInfo = bincode::deserialize(&bytes).unwrap();
    let legacy = BTreeMap::from([(
        7_u64,
        LegacyDefinition {
            name_interned: 7,
            paths: Vec::new(),
        },
    )]);
    let legacy_bytes = bincode::serialize(&legacy).unwrap();
    assert!(bincode::deserialize::<IndexInfo>(&legacy_bytes).is_err());
    let legacy_decoded = IndexInfo::decode_bytes(&legacy_bytes).unwrap();
    for info in [&empty, &from, &cloned, &decoded, &legacy_decoded] {
        assert!(Arc::ptr_eq(info.indexes.topology(), &expected));
    }
    assert_eq!(legacy_decoded.len(), 1);
}

#[test]
fn decode_bytes_refuses_trailing_byte() {
    let from = IndexInfo::from_definitions([IndexDefinition::new(7, Vec::new())]);
    // Valid current control: the current encoder's bytes decode cleanly.
    let bytes = bincode::serialize(&from).unwrap();
    let decoded = IndexInfo::decode_bytes(&bytes).unwrap();
    for info in [&decoded, &from] {
        assert!(Arc::ptr_eq(
            info.indexes.topology(),
            from.indexes.topology()
        ));
    }
    assert_eq!(decoded.len(), 1);
    // Hostile: appending exactly one byte to the valid persisted bytes must
    // be refused (strict full-consumption decode; no silent suffix ignore).
    let mut hostile = bytes.clone();
    hostile.push(0xa5);
    assert_eq!(hostile.len(), bytes.len() + 1);
    assert!(
        IndexInfo::decode_bytes(&hostile).is_err(),
        "trailing byte must be refused by IndexInfo::decode_bytes"
    );
    // Valid legacy control (neighboring compatibility fixture): the old
    // `BTreeMap<u64, LegacyDefinition>` shape still loads.
    let legacy = BTreeMap::from([(
        7_u64,
        LegacyDefinition {
            name_interned: 7,
            paths: Vec::new(),
        },
    )]);
    let legacy_bytes = bincode::serialize(&legacy).unwrap();
    assert_eq!(IndexInfo::decode_bytes(&legacy_bytes).unwrap().len(), 1);
}
