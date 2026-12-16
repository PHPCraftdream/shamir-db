//! QueryResult and QueryStats — query execution results.

use crate::ops::subscription_wire::SubscriptionResultValue;
use crate::ops::write::operand::DVal;
use crate::read::core::field_path::OpSlot;
use crate::read::ddl::DdlOpState;
use crate::wire::codec::is_wire_mode;
use serde::de::{Deserializer, Error as DeError, MapAccess, Visitor};
use serde::ser::Serializer;
use serde::{Deserialize, Serialize};
use shamir_types::types::record_id::RecordId;
use std::collections::BTreeMap;
use std::str::FromStr;

use super::query_record::QueryRecord;
use crate::read::PaginationInfo;

/// Request-directed interpretation of the `QueryResult.value` wire slot.
///
/// These values intentionally have no common serialized discriminator: the
/// request determines which shape is valid, so decoding requires this kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueryResultValueKind {
    /// CALL result encoded as a DVal (literal/reflection, never executable).
    Call,
    /// Nested sub-batch map keyed by unsigned operation slots.
    SubBatch,
    /// Ordered loop iterations, each a sub-batch map.
    Loop,
    /// Subscription grant union (tags 9 / 10).
    Grant,
}

/// Typed value carried in the row-14 `QueryResult.value` slot.
#[derive(Debug, Clone, PartialEq)]
pub enum QueryResultValue {
    /// Raw MessagePack value awaiting request-directed interpretation.
    Unresolved(rmpv::Value),
    /// CALL result: dynamic values and reflective keys, never executable operands.
    Call(DVal),
    /// Child operation results, keyed by request-local operation slots.
    SubBatch(BTreeMap<OpSlot, QueryResult>),
    /// Ordered iteration results.
    Loop(Vec<BTreeMap<OpSlot, QueryResult>>),
    /// Reused subscription result grant value (tags 9 / 10).
    Grant(SubscriptionResultValue),
}

/// Field-level deserializer for `QueryResult::value`.
///
/// Only invoked when the key is present, so absence still yields `None` via
/// `#[serde(default)]`. A present nil becomes `Some(Unresolved(Nil))` instead
/// of conflating with absence.
fn nil_preserving_query_result_value<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<QueryResultValue>, D::Error> {
    struct NilPreservingVisitor;

    impl<'de> Visitor<'de> for NilPreservingVisitor {
        type Value = Option<QueryResultValue>;

        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("a query result value or nil")
        }

        fn visit_unit<E: DeError>(self) -> Result<Self::Value, E> {
            Ok(Some(QueryResultValue::Unresolved(rmpv::Value::Nil)))
        }

        fn visit_none<E: DeError>(self) -> Result<Self::Value, E> {
            Ok(Some(QueryResultValue::Unresolved(rmpv::Value::Nil)))
        }

        fn visit_some<D: Deserializer<'de>>(
            self,
            deserializer: D,
        ) -> Result<Self::Value, D::Error> {
            QueryResultValue::deserialize(deserializer).map(Some)
        }
    }

    deserializer.deserialize_option(NilPreservingVisitor)
}

impl QueryResultValue {
    /// Resolve nested `SubBatch` / `Loop` children with caller-supplied
    /// context, invoked once per child together with its operation slot.
    /// Non-nested values resolve trivially.
    pub fn resolve_nested<F>(&mut self, mut resolver: F) -> Result<(), String>
    where
        F: FnMut(OpSlot, &mut QueryResult) -> Result<(), String>,
    {
        match self {
            Self::SubBatch(children) => {
                for (slot, child) in children.iter_mut() {
                    resolver(*slot, child)?;
                }
            }
            Self::Loop(batches) => {
                for batch in batches {
                    for (slot, child) in batch.iter_mut() {
                        resolver(*slot, child)?;
                    }
                }
            }
            Self::Unresolved(_) | Self::Call(_) | Self::Grant(_) => {}
        }
        Ok(())
    }

