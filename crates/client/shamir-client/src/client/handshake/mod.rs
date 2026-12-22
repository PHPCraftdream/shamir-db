mod auth_ok;
mod resume;
mod scram;
#[cfg(test)]
mod tests;
pub(in crate::client) mod wire;

#[cfg(test)]
pub(crate) use resume::verify_resume_identity_proof;
pub(crate) use resume::{resume_wire_exchange, resume_wire_exchange_unbound};
pub(crate) use scram::{run_scram, ScramOutcome, ScramRequest};
pub(in crate::client) use scram::{PHASE_KDF, PHASE_SCRAM};
