//! Lowers the guest's named `db_execute` request IR into the numeric
//! `BatchRequest` wire grammar, exclusively through the typed
//! `shamir-query-builder` so the emitted bytes are identical to a native
//! `Batch` built from the same plan. Field spellings missing from the
//! snapshot are minted via `DbGateway::touch_fields` (the single
//! guest-minting point in this crate).

use std::collections::BTreeSet;
use std::rc::Rc;
use std::sync::Arc;

use shamir_query_builder::batch::{Batch, Handle};
use shamir_query_builder::dict::{DictError, FieldResolver, LocalFieldDictionary};
use shamir_query_builder::filter::{
    and, value_eq, value_gt, value_gte, value_lt, value_lte, value_ne,
};
use shamir_query_builder::query::Query;
use shamir_query_builder::shamir_query_types::filter::{Filter, FilterValue};
use shamir_query_builder::shamir_query_types::read::FieldId;
use shamir_query_builder::shamir_query_types::write::DVal;
use shamir_query_builder::val::{func, qref, NavStepInput};
use shamir_query_builder::write::{delete, doc, insert, update, Delete, Doc, Insert, Update};
use shamir_types::types::common::{new_map, TMap};
use shamir_types::types::value::QueryValue;

use crate::gateway::db_gateway::{DbGateway, DbGatewayError};

use super::wire_named::{
    NamedCmp, NamedDocValue, NamedEntry, NamedFilter, NamedNavStep, NamedOperand, NamedRequest,
};

/// A lowered request: numeric `BatchRequest` bytes plus the guest aliases
/// in declaration order (op slot i ↔ `aliases[i]`) and the dictionary
/// state the lowering ended with (the reply raiser needs it to name the
/// response's field ids).
pub(crate) struct LoweredRequest {
    pub(crate) bytes: Vec<u8>,
    pub(crate) aliases: Vec<String>,
    pub(crate) dictionary: LocalFieldDictionary,
}

/// Named → numeric request lowerer. `new` fetches the repo dictionary;
/// `lower` mints missing spellings, then builds the numeric request through
/// the typed builder.
pub(crate) struct RequestLowerer {
    gateway: Arc<dyn DbGateway>,
    repo: String,
    dictionary: LocalFieldDictionary,
}

/// Per-request lowering context: everything the builder-facing helpers need
/// once all minting is done (the scope is frozen for the whole request).
struct Lowering {
    repo: String,
    slots: Vec<(String, u64)>,
    scope: Rc<dyn FieldResolver>,
}

struct PendingDep {
    handle: Handle,
    alias: String,
    when: Option<NamedFilter>,
    abort_on_skip: bool,
}

impl RequestLowerer {
    /// Bootstrap from the repo's dictionary snapshot; a snapshot that will
    /// not decode is a gateway-side failure, not a guest mistake.
    pub(crate) async fn new(
        gateway: Arc<dyn DbGateway>,
        repo: impl Into<String>,
    ) -> Result<Self, DbGatewayError> {
        let repo = repo.into();
        let payload = gateway.dictionary(&repo).await?;
        let snapshot =
            shamir_query_builder::write::dict::DictionarySnapshot::decode(&repo, &payload)
                .map_err(|e| {
                    DbGatewayError::Execution(format!(
                        "dictionary snapshot for repo {repo:?} failed to decode: {e}"
                    ))
                })?;
        let dictionary = LocalFieldDictionary::from_snapshot(snapshot).map_err(|e| {
            DbGatewayError::Execution(format!(
                "dictionary snapshot for repo {repo:?} is not a valid bijection: {e}"
            ))
        })?;
        Ok(Self {
            gateway,
            repo,
            dictionary,
        })
    }

