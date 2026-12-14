//! Subscription core: the bridge orchestrator and event payload builders.
//! Re-exports only.

pub(crate) mod bridge;
pub mod payload;
pub(crate) mod profile;
#[cfg(test)]
pub(crate) mod test_hooks;