    /// Resolve a generic value with the result role supplied by its request.
    pub fn resolve(self, expected: QueryResultValueKind) -> Result<Self, String> {
        let raw = match self {
            Self::Unresolved(value) => value,
            other => {
                let matches = matches!(
                    (&other, expected),
                    (Self::Call(_), QueryResultValueKind::Call)
                        | (Self::SubBatch(_), QueryResultValueKind::SubBatch)
                        | (Self::Loop(_), QueryResultValueKind::Loop)
                        | (Self::Grant(_), QueryResultValueKind::Grant)
                );
                return if matches {
                    Ok(other)
                } else {
                    Err(format!(
                        "query result value does not match expected kind {expected:?}"
                    ))
                };
            }
        };
        // Wire deserialization checks marker provenance BEFORE buffering (see
        // `RawQueryResultValueVisitor`). Manually constructed or buffered
        // `Unresolved` values no longer retain that provenance; resolution
        // re-encodes them canonically here. Callers decoding wire bytes should
        // use `QueryResultValue::decode` on the original bytes instead.
        let mut bytes = Vec::new();
        rmpv::encode::write_value(&mut bytes, &raw).map_err(|error| error.to_string())?;
        Self::decode(&bytes, expected)
    }

    /// Decode a value payload from the ORIGINAL byte stream, only with the
    /// result role supplied by its request.
    ///
    /// Wire deserialization checks MessagePack marker provenance before
    /// buffering (see `RawQueryResultValueVisitor`); manually constructed or
    /// buffered `Unresolved` values no longer retain that provenance and
    /// `resolve` re-encodes them canonically. Callers decoding wire bytes
    /// should use this `decode(original_bytes, expected)` raw-byte path, which
    /// dispatches the original bytes directly to the strict decoder for the
    /// request kind: slot-map, loop, and grant payloads go through
    /// `SlotMap`/`UnsignedSlot` and wire codecs that preserve identifier
    /// callbacks, while `Call` payloads decode a `DVal` whose wire form uses
    /// BIN map keys, validated by the `DVal` decoder itself.
    pub fn decode(bytes: &[u8], expected: QueryResultValueKind) -> Result<Self, String> {
        match expected {
            QueryResultValueKind::Call => {
                let value: DVal =
                    crate::wire::codec::wire_decode(bytes).map_err(|error| error.to_string())?;
                if contains_executable(&value) {
                    return Err("executable DVal is not valid in a row result value".to_owned());
                }
                Ok(Self::Call(value))
            }
            QueryResultValueKind::SubBatch => decode_slot_map(bytes).map(Self::SubBatch),
            QueryResultValueKind::Loop => {
                let values: Vec<SlotMap> =
                    crate::wire::codec::wire_decode(bytes).map_err(|error| error.to_string())?;
                Ok(Self::Loop(
                    values.into_iter().map(|value| value.0).collect(),
                ))
            }
            QueryResultValueKind::Grant => crate::wire::codec::wire_decode(bytes)
                .map(Self::Grant)
                .map_err(|error| error.to_string()),
        }
    }
}

/// Raw recursive deserializer for `QueryResultValue::Unresolved` payloads.
///
/// Unlike buffering into `rmpv::Value` first and validating afterwards, this
/// visitor observes every map key directly from serde callbacks BEFORE any
/// `rmpv::Value` is built, so signed-integer key markers (`visit_i8` /
/// `visit_i16` / `visit_i32` / `visit_i64` / `visit_i128`) are rejected at the
/// exact point the MessagePack marker is observed. No raw bytes are retained:
/// values are converted to `rmpv::Value` eagerly as callbacks arrive, and
/// marker provenance for already-converted positive integers is NOT preserved.
/// This is why the previous buffer-then-validate helper could not prove key
/// provenance and was removed.
///
/// Key mode (`in_key == true`) propagates through the entire key subtree,
/// which strictly rejects signed integers anywhere inside a (possibly
/// nested) map/array key — stricter than rmpv's permissive key handling but
/// intentionally so for the DVal/sub-batch key contract (unsigned slots and
/// BIN keys). Value positions keep rmpv semantics: signed-positive scalar
/// markers are legal `Int` data (§A: existing scalar-value rules do not
/// change).
///
/// One narrow laundering vector remains and is closed contextually: any
/// signed integer (even positive) would be re-encoded canonically by
/// `QueryResultValue::resolve` via `write_uint`/`write_sint`, silently
/// flipping a signed marker to unsigned before the strict receipt decoders
/// run. Direct scalar values occupying typed-receipt identifier members —
/// member 0 of a numeric-key-18 schema-receipt payload (op tag, design §12)
/// or member 0 of a numeric-key-13 LIST INDEXES payload (target) — therefore
/// carry [`ValueContext::StrictUnsignedIdentifier`], which refuses signed
/// markers at observation. The context is armed ONLY in generic (value
/// position) maps, only one level deep, and a container in the member-0
/// position downgrades back to `Generic` — so a sub-batch slot 18 holding a
/// whole child `QueryResult` (whose member 0 is a `TransactionInfo` map with
/// a legal signed scalar `tx_id`) is unaffected.
struct RawQueryResultValueVisitor {
    /// `true` while deserializing a map-key subtree: signed integer
    /// callbacks are rejected before conversion.
    in_key: bool,
    /// Contextual strictness for the value being deserialized.
    context: ValueContext,
}