    // OWNER QUESTION #2327 STILL OPEN: this function is the only place a
    // guest request can mint new field ids. Flip to fail-closed by
    // returning the refusal here WITHOUT calling `touch_fields`.
    // Recommendation: keep allowing (the gateway itself enforces principal
    // permissions and quota, as `host_db_touch_fields` does).
    /// Mint ids for every spelling the snapshot does not carry yet in one
    /// `touch_fields` call; sparse merge, no watermark change.
    async fn resolve_fields(&mut self, names: &BTreeSet<String>) -> Result<(), DbGatewayError> {
        let missing: Vec<String> = names
            .iter()
            .filter(|name| self.dictionary.field(name).is_err())
            .cloned()
            .collect();
        if missing.is_empty() {
            return Ok(());
        }
        let blob = QueryValue::List(
            missing
                .iter()
                .map(|name| QueryValue::Str(name.clone()))
                .collect(),
        )
        .to_bytes()
        .map_err(|e| DbGatewayError::Execution(format!("field touch names encode error: {e}")))?;
        let payload = self.gateway.touch_fields(&self.repo, blob.as_ref()).await?;
        let snapshot =
            shamir_query_builder::write::dict::DictionarySnapshot::decode(&self.repo, &payload)
                .map_err(|e| {
                    DbGatewayError::Execution(format!(
                        "field touch reply for repo {:?} failed to decode: {e}",
                        self.repo
                    ))
                })?;
        if self.dictionary.incarnation() != Some(snapshot.inc) {
            return Err(DbGatewayError::Execution(format!(
                "field touch reply for repo {:?} belongs to another dictionary incarnation",
                self.repo
            )));
        }
        if snapshot.watermark < self.dictionary.watermark() {
            return Err(DbGatewayError::Execution(format!(
                "field touch reply for repo {:?} regresses the watermark",
                self.repo
            )));
        }
        if snapshot.pairs.len() != missing.len() {
            return Err(DbGatewayError::Execution(format!(
                "field touch reply for repo {:?} cardinality mismatch: {} pairs for {} requested names",
                self.repo,
                snapshot.pairs.len(),
                missing.len()
            )));
        }
        let mut merged = self.dictionary.clone();
        for ((raw_id, spelling), requested) in snapshot.pairs.iter().zip(&missing) {
            if spelling != requested {
                return Err(DbGatewayError::Execution(format!(
                    "field touch reply for repo {:?} does not preserve request order",
                    self.repo
                )));
            }
            let id = FieldId::new(*raw_id).ok_or_else(|| {
                DbGatewayError::Execution(format!(
                    "field touch reply for repo {:?} carries field id 0",
                    self.repo
                ))
            })?;
            merged.touch(spelling, id).map_err(|e| {
                DbGatewayError::Execution(format!("field touch merge refused: {e}"))
            })?;
        }
        self.dictionary = merged;
        for name in &missing {
            if self.dictionary.field(name).is_err() {
                return Err(DbGatewayError::Execution(format!(
                    "field registration refused for {name:?}"
                )));
            }
        }
        Ok(())
    }

