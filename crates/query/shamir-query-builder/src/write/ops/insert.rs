//! [`Insert`] builder for [`InsertOp`].

use shamir_query_types::write::{ByteBuf, ConflictAction, InsertConflict, InsertOp, InsertSelect};
use shamir_query_types::TableRef;
use shamir_types::types::value::QueryValue;

/// Builder for [`InsertOp`].
pub struct Insert {
    table_ref: TableRef,
    values: Vec<QueryValue>,
    records_idmsgpack: Vec<ByteBuf>,
    select: Option<InsertSelect>,
    on_conflict: Option<InsertConflict>,
}

/// Create an [`Insert`] builder targeting the given table (default repo).
pub fn insert(table: impl Into<String>) -> Insert {
    Insert::into(table)
}

impl Insert {
    /// Create an insert targeting `table` in the default repo.
    pub fn into(table: impl Into<String>) -> Self {
        Self {
            table_ref: TableRef::new(table),
            values: Vec::new(),
            records_idmsgpack: Vec::new(),
            select: None,
            on_conflict: None,
        }
    }

    /// Create an insert targeting `table` in a specific `repo`.
    pub fn with_repo(repo: impl Into<String>, table: impl Into<String>) -> Self {
        Self {
            table_ref: TableRef::with_repo(repo, table),
            values: Vec::new(),
            records_idmsgpack: Vec::new(),
            select: None,
            on_conflict: None,
        }
    }

    /// Append a single record.
    ///
    /// Accepts a [`Doc`](super::doc::Doc) (via `Into<QueryValue>`) or any
    /// `QueryValue` directly (e.g. from `mpack!({...})`).
    pub fn row(mut self, value: impl Into<QueryValue>) -> Self {
        self.values.push(value.into());
        self
    }

    /// Append multiple records.
    pub fn rows(mut self, values: impl IntoIterator<Item = impl Into<QueryValue>>) -> Self {
        self.values.extend(values.into_iter().map(Into::into));
        self
    }

    /// Append one record already encoded as id-keyed storage msgpack.
    ///
    /// This is the pass-through write path for fully-literal, client-interned
    /// records (v2 write optimization): `bytes` is one record's id-keyed
    /// storage msgpack (what `query_value_to_storage_bytes` emits). Coexists
    /// with `row()`/`rows()` — `values` and idmsgpack records are inserted in
    /// the same op. Records with `$fn`/computed markers must use `row()`.
    pub fn row_idmsgpack(mut self, bytes: impl Into<ByteBuf>) -> Self {
        self.records_idmsgpack.push(bytes.into());
        self
    }

    /// Restrict the returned inserted records to the given fields.
    ///
    /// INSERT always returns the inserted rows (when the caller asks for
    /// results via `return_result`); this builder method opts in to a
    /// projection so each returned row carries only the named fields.
    /// Symmetric with `Update::returning_fields` / `Delete::returning_fields`.
    pub fn returning_fields(mut self, fields: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.select = Some(InsertSelect {
            fields: Some(fields.into_iter().map(Into::into).collect()),
        });
        self
    }

    /// Make this insert an atomic get-or-create: when a row with the same
    /// `target` values already exists (matched through a unique index or a
    /// unique schema field), the existing row is returned and nothing is
    /// written; otherwise the record is inserted as usual. `target` must be
    /// non-empty, duplicate-free, and exactly the field set of a unique index
    /// of the target table.
    pub fn on_conflict_select(
        mut self,
        target: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        self.on_conflict = Some(InsertConflict {
            target: target.into_iter().map(Into::into).collect(),
            action: ConflictAction::Select,
        });
        self
    }

    /// Consume the builder and produce the wire DTO.
    pub fn build(self) -> InsertOp {
        InsertOp {
            insert_into: self.table_ref,
            values: self.values,
            records_idmsgpack: self.records_idmsgpack,
            select: self.select,
            on_conflict: self.on_conflict,
        }
    }
}
