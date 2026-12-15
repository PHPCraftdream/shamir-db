//! Numeric-only fault contract for row 15.
use serde::de::{self, MapAccess, Visitor};
use serde::ser::SerializeMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::BTreeSet;
use std::fmt;

use crate::read::{FieldId, IdPath, OpSlot, OutputSlot};

/// Stable fault-code namespace (FK1 §15).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u64)]
pub enum WireFaultCode {
    InvalidRequest = 0,
    UnknownFieldId = 1,
    DictionaryMismatch = 2,
    AccessDenied = 3,
    InternerQuotaExceeded = 4,
    BadSlot = 5,
    Validation = 6,
    UniqueViolation = 7,
    FkViolation = 8,
    UnsupportedOperation = 9,
    Internal = 10,
    ConflictingBinding = 11,
    MissingBinding = 12,
    AmbiguousOutput = 13,
}

impl Serialize for WireFaultCode {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_u64(*self as u64)
    }
}
impl<'de> Deserialize<'de> for WireFaultCode {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = WireFaultCode;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("fault code 0..=13")
            }
            fn visit_u64<E: de::Error>(self, n: u64) -> Result<Self::Value, E> {
                match n {
                    0 => Ok(WireFaultCode::InvalidRequest),
                    1 => Ok(WireFaultCode::UnknownFieldId),
                    2 => Ok(WireFaultCode::DictionaryMismatch),
                    3 => Ok(WireFaultCode::AccessDenied),
                    4 => Ok(WireFaultCode::InternerQuotaExceeded),
                    5 => Ok(WireFaultCode::BadSlot),
                    6 => Ok(WireFaultCode::Validation),
                    7 => Ok(WireFaultCode::UniqueViolation),
                    8 => Ok(WireFaultCode::FkViolation),
                    9 => Ok(WireFaultCode::UnsupportedOperation),
                    10 => Ok(WireFaultCode::Internal),
                    11 => Ok(WireFaultCode::ConflictingBinding),
                    12 => Ok(WireFaultCode::MissingBinding),
                    13 => Ok(WireFaultCode::AmbiguousOutput),
                    _ => Err(E::custom("unknown fault code")),
                }
            }
        }
        d.deserialize_any(V)
    }
}

/// Maximum leaf faults in WireFault member 10.
const MAX_LEAF_FAULTS: usize = 32;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WireFault {
    pub code: WireFaultCode,
    pub repo: Option<u64>,
    pub path: Option<IdPath>,
    pub op_trace: Option<Vec<OpSlot>>,
    pub row_index: Option<u64>,
    pub column: Option<OutputSlot>,
    pub iteration_index: Option<u64>,
    pub grammar_member: Option<u64>,
    pub numeric_limit: Option<u64>,
    /// Bounded leaf faults; nested member-10 faults are forbidden.
    pub faults: Option<Vec<WireFault>>,
}

