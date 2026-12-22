//! Typed admin calls and the signing of HMAC-gated operations.

mod operations;
mod signing;

pub use operations::KeyEnrollmentChallenge;
pub use signing::Signable;
