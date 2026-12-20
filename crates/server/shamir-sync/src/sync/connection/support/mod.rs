//! Connection helpers: the push sink bridge and the resumption user-state
//! adapter.

pub(super) mod push_sink;
pub(crate) mod strict_decode;
pub(crate) mod user_state_lookup;

#[cfg(test)]
mod tests;
