//! The field ids seen in a set of stored records.

use std::sync::atomic::{fence, AtomicBool, Ordering};

use dashmap::DashSet;
use shamir_collections::THasher;

use crate::types::value::InnerValue;

/// Ids collected from record bytes. Idle until [`Self::start`]; until then
/// [`Self::note`] decodes nothing. Ids are only added.
#[derive(Default)]
pub struct FieldIdLog {
    recording: AtomicBool,
    ids: DashSet<u64, THasher>,
}

impl FieldIdLog {
    /// Records noted from here on count. A scan of the records already stored
    /// must start after this call.
    pub fn start(&self) {
        self.recording.store(true, Ordering::SeqCst);
        fence(Ordering::SeqCst);
    }

    /// Call AFTER `record` is stored: a writer that still sees the log idle
    /// has then stored it before the scan began.
    pub fn note(&self, record: &[u8]) {
        fence(Ordering::SeqCst);
        if !self.recording.load(Ordering::SeqCst) {
            return;
        }
        // A tombstone does not decode and holds no field.
        if let Ok(value) = InnerValue::from_bytes(record) {
            self.add(&value);
        }
    }

    fn add(&self, value: &InnerValue) {
        match value {
            InnerValue::Map(map) => {
                for (key, item) in map {
                    self.ids.insert(key.id());
                    self.add(item);
                }
            }
            InnerValue::List(items) => items.iter().for_each(|item| self.add(item)),
            InnerValue::Set(items) => items.iter().for_each(|item| self.add(item)),
            _ => {}
        }
    }

    pub fn contains(&self, id: u64) -> bool {
        self.ids.contains(&id)
    }
}
