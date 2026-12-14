//! F-72 (#899): persistence tests for the `IndexDefinition::state` field on
//! the regular/unique hash-index family and the sorted-index family.
//!
//! The durable framing (`crate::durable_family`) is the discriminator now: the
//! state-less regular-index shape, the pre-`state` sorted shape and every other
//! `bincode`-era blob are REFUSED with a typed error ("unsupported old format")
//! instead of being lifted to `Ready` (design §3.1 — alpha has no in-place
//! upgrade, so a stale catalog must fail closed).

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
use crate::durable_family::{self, FAMILY_SORTED_DEFS};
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

    let err = IndexInfo::decode_bytes(&bytes)
        .expect_err("state-less regular-index metadata must be refused");
    assert!(
        err.to_string().contains("unsupported old format"),
        "refusal must name the unsupported old format, got {err}"
    );
}

#[test]
fn regular_index_current_shape_preserves_explicit_building() {
    let mut def = IndexDefinition::new(4002, vec![IndexInfoItem::new(vec![30])]);
    def.state = IndexState::Building;
    let info = IndexInfo::from_definitions(vec![def]);

    let bytes = info
        .encode_bytes()
        .expect("current-shape IndexInfo must encode");
    let decoded = IndexInfo::decode_bytes(&bytes).expect("current-shape bytes must decode");
    let got = decoded.get_index(4002).expect("definition must be present");
    assert_eq!(got.state, IndexState::Building);
}

#[tokio::test]
async fn index_manager_refuses_old_format_catalog() {
    let data_store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let info_store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    // A `bincode`-era catalog: the pre-`state` shadow shape for two indexes.
    let legacy_map = BTreeMap::from([
        (
            4101_u64,
            IndexDefinitionNoStateShadow {
                name_interned: 4101,
                paths: vec![IndexInfoItem::new(vec![11, 12])],
            },
        ),
        (
            4102_u64,
            IndexDefinitionNoStateShadow {
                name_interned: 4102,
                paths: Vec::new(),
            },
        ),
    ]);
    let legacy_bytes = bincode::serialize(&legacy_map).expect("state-less fixture encodes");
    let key = RecordId::system("indexes");
    info_store
        .set(
            key.to_bytes().into(),
            bytes::Bytes::from(legacy_bytes.clone()),
        )
        .await
        .expect("seed the old-format system:indexes record");

    let result = IndexManager::new(Arc::clone(&data_store), Arc::clone(&info_store)).await;
    let err = result
        .err()
        .expect("catalog load must refuse the old-format record instead of publishing Ready");
    assert!(
        err.to_string().contains("unsupported old format"),
        "refusal must name the unsupported old format, got {err}"
    );
    let persisted = info_store
        .get(key.to_bytes().into())
        .await
        .expect("refused metadata remains present");
    assert_eq!(persisted.as_ref(), legacy_bytes);
}

#[tokio::test]
async fn index_manager_loads_current_building_and_ready_states() {
    let data_store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let info_store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let mut building = IndexDefinition::new(4201, vec![IndexInfoItem::new(vec![21])]);
    building.state = IndexState::Building;
    let ready = IndexDefinition::new(4202, vec![IndexInfoItem::new(vec![22])]);
    let current = IndexInfo::from_definitions([building, ready]);
    let bytes = current
        .encode_bytes()
        .expect("current-shape metadata encodes");
    let key = RecordId::system("indexes");
    info_store
        .set(key.to_bytes().into(), bytes)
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
    let mut bytes = current
        .encode_bytes()
        .expect("current-shape metadata encodes")
        .to_vec();
    bytes.push(0xa5);
    let key = RecordId::system("indexes");
    info_store
        .set(key.to_bytes().into(), bytes::Bytes::from(bytes))
        .await
        .expect("seed current metadata with a trailing byte");

    let result = IndexManager::new(data_store, info_store).await;
    assert!(
        result.is_err(),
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
            bytes::Bytes::from_static(b"NOT_A_VALID_POSTCARD_PAYLOAD_AT_ALL______________"),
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
    let key = RecordId::system("indexes_unique");
    info_store
        .set(key.to_bytes().into(), bytes::Bytes::from(state_less))
        .await
        .expect("seed state-less unique-index metadata");
    let result = IndexManager::new(data_store, info_store).await;
    let err = result
        .err()
        .expect("a state-less system:indexes_unique blob must be refused during catalog load");
    assert!(
        err.to_string().contains("unsupported old format"),
        "refusal must name the unsupported old format, got {err}"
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

/// A sorted definition blob from the `bincode` era (including the pre-`state`
/// shape) is an unsupported old format: it is refused rather than lifted to
/// `Ready`, so an operator re-exports instead of running on a half-read catalog.
#[tokio::test]
async fn sorted_index_pre_state_blob_is_refused() {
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

    let err = SortedIndexManager::new(Arc::clone(&info_store))
        .await
        .err()
        .expect("the sorted loader must refuse the old-format blob");
    assert!(
        err.to_string().contains("unsupported old format"),
        "refusal must name the unsupported old format, got {err}"
    );
}

#[tokio::test]
async fn sorted_index_current_shape_preserves_explicit_building() {
    let info_store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let mut def = SortedIndexDefinition::new(5002, vec![50]);
    def.state = IndexState::Building;
    let bytes =
        durable_family::seal(FAMILY_SORTED_DEFS, &vec![def]).expect("current-shape defs encode");
    let key = RecordId::system("sorted_indexes");
    info_store.set(key.to_bytes().into(), bytes).await.unwrap();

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
            bytes::Bytes::from_static(b"NOT_A_VALID_POSTCARD_PAYLOAD_AT_ALL______________"),
        )
        .await
        .unwrap();

    let result = SortedIndexManager::new(Arc::clone(&info_store)).await;
    assert!(
        result.is_err(),
        "a corrupt sorted-index blob must surface an error, not silently decode as empty"
    );
}