/// Contextual marker strictness carried through [`RawValueSeed`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ValueContext {
    /// Ordinary query-result data: rmpv scalar semantics, signed markers
    /// allowed in value positions.
    Generic,
    /// Value under numeric key 18 in a generic map: a one-level
    /// schema-receipt payload map whose member 0 is the op tag.
    SchemaReceiptPayload,
    /// Value under numeric key 13 in a generic map: a one-level
    /// LIST INDEXES payload map whose member 0 is the target.
    ListIndexesPayload,
    /// Direct scalar in a typed-receipt identifier member (payload member
    /// 0): signed markers refused. Containers downgrade back to
    /// [`ValueContext::Generic`] — the strictness applies only to that
    /// direct scalar and never leaks through nested containers.
    StrictUnsignedIdentifier,
}

impl RawQueryResultValueVisitor {
    fn value_visitor() -> Self {
        Self {
            in_key: false,
            context: ValueContext::Generic,
        }
    }

    fn reject_signed_marker<E: DeError>(&self) -> Result<(), E> {
        if self.in_key {
            return Err(E::custom(
                "map keys must use unsigned integer MessagePack markers",
            ));
        }
        if self.context == ValueContext::StrictUnsignedIdentifier {
            return Err(E::custom(
                "typed receipt identifiers must use unsigned MessagePack integer markers",
            ));
        }
        Ok(())
    }

    /// Value context for a map entry of the current map, per its key.
    ///
    /// Explicit state machine: generic maps arm one-level typed-receipt
    /// payload contexts on keys 18/13; those payload maps put member 0 into
    /// the strict-identifier context; strict-identifier members never arm
    /// anything (and their containers downgrade to generic in `visit_map`).
    fn entry_value_context(&self, key: &rmpv::Value) -> ValueContext {
        if self.in_key {
            return ValueContext::Generic;
        }
        match (self.context, key.as_u64()) {
            (ValueContext::Generic, Some(18)) => ValueContext::SchemaReceiptPayload,
            (ValueContext::Generic, Some(13)) => ValueContext::ListIndexesPayload,
            (ValueContext::SchemaReceiptPayload | ValueContext::ListIndexesPayload, Some(0)) => {
                ValueContext::StrictUnsignedIdentifier
            }
            _ => ValueContext::Generic,
        }
    }
}

impl<'de> Visitor<'de> for RawQueryResultValueVisitor {
    type Value = rmpv::Value;

    fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.in_key {
            formatter.write_str("an unsigned integer, string or BIN map key")
        } else {
            formatter.write_str("any valid MessagePack query result value")
        }
    }

    fn visit_some<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_any(Self {
            in_key: self.in_key,
            context: self.context,
        })
    }

    fn visit_none<E: DeError>(self) -> Result<Self::Value, E> {
        Ok(rmpv::Value::Nil)
    }

    fn visit_unit<E: DeError>(self) -> Result<Self::Value, E> {
        Ok(rmpv::Value::Nil)
    }

    fn visit_bool<E: DeError>(self, value: bool) -> Result<Self::Value, E> {
        Ok(rmpv::Value::Boolean(value))
    }

    // Unsigned-integer callbacks prove an unsigned MessagePack marker:
    // rmp-serde 1.3.1 `any_num` (src/decode.rs) maps `FixPos`/`U8` to
    // `visit_u8`, `U16`/`U32`/`U64` to the matching `visit_u*`, and
    // `FixNeg`/`I8`-`I64` to `visit_i8`-`visit_i64`. All typed entry points
    // (`deserialize_u64` etc.) are `forward_to_deserialize_any!`, so they
    // route through the same marker-driven mapping and can never surface a
    // signed marker via `visit_u*`. `RawValueSeed` always calls
    // `deserialize_any`, so keys carry exact marker evidence and only the
    // `visit_i*` guards below are needed.
    fn visit_u8<E: DeError>(self, value: u8) -> Result<Self::Value, E> {
        Ok(rmpv::Value::from(u64::from(value)))
    }

    fn visit_u16<E: DeError>(self, value: u16) -> Result<Self::Value, E> {
        Ok(rmpv::Value::from(u64::from(value)))
    }

    fn visit_u32<E: DeError>(self, value: u32) -> Result<Self::Value, E> {
        Ok(rmpv::Value::from(u64::from(value)))
    }

    fn visit_u64<E: DeError>(self, value: u64) -> Result<Self::Value, E> {
        Ok(rmpv::Value::from(value))
    }

    fn visit_i8<E: DeError>(self, value: i8) -> Result<Self::Value, E> {
        self.reject_signed_marker()?;
        Ok(rmpv::Value::from(value))
    }

    fn visit_i16<E: DeError>(self, value: i16) -> Result<Self::Value, E> {
        self.reject_signed_marker()?;
        Ok(rmpv::Value::from(value))
    }

    fn visit_i32<E: DeError>(self, value: i32) -> Result<Self::Value, E> {
        self.reject_signed_marker()?;
        Ok(rmpv::Value::from(value))
    }

    fn visit_i64<E: DeError>(self, value: i64) -> Result<Self::Value, E> {
        self.reject_signed_marker()?;
        Ok(rmpv::Value::from(value))
    }

    fn visit_i128<E: DeError>(self, value: i128) -> Result<Self::Value, E> {
        // Mirror rmpv, which only materialises i64 integers: wider signed
        // values are unsupported in value position too.
        let value =
            i64::try_from(value).map_err(|_| E::custom("signed integer out of i64 range"))?;
        self.reject_signed_marker()?;
        Ok(rmpv::Value::from(value))
    }

    fn visit_f32<E: DeError>(self, value: f32) -> Result<Self::Value, E> {
        Ok(rmpv::Value::F32(value))
    }

    fn visit_f64<E: DeError>(self, value: f64) -> Result<Self::Value, E> {
        Ok(rmpv::Value::F64(value))
    }

    fn visit_str<E: DeError>(self, value: &str) -> Result<Self::Value, E> {
        Ok(rmpv::Value::String(rmpv::Utf8String::from(value)))
    }

    fn visit_string<E: DeError>(self, value: String) -> Result<Self::Value, E> {
        Ok(rmpv::Value::String(rmpv::Utf8String::from(value)))
    }

    fn visit_bytes<E: DeError>(self, value: &[u8]) -> Result<Self::Value, E> {
        // BIN keys (e.g. DVal maps) and binary values.
        Ok(rmpv::Value::Binary(value.to_vec()))
    }

    fn visit_byte_buf<E: DeError>(self, value: Vec<u8>) -> Result<Self::Value, E> {
        Ok(rmpv::Value::Binary(value))
    }

    fn visit_seq<A: serde::de::SeqAccess<'de>>(
        self,
        mut access: A,
    ) -> Result<Self::Value, A::Error> {
        // Context never leaks through containers: array elements are always
        // generic data (only generic MAPS arm typed-receipt payloads).
        let mut items = Vec::new();
        while let Some(item) = access.next_element_seed(RawValueSeed {
            in_key: self.in_key,
            context: ValueContext::Generic,
        })? {
            items.push(item);
        }
        Ok(rmpv::Value::Array(items))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut access: A) -> Result<Self::Value, A::Error> {
        // A container in a strict-identifier position is not the direct
        // typed-receipt scalar: downgrade to generic (no leak, no false
        // rejection of e.g. a sub-batch slot-18 child `QueryResult` whose
        // member 0 is a `TransactionInfo` map with legal signed scalars).
        if self.context == ValueContext::StrictUnsignedIdentifier {
            let mut entries = Vec::new();
            while let Some(key) = access.next_key_seed(RawValueSeed {
                in_key: true,
                context: ValueContext::Generic,
            })? {
                let value = access.next_value_seed(RawValueSeed {
                    in_key: false,
                    context: ValueContext::Generic,
                })?;
                entries.push((key, value));
            }
            return Ok(rmpv::Value::Map(entries));
        }
        let mut entries = Vec::new();
        while let Some(key) = access.next_key_seed(RawValueSeed {
            in_key: true,
            context: ValueContext::Generic,
        })? {
            let value_context = self.entry_value_context(&key);
            let value = access.next_value_seed(RawValueSeed {
                in_key: false,
                context: value_context,
            })?;
            entries.push((key, value));
        }
        Ok(rmpv::Value::Map(entries))
    }

    fn visit_newtype_struct<D: Deserializer<'de>>(
        self,
        deserializer: D,
    ) -> Result<Self::Value, D::Error> {
        // MessagePack Ext arrives as a newtype struct wrapping a
        // (tag, binary) tuple; mirrors `rmpv::Value`'s own Deserialize.
        struct RawExtVisitor {
            in_key: bool,
        }

        impl<'de> Visitor<'de> for RawExtVisitor {
            type Value = rmpv::Value;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a valid MessagePack Ext")
            }

            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut access: A,
            ) -> Result<Self::Value, A::Error> {
                let tag = access
                    .next_element_seed(RawValueSeed {
                        in_key: self.in_key,
                        context: ValueContext::Generic,
                    })?
                    .ok_or_else(|| A::Error::invalid_length(0, &self))?;
                let bytes = access
                    .next_element::<serde_bytes::ByteBuf>()?
                    .ok_or_else(|| A::Error::invalid_length(1, &self))?;
                let tag = match tag {
                    rmpv::Value::Integer(integer) => integer
                        .as_i64()
                        .and_then(|tag| i8::try_from(tag).ok())
                        .ok_or_else(|| A::Error::custom("MessagePack Ext tag out of range"))?,
                    _ => return Err(A::Error::custom("MessagePack Ext tag must be an integer")),
                };
                Ok(rmpv::Value::Ext(tag, bytes.to_vec()))
            }
        }

        deserializer.deserialize_tuple(
            2,
            RawExtVisitor {
                in_key: self.in_key,
            },
        )
    }
}

