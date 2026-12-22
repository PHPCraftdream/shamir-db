//! Offline recovery of one superuser account (`recover-superuser`).

mod command;
mod ownership;
mod privilege;

#[cfg(test)]
mod tests;

pub use command::{run, RecoveryError, SuperuserRecoveryArgs, SuperuserRecoveryReport};
pub use privilege::process_is_privileged;