    /// Mint every field spelling the request uses, then build the numeric
    /// request through the typed builder.
    pub(crate) async fn lower(
        mut self,
        named: NamedRequest,
    ) -> Result<LoweredRequest, DbGatewayError> {
        let mut names = BTreeSet::new();
        for entry in &named.entries {
            collect_entry_names(entry, &mut names);
        }
        self.resolve_fields(&names).await?;

        // Op slots are assigned in declaration order; pre-compute the
        // alias → slot map so forward `$query` references resolve.
        let slots: Vec<(String, u64)> = named
            .entries
            .iter()
            .enumerate()
            .map(|(ordinal, entry)| (entry_alias(entry).to_owned(), ordinal as u64))
            .collect();
        let lowering = Lowering {
            repo: self.repo.clone(),
            slots,
            scope: Rc::new(self.dictionary.clone()),
        };

        let mut batch = Batch::new();
        if named.id != 0 {
            batch.id(named.id);
        }
        if named.transactional {
            batch.transactional();
        }

        let mut pending: Vec<PendingDep> = Vec::new();
        for entry in &named.entries {
            match entry {
                NamedEntry::Read {
                    alias,
                    table,
                    filter,
                    when,
                    abort_on_skip,
                } => {
                    let mut q = lowering.read_query(table);
                    if let Some(filter) = filter {
                        q = q.where_(lowering.filter(filter, alias)?);
                    }
                    let built = q.build().map_err(|e| lower_error(alias, &e.to_string()))?;
                    let handle = batch.query(alias.clone(), built);
                    pending.push(PendingDep {
                        handle,
                        alias: alias.clone(),
                        when: when.clone(),
                        abort_on_skip: *abort_on_skip,
                    });
                }
                NamedEntry::Insert {
                    alias,
                    table,
                    values,
                    when,
                    abort_on_skip,
                } => {
                    let docs = values
                        .iter()
                        .map(|value| lowering.build_doc(value, alias))
                        .collect::<Result<Vec<_>, _>>()?;
                    let mut ins = lowering.insert_builder(table);
                    ins = if docs.len() == 1 {
                        ins.row(docs.into_iter().next().expect("nonempty"))
                    } else {
                        ins.rows(docs)
                    };
                    let handle = batch
                        .try_insert(alias.clone(), ins, lowering.scope.as_ref())
                        .map_err(|e| lower_error(alias, &e.to_string()))?;
                    pending.push(PendingDep {
                        handle,
                        alias: alias.clone(),
                        when: when.clone(),
                        abort_on_skip: *abort_on_skip,
                    });
                }
                NamedEntry::Update {
                    alias,
                    table,
                    filter,
                    set,
                } => {
                    let mut up = lowering.update_builder(table);
                    up = up
                        .where_(lowering.filter(filter, alias)?)
                        .set(lowering.build_doc(set, alias)?)
                        .scoped(Rc::clone(&lowering.scope));
                    batch
                        .try_update(alias.clone(), up)
                        .map_err(|e| lower_error(alias, &e.to_string()))?;
                }
                NamedEntry::Delete {
                    alias,
                    table,
                    filter,
                } => {
                    let del = lowering
                        .delete_builder(table)
                        .where_(lowering.filter(filter, alias)?);
                    batch
                        .try_delete(alias.clone(), del)
                        .map_err(|e| lower_error(alias, &e.to_string()))?;
                }
            }
        }

        // when / abort_on_skip apply in declaration order, after every
        // handle exists (the builder refuses references to unknown handles).
        for dep in pending {
            if let Some(when) = dep.when {
                let filter = lowering.filter(&when, &dep.alias)?;
                batch.when(&dep.handle, filter);
            }
            if dep.abort_on_skip {
                batch.abort_on_skip(&dep.handle);
            }
        }

        let bytes = batch
            .to_msgpack()
            .map_err(|e| DbGatewayError::Execution(format!("batch encoding failed: {e}")))?;
        let aliases = lowering
            .slots
            .iter()
            .map(|(alias, _)| alias.clone())
            .collect();
        Ok(LoweredRequest {
            bytes,
            aliases,
            dictionary: self.dictionary,
        })
    }
}

fn lower_error(alias: &str, reason: &str) -> DbGatewayError {
    DbGatewayError::Execution(format!("alias {alias:?}: {reason}"))
}

fn entry_alias(entry: &NamedEntry) -> &str {
    match entry {
        NamedEntry::Read { alias, .. }
        | NamedEntry::Insert { alias, .. }
        | NamedEntry::Update { alias, .. }
        | NamedEntry::Delete { alias, .. } => alias,
    }
}

/// Collect every field spelling the entry textually names, so minting for
/// the whole request happens before any builder runs (batched mints, stable
/// scope).
fn collect_entry_names(entry: &NamedEntry, out: &mut BTreeSet<String>) {
    match entry {
        NamedEntry::Read { filter, when, .. } => {
            if let Some(filter) = filter {
                collect_filter_names(filter, out);
            }
            if let Some(when) = when {
                collect_filter_names(when, out);
            }
        }
        NamedEntry::Insert { values, when, .. } => {
            for value in values {
                collect_doc_names(value, out);
            }
            if let Some(when) = when {
                collect_filter_names(when, out);
            }
        }
        NamedEntry::Update { filter, set, .. } => {
            collect_filter_names(filter, out);
            collect_doc_names(set, out);
        }
        NamedEntry::Delete { filter, .. } => collect_filter_names(filter, out),
    }
}

fn collect_filter_names(filter: &NamedFilter, out: &mut BTreeSet<String>) {
    match filter {
        NamedFilter::Eq { field, value } => {
            out.extend(field.iter().cloned());
            collect_operand_names(value, out);
        }
        NamedFilter::And(filters) => {
            for filter in filters {
                collect_filter_names(filter, out);
            }
        }
        NamedFilter::ValueCompare { left, right, .. } => {
            collect_operand_names(left, out);
            collect_operand_names(right, out);
        }
    }
}