/// `DeserializeSeed` wrapper so a single visitor type can be reused for map
/// keys (strict key mode), typed-receipt identifier scalars, and generic
/// values.
struct RawValueSeed {
    in_key: bool,
    context: ValueContext,
}

impl<'de> serde::de::DeserializeSeed<'de> for RawValueSeed {
    type Value = rmpv::Value;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_any(RawQueryResultValueVisitor {
            in_key: self.in_key,
            context: self.context,
        })
    }
}

fn contains_executable(value: &DVal) -> bool {
    match value {
        DVal::Executable(_) => true,
        DVal::Array(values) => values.iter().any(contains_executable),
        DVal::Map(values) => values.values().any(contains_executable),
        DVal::Null
        | DVal::Bool(_)
        | DVal::Int(_)
        | DVal::Uint(_)
        | DVal::Float(_)
        | DVal::Binary(_)
        | DVal::String(_)
        | DVal::ReflectiveKey { .. } => false,
    }
}

fn decode_slot_map(bytes: &[u8]) -> Result<BTreeMap<OpSlot, QueryResult>, String> {
    crate::wire::codec::wire_decode::<SlotMap>(bytes)
        .map(|value| value.0)
        .map_err(|error| error.to_string())
}

struct SlotMap(BTreeMap<OpSlot, QueryResult>);

impl<'de> Deserialize<'de> for SlotMap {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct SlotMapVisitor;
        impl<'de> Visitor<'de> for SlotMapVisitor {
            type Value = SlotMap;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a map with unique unsigned operation slots")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut values = BTreeMap::new();
                while let Some((key, value)) = map.next_entry::<UnsignedSlot, QueryResult>()? {
                    if values.insert(key.0, value).is_some() {
                        return Err(A::Error::custom("duplicate operation slot"));
                    }
                }
                Ok(SlotMap(values))
            }
        }
        deserializer.deserialize_map(SlotMapVisitor)
    }
}

struct UnsignedSlot(OpSlot);

impl<'de> Deserialize<'de> for UnsignedSlot {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct UnsignedSlotVisitor;
        impl Visitor<'_> for UnsignedSlotVisitor {
            type Value = UnsignedSlot;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("an unsigned integer operation slot")
            }

            fn visit_u8<E: DeError>(self, value: u8) -> Result<Self::Value, E> {
                Ok(UnsignedSlot(OpSlot(u64::from(value))))
            }
            fn visit_u16<E: DeError>(self, value: u16) -> Result<Self::Value, E> {
                Ok(UnsignedSlot(OpSlot(u64::from(value))))
            }
            fn visit_u32<E: DeError>(self, value: u32) -> Result<Self::Value, E> {
                Ok(UnsignedSlot(OpSlot(u64::from(value))))
            }
            fn visit_u64<E: DeError>(self, value: u64) -> Result<Self::Value, E> {
                Ok(UnsignedSlot(OpSlot(value)))
            }
        }
        deserializer.deserialize_u64(UnsignedSlotVisitor)
    }
}

impl Serialize for QueryResultValue {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if !is_wire_mode() {
            return Err(serde::ser::Error::custom(
                "query result values can only be serialized in wire mode",
            ));
        }

