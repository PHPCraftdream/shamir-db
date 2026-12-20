//! Codec-aware batch execution: the same send path as [`Client::execute`]
//! plus the body codec the REPLY arrived in, so typed reply slots (export
//! receipts, changes-since, schema-migration families) can enforce the
//! expected typed record and refuse a numeric reply that is not one.

use shamir_query_types::batch::BatchRequest;
use shamir_query_types::wire::{DbRequest, CURRENT_QUERY_LANG_VERSION};

use super::execute_slot_check::check_batch_reply_slots;

use crate::client::subscription::CheckedSlot;
use crate::client::Client;
use crate::error::ClientError;

impl Client {
    /// Codec-aware variant of [`Client::execute`]: sends the same batch and
    /// additionally reports the body codec the REPLY arrived in.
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
        batch: BatchRequest,
    ) -> Result<
        (
            shamir_query_types::batch::BatchResponse,
            shamir_query_types::wire::preflight::BodyCodec,
            Vec<CheckedSlot>,
        ),
        ClientError,
    > {
        // §B3: the ambient interner epoch-delta channel is TOMBSTONED on
        // the numeric wire (BatchRequest.11 `interner_epochs` and
        // BatchResponse.6 `interner_delta`): the client neither advertises
        // epochs before sending nor merges a delta after the reply. Ids
        // reach the cache only through the explicit dump/refresh/touch ops.
        let op_count = batch.queries.len();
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

        check_batch_reply_slots(&response, op_count)?;

        Ok((response, codec, grants))
    }
}

impl Client {
    /// Build and send a single-op batch through the ordinary execute path,
    /// returning the decoded response and the builder-assigned op slot the
    /// typed reply must arrive under.
    pub(crate) async fn execute_single_typed_op(
        &self,
        db: &str,
        alias: &str,
        op: shamir_query_types::batch::BatchOp,
    ) -> Result<
        (
            shamir_query_types::batch::BatchResponse,
            shamir_query_types::read::OpSlot,
        ),
        ClientError,
    > {
        let mut batch = shamir_query_builder::batch::Batch::new();
        let slot = shamir_query_types::read::OpSlot(batch.op(alias, op).slot());
        let batch = batch
            .try_build()
            .map_err(crate::error::client_batch_error)?;
        let (response, _codec) = self.execute_with_codec(db, batch).await?;
        Ok((response, slot))
    }
}
