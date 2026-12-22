//! Offline commands write into the server's tamper-evident audit log: the
//! retained history is verified, one entry is chained to its tail, and both
//! trusted anchors are moved with it.

use std::path::Path;

use serde::Serialize;
use shamir_connect::server::audit_chain::{AuditChain, AuditChainWriter, AuditError};
use zeroize::Zeroizing;

use crate::audit_appender::AuditRecoveryError;
use crate::server_meta::{open_existing, MetaError, ServerMetaStore};

/// Why the server's audit log could not take an entry.
#[derive(Debug, thiserror::Error)]
pub enum AuditRecordError {
    /// The chain key or the anchor in `server_meta`.
    #[error("audit key or anchor: {0}")]
    Meta(#[from] MetaError),
    /// The retained history does not verify.
    #[error("audit history: {0}")]
    History(#[from] AuditRecoveryError),
    /// The entry was refused or not made durable.
    #[error("audit append: {0}")]
    Append(#[from] AuditError),
    /// The details did not encode.
    #[error("audit details: {0}")]
    Details(#[from] rmp_serde::encode::Error),
}

/// The server's audit log, open at its verified tail. The caller holds the
/// data-directory lock as long as this lives.
pub(crate) struct OfflineAudit {
    writer: AuditChainWriter,
    meta: ServerMetaStore,
}

impl OfflineAudit {
    /// [`Self::open`] with the metadata of `data_dir`; `None` if it has none,
    /// and so no chain key.
    pub(crate) fn open_in(data_dir: &Path) -> Result<Option<Self>, AuditRecordError> {
        let meta_dir = data_dir.join("server_meta");
        if !meta_dir.exists() {
            return Ok(None);
        }
        Self::open(data_dir, open_existing(meta_dir)?).map(Some)
    }

    pub(crate) fn open(data_dir: &Path, meta: ServerMetaStore) -> Result<Self, AuditRecordError> {
        let key = Zeroizing::new(meta.audit_chain_key()?);
        let (appender, (next_seq, prev_hmac)) = meta.open_audit_recovered_strict(data_dir, &key)?;
        let chain = AuditChain::from_checkpoint(*key, next_seq, prev_hmac);
        Ok(Self {
            writer: AuditChainWriter::new(chain, appender),
            meta,
        })
    }

    pub(crate) fn meta(&self) -> &ServerMetaStore {
        &self.meta
    }

    /// Written before the first change of an offline action on `user`: if
    /// the process dies on the way, the log still tells what was begun.
    pub(crate) fn intend(
        &self,
        event: &str,
        user: &str,
        details: &impl Serialize,
        now_ns: u64,
    ) -> Result<(), AuditRecordError> {
        self.write(event, user, "intent", details, now_ns)
    }

    /// One durable entry for a successful offline action on `user`.
    pub(crate) fn append(
        &self,
        event: &str,
        user: &str,
        details: &impl Serialize,
        now_ns: u64,
    ) -> Result<(), AuditRecordError> {
        self.write(event, user, "ok", details, now_ns)
    }

    fn write(
        &self,
        event: &str,
        user: &str,
        result: &str,
        details: &impl Serialize,
        now_ns: u64,
    ) -> Result<(), AuditRecordError> {
        let details = rmp_serde::to_vec_named(details)?;
        self.writer
            .append(event, "offline", user, "", [0; 8], result, details, now_ns)?;
        self.writer.checkpoint_now()?;
        let (next_seq, prev_hmac) = self.writer.chain().checkpoint();
        self.meta.store_audit_checkpoint(next_seq, prev_hmac)?;
        Ok(())
    }
}
