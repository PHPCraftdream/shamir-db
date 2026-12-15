//! Write operation types.
//!
//! Core types for database write operations.

use serde::de::{Error as _, MapAccess, Visitor};
use serde::ser::SerializeMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_bytes::ByteBuf;
use std::fmt;

use crate::filter::Filter;
use crate::read::FieldTarget;
use crate::write::insert_conflict::InsertConflict;
use crate::write::operand::{deserialize_write_dval, serialize_write_dval};
use crate::TableRef;

/// Design row 5: DML RETURNING projections accept only one-segment source
/// paths or supported record-identity targets — never dotted traversal or
/// an output-alias target (`{0:slot}`).
fn deserialize_returning_fields<'de, D>(
    deserializer: D,
) -> Result<Option<Vec<FieldTarget>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let fields = Option::<Vec<FieldTarget>>::deserialize(deserializer)?;
    if let Some(fields) = &fields {
        for target in fields {
            match target {
                FieldTarget::Source(path) if path.segments().len() == 1 => {}
                FieldTarget::RecordIdentity => {}
                FieldTarget::Source(_) => {
                    return Err(D::Error::custom(
                        "RETURNING projection accepts only one-segment field paths",
                    ))
                }
                FieldTarget::Output(_) => {
                    return Err(D::Error::custom(
                        "RETURNING projection does not accept output-alias targets",
                    ))
                }
            }
        }
    }
    Ok(fields)
}

/// Design row 5 (encode side mirrors the decode side): refuse multi-segment
/// Source paths and output-alias targets in DML RETURNING projections so the
/// serializers can no longer emit frames the decoders reject.
fn validate_returning_fields<E: serde::ser::Error>(
    fields: &Option<Vec<FieldTarget>>,
) -> Result<(), E> {
    if let Some(fields) = fields {
        for target in fields {
            match target {
                FieldTarget::Source(path) if path.segments().len() == 1 => {}
                FieldTarget::RecordIdentity => {}
                FieldTarget::Source(_) => {
                    return Err(E::custom(
                        "RETURNING projection accepts only one-segment field paths",
                    ))
                }
                FieldTarget::Output(_) => {
                    return Err(E::custom(
                        "RETURNING projection does not accept output-alias targets",
                    ))
                }
            }
        }
    }
    Ok(())
}

/// Internal decode shape shared by the three RETURNING selectors.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ReturningFieldsRepr {
    #[serde(default, deserialize_with = "deserialize_returning_fields")]
    fields: Option<Vec<FieldTarget>>,
}

impl From<ReturningFieldsRepr> for DeleteSelect {
    fn from(repr: ReturningFieldsRepr) -> Self {
        DeleteSelect {
            fields: repr.fields,
        }
    }
}

impl From<ReturningFieldsRepr> for InsertSelect {
    fn from(repr: ReturningFieldsRepr) -> Self {
        InsertSelect {
            fields: repr.fields,
        }
    }
}

// ============================================================================
// UPDATE / DELETE / INSERT SELECT TYPES
// ============================================================================

/// Mode for returning records from UPDATE operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum UpdateReturnMode {
    /// Return all records that matched the filter.
    All,

    /// Return only records that were actually changed.
    #[default]
    Changed,

    /// Return only records that matched but were not changed.
    Unchanged,
}

/// Configuration for selecting results from UPDATE operation.
///
/// `return_mode` selects which matched rows are returned (changed/unchanged/all);
/// `fields`, when present, restricts each returned row to the named fields
/// (a projection).
#[derive(Debug, Clone, PartialEq)]
pub struct UpdateSelect {
    pub return_mode: UpdateReturnMode,

    pub fields: Option<Vec<FieldTarget>>,
}

impl Serialize for UpdateSelect {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        validate_returning_fields::<S::Error>(&self.fields)?;
        #[derive(Serialize)]
        struct Repr<'a> {
            #[serde(default)]
            return_mode: UpdateReturnMode,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            fields: &'a Option<Vec<FieldTarget>>,
        }
        Repr {
            return_mode: self.return_mode,
            fields: &self.fields,
        }
        .serialize(serializer)
    }
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct UpdateSelectRepr {
    #[serde(default)]
    return_mode: UpdateReturnMode,
    #[serde(default, deserialize_with = "deserialize_returning_fields")]
    fields: Option<Vec<FieldTarget>>,
}

