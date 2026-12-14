//! Reply-carrier classification for engine-generated admin payloads.

mod carrier;

#[cfg(test)]
mod tests;

pub(super) use carrier::{reply_carrier, AdminReplyCarrier};
