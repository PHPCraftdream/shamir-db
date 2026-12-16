//! [`SubBatchOp`] — a nested sub-batch with explicit parameter bindings.

use serde::de::{Deserialize, Deserializer, Error as DeError, MapAccess, Visitor};
use serde::Serialize;

use std::fmt;

use crate::filter::FilterValue;
use crate::read::BindingSlot;
use shamir_collections::TMap;

use crate::batch::batch_request::BatchRequest;

/// A sub-batch — a nested BatchRequest with explicit parameter bindings.
///
/// `bind` is decoded strictly (field-id-wire §7): binding slots must be
/// unsigned integers (no signed numeric aliases — enforced by
/// [`BindingSlot`]'s own visitor), and a duplicate decoded slot is refused
/// before any typed [`SubBatchOp`] value is returned, so an ordinary
/// `IndexMap` insert can never silently collapse two declared bindings.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SubBatchOp {
    pub batch: BatchRequest,
    #[serde(skip_serializing_if = "TMap::is_empty")]
    pub bind: TMap<BindingSlot, FilterValue>,
}

/// Duplicate-slot refusal message. Static: no untrusted bytes are echoed.
const DUPLICATE_BIND_SLOT: &str = "duplicate binding slot in sub-batch bind map";

/// The `bind` member as a strict map: every entry must carry a fresh slot.
struct StrictBind(TMap<BindingSlot, FilterValue>);

impl Default for StrictBind {
    fn default() -> Self {
        StrictBind(TMap::default())
    }
}

impl<'de> Deserialize<'de> for StrictBind {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct BindVisitor;

        impl<'de> Visitor<'de> for BindVisitor {
            type Value = StrictBind;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a map of unsigned binding slots to filter values")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self, A::Error> {
                let mut bind = TMap::default();
                while let Some((slot, value)) = map.next_entry::<BindingSlot, FilterValue>()? {
                    if bind.insert(slot, value).is_some() {
                        return Err(DeError::custom(DUPLICATE_BIND_SLOT));
                    }
                }
                Ok(StrictBind(bind))
            }
        }

        deserializer.deserialize_map(BindVisitor)
    }
}

impl<'de> Deserialize<'de> for SubBatchOp {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct SubBatchOpWire {
            batch: BatchRequest,
            #[serde(default)]
            bind: StrictBind,
        }

        let wire = SubBatchOpWire::deserialize(deserializer)?;
        Ok(SubBatchOp {
            batch: wire.batch,
            bind: wire.bind.0,
        })
    }
}
