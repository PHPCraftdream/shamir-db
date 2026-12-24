//! How many rows a page needs, and fetching no more than that.

use bytes::Bytes;
use shamir_engine_query::query::read::{exec, ReadQuery};
use shamir_storage::error::DbResult;
use shamir_types::types::record_id::RecordId;

use crate::table_manager::TableManager;

/// Smallest number of rows asked from the store at once.
const MIN_CHUNK: usize = 32;

/// `skip + limit + 1` matching rows answer the query when they are taken in
/// the index's own order (the extra one tells whether there is a next page).
/// `None` when every row is needed.
pub(crate) fn page_bound(query: &ReadQuery) -> Option<usize> {
    if query.order_by.is_some()
        || query.group_by.is_some()
        || query.select.distinct
        || query.count_total
        || query.pagination.keyset().is_some()
        || exec::has_aggregates(&query.select)
    {
        return None;
    }
    let (skip, take) = query.pagination.resolve();
    let bound = skip.saturating_add(take?).saturating_add(1);
    usize::try_from(bound).ok()
}

impl TableManager {
    /// Read the rows `ids` name, in order, and hand each to `visit`, which
    /// answers how many it has kept. Stops at `enough` kept rows. Returns the
    /// number of rows read.
    pub(crate) async fn visit_rows(
        &self,
        ids: &[RecordId],
        enough: Option<usize>,
        mut visit: impl FnMut(RecordId, Bytes) -> usize,
    ) -> DbResult<u64> {
        let mut read = 0;
        let mut kept = 0;
        let mut rest = ids;
        while !rest.is_empty() && enough.is_none_or(|enough| kept < enough) {
            let size = enough.map_or(rest.len(), |enough| (enough - kept).max(MIN_CHUNK));
            let (chunk, tail) = rest.split_at(size.min(rest.len()));
            rest = tail;
            let rows = self.get_many_bytes(chunk).await?;
            for (&id, row) in chunk.iter().zip(rows) {
                if enough.is_some_and(|enough| kept >= enough) {
                    break;
                }
                if let Some(bytes) = row {
                    read += 1;
                    kept = visit(id, bytes);
                }
            }
        }
        Ok(read)
    }
}