        match self {
            Self::Unresolved(_) => Err(serde::ser::Error::custom(
                "unresolved query result values must be resolved before serialization",
            )),
            Self::Call(value) => {
                if contains_executable(value) {
                    return Err(serde::ser::Error::custom(
                        "executable DVal is not valid in a row result value",
                    ));
                }
                value.serialize(serializer)
            }
            Self::SubBatch(value) => value.serialize(serializer),
            Self::Loop(value) => value.serialize(serializer),
            Self::Grant(value) => value.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for QueryResultValue {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        // Raw visitor: map keys are inspected from serde callbacks BEFORE any
        // rmpv conversion, so signed-integer key markers are rejected at the
        // point of observation (see `RawQueryResultValueVisitor`).
        deserializer
            .deserialize_any(RawQueryResultValueVisitor::value_visitor())
            .map(Self::Unresolved)
    }
}

/// Plan type chosen by the read planner.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum PlanType {
    /// Keyset-seek via sorted index (Pagination::After).
    KeysetSeek,
    /// ORDER BY + LIMIT K fast path via sorted index.
    OrderLimitFast,
    /// Index2 accelerated path (FTS / functional / vector).
    Index2,
    /// BTree index equality / In scan.
    IndexScan,
    /// Sorted index range scan (Between / Gte / Lte / Gt / Lt).
    SortedIndexScan,
    /// Range predicate extracted from AND filter + sorted index.
    AndRangeIndexScan,
    /// Counter shortcut (COUNT(*) without WHERE).
    CounterShortcut,
    /// MIN/MAX aggregate via sorted index.
    MinMaxIndex,
    /// Full table scan (streaming / collecting / counting).
    FullScan,
}

/// EXPLAIN plan preview — returned when `ReadQuery::explain == true`.
///
/// Contains the plan the planner WOULD choose, without materialising
/// any rows.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExplainPlan {
    /// Which execution strategy the planner selected.
    pub plan_type: PlanType,
    /// Name of the index used (if any).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub index_used: Option<String>,
    /// Estimated records to scan (when the planner knows before execution).
    /// `None` when the estimate is unavailable without materialisation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub estimated_rows: Option<u64>,
}

/// Query execution statistics
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct QueryStats {
    /// Was an index used?
    pub index_used: Option<String>,
    /// Number of records scanned
    pub records_scanned: u64,
    /// Number of records returned
    pub records_returned: u64,
    /// Execution time in microseconds
    pub execution_time_us: u64,
}

/// A single record that failed to decode during a scan — reported instead
/// of silently dropped from the result set.
///
/// The row is still skipped from `QueryResult::records` (unchanged
/// behaviour); this struct only makes that skip visible to the caller
/// instead of the result count silently coming up one row short.
///
/// Wire shape: `{ "table": <str>, "id": <str> }` — `id` is the record's
/// base58 string form (via `RecordId::to_string`/`FromStr`), the SAME
/// convention every other `RecordId` uses on the wire (e.g.
/// `InsertedRecord`'s `_id`, and a read result row's own `_id` field) —
/// NOT raw msgpack bytes, despite `RecordId`'s own derived `Serialize`
/// impl emitting `bin`. The Rust-side field stays typed as `RecordId` for
/// ergonomic call sites; only the wire encoding is customised.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CorruptRecordRef {
    /// Name of the table the corrupt record belongs to.
    pub table: String,
    /// The record's id (still resolvable even though its VALUE failed to
    /// decode — ids are read independently of the value payload). Encoded
    /// on the wire as a base58 string (see struct doc comment), not raw
    /// bytes.
    #[serde(with = "id_as_base58_string")]
    pub id: RecordId,
}

/// Custom (de)serialization for `CorruptRecordRef::id` — base58 string on
/// the wire, typed `RecordId` in Rust. Mirrors `InsertedRecord`'s
/// `id.to_string()` convention (`crates/query/shamir-query-types/src/write/
/// inserted_record.rs`) rather than `RecordId`'s own derived `Serialize`
/// (which emits raw msgpack `bin`).
mod id_as_base58_string {
    use super::{DeError, Deserializer, FromStr, RecordId, Serializer};
    use serde::Deserialize;

