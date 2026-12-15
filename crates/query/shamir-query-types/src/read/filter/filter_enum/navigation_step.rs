//! Row-10 FilterValue navigation-slot helper for lane-B `crate::read::NavStep`.
//!
//! Row-10 value navigation reuses the real query-reference step type
//! (`crate::read::NavStep`) but admits only a subset of its variants: document
//! map keys (`{0: FieldId}`) and list indexes (`{1: i64}`, negative counting
//! from the end via `NavStep::IndexFromEnd`). This module validates that
//! subset and provides the strict row-10 wire codecs for the step sequence.

use serde::de::{Deserialize, Deserializer, Error, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::ser::SerializeMap;
use serde::{Serialize, Serializer};

use crate::read::core::query_ref::RowIndex;
use crate::read::{FieldId, NavStep};
use crate::wire::codec::external_enum::{
    EXTERNAL_ENUM_INVALID_IDENTIFIER, EXTERNAL_ENUM_INVALID_SHAPE, EXTERNAL_ENUM_MULTIPLE_ENTRIES,
};

/// Error for `NavStep` variants the row-10 navigation slot does not admit.
pub(in crate::read::filter) const NAVIGATION_STEP_NOT_PERMITTED: &str =
    "row-10 navigation admits only field and index steps";

/// Validate that a step belongs to the row-10 permitted variant subset.
pub(in crate::read::filter) fn validate_row10_navigation_step(
    step: &NavStep,
) -> Result<(), &'static str> {
    match step {
        NavStep::Field(_) | NavStep::Index(_) | NavStep::IndexFromEnd(_) => Ok(()),
        NavStep::All
        | NavStep::Count
        | NavStep::ProjectedColumn(_)
        | NavStep::Identity
        | NavStep::NestedResult(_) => Err(NAVIGATION_STEP_NOT_PERMITTED),
    }
}

/// Strict row-10 wire codec for a navigation step sequence: `{0: FieldId}`
/// or `{1: i64}` per step; other `NavStep` variants are rejected.
pub(in crate::read::filter) struct Row10NavSteps<'a>(pub(in crate::read::filter) &'a [NavStep]);

impl Serialize for Row10NavSteps<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.0.iter().map(Row10NavStep))
    }
}

/// Owned decode target for a strict row-10 navigation step sequence.
pub(in crate::read::filter) struct Row10NavStepsOwned(pub(in crate::read::filter) Vec<NavStep>);

impl<'de> Deserialize<'de> for Row10NavStepsOwned {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct StepsVisitor;
        impl<'de> Visitor<'de> for StepsVisitor {
            type Value = Row10NavStepsOwned;
            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a sequence of row-10 navigation steps")
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let mut steps = Vec::new();
                while let Some(Row10NavStepDe(step)) = seq.next_element::<Row10NavStepDe>()? {
                    steps.push(step);
                }
                Ok(Row10NavStepsOwned(steps))
            }
        }
        deserializer.deserialize_seq(StepsVisitor)
    }
}

struct Row10NavStep<'a>(&'a NavStep);

impl Serialize for Row10NavStep<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(1))?;
        match self.0 {
            NavStep::Field(field) => map.serialize_entry(&0u64, field)?,
            NavStep::Index(index) => {
                let index = i64::try_from(*index)
                    .map_err(|_| serde::ser::Error::custom(NAVIGATION_STEP_NOT_PERMITTED))?;
                map.serialize_entry(&1u64, &index)?;
            }
            NavStep::IndexFromEnd(index) => map.serialize_entry(&1u64, index)?,
            _ => return Err(serde::ser::Error::custom(NAVIGATION_STEP_NOT_PERMITTED)),
        }
        map.end()
    }
}

struct Row10NavStepDe(NavStep);

impl<'de> Deserialize<'de> for Row10NavStepDe {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct StepVisitor;
        impl<'de> Visitor<'de> for StepVisitor {
            type Value = Row10NavStepDe;
            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a one-entry numeric navigation step")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let step = match map.next_key::<u64>()? {
                    Some(0) => NavStep::Field(map.next_value::<FieldId>()?),
                    Some(1) => match map.next_value::<RowIndex>()? {
                        RowIndex::Unsigned(value) => NavStep::Index(value),
                        RowIndex::Negative(value) => NavStep::IndexFromEnd(value),
                    },
                    Some(_) => return Err(A::Error::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER)),
                    None => return Err(A::Error::custom(EXTERNAL_ENUM_INVALID_SHAPE)),
                };
                if map.next_key::<IgnoredAny>()?.is_some() {
                    return Err(A::Error::custom(EXTERNAL_ENUM_MULTIPLE_ENTRIES));
                }
                Ok(Row10NavStepDe(step))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, _: A) -> Result<Self::Value, A::Error> {
                Err(A::Error::custom(EXTERNAL_ENUM_INVALID_SHAPE))
            }
        }
        deserializer.deserialize_any(StepVisitor)
    }
}
