//! Codec-aware batch execution: the same send path as [`Client::execute`]
//! plus the body codec the REPLY arrived in, so typed reply slots (export
//! receipts, changes-since, schema-migration families) can enforce the
//! expected typed record and refuse a numeric reply that is not one.

use shamir_query_types::batch::BatchRequest;
use shamir_query_types::wire::{DbRequest, CURRENT_QUERY_LANG_VERSION};

use crate::client::subscription::CheckedSlot;
use crate::client::Client;
use crate::error::ClientError;

use super::should_advertise_interner_epochs;

impl Client {
    /// Codec-aware variant of [`Client::execute`]: sends the same batch and
    /// additionally reports the body codec the REPLY arrived in. The
    /// interner epoch advertisement and the post-reply delta merge are
    /// identical to [`Client::execute`].
    pub(crate) async fn execute_with_codec(
        &self,
        db: &str,
        batch: BatchRequest,
    ) -> Result<
        (
            shamir_query_types::batch::BatchResponse,
            shamir_query_types::wire::preflight::BodyCodec,
        ),
        ClientError,
    > {
        self.execute_full(db, batch)
            .await
            .map(|(response, codec, _)| (response, codec))
    }

    /// Public variant of [`Client::execute`] that additionally returns the
    /// CHECKED subscription grant slots of the reply: one
    /// [`CheckedSlot`] per executed, returned subscribe / unsubscribe
    /// alias, carrying the EXACT unsigned ids (`subscribe_push` input —
    /// ids above `i64::MAX` stay exact; the projected
    /// `QueryResult.value` integer keeps only the legacy named cast and
    /// is never a source of ids). Additive surface: [`Client::execute`]'s
    /// signature and default behavior are unchanged.
    pub async fn execute_with_grants(
        &self,
        db: &str,
        batch: BatchRequest,
    ) -> Result<(shamir_query_types::batch::BatchResponse, Vec<CheckedSlot>), ClientError> {
        self.execute_full(db, batch)
            .await
            .map(|(response, _, grants)| (response, grants))
    }

    /// Shared execution body of [`Self::execute_with_codec`] and
    /// [`Self::execute_with_grants`].
    async fn execute_full(
        &self,
        db: &str,
        mut batch: BatchRequest,
    ) -> Result<
        (
            shamir_query_types::batch::BatchResponse,
            shamir_query_types::wire::preflight::BodyCodec,
            Vec<CheckedSlot>,
        ),
        ClientError,
    > {
        // Synthesize absent completeness cursors only for v2 peers.
        if should_advertise_interner_epochs(
            self.server_query_version(),
            !batch.interner_epochs.is_empty(),
        ) {
            for repo in shamir_query_types::batch::distinct_repos(&batch.queries) {
                batch
                    .interner_epochs
                    .entry(repo.clone())
                    .or_insert_with(|| self.interner_cache().get_or_create(db, &repo).epoch());
            }
        }

        let req = DbRequest::Execute {
            query_version: CURRENT_QUERY_LANG_VERSION,
            db: db.to_string(),
            batch,
        };
        let (response, codec, grants) = match self.roundtrip_with_grants(&req).await? {
            (shamir_query_types::wire::DbResponse::Batch { response }, codec, grants) => {
                (response, codec, grants)
            }
            _ => return Err(ClientError::Protocol("expected Batch response".into())),
        };

        // AFTER receive: merge interner_delta into the cache. Ids come ONLY
        // from the server. The merge mirrors dump/refresh's apply:
        // insert_entry (idempotent) + set_epoch (CAS-max).
        if !response.interner_delta.is_empty() {
            self.merge_interner_delta(db, &response);
        }

        Ok((response, codec, grants))
    }
}