fn collect_operand_names(operand: &NamedOperand, out: &mut BTreeSet<String>) {
    match operand {
        NamedOperand::Literal(_) => {}
        NamedOperand::Fn(_, args) => {
            for arg in args {
                collect_operand_names(arg, out);
            }
        }
        NamedOperand::QueryRef { steps, .. } => {
            for step in steps {
                if let NamedNavStep::Key(key) = step {
                    out.insert(key.clone());
                }
            }
        }
    }
}

fn collect_doc_names(value: &NamedDocValue, out: &mut BTreeSet<String>) {
    match value {
        NamedDocValue::Plain(QueryValue::Map(map)) => {
            for (key, nested) in map {
                out.insert(key.clone());
                collect_plain_names(nested, out);
            }
        }
        NamedDocValue::Plain(QueryValue::List(items)) => {
            for item in items {
                collect_plain_names(item, out);
            }
        }
        NamedDocValue::Plain(_) => {}
        NamedDocValue::Fn(_, args) => {
            for arg in args {
                collect_doc_names(arg, out);
            }
        }
        NamedDocValue::QueryRef { steps, .. } => {
            for step in steps {
                if let NamedNavStep::Key(key) = step {
                    out.insert(key.clone());
                }
            }
        }
        NamedDocValue::Map(pairs) => {
            for (key, nested) in pairs {
                out.insert(key.clone());
                collect_doc_names(nested, out);
            }
        }
        NamedDocValue::List(items) => {
            for item in items {
                collect_doc_names(item, out);
            }
        }
    }
}

fn collect_plain_names(value: &QueryValue, out: &mut BTreeSet<String>) {
    match value {
        QueryValue::Map(map) => {
            for (key, nested) in map {
                out.insert(key.clone());
                collect_plain_names(nested, out);
            }
        }
        QueryValue::List(items) => {
            for item in items {
                collect_plain_names(item, out);
            }
        }
        _ => {}
    }
}

impl Lowering {
    fn read_query(&self, table: &str) -> Query {
        if self.repo == "main" {
            Query::from(table).with_scope(Rc::clone(&self.scope))
        } else {
            Query::with_repo(self.repo.as_str(), table).with_scope(Rc::clone(&self.scope))
        }
    }

    fn insert_builder(&self, table: &str) -> Insert {
        if self.repo == "main" {
            insert(table)
        } else {
            Insert::with_repo(self.repo.as_str(), table)
        }
    }

    fn update_builder(&self, table: &str) -> Update {
        if self.repo == "main" {
            update(table)
        } else {
            Update::with_repo(self.repo.as_str(), table)
        }
    }

    fn delete_builder(&self, table: &str) -> Delete {
        if self.repo == "main" {
            delete(table)
        } else {
            Delete::with_repo(self.repo.as_str(), table)
        }
    }

    fn slot_of(&self, alias: &str) -> Option<u64> {
        self.slots
            .iter()
            .find(|(name, _)| name == alias)
            .map(|(_, slot)| *slot)
    }

    fn filter(&self, filter: &NamedFilter, alias: &str) -> Result<Filter, DbGatewayError> {
        match filter {
            NamedFilter::Eq { field, value } => {
                let operand = self.operand(value, alias)?;
                shamir_query_builder::filter::eq(self.scope.as_ref(), field.clone(), operand)
                    .map_err(|e| dict_error(alias, &e))
            }
            NamedFilter::And(filters) => {
                let lowered = filters
                    .iter()
                    .map(|f| self.filter(f, alias))
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(and(lowered))
            }
            NamedFilter::ValueCompare { left, cmp, right } => {
                let left = self.operand(left, alias)?;
                let right = self.operand(right, alias)?;
                Ok(match cmp {
                    NamedCmp::Eq => value_eq(left, right),
                    NamedCmp::Ne => value_ne(left, right),
                    NamedCmp::Gt => value_gt(left, right),
                    NamedCmp::Gte => value_gte(left, right),
                    NamedCmp::Lt => value_lt(left, right),
                    NamedCmp::Lte => value_lte(left, right),
                })
            }
        }
    }

