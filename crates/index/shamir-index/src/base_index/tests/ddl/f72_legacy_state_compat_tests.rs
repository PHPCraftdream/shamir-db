//! F-72 (#899): persistence tests for the `IndexDefinition::state` field on
//! the regular/unique hash-index family and sorted-index family.
//!
//! This lane refuses the state-less regular-index shape because it is
//! byte-identical to a truncated current-shape record. Sorted-index
//! compatibility behavior remains unchanged.

use std::collections::BTreeMap;
use std::sync::Arc;

use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::Store;
use shamir_types::types::record_id::RecordId;

use crate::base_index::index_definition::IndexDefinition;
use crate::base_index::index_info::IndexInfo;
use crate::base_index::index_info_item::IndexInfoItem;
use crate::base_index::index_manager::IndexManager;
use crate::base_index::sorted_index_manager::{SortedIndexDefinition, SortedIndexManager};
use crate::state::IndexState;

#[derive(serde::Serialize, serde::Deserialize)]
struct IndexDefinitionNoStateShadow {
    name_interned: u64,
    paths: Vec<IndexInfoItem>,
}

#[test]
fn regular_index_pre_state_blob_is_refused() {
    let map = BTreeMap::from([(
        4001_u64,
        IndexDefinitionNoStateShadow {
            name_interned: 4001,
            paths: vec![IndexInfoItem::new(vec![10, 20])],
        },
    )]);
    let bytes = bincode::serialize(&map).expect("state-less shadow must encode");

    assert!(
        IndexInfo::decode_bytes(&bytes).is_err(),
        "state-less regular-index metadata must be refused"
    );
}

#[test]
fn regular_index_current_shape_preserves_explicit_building() {
    let mut def = IndexDefinition::new(4002, vec![IndexInfoItem::new(vec![30])]);
    def.state = IndexState::Building;
    let info = IndexInfo::from_definitions(vec![def]);

    let bytes = bincode::serialize(&info).expect("current-shape IndexInfo must encode");
    let decoded = IndexInfo::decode_bytes(&bytes).expect("current-shape bytes must decode");
    let got = decoded.get_index(4002).expect("definition must be present");
    assert_eq!(got.state, IndexState::Building);
}

#[tokio::test]
async fn index_manager_refuses_colliding_state_less_prefix() {
    let data_store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let info_store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let current = IndexInfo::from_definitions([
        IndexDefinition::new(4101, vec![IndexInfoItem::new(vec![11, 12])]),
        IndexDefinition::new(4102, Vec::new()),
    ]);
    let current_bytes = bincode::serialize(&current).expect("current-shape metadata encodes");
    let state_less_prefix =
        current_bytes[..current_bytes.len() - 2 * std::mem::size_of::<u32>()].to_vec();
    let legacy_map: BTreeMap<u64, IndexDefinitionNoStateShadow> =
        bincode::deserialize(&state_less_prefix)
            .expect("the characterized prefix decodes as the state-less shape");
    assert_eq!(legacy_map.len(), 2);

    let key = RecordId::system("indexes");
    info_store
        .set(
            key.to_bytes().into(),
            bytes::Bytes::from(state_less_prefix.clone()),
        )
        .await
        .expect("seed the colliding system:indexes prefix");

    let result = IndexManager::new(Arc::clone(&data_store), Arc::clone(&info_store)).await;
    assert!(
        result.is_err(),
        "catalog load must refuse the colliding state-less prefix instead of publishing Ready"
    );
    let persisted = info_store
        .get(key.to_bytes().into())
        .await
        .expect("refused metadata remains present");
    assert_eq!(persisted.as_ref(), state_less_prefix);
}

#[tokio::test]
async fn index_manager_loads_current_building_and_ready_states() {
    let data_store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let info_store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let mut building = IndexDefinition::new(4201, vec![IndexInfoItem::new(vec![21])]);
    building.state = IndexState::Building;
    let ready = IndexDefinition::new(4202, vec![IndexInfoItem::new(vec![22])]);
    let current = IndexInfo::from_definitions([building, ready]);
    let bytes = bincode::serialize(&current).expect("current-shape metadata encodes");
    let key = RecordId::system("indexes");
    info_store
        .set(key.to_bytes().into(), bytes::Bytes::from(bytes))
        .await
        .expect("seed current-shape metadata");

    let manager = IndexManager::new(data_store, info_store)
        .await
        .expect("intact current-shape metadata loads");
    assert_eq!(
        manager
            .get_index_definition(4201)
            .expect("Building index loads")
            .state,
        IndexState::Building
    );
    assert_eq!(
        manager
            .get_index_definition(4202)
            .expect("Ready index loads")
            .state,
        IndexState::Ready
    );
    let ready_ids: Vec<u64> = manager
        .iter_indexes_ready()
        .map(|definition| definition.name_interned)
        .collect();
    assert_eq!(ready_ids, vec![4202]);
}

#[tokio::test]
async fn index_manager_refuses_trailing_metadata_bytes() {
    let data_store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let info_store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let current = IndexInfo::from_definitions([IndexDefinition::new(
        4301,
        vec![IndexInfoItem::new(vec![31])],
    )]);
    let mut bytes = bincode::serialize(&current).expect("current-shape metadata encodes");
    bytes.push(0xa5);
    let key = RecordId::system("indexes");
    info_store
        .set(key.to_bytes().into(), bytes::Bytes::from(bytes))
        .await
        .expect("seed current metadata with a trailing byte");

    assert!(
        IndexManager::new(data_store, info_store).await.is_err(),
        "catalog load must refuse trailing metadata bytes"
    );
}

