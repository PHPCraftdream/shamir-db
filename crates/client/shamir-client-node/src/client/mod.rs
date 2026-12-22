//! The `ShamirClient` class, split by topic. The declaration order below is the
//! order of its methods in the generated `native/index.d.ts`.

mod base;
mod ops;
mod push;
mod requests;

pub(crate) use base::{from_core, PreparedConnect, SharedState};
pub use base::{ConnectOptions, ShamirClient};
