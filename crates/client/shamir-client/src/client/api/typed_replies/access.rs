//! Typed projection for reply id 16: the access-control tree.

use shamir_query_builder::ddl;
use shamir_query_types::batch::BatchResponse;
use shamir_query_types::read::receipts::{AccessTreeReceipt, TypedReplyDto};
use shamir_query_types::read::OpSlot;

use crate::client::api::codec::{typed_reply_record, typed_reply_tag};
use crate::client::Client;
use crate::error::ClientError;

pub(crate) fn decode_access_tree(
    response: &BatchResponse,
    slot: OpSlot,
) -> Result<AccessTreeReceipt, ClientError> {
    match typed_reply_record(response, slot, "access_tree")? {
        TypedReplyDto::AccessTree(receipt) => Ok(receipt.clone()),
        other => Err(ClientError::Protocol(format!(
            "access_tree: expected reply record 16 (AccessTree), got typed reply {}",
            typed_reply_tag(other)
        ))),
    }
}

impl Client {
    /// Request the access-control tree (reply id 16).
    pub async fn access_tree(&self, db: &str) -> Result<AccessTreeReceipt, ClientError> {
        let (response, slot) = self
            .execute_single_typed_op(db, "access_tree", ddl::access_tree().build())
            .await?;
        decode_access_tree(&response, slot)
    }
}