impl From<UpdateSelectRepr> for UpdateSelect {
    fn from(repr: UpdateSelectRepr) -> Self {
        UpdateSelect {
            return_mode: repr.return_mode,
            fields: repr.fields,
        }
    }
}

/// Configuration for returning records from DELETE operation.
///
/// DELETE has no "changed/unchanged" distinction — every matched row is
/// removed — so the only knob is whether to return rows at all (the mere
/// presence of `DeleteSelect` on [`DeleteOp`] opts in) and an optional
/// field projection.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct DeleteSelect {
    pub fields: Option<Vec<FieldTarget>>,
}

impl Serialize for DeleteSelect {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        validate_returning_fields::<S::Error>(&self.fields)?;
        #[derive(Serialize)]
        struct Repr<'a> {
            #[serde(default, skip_serializing_if = "Option::is_none")]
            fields: &'a Option<Vec<FieldTarget>>,
        }
        Repr {
            fields: &self.fields,
        }
        .serialize(serializer)
    }
}

/// Optional projection applied to records returned from INSERT.
///
/// Mirrors the `fields` half of [`UpdateSelect`] / [`DeleteSelect`]. INSERT
/// has no row-filtering mode — every inserted row is returned when the
/// caller asks for results — so only the projection is configurable. The
/// mere presence of an `InsertSelect` on [`InsertOp`] is a no-op marker
/// (records already come back by default via `return_result`); it only
/// matters when `fields` is set.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct InsertSelect {
    pub fields: Option<Vec<FieldTarget>>,
}

impl Serialize for InsertSelect {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        validate_returning_fields::<S::Error>(&self.fields)?;
        #[derive(Serialize)]
        struct Repr<'a> {
            #[serde(default, skip_serializing_if = "Option::is_none")]
            fields: &'a Option<Vec<FieldTarget>>,
        }
        Repr {
            fields: &self.fields,
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for UpdateSelect {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        UpdateSelectRepr::deserialize(deserializer).map(Self::from)
    }
}

impl<'de> Deserialize<'de> for DeleteSelect {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        ReturningFieldsRepr::deserialize(deserializer).map(Self::from)
    }
}

impl<'de> Deserialize<'de> for InsertSelect {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        ReturningFieldsRepr::deserialize(deserializer).map(Self::from)
    }
}

// ============================================================================
// WRITE OPERATIONS
// ============================================================================

/// Insert operation - inserts new records into a table.
///
/// Conflict handling: when `on_conflict` is `Some(InsertConflict)` with
/// `ConflictAction::Select`, an insert becomes an atomic get-or-create — a
/// row whose target columns match an existing row (via the named unique
/// index) is returned instead of inserted (nothing is written); otherwise the
/// record is inserted as usual. In implicit (non-interactive) batches a
/// commit-time unique violation on the target index is retried; explicit
/// transactions never retry and surface `unique_violation` as today.
#[derive(Debug, Clone, PartialEq)]
pub struct InsertOp {
    /// Target table (optionally qualified with repo).
    pub insert_into: TableRef,

    /// Each element is exactly one record's id-keyed storage MessagePack BIN.
    pub records_idmsgpack: Vec<ByteBuf>,

    /// Optional projection over the returned inserted records.
    ///
    /// Backward-compatible: when `None` (the default), inserted records
    /// come back unchanged. When `Some(InsertSelect { fields: Some(names) }),
    /// each returned row is restricted to the named fields.
    pub select: Option<InsertSelect>,

    /// Optional conflict handling (atomic get-or-create). Backward-
    /// compatible: absent (`None`) on the wire by default, and the old
    /// serialized bytes are unchanged. See [`InsertConflict`].
    pub on_conflict: Option<InsertConflict>,
}

/// Strictly deserializes one MessagePack BIN containing exactly one storage
/// value. Unlike `ByteBuf`'s general visitor, this rejects sequence and string
/// forms before validating the untrusted raw bytes without decoding them.
struct InsertRecord(ByteBuf);

