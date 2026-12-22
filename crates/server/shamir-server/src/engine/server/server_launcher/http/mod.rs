//! HTTP listener launch support: boot guard plus the REST session
//! verifier/dispatcher implementations and their tests.

mod boot_guard;
mod rest_dispatcher;
mod rest_session_verifier;

#[cfg(test)]
mod tests;

pub(super) use boot_guard::BootGuard;
pub(super) use rest_dispatcher::RestDispatcherImpl;
pub(super) use rest_session_verifier::RestSessionVerifierImpl;
