//! The static refusals of a network request: it must declare the scope of
//! every repository whose field ids it sends, and must not replace one it uses.

use shamir_collections::{TFxSet, TMap};
use shamir_query_types::admin::CreateTableOp;
use shamir_query_types::batch::{BatchTreeVisitor, QueryEntry, SubBatchOp};
use shamir_query_types::read::OpSlot;
use shamir_query_types::subscribe::deliver_mode::DeliverMode;
use shamir_query_types::wire::codec::wire_decode;
use shamir_query_types::write::DVal;

use super::field_usage::FieldUsage;
use crate::query::batch::{BatchError, BatchOp, BatchRequest};

/// Refuse, before anything runs, a request that sends field ids of a
/// repository it declares no scope for (`unknown_repo_scope`), or that drops
/// or renames a repository (or its database) it also addresses under a scope.
///
/// A request whose addressed repositories are all declared walks no
/// expression. Declared incarnations are checked at execution, not here.
pub fn check_field_scopes(request: &BatchRequest, db_name: &str) -> Result<(), BatchError> {
    let declared = |repo: &str| request.scopes.iter().any(|scope| scope.repo == repo);
    let mut targets = TFxSet::default();
    addressed_by(&request.queries, &mut targets);

    let mut replaced = Vec::new();
    let mut database_replaced = false;
    for visit in BatchTreeVisitor::new(&request.queries) {
        match &visit.entry.op {
            BatchOp::DropRepo(op) => replaced.push(op.drop_repo.as_str()),
            BatchOp::RenameRepo(op) => {
                replaced.push(op.rename_repo.as_str());
                replaced.push(op.to.as_str());
            }
            BatchOp::DropDb(op) => database_replaced |= op.drop_db == db_name,
            BatchOp::RenameDb(op) => database_replaced |= op.rename_db == db_name,
            _ => {}
        }
    }

    let all_declared = targets.iter().all(|repo| declared(repo));
    if all_declared && replaced.is_empty() && !database_replaced {
        return Ok(());
    }

    if !all_declared {
        if let Some(repo) = field_bearing(&request.queries)
            .into_iter()
            .find(|repo| !declared(repo))
        {
            return Err(BatchError::query_coded(
                "",
                "unknown_repo_scope",
                format!("repo '{repo}' is not present in the request scope table"),
            ));
        }
    }

    if let Some(repo) = targets
        .iter()
        .find(|repo| declared(repo) && (database_replaced || replaced.contains(repo)))
    {
        return Err(BatchError::query_coded(
            "",
            "invalid_request",
            format!("a batch must not replace repo '{repo}' while it addresses it"),
        ));
    }
    Ok(())
}

/// Repositories any operation of `queries` (nested bodies included) addresses.
fn addressed_by<'a>(queries: &'a TMap<OpSlot, QueryEntry>, out: &mut TFxSet<&'a str>) {
    for entry in queries.values() {
        addressed(&entry.op, out);
    }
}

fn addressed<'a>(op: &'a BatchOp, out: &mut TFxSet<&'a str>) {
    if let Some(table) = op.table_ref() {
        out.insert(table.repo.as_str());
    }
    match op {
        BatchOp::CreateIndex(op) => {
            out.insert(op.repo.as_str());
        }
        BatchOp::CreateTable(op) if has_rules(op) => {
            out.insert(op.repo.as_str());
        }
        BatchOp::SetTableSchema(op) => {
            out.insert(op.repo.as_str());
        }
        BatchOp::AddSchemaRule(op) => {
            out.insert(op.repo.as_str());
        }
        BatchOp::RemoveSchemaRule(op) => {
            out.insert(op.repo.as_str());
        }
        BatchOp::Call(call) => {
            out.insert(call.repo.as_str());
        }
        BatchOp::Batch(sub) => addressed_by(&sub.batch.queries, out),
        BatchOp::ForEach(for_each) => addressed_by(&for_each.batch.queries, out),
        BatchOp::Subscribe(subscribe) => {
            for source in &subscribe.subscribe {
                out.insert(source.table.repo.as_str());
            }
            match &subscribe.deliver {
                DeliverMode::Batch(SubBatchOp { batch, .. }) => addressed_by(&batch.queries, out),
                DeliverMode::Call(call) => {
                    out.insert(call.repo.as_str());
                }
                DeliverMode::Records | DeliverMode::Keys => {}
            }
        }
        _ => {}
    }
}

