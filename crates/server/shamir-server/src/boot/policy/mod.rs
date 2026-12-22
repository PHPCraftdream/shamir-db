//! Static runtime policy: protocol versions and transaction commit policy.

pub(crate) mod maintenance_lock;

pub mod quarantine_release;
pub mod service;
pub mod superuser_recovery;
pub(crate) mod transactions_config;
pub use shamir_sync::version;
#[cfg(windows)]
pub mod windows_service;