impl<'de> Deserialize<'de> for InsertRecord {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct RecordVisitor;
        impl<'de> Visitor<'de> for RecordVisitor {
            type Value = InsertRecord;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a BIN containing one storage MessagePack value")
            }

            fn visit_bytes<E: serde::de::Error>(self, value: &[u8]) -> Result<Self::Value, E> {
                Self::visit_byte_buf(self, value.to_vec())
            }

            fn visit_byte_buf<E: serde::de::Error>(self, value: Vec<u8>) -> Result<Self::Value, E> {
                crate::wire::preflight::raw_cursor::walk_storage_value(&value)
                    .map_err(E::custom)?;
                Ok(InsertRecord(ByteBuf::from(value)))
            }
        }
        deserializer.deserialize_byte_buf(RecordVisitor)
    }
}

struct IndexedInsertValue<'a, T>(&'a T);

impl<T: Serialize> Serialize for IndexedInsertValue<'_, T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0
            .serialize(crate::wire::codec::IndexedKeys(serializer))
    }
}

impl Serialize for InsertOp {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if !crate::wire::codec::is_wire_mode() {
            return Err(serde::ser::Error::custom(
                "InsertOp requires numeric wire encoding",
            ));
        }
        for record in &self.records_idmsgpack {
            crate::wire::preflight::raw_cursor::walk_storage_value(record)
                .map_err(serde::ser::Error::custom)?;
        }
        let mut member_count = 1;
        if !self.records_idmsgpack.is_empty() {
            member_count += 1;
        }
        if self.select.is_some() {
            member_count += 1;
        }
        if self.on_conflict.is_some() {
            member_count += 1;
        }
        let mut map = serializer.serialize_map(Some(member_count))?;
        map.serialize_entry(&0u64, &IndexedInsertValue(&self.insert_into))?;
        if !self.records_idmsgpack.is_empty() {
            map.serialize_entry(&2u64, &self.records_idmsgpack)?;
        }
        if let Some(select) = &self.select {
            map.serialize_entry(&3u64, &IndexedInsertValue(select))?;
        }
        if let Some(on_conflict) = &self.on_conflict {
            map.serialize_entry(&4u64, &IndexedInsertValue(on_conflict))?;
        }
        map.end()
    }
}

struct InsertOpKey(u64);

impl<'de> Deserialize<'de> for InsertOpKey {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct KeyVisitor;
        impl<'de> Visitor<'de> for KeyVisitor {
            type Value = InsertOpKey;
            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("an unsigned InsertOp member id")
            }
            fn visit_u8<E: serde::de::Error>(self, value: u8) -> Result<Self::Value, E> {
                Ok(InsertOpKey(u64::from(value)))
            }
            fn visit_u16<E: serde::de::Error>(self, value: u16) -> Result<Self::Value, E> {
                Ok(InsertOpKey(u64::from(value)))
            }
            fn visit_u32<E: serde::de::Error>(self, value: u32) -> Result<Self::Value, E> {
                Ok(InsertOpKey(u64::from(value)))
            }
            fn visit_u64<E: serde::de::Error>(self, value: u64) -> Result<Self::Value, E> {
                Ok(InsertOpKey(value))
            }
            fn visit_u128<E: serde::de::Error>(self, value: u128) -> Result<Self::Value, E> {
                u64::try_from(value)
                    .map(InsertOpKey)
                    .map_err(|_| E::custom("invalid InsertOp member id"))
            }
        }
        deserializer.deserialize_identifier(KeyVisitor)
    }
}

