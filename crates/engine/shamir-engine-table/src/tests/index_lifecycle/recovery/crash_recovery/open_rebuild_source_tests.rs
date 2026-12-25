//! #2569: what a table rebuilds when it opens comes from the rows a reader
//! sees (the version log), not from the inert `__data__` store.

use std::sync::Arc;

use shamir_engine_repo::RepoWriteDomain;
use shamir_index::backend::{FtsMode, IndexBackend, IndexQuery, IndexResult};
use shamir_index::kind::IndexKind;
use shamir_index::tokenizer::token_identity;
use shamir_query_types::admin::CreateIndexOp;
use shamir_query_types::read::{FieldId, IdPath};
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::{RecordKey, Store};
use shamir_tx::{MvccStore, RepoTxGate, Retention};
use shamir_types::core::interner::{InternerKey, TouchInd};
use shamir_types::types::common::new_map;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;

use crate::TableManager;

struct Stores {
    data: Arc<dyn Store>,
    info: Arc<dyn Store>,
    history: Arc<dyn Store>,
    gate: Arc<RepoTxGate>,
}

impl Stores {
    fn new() -> Self {
        Self {
            data: Arc::new(InMemoryStore::new()),
            info: Arc::new(InMemoryStore::new()),
            history: Arc::new(InMemoryStore::new()),
            gate: Arc::new(RepoTxGate::fresh()),
        }
    }

    /// A versioned table, opened the way the repository opens it.
    async fn open(&self) -> TableManager {
        let domain = RepoWriteDomain::new("t");
        let permit = domain.admit().await.unwrap();
        let mvcc = Arc::new(MvccStore::new(
            Arc::clone(&self.history),
            Arc::clone(&self.gate),
        ));
        mvcc.set_retention(Retention::keep_history()).unwrap();
        TableManager::open_with_domain_admitted(
            "t".into(),
            Arc::clone(&self.data),
            Arc::clone(&self.info),
            Arc::clone(&domain),
            &permit,
            Some(Arc::clone(&mvcc)),
        )
        .await
        .unwrap()
        .with_mvcc_store(mvcc)
        .with_changefeed(Arc::clone(&self.gate))
    }
}

async fn key_id(tbl: &TableManager, name: &str) -> u64 {
    let interner = tbl.interner().get().await.unwrap();
    match interner.touch_ind(name).unwrap() {
        TouchInd::Exists(k) | TouchInd::New(k) => k.id(),
    }
}

fn index_op(name: &str, kind: &str, field: u64) -> CreateIndexOp {
    let vector = kind == "vector";
    CreateIndexOp {
        create_index: name.into(),
        table: "t".into(),
        fields: vec![IdPath::new(vec![FieldId::new(field).unwrap()]).unwrap()],
        unique: false,
        sorted: false,
        repo: "main".into(),
        index_type: Some(kind.into()),
        fts_tokenizer: None,
        fts_language: None,
        functional_op: None,
        functional_args: None,
        vector_dim: vector.then_some(3),
        vector_metric: vector.then(|| "cosine".into()),
        vector_quantization: None,
        include: Vec::new(),
        if_not_exists: false,
    }
}

fn row(emb: u64, body: u64, vector: [f64; 3], text: &str) -> InnerValue {
    let mut m = new_map();
    m.insert(
        InternerKey::new(emb),
        InnerValue::List(vector.iter().map(|f| InnerValue::F64(*f)).collect()),
    );
    m.insert(InternerKey::new(body), InnerValue::Str(text.into()));
    InnerValue::Map(m)
}

async fn backend(tbl: &TableManager, vector: bool) -> Arc<dyn IndexBackend> {
    tbl.index2_registry()
        .all_backends()
        .await
        .into_iter()
        .find(|b| matches!(b.descriptor().kind, IndexKind::Vector(_)) == vector)
        .expect("backend")
}