impl WireFault {
    pub fn code(code: WireFaultCode) -> Self {
        Self {
            code,
            repo: None,
            path: None,
            op_trace: None,
            row_index: None,
            column: None,
            iteration_index: None,
            grammar_member: None,
            numeric_limit: None,
            faults: None,
        }
    }
    fn validate(&self) -> Result<(), &'static str> {
        if let Some(children) = &self.faults {
            if children.is_empty() || children.len() > MAX_LEAF_FAULTS {
                return Err("invalid leaf fault count");
            }
            if children.iter().any(|child| child.faults.is_some()) {
                return Err("WireFault nesting exceeds one level");
            }
        }
        if self.path.is_some() && self.repo.is_none() {
            return Err("fault path requires repo scope");
        }
        if self.code == WireFaultCode::AmbiguousOutput
            && (self.op_trace.is_none() || self.column.is_none())
        {
            return Err("ambiguous output requires op trace and column");
        }
        if self.code != WireFaultCode::AmbiguousOutput && self.column.is_some() {
            return Err("column is only valid for ambiguous output");
        }
        if self.code != WireFaultCode::AmbiguousOutput
            && (self.op_trace.is_some() || self.column.is_some())
        {
            return Err("op trace and column are only valid for ambiguous output");
        }
        if self.code == WireFaultCode::AmbiguousOutput && self.path.is_some() {
            return Err("ambiguous output has no field path");
        }
        Ok(())
    }
}
impl Serialize for WireFault {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        self.validate().map_err(serde::ser::Error::custom)?;
        let map_len = 1
            + usize::from(self.repo.is_some())
            + usize::from(self.path.is_some())
            + usize::from(self.op_trace.is_some())
            + usize::from(self.row_index.is_some())
            + usize::from(self.column.is_some())
            + usize::from(self.iteration_index.is_some())
            + usize::from(self.grammar_member.is_some())
            + usize::from(self.numeric_limit.is_some())
            + usize::from(self.faults.is_some());
        let mut m = s.serialize_map(Some(map_len))?;
        m.serialize_entry(&0u64, &self.code)?;
        if let Some(v) = self.repo {
            m.serialize_entry(&2u64, &v)?;
        }
        if let Some(v) = &self.path {
            m.serialize_entry(&3u64, v)?;
        }
        if let Some(v) = &self.op_trace {
            m.serialize_entry(&4u64, v)?;
        }
        if let Some(v) = self.row_index {
            m.serialize_entry(&5u64, &v)?;
        }
        if let Some(v) = self.column {
            m.serialize_entry(&6u64, &v)?;
        }
        if let Some(v) = self.iteration_index {
            m.serialize_entry(&7u64, &v)?;
        }
        if let Some(v) = self.grammar_member {
            m.serialize_entry(&8u64, &v)?;
        }
        if let Some(v) = self.numeric_limit {
            m.serialize_entry(&9u64, &v)?;
        }
        if let Some(v) = &self.faults {
            if v.is_empty() || v.len() > MAX_LEAF_FAULTS {
                return Err(serde::ser::Error::custom("invalid leaf fault count"));
            }
            m.serialize_entry(&10u64, v)?;
        }
        m.end()
    }
}
impl<'de> Deserialize<'de> for WireFault {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = WireFault;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a numeric WireFault map")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut m: A) -> Result<Self::Value, A::Error> {
                let (
                    mut code,
                    mut repo,
                    mut path,
                    mut op_trace,
                    mut row_index,
                    mut column,
                    mut iteration_index,
                    mut grammar_member,
                    mut numeric_limit,
                    mut faults,
                ) = (None, None, None, None, None, None, None, None, None, None);
                let mut seen = BTreeSet::new();
                while let Some(k) = m.next_key::<u64>()? {
                    if !seen.insert(k) {
                        return Err(de::Error::custom("duplicate WireFault member"));
                    }
                    match k {
                        0 => code = Some(m.next_value()?),
                        1 => return Err(de::Error::custom("WireFault member 1 is forbidden")),
                        2 => repo = Some(m.next_value()?),
                        3 => path = Some(m.next_value()?),
                        4 => op_trace = Some(m.next_value()?),
                        5 => row_index = Some(m.next_value()?),
                        6 => column = Some(m.next_value()?),
                        7 => iteration_index = Some(m.next_value()?),
                        8 => grammar_member = Some(m.next_value()?),
                        9 => numeric_limit = Some(m.next_value()?),
                        10 => faults = Some(m.next_value()?),
                        _ => return Err(de::Error::custom("unknown WireFault member")),
                    }
                }
                let fault = WireFault {
                    code: code.ok_or_else(|| de::Error::missing_field("code"))?,
                    repo,
                    path,
                    op_trace,
                    row_index,
                    column,
                    iteration_index,
                    grammar_member,
                    numeric_limit,
                    faults,
                };
                if let Some(children) = &fault.faults {
                    if children.is_empty() || children.len() > MAX_LEAF_FAULTS {
                        return Err(de::Error::custom("invalid leaf fault count"));
                    }
                    if children.iter().any(|child| child.faults.is_some()) {
                        return Err(de::Error::custom("WireFault nesting exceeds one level"));
                    }
                }
                fault.validate().map_err(de::Error::custom)?;
                Ok(fault)
            }
        }
        d.deserialize_map(V)
    }
}

