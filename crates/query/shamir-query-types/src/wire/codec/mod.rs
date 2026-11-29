pub mod entry;
pub mod external_enum;
pub mod field_count;
pub mod indexed_keys;
pub mod strict_ids;
pub use entry::{is_wire_mode, wire_decode, wire_encode};
pub use external_enum::external_enum;
pub use indexed_keys::IndexedKeys;
pub use strict_ids::{StrictIds, StrictIdsError};
#[cfg(test)]
mod tests;
