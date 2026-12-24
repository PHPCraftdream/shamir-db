//! Row locks of a commit.

use shamir_tx::{CancelHandle, TxContext, WaitState};
use tokio::sync::OwnedMutexGuard;

use crate::tx::commit::core::RepoCore;
use crate::tx::commit::TxError;

/// Lock every staged row of an indexed table, so that no other commit of the
/// row runs between reading its current value and writing its index entries.
///
/// `locked_tables` (sorted) are held whole by this commit already. Tables and
/// rows are taken in one order by every commit, after all table locks, and a
/// commit that holds row locks waits for no table lock: no cycle is possible.
pub(super) async fn lock_staged_rows(
    tx: &TxContext,
    repo: &RepoCore,
    locked_tables: &[u64],
    cancel: Option<&CancelHandle>,
) -> Result<Vec<OwnedMutexGuard<()>>, TxError> {
    let mut tables: Vec<u64> = tx
        .write_set
        .iter()
        .filter(|(token, staging)| {
            !staging.is_empty() && locked_tables.binary_search(token).is_err()
        })
        .map(|(token, _)| *token)
        .collect();
    tables.sort_unstable();

    let mut guards = Vec::new();
    for token in tables {
        let Some(table) = repo.table_by_token_if_live(token).await else {
            continue;
        };
        if !table.has_any_index() {
            continue;
        }
        let rows = tx.write_set[&token].keys().map(|key| key.as_slice());
        for lock in table.row_commit_locks().of_rows(rows) {
            let guard = match lock.clone().try_lock_owned() {
                Ok(guard) => guard,
                Err(_) => match cancel {
                    Some(cancel) => {
                        let _park = cancel.park(WaitState::Lock);
                        tokio::select! {
                            biased;
                            _ = cancel.wait_cancelled() => return Err(TxError::Cancelled),
                            guard = lock.lock_owned() => guard,
                        }
                    }
                    None => lock.lock_owned().await,
                },
            };
            guards.push(guard);
        }
    }
    Ok(guards)
}