/// Whether a new table comes with schema rules, whose paths are field ids.
fn has_rules(op: &CreateTableOp) -> bool {
    op.schema.as_ref().is_some_and(|rules| !rules.is_empty())
}

/// Repositories whose field ids the request sends.
fn field_bearing(root: &TMap<OpSlot, QueryEntry>) -> TFxSet<&str> {
    let mut bearing = TFxSet::default();
    let mut bodies = vec![root];
    while let Some(queries) = bodies.pop() {
        for entry in queries.values() {
            let mut usage = FieldUsage::default();
            if let Some(when) = &entry.when {
                usage.filter(when);
            }
            // Producers referenced from owned (decoded) insert records.
            let mut record_producers = Vec::new();
            match &entry.op {
                BatchOp::Read(query) => usage.read(query),
                // Writes address fields by id even when a row is empty.
                BatchOp::Insert(insert) => {
                    usage.own_fields();
                    for record in &insert.records_idmsgpack {
                        if let Ok(row) = wire_decode::<DVal>(record.as_slice()) {
                            let mut nested = FieldUsage::default();
                            nested.data(&row);
                            record_producers.extend(nested.finish().1);
                        }
                    }
                }
                BatchOp::Update(update) => {
                    usage.own_fields();
                    if let Some(filter) = &update.where_clause {
                        usage.filter(filter);
                    }
                    usage.data(&update.set);
                }
                BatchOp::Set(set) => {
                    usage.own_fields();
                    usage.data(&set.key);
                    usage.data(&set.value);
                }
                BatchOp::Delete(delete) => {
                    usage.own_fields();
                    usage.filter(&delete.where_clause);
                }
                BatchOp::CreateIndex(op) if !op.fields.is_empty() || !op.include.is_empty() => {
                    usage.own_fields();
                }
                BatchOp::CreateTable(op) if has_rules(op) => usage.own_fields(),
                BatchOp::SetTableSchema(op) if !op.schema.is_empty() => usage.own_fields(),
                BatchOp::AddSchemaRule(_) | BatchOp::RemoveSchemaRule(_) => usage.own_fields(),
                BatchOp::Call(call) => {
                    for param in &call.params {
                        usage.value(param);
                    }
                }
                BatchOp::Batch(sub) => {
                    for value in sub.bind.values() {
                        usage.value(value);
                    }
                    bodies.push(&sub.batch.queries);
                }
                BatchOp::ForEach(for_each) => {
                    usage.value(&for_each.over);
                    bodies.push(&for_each.batch.queries);
                }
                BatchOp::Subscribe(subscribe) => {
                    for source in &subscribe.subscribe {
                        let mut filtered = FieldUsage::default();
                        if let Some(filter) = &source.filter {
                            filtered.filter(filter);
                        }
                        if filtered.finish().0 {
                            bearing.insert(source.table.repo.as_str());
                        }
                    }
                    match &subscribe.deliver {
                        DeliverMode::Batch(sub) => bodies.push(&sub.batch.queries),
                        DeliverMode::Call(call) => {
                            let mut params = FieldUsage::default();
                            for param in &call.params {
                                params.value(param);
                            }
                            if params.finish().0 {
                                bearing.insert(call.repo.as_str());
                            }
                        }
                        DeliverMode::Records | DeliverMode::Keys => {}
                    }
                }
                _ => {}
            }
            let (own, producers) = usage.finish();
            if own {
                addressed(&entry.op, &mut bearing);
            }
            for slot in producers.into_iter().chain(record_producers) {
                if let Some(producer) = queries.get(&slot) {
                    addressed(&producer.op, &mut bearing);
                }
            }
        }
    }
    bearing
}