    fn operand(&self, operand: &NamedOperand, alias: &str) -> Result<FilterValue, DbGatewayError> {
        match operand {
            NamedOperand::Literal(value) => literal_filter_value(value).ok_or_else(|| {
                DbGatewayError::Execution(format!(
                    "alias {alias:?}: filter operand must be a literal scalar, $fn, or $query"
                ))
            }),
            NamedOperand::Fn(name, args) => {
                let lowered = args
                    .iter()
                    .map(|arg| self.operand(arg, alias))
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(func(name.clone(), lowered))
            }
            NamedOperand::QueryRef {
                alias: target,
                steps,
            } => {
                let slot = self.slot_of(target).ok_or_else(|| {
                    DbGatewayError::Execution(format!(
                        "alias {alias:?}: $query references unknown alias {target:?}"
                    ))
                })?;
                let nav = steps
                    .iter()
                    .map(|step| match step {
                        NamedNavStep::Index(index) => NavStepInput::Index(*index),
                        NamedNavStep::Key(key) => NavStepInput::Key(key.clone()),
                    })
                    .collect::<Vec<_>>();
                qref(slot, self.scope.as_ref(), nav).map_err(|e| dict_error(alias, &e))
            }
        }
    }

    /// Build a guest document (insert row / update set payload). The guest
    /// grammar's document is a string-keyed map; nested values may embed
    /// executable markers.
    fn build_doc(&self, value: &NamedDocValue, alias: &str) -> Result<Doc, DbGatewayError> {
        let pairs = match value {
            NamedDocValue::Map(pairs) => pairs,
            _ => {
                return Err(DbGatewayError::Execution(format!(
                    "alias {alias:?}: document values must be string-keyed maps"
                )))
            }
        };
        let mut built = doc();
        for (key, nested) in pairs {
            built = self.doc_set(built, key, nested, alias)?;
        }
        Ok(built)
    }

    fn doc_set(
        &self,
        into: Doc,
        key: &str,
        value: &NamedDocValue,
        alias: &str,
    ) -> Result<Doc, DbGatewayError> {
        let refused = |e: shamir_query_builder::write::BuilderError| {
            DbGatewayError::Execution(format!("alias {alias:?} field {key:?}: {e}"))
        };
        match value {
            NamedDocValue::Plain(raw) => match literal_filter_value(raw) {
                Some(literal) => into.set(key, literal).map_err(refused),
                None => Ok(into.set_dval(key, self.query_dval(raw, alias)?)),
            },
            NamedDocValue::Fn(name, args) => {
                let executable = self.exec_fn(name, args, alias)?;
                into.set(key, executable).map_err(refused)
            }
            NamedDocValue::QueryRef {
                alias: ref_alias,
                steps,
            } => {
                let executable = self.exec_qref(ref_alias, steps, alias)?;
                into.set(key, executable).map_err(refused)
            }
            NamedDocValue::Map(_) | NamedDocValue::List(_) => {
                Ok(into.set_dval(key, self.named_dval(value, alias)?))
            }
        }
    }

    fn exec_fn(
        &self,
        name: &str,
        args: &[NamedDocValue],
        alias: &str,
    ) -> Result<FilterValue, DbGatewayError> {
        let lowered = args
            .iter()
            .map(|arg| self.doc_arg(arg, alias))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(func(name.to_owned(), lowered))
    }

    fn exec_qref(
        &self,
        target: &str,
        steps: &[NamedNavStep],
        alias: &str,
    ) -> Result<FilterValue, DbGatewayError> {
        let slot = self.slot_of(target).ok_or_else(|| {
            DbGatewayError::Execution(format!(
                "alias {alias:?}: $query references unknown alias {target:?}"
            ))
        })?;
        let nav = steps
            .iter()
            .map(|step| match step {
                NamedNavStep::Index(index) => NavStepInput::Index(*index),
                NamedNavStep::Key(key) => NavStepInput::Key(key.clone()),
            })
            .collect::<Vec<_>>();
        qref(slot, self.scope.as_ref(), nav).map_err(|e| dict_error(alias, &e))
    }

