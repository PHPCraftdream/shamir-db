//! Finding the row an upsert changes.

use bytes::Bytes;
use futures::StreamExt;
use shamir_query_types::write::{DVal, SetOp};
use shamir_storage::error::{DbError, DbResult};
use shamir_tx::predicate_set::PredicateDep;
use shamir_tx::{IsolationLevel, TxContext};
use shamir_types::core::interner::InternerKey;
use shamir_types::record_view::{scalar_ref_cmp, RecordRef};
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::{InnerValue, QueryValue};

use crate::table_manager::TableManager;
use crate::write::write_helpers::dval_scalar_to_inner;

const SCAN_BATCH: usize = 1000;

/// One field of the upsert key.
struct KeyField {
    field: InternerKey,
    value: InnerValue,
}

impl TableManager {
    /// The row that holds the key of `op`, as `tx` sees the table: its own
    /// inserts, updates and deletes count.
    pub async fn find_row_for_set(
        &self,
        op: &SetOp,
        tx: &TxContext,
    ) -> DbResult<Option<(RecordId, Bytes)>> {
        let key = key_fields(&op.key)?;
        let staged = tx.write_set.get(&self.table_token());
        if let (Some(staged), Some(lead)) = (staged, key.first()) {
            // The probe may offer more rows than match.
            for (id, bytes) in staged.probe_field(&lead.field, &scalar(&lead.value)) {
                if let Some(id) = RecordId::try_from_bytes(id.as_ref()) {
                    let row = InnerValue::from_bytes(bytes.clone())
                        .map_err(|e| DbError::Codec(e.to_string()))?;
                    if holds_all(&row, &key) {
                        return Ok(Some((id, bytes)));
                    }
                }
            }
        }
        // What the transaction wrote was looked at above.
        let untouched =
            |id: &RecordId| staged.is_none_or(|rows| rows.staged_op(id.as_bytes()).is_none());
        let Some(id) = self.stored_row_with_key(&key, untouched).await? else {
            // That there is no such row was read from the whole table.
            if tx.isolation == IsolationLevel::Serializable && !tx.implicit {
                tx.record_predicate_shared(PredicateDep::TableScan {
                    table_token: self.table_token(),
                });
            }
            return Ok(None);
        };
        let Some(bytes) = self.read_one_tx_bytes(id, Some(tx)).await? else {
            // Stored after the transaction began. A single operation is
            // repeated by its caller with a fresh snapshot.
            return Err(if tx.implicit {
                DbError::ImplicitSetSnapshotRace
            } else {
                DbError::NotFound(format!(
                    "upsert: the row {id:?} was written after this transaction began"
                ))
            });
        };
        let holds_key = |bytes: &Bytes| {
            InnerValue::from_bytes(bytes.clone()).is_ok_and(|row| holds_all(&row, &key))
        };
        let row = self
            .with_newest_rows(vec![(id, bytes)], holds_key, tx)
            .await?
            .pop();
        if row.is_none() && tx.implicit {
            // It has lost the key since: look again.
            return Err(DbError::ImplicitSetSnapshotRace);
        }
        Ok(row)
    }

    /// The first stored row that holds `key` and passes `eligible`. A key of
    /// one field uses an index on it.
    async fn stored_row_with_key(
        &self,
        key: &[KeyField],
        eligible: impl Fn(&RecordId) -> bool,
    ) -> DbResult<Option<RecordId>> {
        if let [only] = key {
            if let Some(index) = self.plan_single_field_index(&[only.field.id()]) {
                // `None`: the index is being dropped, only the scan can tell.
                if let Some(mut ids) = self
                    .index_manager_ref()
                    .lookup_planned(index, std::slice::from_ref(&only.value))
                    .await?
                    .map(|ids| ids.iter().copied().collect::<Vec<_>>())
                {
                    ids.retain(&eligible);
                    if ids.is_empty() {
                        return Ok(None);
                    }
                    for (&id, record) in ids.iter().zip(self.get_many(&ids).await?) {
                        if record.is_some_and(|record| holds_all(&record, key)) {
                            return Ok(Some(id));
                        }
                    }
                    // Every row found has changed since: the scan decides.
                }
            }
        }

        let stream = self.list_stream(SCAN_BATCH);
        futures::pin_mut!(stream);
        while let Some(batch) = stream.next().await {
            for (id, row) in batch? {
                if eligible(&id) && holds_all(&row.into_inner()?, key) {
                    return Ok(Some(id));
                }
            }
        }
        Ok(None)
    }
}

/// The key is an object of field ids and literal scalars.
fn key_fields(key: &DVal) -> DbResult<Vec<KeyField>> {
    let DVal::Map(fields) = key else {
        return Err(DbError::Validation(
            "SET key must be a map object".to_string(),
        ));
    };
    if fields.is_empty() {
        // It would match any row.
        return Err(DbError::Validation(
            "SET key must name at least one field".to_string(),
        ));
    }
    fields
        .iter()
        .map(|(field, value)| {
            Ok(KeyField {
                field: InternerKey::new(field.get()),
                value: dval_scalar_to_inner(value).map_err(DbError::Validation)?,
            })
        })
        .collect()
}

fn holds_all(record: &InnerValue, key: &[KeyField]) -> bool {
    key.iter().all(|KeyField { field, value }| {
        let path = std::slice::from_ref(field);
        match record.scalar_at(path) {
            Some(scalar) => scalar_ref_cmp(scalar, value) == Some(std::cmp::Ordering::Equal),
            // A big integer is no borrowed scalar.
            None => {
                matches!(value, InnerValue::Big(_))
                    && record.materialize_at(path).as_ref() == Some(value)
            }
        }
    })
}

/// A key value in the form the staged rows are searched by.
fn scalar(value: &InnerValue) -> QueryValue {
    match value {
        InnerValue::Bool(v) => QueryValue::Bool(*v),
        InnerValue::Int(v) => QueryValue::Int(*v),
        InnerValue::F64(v) => QueryValue::F64(*v),
        InnerValue::Str(v) => QueryValue::Str(v.clone()),
        InnerValue::Bin(v) => QueryValue::Bin(v.clone()),
        InnerValue::Big(v) => QueryValue::Big(v.clone()),
        // `key_fields` makes nothing else but null.
        _ => QueryValue::Null,
    }
}