async fn ranked(tbl: &TableManager, query: IndexQuery) -> Vec<(RecordId, f32)> {
    let vector = matches!(query, IndexQuery::Vector { .. });
    match backend(tbl, vector).await.lookup(query).await.unwrap() {
        IndexResult::Ranked(rows) => rows,
        _ => panic!("expected a ranked result"),
    }
}

async fn nearest(tbl: &TableManager) -> Vec<RecordId> {
    let query = IndexQuery::Vector {
        vec: vec![1.0, 0.0, 0.0],
        k: 10,
        opts: Default::default(),
    };
    ranked(tbl, query)
        .await
        .into_iter()
        .map(|(id, _)| id)
        .collect()
}

async fn text_hits(tbl: &TableManager) -> Vec<(RecordId, f32)> {
    let query = IndexQuery::Fts {
        tokens: vec![token_identity("fox")],
        mode: FtsMode::OrAny,
        limit: None,
    };
    ranked(tbl, query).await
}

/// Three rows, then one update and one delete. Returns the surviving ids in
/// nearest-first order.
async fn fill(tbl: &TableManager) -> Vec<RecordId> {
    let emb = key_id(tbl, "emb").await;
    let body = key_id(tbl, "body").await;
    tbl.interner().persist().await.unwrap();
    tbl.create_index_v2(&index_op("vec_idx", "vector", emb))
        .await
        .unwrap();
    tbl.create_index_v2(&index_op("fts_idx", "fts", body))
        .await
        .unwrap();
    let first = tbl
        .insert(&row(emb, body, [1.0, 0.0, 0.0], "fox"))
        .await
        .unwrap();
    let second = tbl
        .insert(&row(emb, body, [0.0, 1.0, 0.0], "fox dog cat owl"))
        .await
        .unwrap();
    let gone = tbl
        .insert(&row(emb, body, [0.9, 0.1, 0.0], "fox hen"))
        .await
        .unwrap();
    tbl.set(second, &row(emb, body, [0.8, 0.6, 0.0], "fox fox dog"))
        .await
        .unwrap();
    assert!(tbl.delete(gone).await.unwrap());
    vec![first, second]
}

/// Red before #2569: the rebuild scanned `__data__`, which holds no row of a
/// versioned table, so the graph came back empty.
#[tokio::test]
async fn vector_index_without_a_snapshot_is_rebuilt_from_the_rows() {
    let stores = Stores::new();
    let tbl = stores.open().await;
    let expected = fill(&tbl).await;
    assert_eq!(nearest(&tbl).await, expected);
    drop(tbl);

    let tbl = stores.open().await;
    assert_eq!(nearest(&tbl).await, expected);
}

/// Red before #2569: the fallback of a damaged snapshot read the same empty
/// store.
#[tokio::test]
async fn vector_index_with_a_damaged_snapshot_is_rebuilt_from_the_rows() {
    let stores = Stores::new();
    let tbl = stores.open().await;
    let expected = fill(&tbl).await;
    let id = backend(&tbl, true).await.descriptor().id;
    drop(tbl);
    let manifest = RecordKey::from_slice(format!("__vec_snap__{id}.manifest").as_bytes());
    stores
        .info
        .set(manifest, bytes::Bytes::from_static(b"damaged"))
        .await
        .unwrap();

    let tbl = stores.open().await;
    assert_eq!(nearest(&tbl).await, expected);
}

/// Red before #2569: the statistics were rebuilt from no rows, so the scores
/// changed after a restart.
#[tokio::test]
async fn ranked_search_scores_survive_a_restart() {
    let stores = Stores::new();
    let tbl = stores.open().await;
    fill(&tbl).await;
    let before = text_hits(&tbl).await;
    assert_eq!(before.len(), 2);
    drop(tbl);

    let tbl = stores.open().await;
    assert_eq!(text_hits(&tbl).await, before);

    // The pass after WAL replay replaces the statistics, it does not add.
    tbl.refresh_index2_after_replay().await;
    assert_eq!(text_hits(&tbl).await, before);
}
