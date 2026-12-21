mod core;
mod globals;
pub(crate) mod wire_lower;
pub(crate) mod wire_named;
pub(crate) mod wire_request;

pub use core::{BatchContext, FnBatch, FnCtx};
pub use globals::{GlobalVars, GlobalsQuota, GlobalsQuotaError};

#[cfg(test)]
pub(crate) use globals::AdmitProbe;