impl<'de> Deserialize<'de> for InsertOp {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        if !crate::wire::codec::is_wire_mode() {
            return Err(serde::de::Error::custom(
                "InsertOp requires numeric wire encoding",
            ));
        }
        struct InsertOpVisitor;
        impl<'de> Visitor<'de> for InsertOpVisitor {
            type Value = InsertOp;
            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a numeric-key InsertOp map")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let (mut insert_into, mut records_idmsgpack, mut select, mut on_conflict) =
                    (None, None, None, None);
                while let Some(InsertOpKey(key)) = map.next_key()? {
                    match key {
                        0 if insert_into.is_none() => insert_into = Some(map.next_value()?),
                        1 => return Err(A::Error::custom("InsertOp member 1 is tombstoned")),
                        2 if records_idmsgpack.is_none() => {
                            let records: Vec<InsertRecord> = map.next_value()?;
                            records_idmsgpack =
                                Some(records.into_iter().map(|record| record.0).collect());
                        }
                        3 if select.is_none() => select = Some(map.next_value()?),
                        4 if on_conflict.is_none() => on_conflict = Some(map.next_value()?),
                        0..=4 => return Err(A::Error::custom("duplicate InsertOp member")),
                        _ => return Err(A::Error::custom("unknown InsertOp member")),
                    }
                }
                Ok(InsertOp {
                    insert_into: insert_into
                        .ok_or_else(|| A::Error::custom("missing InsertOp member 0"))?,
                    records_idmsgpack: records_idmsgpack.unwrap_or_default(),
                    select: select.flatten(),
                    on_conflict: on_conflict.flatten(),
                })
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                _: A,
            ) -> Result<Self::Value, A::Error> {
                Err(A::Error::custom(
                    "positional InsertOp form is not supported",
                ))
            }
        }
        deserializer.deserialize_map(InsertOpVisitor)
    }
}

/// Update operation - updates records matching a filter.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateOp {
    /// Target table (optionally qualified with repo).
    pub update: TableRef,

    /// Filter condition (all records if omitted).
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "where")]
    pub where_clause: Option<Filter>,

    #[serde(
        serialize_with = "serialize_write_dval",
        deserialize_with = "deserialize_write_dval"
    )]
    pub set: crate::write::DVal,

    /// Optional select configuration for returning updated records.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub select: Option<UpdateSelect>,

    /// Optimistic concurrency control: when `Some(v)`, every row this
    /// operation would match must currently be at version `v` — if ANY
    /// matched row's committed version differs, the ENTIRE operation is
    /// rejected with a `version_conflict` error and NO row is modified (no
    /// partial application). `None` (default) disables the check — existing
    /// callers are unaffected.
    ///
    /// The version is the same `MvccStore::version_of` value surfaced by
    /// `QueryResult::versions` when `ReadQuery::with_version == true`.
    /// Combined with the existing SSI read-set contour (the executor
    /// registers each matched key as a tx read at `expected_version`), this
    /// closes the race window between the check and commit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_version: Option<u64>,
}

/// Set operation - upsert by key (update if exists, insert if not).
///
/// Upsert has no `on_conflict` option: its semantics are already
/// "on conflict do update". Unlike [`InsertOp`] with
/// `ConflictAction::Select`, a concurrent commit-time unique violation on
/// the upsert key inside an implicit batch is retried (re-run merges into
/// the committed row); explicit transactions surface `unique_violation`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetOp {
    /// Target table (optionally qualified with repo).
    pub set: TableRef,

    /// Key to match (id or unique field, format-agnostic).
    #[serde(
        serialize_with = "serialize_write_dval",
        deserialize_with = "deserialize_write_dval"
    )]
    pub key: crate::write::DVal,

    /// Value to set (merged with existing on update, format-agnostic).
    #[serde(
        serialize_with = "serialize_write_dval",
        deserialize_with = "deserialize_write_dval"
    )]
    pub value: crate::write::DVal,
}

/// Delete operation - deletes records matching a filter.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeleteOp {
    /// Target table (optionally qualified with repo).
    pub delete_from: TableRef,

    /// Filter condition (required for safety).
    #[serde(rename = "where")]
    pub where_clause: Filter,

    /// Optional RETURNING configuration. When `None`, no rows are returned
    /// (only `affected`). When `Some`, the matched-and-deleted rows are
    /// returned, optionally restricted to a field projection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub select: Option<DeleteSelect>,

    /// Optimistic concurrency control — see [`UpdateOp::expected_version`].
    /// Same semantics: when `Some(v)`, every matched row must currently be
    /// at version `v` or the whole delete aborts with `version_conflict`
    /// and no row is removed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_version: Option<u64>,
}