    pub fn serialize<S: Serializer>(id: &RecordId, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(id)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<RecordId, D::Error> {
        let s = String::deserialize(deserializer)?;
        RecordId::from_str(&s).map_err(DeError::custom)
    }
}

/// Query result
///
/// Derives `Default` (F-10, #800) so that adding a field here does not force
/// hand-editing every one of the ~90 existing `QueryResult { .. }` literal
/// construction sites scattered across the workspace — every field already
/// has a natural `Default` (`Vec::new()`, `None`, `false`), so this derive is
/// purely mechanical, not a behavioural change.
///
/// `value` requires request-directed interpretation. Consequently the derived
/// deserializer cannot decode a result-bearing `QueryResult`; callers must
/// decode the value payload separately with `QueryResultValue::decode`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct QueryResult {
    /// Known implicit commit outcome, retained even when row data is suppressed.
    /// The position is scoped to the write alias's repository, never a retry signal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receipt: Option<crate::batch::TransactionInfo>,
    /// Result records.
    pub records: Vec<QueryRecord>,
    /// Execution statistics
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stats: Option<QueryStats>,
    /// Pagination metadata (present when pagination was used)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pagination: Option<PaginationInfo>,
    /// Typed result value. Generic deserialization preserves raw MessagePack
    /// until the caller supplies the request-directed value kind.
    /// `None` and `Some(Unresolved(Nil))` remain distinct: a present nil is
    /// decoded as `Some(Unresolved(Nil))` (absence stays `None`), while
    /// serialization keeps its skip-none behaviour.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "nil_preserving_query_result_value"
    )]
    pub value: Option<QueryResultValue>,
    /// EXPLAIN plan preview (present only when `ReadQuery::explain == true`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub explain: Option<ExplainPlan>,
    /// Conditional-execution status (Epic03/B, #645): `true` when this
    /// alias's op did NOT run — either its own `when` evaluated `false`, or
    /// it was cascade-skipped because a `DataFlow`/`Both`-provenance
    /// dependency was itself skipped. `false` (the default, omitted from
    /// the wire) means the op executed normally; existing peers that don't
    /// know this field never observe it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub skipped: bool,
    /// Per-record version, index-aligned with `records` (i.e.
    /// `versions[i]` is the version of `records[i]`). `Some` only when the
    /// originating `ReadQuery::with_version == true`; `None`/omitted
    /// otherwise (backward-compatible — existing peers that don't ask for
    /// versions never see this field).
    ///
    /// The version is the canonical per-key committed version reported by
    /// `MvccStore::version_of` (the same source SSI read-set validation
    /// uses). A client captures this value, mutates conditionally, and
    /// supplies it back as `UpdateOp`/`DeleteOp::expected_version` for
    /// optimistic concurrency control (CAS). Paths that cannot
    /// structurally attribute a single record version to a result row
    /// (aggregates, ORDER BY / DISTINCT which reorder rows after the
    /// version is read, or tables without an MVCC backing store) leave
    /// this field `None` even when `with_version == true` — opt-in
    /// assistance, never a correctness contract.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub versions: Option<Vec<u64>>,
    /// Records that failed to decode during this scan — dropped from
    /// `records`, but reported here as `(table, id)` pairs instead of
    /// silently vanishing. Empty (and omitted from the wire) on the common
    /// case where nothing was corrupt.
    ///
    /// SDK note (F-22, #815): `crates/client/shamir-client` and `shamir-sdk` return
    /// this exact `QueryResult` type directly (no separate "SDK response"
    /// wrapper struct) — any Rust consumer already has direct, typed field
    /// access to `result.corrupt_records` / `CorruptRecordRef` with no
    /// additional plumbing. The TypeScript SDK mirrors this shape as
    /// `CorruptRecordRef` / `QueryResult.corrupt_records` in
    /// `crates/client/shamir-client-ts/src/core/types/batch.ts`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub corrupt_records: Vec<CorruptRecordRef>,
    /// DDL operation ID for recoverable DDL operations (minted by the server).
    ///
    /// Present only for DDL ops that have crash-recovery tombstones (e.g.,
    /// `DROP INDEX` / `RENAME INDEX`). The client uses this to poll the
    /// operation's status via `DbRequest::GetDdlOpStatus` — especially
    /// important for crash-recovered ops where the synchronous response was
    /// lost or never sent.
    ///
    /// Backward-compatible: `#[serde(default, skip_serializing_if = "Option::is_none")]`
    /// → old peers never see this field.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "crate::wire::record_id_string::option"
    )]
    pub op_id: Option<RecordId>,
    /// DDL operation status (populated for the synchronous `Succeeded` case).
    ///
    /// This field is authoritative ONLY for the inline-succeeded common case.
    /// For crash-recovered operations, the client MUST poll via `op_id` and
    /// `DbRequest::GetDdlOpStatus` to see `SucceededViaCrashRecovery` — the
    /// synchronous response (if any) does NOT carry that state.
    ///
    /// Backward-compatible: `#[serde(default, skip_serializing_if = "Option::is_none")]`
    /// → old peers never see this field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ddl_status: Option<DdlOpState>,
}