    fn doc_arg(&self, value: &NamedDocValue, alias: &str) -> Result<FilterValue, DbGatewayError> {
        match value {
            NamedDocValue::Plain(raw) => literal_filter_value(raw).ok_or_else(|| {
                DbGatewayError::Execution(format!(
                    "alias {alias:?}: function arguments must be literal scalars, $fn, or $query"
                ))
            }),
            NamedDocValue::Fn(name, args) => self.exec_fn(name, args, alias),
            NamedDocValue::QueryRef {
                alias: target,
                steps,
            } => self.exec_qref(target, steps, alias),
            other => Ok(FilterValue::LiteralDocument {
                value: Box::new(self.named_dval(other, alias)?),
            }),
        }
    }

    /// Lower a named document value tree to an id-keyed `DVal`.
    fn named_dval(&self, value: &NamedDocValue, alias: &str) -> Result<DVal, DbGatewayError> {
        match value {
            NamedDocValue::Plain(raw) => self.query_dval(raw, alias),
            NamedDocValue::Fn(name, args) => Ok(DVal::Executable(self.exec_fn(name, args, alias)?)),
            NamedDocValue::QueryRef {
                alias: target,
                steps,
            } => Ok(DVal::Executable(self.exec_qref(target, steps, alias)?)),
            NamedDocValue::Map(pairs) => {
                let mut out: TMap<FieldId, DVal> = new_map();
                for (key, nested) in pairs {
                    let id = self.scope.field(key).map_err(|_| {
                        DbGatewayError::Execution(format!(
                            "alias {alias:?}: document key {key:?} is not in the repository dictionary"
                        ))
                    })?;
                    out.insert(id, self.named_dval(nested, alias)?);
                }
                Ok(DVal::Map(out))
            }
            NamedDocValue::List(items) => {
                let out = items
                    .iter()
                    .map(|item| self.named_dval(item, alias))
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(DVal::Array(out))
            }
        }
    }

    /// Lower a plain (marker-free) msgpack subtree to an id-keyed `DVal`.
    fn query_dval(&self, value: &QueryValue, alias: &str) -> Result<DVal, DbGatewayError> {
        match value {
            QueryValue::Null => Ok(DVal::Null),
            QueryValue::Bool(b) => Ok(DVal::Bool(*b)),
            QueryValue::Int(i) => Ok(DVal::Int(*i)),
            QueryValue::F64(f) => Ok(DVal::Float(*f)),
            QueryValue::Str(s) => Ok(DVal::String(s.clone())),
            QueryValue::Bin(b) => Ok(DVal::Binary(b.clone())),
            QueryValue::List(items) => {
                let out = items
                    .iter()
                    .map(|item| self.query_dval(item, alias))
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(DVal::Array(out))
            }
            QueryValue::Map(map) => {
                let mut out: TMap<FieldId, DVal> = new_map();
                for (key, nested) in map {
                    let id = self.scope.field(key).map_err(|_| {
                        DbGatewayError::Execution(format!(
                            "alias {alias:?}: document key {key:?} is not in the repository dictionary"
                        ))
                    })?;
                    out.insert(id, self.query_dval(nested, alias)?);
                }
                Ok(DVal::Map(out))
            }
            _ => Err(DbGatewayError::Execution(format!(
                "alias {alias:?}: document carries an unsupported value kind"
            ))),
        }
    }
}

/// Scalar literal → `FilterValue`; composite values take the `DVal` path so
/// executable markers nested inside stay lowerable.
fn literal_filter_value(value: &QueryValue) -> Option<FilterValue> {
    match value {
        QueryValue::Null => Some(FilterValue::Null),
        QueryValue::Bool(b) => Some(FilterValue::Bool(*b)),
        QueryValue::Int(i) => Some(FilterValue::Int(*i)),
        QueryValue::F64(f) => Some(FilterValue::Float(*f)),
        QueryValue::Str(s) => Some(FilterValue::String(s.clone())),
        QueryValue::Bin(b) => Some(FilterValue::Binary(b.clone())),
        _ => None,
    }
}

fn dict_error(alias: &str, error: &DictError) -> DbGatewayError {
    DbGatewayError::Execution(format!("alias {alias:?}: dictionary refusal: {error}"))
}
