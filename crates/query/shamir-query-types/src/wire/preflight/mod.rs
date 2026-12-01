//! Pre-decode body classification for the wire protocol.

pub mod numeric_caps;
pub mod raw_cursor;
pub mod root_sniff;

pub use root_sniff::{sniff_root, BodyCodec, RootSniffError};

#[cfg(test)]
mod tests;
