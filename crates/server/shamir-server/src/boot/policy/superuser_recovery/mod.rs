//! Offline recovery of one superuser account (`recover-superuser`).

mod command;
#[cfg(unix)]
mod data_owner;
mod privilege;
#[cfg(windows)]
mod reparse;

#[cfg(test)]
mod tests;

pub use command::{run, RecoveryError, SuperuserRecoveryArgs, SuperuserRecoveryReport};
pub use privilege::process_is_privileged;
