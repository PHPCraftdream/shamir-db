/// Declares a testable internally tagged source enum and its external wire mirror from one
/// declaration. Bounded shape: one unit variant at id 0 and one newtype payload variant at id 1.
/// The payload type must be supported by Serde's internally tagged representation.
#[macro_export]
macro_rules! external_enum {
    ($vis:vis enum $source:ident => $wire:ident { $unit:ident = 0, $payload:ident = 1 ( $payload_ty:ty ) }) => {
        #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
        #[serde(tag = "kind")]
        $vis enum $source { $unit, $payload($payload_ty) }
        #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
        $vis enum $wire { $unit, $payload($payload_ty) }
        impl From<$source> for $wire {
            fn from(value: $source) -> Self {
                match value {
                    $source::$unit => Self::$unit,
                    $source::$payload(payload) => Self::$payload(payload),
                }
            }
        }
        impl From<$wire> for $source {
            fn from(value: $wire) -> Self {
                match value {
                    $wire::$unit => $source::$unit,
                    $wire::$payload(payload) => $source::$payload(payload),
                }
            }
        }
        impl $wire {
            /// Strictly decode a unit id or exactly-one-entry numeric payload map.
            pub fn decode_strict(bytes: &[u8]) -> Result<Self, $crate::wire::codec::strict_ids::StrictIdsError<rmp_serde::decode::Error>> {
                let value = rmpv::decode::read_value(&mut std::io::Cursor::new(bytes))
                    .map_err(|error| $crate::wire::codec::strict_ids::StrictIdsError::Decode(
                        rmp_serde::decode::Error::Syntax(error.to_string()),
                    ))?;
                match &value {
                    rmpv::Value::Integer(id) if id.as_u64().is_some() => {}
                    rmpv::Value::Integer(_) => return Err($crate::wire::codec::strict_ids::StrictIdsError::InvalidIdentifier),
                    rmpv::Value::Map(entries) if entries.len() == 1 => {
                        if !matches!(&entries[0].0, rmpv::Value::Integer(id) if id.as_u64().is_some()) {
                            return Err($crate::wire::codec::strict_ids::StrictIdsError::InvalidIdentifier);
                        }
                    }
                    rmpv::Value::Map(_) => return Err($crate::wire::codec::strict_ids::StrictIdsError::MultipleEntries),
                    _ => return Err($crate::wire::codec::strict_ids::StrictIdsError::InvalidShape),
                }
                $crate::wire::codec::strict_ids::decode(bytes)
            }
        }
    };
}

pub use crate::external_enum;