#[cfg(test)]
mod tests {
    use super::{field_fault, WireFault, WireFaultCode};
    use crate::wire::codec::{wire_decode, wire_encode};

    #[test]
    fn wire_fault_leaf_array_has_exact_numeric_bytes_and_bounded_depth() {
        let mut fault = WireFault::code(WireFaultCode::Internal);
        fault.faults = Some(vec![WireFault::code(WireFaultCode::Validation)]);
        let expected = [0x82, 0x00, 0x0a, 0x0a, 0x91, 0x81, 0x00, 0x06];
        assert_eq!(wire_encode(&fault).unwrap(), expected);
        assert_eq!(wire_decode::<WireFault>(&expected).unwrap(), fault);

        let mut too_many = WireFault::code(WireFaultCode::Internal);
        too_many.faults = Some(vec![WireFault::code(WireFaultCode::Validation); 33]);
        assert!(wire_encode(&too_many).is_err());

        let mut nested = WireFault::code(WireFaultCode::Internal);
        let mut child = WireFault::code(WireFaultCode::Validation);
        child.faults = Some(vec![WireFault::code(WireFaultCode::Internal)]);
        nested.faults = Some(vec![child]);
        assert!(wire_encode(&nested).is_err());
        assert!(wire_decode::<WireFault>(&[
            0x82, 0x00, 0x0a, 0x0a, 0x91, 0x82, 0x00, 0x06, 0x0a, 0x91, 0x81, 0x00, 0x0a,
        ]).is_err());
    }

    #[test]
    fn wire_fault_rejects_non_numeric_and_malformed_maps() {
        for bytes in [
            &b"\x81\x00\xa1x"[..], // named code
            &[0x81, 0x00, 0xd0, 0x00][..], // signed code
            &[0x81, 0xa1, b'x', 0x0a][..], // named member
            &[0x82, 0x00, 0x0a, 0x00, 0x01, 0xc0][..], // forbidden member 1
            &[0x82, 0x00, 0x0a, 0x00, 0x0e, 0xc0][..], // unknown member
            &[0x82, 0x00, 0x0a, 0x00, 0x00, 0x06][..], // duplicate code
            &[0x81, 0x00, 0x0a, 0x00][..], // trailing byte
            &[0x81, 0x00, 0x0e][..], // unknown code
            &[0x82, 0x00, 0x0a, 0x0a, 0x90][..], // empty faults
        ] {
            assert!(wire_decode::<WireFault>(bytes).is_err(), "{bytes:02x?}");
        }
    }

    #[test]
    fn field_fault_refuses_empty_and_zero_paths_without_loss() {
        assert!(field_fault(WireFaultCode::Validation, 7, vec![]).is_err());
        assert!(field_fault(WireFaultCode::Validation, 7, vec![1, 0, 2]).is_err());
        let fault = field_fault(WireFaultCode::Validation, 7, vec![1, 2]).unwrap();
        assert_eq!(fault.path.unwrap().segments().len(), 2);
    }
}
/// Constructor for a field-scoped fault.
pub fn field_fault(
    code: WireFaultCode,
    repo: u64,
    path: Vec<u64>,
) -> Result<WireFault, &'static str> {
    if path.is_empty() {
        return Err("fault path must not be empty");
    }
    let mut ids = Vec::with_capacity(path.len());
    for id in path {
        ids.push(FieldId::new(id).ok_or("fault path contains invalid field id")?);
    }
    let path = IdPath::new(ids).ok_or("fault path must not be empty")?;
    Ok(WireFault {
        path: Some(path),
        repo: Some(repo),
        ..WireFault::code(code)
    })
}