#[tokio::test]
async fn index_manager_corrupt_indexes_blob_errors() {
    let data_store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let info_store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let key = RecordId::system("indexes");
    info_store
        .set(
            key.to_bytes().into(),
            bytes::Bytes::from_static(b"NOT_A_VALID_BINCODE_PAYLOAD_AT_ALL_______________"),
        )
        .await
        .unwrap();

    let result = IndexManager::new(Arc::clone(&data_store), Arc::clone(&info_store)).await;
    assert!(
        result.is_err(),
        "a corrupt system:indexes blob must surface an error from IndexManager::new"
    );
}

#[tokio::test]
async fn index_manager_state_less_unique_metadata_is_refused() {
    let data_store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let info_store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let state_less = bincode::serialize(&BTreeMap::from([(
        4401_u64,
        IndexDefinitionNoStateShadow {
            name_interned: 4401,
            paths: vec![IndexInfoItem::new(vec![41])],
        },
    )]))
    .expect("state-less unique-index metadata encodes");
    let legacy_map: BTreeMap<u64, IndexDefinitionNoStateShadow> =
        bincode::deserialize(&state_less).expect("unique state-less shape is characterized");
    assert_eq!(legacy_map.len(), 1);
    let key = RecordId::system("indexes_unique");
    info_store
        .set(key.to_bytes().into(), bytes::Bytes::from(state_less))
        .await
        .expect("seed state-less unique-index metadata");
    assert!(
        IndexManager::new(data_store, info_store).await.is_err(),
        "a state-less system:indexes_unique blob must be refused during catalog load"
    );
}

#[tokio::test]
async fn index_manager_missing_blobs_open_clean() {
    let data_store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let info_store: Arc<dyn Store> = Arc::new(InMemoryStore::new());

    let manager = IndexManager::new(Arc::clone(&data_store), Arc::clone(&info_store))
        .await
        .expect("a brand-new table with no index metadata must open cleanly");
    assert!(!manager.has_indexes(), "new table has no regular indexes");
    assert!(
        !manager.has_unique_indexes(),
        "new table has no unique indexes"
    );
}

#[derive(serde::Serialize)]
struct SortedIndexDefinitionNoStateShadow {
    name_interned: u64,
    field_path: Vec<u64>,
    included_fields: Vec<Vec<String>>,
    ready_at_version: u64,
}

#[tokio::test]
async fn sorted_index_pre_state_blob_decodes_as_ready() {
    let info_store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let defs = vec![SortedIndexDefinitionNoStateShadow {
        name_interned: 5001,
        field_path: vec![40],
        included_fields: Vec::new(),
        ready_at_version: 999,
    }];
    let bytes = bincode::serialize(&defs).expect("pre-state shadow must encode");
    let key = RecordId::system("sorted_indexes");
    info_store
        .set(key.to_bytes().into(), bytes::Bytes::from(bytes))
        .await
        .unwrap();

    let manager = SortedIndexManager::new(Arc::clone(&info_store))
        .await
        .expect("SortedIndexManager::new must retain sorted-family compatibility");
    let def = manager
        .find_by_name_interned(5001)
        .expect("the persisted definition must be present after load");
    assert_eq!(def.state, IndexState::Ready);
    assert_eq!(
        def.ready_at_version, 999,
        "the ready_at_version field must survive sorted compatibility decoding"
    );
    assert!(
        manager.find_by_field_ready(&[40]).is_some(),
        "the sorted definition remains visible to its planner Ready-gate"
    );
}

#[tokio::test]
async fn sorted_index_current_shape_preserves_explicit_building() {
    let info_store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let mut def = SortedIndexDefinition::new(5002, vec![50]);
    def.state = IndexState::Building;
    let bytes = bincode::serialize(&vec![def]).expect("current-shape defs must encode");
    let key = RecordId::system("sorted_indexes");
    info_store
        .set(key.to_bytes().into(), bytes::Bytes::from(bytes))
        .await
        .unwrap();

    let manager = SortedIndexManager::new(Arc::clone(&info_store))
        .await
        .expect("current-shape sorted bytes must load");
    let got = manager
        .find_by_name_interned(5002)
        .expect("definition must be present");
    assert_eq!(got.state, IndexState::Building);
    assert!(
        manager.find_by_field_ready(&[50]).is_none(),
        "a Building sorted definition remains invisible to its planner Ready-gate"
    );
}

#[tokio::test]
async fn sorted_index_corrupt_blob_errors() {
    let info_store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let key = RecordId::system("sorted_indexes");
    info_store
        .set(
            key.to_bytes().into(),
            bytes::Bytes::from_static(b"NOT_A_VALID_BINCODE_PAYLOAD_AT_ALL_______________"),
        )
        .await
        .unwrap();

    let result = SortedIndexManager::new(Arc::clone(&info_store)).await;
    assert!(
        result.is_err(),
        "a corrupt sorted-index blob must surface an error, not silently decode as empty"
    );
}
