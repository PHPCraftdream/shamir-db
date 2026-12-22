//! Verified profiles and secure SDK connections for the administrative shell.

mod client;
mod profile;
mod scram;

pub(in crate::shell) use client::SessionClient;
pub(in crate::shell) use profile::{list, load, load_from, Profile};
pub(in crate::shell) use scram::{prepare, request_error, REQUEST_TIMEOUT};
