//! GroupBy — GROUP BY clause.

use serde::de::{Error as _, MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;

use crate::filter::Filter;
use crate::read::{IdPath, OutputSlot};
use crate::wire::codec::strict_ids::StrictIds;
use crate::wire::codec::{is_wire_mode, IndexedKeys};

/// GROUP BY clause
#[derive(Debug, Clone, PartialEq)]
pub struct GroupBy {
    /// Fields to group by
    pub fields: Vec<IdPath>,
    /// HAVING filter (applied after grouping)
    pub having: Option<Filter>,
    /// Output slots aligned one-to-one with grouping fields.
    pub output_slots: Vec<OutputSlot>,
}

impl Serialize for GroupBy {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if !is_wire_mode() {
            return Err(serde::ser::Error::custom(
                "GroupBy requires numeric wire encoding",
            ));
        }
        #[derive(Serialize)]
        struct Repr<'a> {
            fields: &'a [IdPath],
            #[serde(skip_serializing_if = "Option::is_none")]
            having: Option<&'a Filter>,
            output_slots: &'a [OutputSlot],
        }
        Repr {
            fields: &self.fields,
            having: self.having.as_ref(),
            output_slots: &self.output_slots,
        }
        .serialize(IndexedKeys(serializer))
    }
}

struct GroupByField(u64);

impl<'de> Deserialize<'de> for GroupByField {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct FieldVisitor;
        impl Visitor<'_> for FieldVisitor {
            type Value = GroupByField;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an unsigned GroupBy field identifier")
            }
            fn visit_u64<E: serde::de::Error>(self, id: u64) -> Result<Self::Value, E> {
                Ok(GroupByField(id))
            }
        }
        deserializer.deserialize_identifier(FieldVisitor)
    }
}

struct GroupByVisitor;

impl<'de> Visitor<'de> for GroupByVisitor {
    type Value = GroupBy;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a numeric GroupBy map")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<GroupBy, A::Error> {
        let mut fields = None;
        let mut having = None;
        let mut output_slots = None;
        let mut having_seen = false;

        while let Some(GroupByField(id)) = map.next_key()? {
            match id {
                0 => {
                    if fields.is_some() {
                        return Err(A::Error::duplicate_field("0"));
                    }
                    fields = Some(map.next_value()?);
                }
                1 => {
                    if having_seen {
                        return Err(A::Error::duplicate_field("1"));
                    }
                    having_seen = true;
                    having = Some(map.next_value()?);
                }
                2 => {
                    if output_slots.is_some() {
                        return Err(A::Error::duplicate_field("2"));
                    }
                    output_slots = Some(map.next_value()?);
                }
                _ => {
                    return Err(A::Error::unknown_field(
                        "unknown numeric GroupBy identifier",
                        &["0", "1", "2"],
                    ))
                }
            }
        }

        Ok(GroupBy {
            fields: fields.ok_or_else(|| A::Error::missing_field("0"))?,
            having: having.unwrap_or(None),
            output_slots: output_slots.ok_or_else(|| A::Error::missing_field("2"))?,
        })
    }
}

impl<'de> Deserialize<'de> for GroupBy {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        StrictIds::new(deserializer).deserialize_struct(
            "GroupBy",
            &["fields", "having", "output_slots"],
            GroupByVisitor,
        )
    }
}

impl GroupBy {
    pub fn new(fields: impl IntoIterator<Item = IdPath>) -> Self {
        GroupBy {
            fields: fields.into_iter().collect(),
            output_slots: Vec::new(),
            having: None,
        }
    }

    pub fn having(mut self, filter: Filter) -> Self {
        self.having = Some(filter);
        self
    }

    pub fn having_opt(mut self, filter: Option<Filter>) -> Self {
        self.having = filter;
        self
    }
}
