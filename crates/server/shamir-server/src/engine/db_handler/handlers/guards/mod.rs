//! Small guard/refusal helpers of the db_handler request families.
//! Re-exports only.

pub(crate) mod auth_key_challenges;
pub(crate) mod auth_keys;
pub(crate) mod backup_handlers;
pub(crate) mod identity_admin;
pub(crate) mod scope_fence;
pub(crate) mod visibility_handlers;

#[cfg(test)]
mod tests;
