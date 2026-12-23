//! The write path stores no `NaN` or infinity, whatever built the op: the
//! builders refuse one, so the ops here are altered after the build.

use crate::TableManager;
use shamir_engine_query::query::filter::eval_context::FilterContext;
use shamir_engine_query::query::write::{InsertOp, SetOp, UpdateOp};
use shamir_query_builder::write;
use shamir_query_builder::write::field_dictionary::{DictError, FieldResolver};
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::write::DVal;
use shamir_storage::error::DbError;
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::Store;
use shamir_tx::{IsolationLevel, TxContext, TxId};
use shamir_types::access::Actor;
use shamir_types::core::interner::Interner;
use shamir_types::types::common::new_map;
use std::rc::Rc;
use std::sync::Arc;

const BAD: [f64; 3] = [f64::NAN, f64::INFINITY, f64::NEG_INFINITY];

struct Scope(Vec<(String, u64)>);

impl FieldResolver for Scope {
    fn field(&self, name: &str) -> Result<shamir_query_types::read::FieldId, DictError> {
        self.0
            .iter()
            .find(|(field, _)| field == name)
            .and_then(|(_, id)| shamir_query_types::read::FieldId::new(*id))
            .ok_or_else(|| DictError::UnknownField(name.to_owned()))
    }
}

fn scope_of(interner: &Interner) -> Rc<dyn FieldResolver> {
    let fields = ["id", "score"]
        .into_iter()
        .map(|name| {
            let id = interner.touch_ind(name).unwrap().into_key().id();
            (name.to_owned(), id)
        })
        .collect();
    Rc::new(Scope(fields))
}

/// The same document with every float replaced by `bad`.
fn spoil(value: &mut DVal, bad: f64) {
    match value {
        DVal::Float(float) => *float = bad,
        DVal::Array(items) => items.iter_mut().for_each(|item| spoil(item, bad)),
        DVal::Map(entries) => entries.values_mut().for_each(|item| spoil(item, bad)),
        _ => {}
    }
}

async fn table() -> TableManager {
    let data: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let info: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    TableManager::create("t".into(), data, info).await.unwrap()
}

fn tx(id: u64) -> TxContext {
    TxContext::new(TxId::new(id), 0, u64::MAX, IsolationLevel::Snapshot)
}

fn refused<T: std::fmt::Debug>(result: Result<T, DbError>) {
    assert!(
        matches!(result, Err(DbError::Validation(ref message)) if message.contains("non-finite")),
        "{result:?}"
    );
}

#[tokio::test]
async fn insert_update_and_set_refuse_a_non_finite_float() {
    let table = table().await;
    let interner = table.interner().get().await.unwrap();
    let scope = scope_of(interner);
    for (n, bad) in BAD.into_iter().enumerate() {
        let row = || {
            write::doc()
                .set("id", "a")
                .unwrap()
                .set("score", vec![1.5_f64])
                .unwrap()
        };

        let mut insert: InsertOp = write::insert("t").row(row()).build(scope.as_ref()).unwrap();
        let mut record: DVal = wire_decode(insert.records_idmsgpack[0].as_ref()).unwrap();
        spoil(&mut record, bad);
        insert.records_idmsgpack[0] = wire_encode(&record).unwrap().into();
        let mut staged = tx(3 * n as u64 + 1);
        refused(
            table
                .execute_insert_tx(&insert, &mut staged, true, None, &Actor::System, 0)
                .await,
        );
        assert!(!staged.write_set.contains_key(&table.table_token()));

        let mut set: SetOp = write::upsert("t")
            .key(write::doc().set("id", "a").unwrap())
            .value(row())
            .scoped(Rc::clone(&scope))
            .build()
            .unwrap();
        spoil(&mut set.value, bad);
        refused(
            table
                .execute_set_tx(&set, &mut tx(3 * n as u64 + 2), None, &Actor::System, 0)
                .await,
        );

        let mut update: UpdateOp = write::update("t")
            .set(row())
            .scoped(Rc::clone(&scope))
            .build()
            .unwrap();
        spoil(&mut update.set, bad);
        let refs = new_map();
        let context = FilterContext::new(interner, &refs);
        refused(
            table
                .execute_update_tx(
                    &update,
                    &context,
                    &mut tx(3 * n as u64 + 3),
                    None,
                    &Actor::System,
                    0,
                )
                .await,
        );
    }
}
