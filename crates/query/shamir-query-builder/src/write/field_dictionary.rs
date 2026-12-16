//! Client-side field dictionary: textual spelling → published [`FieldId`].
//!
//! The wire (FK1) carries `FieldId`/`IdPath`/`FieldTarget` only. Public
//! builders keep the ergonomic textual field-name API, but every textual
//! path is lowered through a [`FieldResolver`] scope at construction time.
//!
//! Lowering is **local and explicit**: [`LocalFieldDictionary`] is filled
//! from an explicit dictionary dump (`refresh`) or per-spelling touch
//! (`touch`) — typically the reply of BatchOps 60/61 driven by the client
//! SDK. Pure builders never allocate, mint, or fetch a field ID: an unknown
//! spelling is a typed refusal ([`DictError::UnknownField`]), never a
//! network call. No network I/O exists in this crate.

use std::collections::BTreeMap;
use std::rc::Rc;

use shamir_query_types::read::{FieldId, FieldTarget, IdPath};

use crate::val::IntoFieldPath;

/// Failure to lower a textual field spelling to a published [`FieldId`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DictError {
    /// The spelling is not in the current dictionary snapshot. The caller
    /// must run an explicit refresh/touch (BatchOps 60/61) and retry
    /// lowering once; builders never touch implicitly.
    UnknownField(String),
    /// A supplied ID is zero or the resolved path would be empty.
    InvalidFieldId(u64),
}

impl core::fmt::Display for DictError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            DictError::UnknownField(name) => {
                write!(f, "unknown field spelling {name:?}: refresh the dictionary (batch ops 60/61) and retry; builders never allocate implicitly")
            }
            DictError::InvalidFieldId(id) => write!(f, "field id must be nonzero, got {id}"),
        }
    }
}

impl std::error::Error for DictError {}

/// Local view of one repo's published field dictionary.
///
/// Populated **explicitly** from a dictionary dump (BatchOp 60 reply, pairs
/// `[(FieldId, name)]`) via [`FieldResolver::refresh`], or from a touch
/// (BatchOp 61 reply, `(name, FieldId)` in request order) via
/// [`LocalFieldDictionary::touch`]. Sparse entries above a watermark gap are
/// fine; completeness is the caller's concern, exactly as in §B of the
/// FK1 design.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LocalFieldDictionary {
    name_to_id: BTreeMap<String, FieldId>,
}

impl LocalFieldDictionary {
    /// An empty dictionary (no spellings registered yet).
    pub fn new() -> Self {
        Self::default()
    }

    /// Build from dump pairs `[(name, FieldId)]` (idempotent merge).
    pub fn from_pairs<'a>(
        pairs: impl IntoIterator<Item = (&'a str, FieldId)>,
    ) -> Result<Self, DictError> {
        let mut dict = Self::new();
        dict.refresh(pairs)?;
        Ok(dict)
    }

    /// Apply a full or delta dump: replace/insert every pair. Explicit
    /// refresh step — never called by a builder internally.
    pub fn refresh<'a>(
        &mut self,
        pairs: impl IntoIterator<Item = (&'a str, FieldId)>,
    ) -> Result<(), DictError> {
        for (name, id) in pairs {
            if id.get() == 0 {
                return Err(DictError::InvalidFieldId(0));
            }
            self.name_to_id.insert(name.to_owned(), id);
        }
        Ok(())
    }

    /// Apply one touched spelling from a BatchOp-61 reply. Explicit
    /// registration step; sparse, never raises any watermark here.
    pub fn touch(&mut self, name: &str, id: FieldId) -> Result<(), DictError> {
        if id.get() == 0 {
            return Err(DictError::InvalidFieldId(0));
        }
        self.name_to_id.insert(name.to_owned(), id);
        Ok(())
    }

    /// Number of known spellings.
    pub fn len(&self) -> usize {
        self.name_to_id.len()
    }

    /// True when no spelling is known (lowering will refuse everything).
    pub fn is_empty(&self) -> bool {
        self.name_to_id.is_empty()
    }
}

/// Anything that can lower a textual field spelling to a published
/// [`FieldId`] in its repo scope.
///
/// Implementors: [`LocalFieldDictionary`], or the SDK's per-repo interner
/// cache wrapper. Lookup only — no allocation, no network, no hashing
/// fallback: a miss is [`DictError::UnknownField`].
pub trait FieldResolver {
    /// Resolve one spelling.
    fn field(&self, name: &str) -> Result<FieldId, DictError>;
}

/// Plain delegation: lets an `Rc<dyn FieldResolver>` scope be used anywhere a
/// `FieldResolver` implementor is expected (FK1: macro users may supply the
/// owned `Rc` instead of a `&dict` borrow).
impl FieldResolver for Rc<dyn FieldResolver> {
    fn field(&self, name: &str) -> Result<FieldId, DictError> {
        (**self).field(name)
    }
}

impl FieldResolver for LocalFieldDictionary {
    fn field(&self, name: &str) -> Result<FieldId, DictError> {
        self.name_to_id
            .get(name)
            .copied()
            .ok_or_else(|| DictError::UnknownField(name.to_owned()))
    }
}

/// Resolve each textual segment to an `IdPath` (root → leaf, nonempty).
pub fn id_path(scope: &dyn FieldResolver, path: impl IntoFieldPath) -> Result<IdPath, DictError> {
    let segments: Vec<String> = path.into_field_path();
    debug_assert!(!segments.is_empty(), "field path must not be empty");
    let mut ids = Vec::with_capacity(segments.len());
    for segment in &segments {
        ids.push(scope.field(segment)?);
    }
    // `into_field_path` implementations always yield at least one segment,
    // but refuse rather than construct an empty path if that invariant
    // is ever broken.
    IdPath::new(ids).ok_or(DictError::UnknownField(String::new()))
}

/// Resolve a textual path to a source [`FieldTarget`].
pub fn field_target(
    scope: &dyn FieldResolver,
    path: impl IntoFieldPath,
) -> Result<FieldTarget, DictError> {
    id_path(scope, path).map(FieldTarget::Source)
}

/// Resolve a single-segment textual field to a one-segment `IdPath`
/// (RETURNING projections, conflict targets: no dotted traversal).
pub fn single_segment(
    scope: &dyn FieldResolver,
    field: impl IntoFieldPath,
) -> Result<IdPath, DictError> {
    let segments: Vec<String> = field.into_field_path();
    if segments.len() != 1 {
        return Err(DictError::UnknownField(segments.join(".")));
    }
    id_path(scope, segments)
}
