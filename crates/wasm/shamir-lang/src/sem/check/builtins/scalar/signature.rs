/// Argument and result kinds of the `scalar_call` ABI.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScalarType {
    String,
    I64,
    Bool,
}

/// One enabled funclib builtin. The canonical registry name is its stable
/// identity: it is what the module carries to the host.
#[derive(Debug, PartialEq, Eq)]
pub struct ScalarSignature {
    /// Canonical `folder/name`, at most 64 bytes.
    pub name: &'static str,
    /// Exact argument kinds; the arity is their count.
    pub params: &'static [ScalarType],
    pub result: ScalarType,
}

/// Every enabled builtin, sorted by name. The host keeps its own allowlist;
/// its tests pin both tables to each other and to the registry.
pub const SCALAR_SIGNATURES: &[ScalarSignature] = &[
    ScalarSignature {
        name: "strings/byte_length",
        params: &[ScalarType::String],
        result: ScalarType::I64,
    },
    ScalarSignature {
        name: "strings/contains",
        params: &[ScalarType::String, ScalarType::String],
        result: ScalarType::Bool,
    },
    ScalarSignature {
        name: "strings/lower",
        params: &[ScalarType::String],
        result: ScalarType::String,
    },
    ScalarSignature {
        name: "strings/repeat",
        params: &[ScalarType::String, ScalarType::I64],
        result: ScalarType::String,
    },
];