impl QueryResult {
    /// Resolve the value using the result role supplied by its request.
    ///
    /// If resolution fails, the original value is retained unchanged.
    ///
    /// Wire deserialization checks MessagePack marker provenance before
    /// buffering; manually constructed or buffered `Unresolved` values no
    /// longer retain that provenance and `resolve` re-encodes them
    /// canonically. Callers holding the original payload bytes must use
    /// [`QueryResultValue::decode`] instead.
    pub fn resolve_value(&mut self, expected: QueryResultValueKind) -> Result<(), String> {
        if let Some(value) = &self.value {
            let resolved = value.clone().resolve(expected)?;
            self.value = Some(resolved);
        }
        Ok(())
    }

    /// Create a `QueryResult` with only a `value` field set (function/procedure return values).
    ///
    /// All other fields are set to their defaults: empty records, no stats, no pagination,
    /// no explain, not skipped, no versions, no corrupt records.
    pub fn with_value(value: QueryResultValue) -> Self {
        Self {
            receipt: None,
            records: Vec::new(),
            stats: None,
            pagination: None,
            value: Some(value),
            explain: None,
            skipped: false,
            versions: None,
            corrupt_records: Vec::new(),
            op_id: None,
            ddl_status: None,
        }
    }

    /// Create a `QueryResult` with only an `explain` field set (EXPLAIN queries).
    ///
    /// All other fields are set to their defaults: empty records, no stats, no pagination,
    /// no value, not skipped, no versions, no corrupt records.
    pub fn with_explain(plan: ExplainPlan) -> Self {
        Self {
            receipt: None,
            records: Vec::new(),
            stats: None,
            pagination: None,
            value: None,
            explain: Some(plan),
            skipped: false,
            versions: None,
            corrupt_records: Vec::new(),
            op_id: None,
            ddl_status: None,
        }
    }

    /// Create a `QueryResult` with `records` and `stats` set.
    ///
    /// Use builder methods to optionally add pagination, versions, or corrupt records:
    /// ```ignore
    /// QueryResult::with_stats(records, stats)
    ///     .with_pagination(pagination)
    ///     .with_versions(versions)
    /// ```
    pub fn with_stats(records: Vec<QueryRecord>, stats: QueryStats) -> Self {
        Self {
            receipt: None,
            records,
            stats: Some(stats),
            pagination: None,
            value: None,
            explain: None,
            skipped: false,
            versions: None,
            corrupt_records: Vec::new(),
            op_id: None,
            ddl_status: None,
        }
    }

    /// Create a `QueryResult` with only `records` set (minimal result).
    ///
    /// All other fields are set to their defaults. This is primarily useful for test fixtures.
    pub fn records_only(records: Vec<QueryRecord>) -> Self {
        Self {
            receipt: None,
            records,
            stats: None,
            pagination: None,
            value: None,
            explain: None,
            skipped: false,
            versions: None,
            corrupt_records: Vec::new(),
            op_id: None,
            ddl_status: None,
        }
    }

    /// Builder method: set `pagination` field.
    pub fn with_pagination(mut self, pagination: Option<PaginationInfo>) -> Self {
        self.pagination = pagination;
        self
    }

    /// Builder method: set `versions` field.
    pub fn with_versions(mut self, versions: Option<Vec<u64>>) -> Self {
        self.versions = versions;
        self
    }

    /// Builder method: set `corrupt_records` field.
    pub fn with_corrupt_records(mut self, corrupt_records: Vec<CorruptRecordRef>) -> Self {
        self.corrupt_records = corrupt_records;
        self
    }

    /// Create a `QueryResult` for a skipped operation (`skipped: true`).
    ///
    /// All other fields are set to their defaults: empty records, no stats, no pagination,
    /// no value, no explain, no versions, no corrupt records.
    pub fn skipped() -> Self {
        Self {
            receipt: None,
            records: Vec::new(),
            stats: None,
            pagination: None,
            value: None,
            explain: None,
            skipped: true,
            versions: None,
            corrupt_records: Vec::new(),
            op_id: None,
            ddl_status: None,
        }
    }
}
