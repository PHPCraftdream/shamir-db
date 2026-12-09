//! Root-level MessagePack sniffing for the wire protocol: given the raw bytes
//! of a request body, decide which [`BodyCodec`] will decode it.
//!
//! Classification is by the **first key only**: the sniffed root map's initial
//! key marker decides the codec. If a later entry in the same map uses a mixed
//! key type (e.g. a numeric key inside an otherwise string-keyed map), the
//! selected decoder handles it — the sniff never inspects beyond the first key,
//! and there is **no retry under another codec** once a decision is made.
//!
//! This module never allocates and never decodes a value: it inspects only the
//! root marker, the optional map-length header, and the first-key marker.

/// The decoder family selected by [`sniff_root`] for a request body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BodyCodec {
    /// String-keyed map bodies (dictionary / named-parameter requests).
    Named,
    /// Integer-keyed map bodies and bare unsigned-integer bodies (numeric ids).
    Numeric,
}

/// Why a body could not be classified by [`sniff_root`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RootSniffError {
    /// The body is completely empty.
    EmptyBody,
    /// The root marker announces a map16/map32 header that is not fully present.
    TruncatedHeader,
    /// The root marker is neither a map nor an unsigned integer.
    NotMapOrUnsigned,
    /// The root map announces zero entries, so there is no first key to classify.
    EmptyMap,
    /// The first key's marker is a type that cannot be classified.
    UnclassifiableFirstKey,
}

impl core::fmt::Display for RootSniffError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let msg = match self {
            RootSniffError::EmptyBody => "empty body",
            RootSniffError::TruncatedHeader => "truncated map length header",
            RootSniffError::NotMapOrUnsigned => "root is neither a map nor an unsigned integer",
            RootSniffError::EmptyMap => "root map has no entries",
            RootSniffError::UnclassifiableFirstKey => "first key type cannot be classified",
        };
        f.write_str(msg)
    }
}

impl std::error::Error for RootSniffError {}

/// Sniff the root MessagePack marker of `body` and select the codec.
///
/// Grammar:
/// - positive fixint (`0x00..=0x7f`) or uint8/16/32/64 (`0xcc..=0xcf`) at the
///   root => [`BodyCodec::Numeric`] (bare id variant);
/// - fixmap (`0x80..=0x8f`), map16 (`0xde`, two length bytes at `1..3`) or
///   map32 (`0xdf`, four length bytes at `1..5`) with a nonzero entry count =>
///   classify the first key marker:
///   - fixstr (`0xa0..=0xbf`) or str8/str16/str32 (`0xd9/0xda/0xdb`) =>
///     [`BodyCodec::Named`];
///   - unsigned integer marker (positive fixint or uint8/16/32/64) =>
///     [`BodyCodec::Numeric`];
///   - anything else => [`RootSniffError::UnclassifiableFirstKey`];
/// - a map with zero entries => [`RootSniffError::EmptyMap`].
///
/// For map16/map32 the length header must be fully present, and a first-key
/// marker must exist in the body; otherwise [`RootSniffError::TruncatedHeader`].
/// No value bytes are ever decoded or allocated.
pub fn sniff_root(body: &[u8]) -> Result<BodyCodec, RootSniffError> {
    let first = *body.first().ok_or(RootSniffError::EmptyBody)?;

    match first {
        // Positive fixint or uint8/16/32/64: bare unsigned-integer body.
        0x00..=0x7f | 0xcc..=0xcf => Ok(BodyCodec::Numeric),
        // fixmap: entry count encoded in the low five bits.
        0x80..=0x8f => {
            if first & 0x0f == 0 {
                return Err(RootSniffError::EmptyMap);
            }
            classify_first_key(body.get(1).copied())
        }
        // map16: two length bytes.
        0xde => {
            let len = body.get(1..3).ok_or(RootSniffError::TruncatedHeader)?;
            let entries = usize::from(u16::from_be_bytes([len[0], len[1]]));
            if entries == 0 {
                return Err(RootSniffError::EmptyMap);
            }
            classify_first_key(body.get(3).copied())
        }
        // map32: four length bytes.
        0xdf => {
            let len = body.get(1..5).ok_or(RootSniffError::TruncatedHeader)?;
            let entries = usize::try_from(u32::from_be_bytes([len[0], len[1], len[2], len[3]]))
                .unwrap_or(usize::MAX);
            if entries == 0 {
                return Err(RootSniffError::EmptyMap);
            }
            classify_first_key(body.get(5).copied())
        }
        _ => Err(RootSniffError::NotMapOrUnsigned),
    }
}

/// Classify the first key of a map from its single marker byte, which must
/// exist (only the type byte is read; the key payload is never decoded).
fn classify_first_key(key: Option<u8>) -> Result<BodyCodec, RootSniffError> {
    match key.ok_or(RootSniffError::TruncatedHeader)? {
        // fixstr or str8/str16/str32.
        0xa0..=0xbf | 0xd9..=0xdb => Ok(BodyCodec::Named),
        // positive fixint or uint8/16/32/64.
        0x00..=0x7f | 0xcc..=0xcf => Ok(BodyCodec::Numeric),
        _ => Err(RootSniffError::UnclassifiableFirstKey),
    }
}
