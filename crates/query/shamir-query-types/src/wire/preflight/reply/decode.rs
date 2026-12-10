//! The single gated decoder for peer-supplied database replies.

use std::fmt;

use crate::wire::codec::{wire_decode, StrictIdsError};
use crate::wire::db_message::DbResponse;
use crate::wire::preflight::raw_cursor::{walk_raw_body, RawCursorError, MAX_RAW_WIRE_DEPTH};
use crate::wire::preflight::root_sniff::{sniff_root, BodyCodec};

/// Why a peer-supplied database response could not be decoded.
#[derive(Debug)]
pub enum ReplyDecodeError {
    /// The complete raw body failed structural validation.
    Raw(RawCursorError),
    /// Named `DbResponse` used a non-string `kind` tag.
    NamedKindTag,
    /// Named response deserialization failed.
    NamedDecode(rmp_serde::decode::Error),
    /// Numeric response deserialization failed.
    NumericDecode(StrictIdsError<rmp_serde::decode::Error>),
}

impl fmt::Display for ReplyDecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ReplyDecodeError::Raw(error) => write!(f, "strict decode refused: {error}"),
            ReplyDecodeError::NamedKindTag => f.write_str(
                "strict decode refused: DbResponse `kind` tag must be a string (numeric variant index is out of contract)",
            ),
            ReplyDecodeError::NamedDecode(error) => write!(f, "{error}"),
            ReplyDecodeError::NumericDecode(error) => {
                write!(f, "numeric reply failed strict decode: {error}")
            }
        }
    }
}

impl std::error::Error for ReplyDecodeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ReplyDecodeError::Raw(error) => Some(error),
            ReplyDecodeError::NamedDecode(error) => Some(error),
            ReplyDecodeError::NumericDecode(error) => Some(error),
            ReplyDecodeError::NamedKindTag => None,
        }
    }
}

/// Decode a complete peer-supplied reply body under exactly one codec.
///
/// Classification occurs once. The complete body is walked iteratively with
/// [`MAX_RAW_WIRE_DEPTH`] before named-tag inspection or recursive
/// deserialization. Sniff failures retain the legacy named-decoder path, and
/// a selected codec is never retried.
pub fn decode_db_response(body: &[u8]) -> Result<(DbResponse, BodyCodec), ReplyDecodeError> {
    let codec = sniff_root(body).unwrap_or(BodyCodec::Named);
    walk_raw_body(body).map_err(ReplyDecodeError::Raw)?;

    match codec {
        BodyCodec::Named => {
            if numeric_kind_tag(body) == Some(true) {
                return Err(ReplyDecodeError::NamedKindTag);
            }
            rmp_serde::from_slice::<DbResponse>(body)
                .map(|response| (response, codec))
                .map_err(ReplyDecodeError::NamedDecode)
        }
        BodyCodec::Numeric => wire_decode::<DbResponse>(body)
            .map(|response| (response, codec))
            .map_err(ReplyDecodeError::NumericDecode),
    }
}

fn be_int(bytes: &[u8], skip: usize, n: usize) -> Option<u64> {
    if bytes.len() < skip + n {
        return None;
    }
    let mut value = 0u64;
    for byte in &bytes[skip..skip + n] {
        value = (value << 8) | u64::from(*byte);
    }
    Some(value)
}

fn scan_value(bytes: &[u8], parent_depth: usize) -> Option<usize> {
    let marker = bytes.first().copied()?;
    let sized = |head: usize, n: usize| -> Option<usize> {
        let len = usize::try_from(be_int(bytes, head, n)?).ok()?;
        let total = head.checked_add(n)?.checked_add(len)?;
        (bytes.len() >= total).then_some(total)
    };
    match marker {
        0x00..=0x7f | 0xe0..=0xff | 0xc0 | 0xc2..=0xc3 => Some(1),
        0xcc | 0xd0 => bytes.get(1).map(|_| 2),
        0xcd | 0xd1 => bytes.get(2).map(|_| 3),
        0xce | 0xd2 => bytes.get(4).map(|_| 5),
        0xcf | 0xd3 => bytes.get(8).map(|_| 9),
        0xc4 => sized(1, 1),
        0xc5 => sized(1, 2),
        0xc6 => sized(1, 4),
        0xa0..=0xbf => {
            let len = usize::from(marker & 0x1f);
            bytes.get(len).map(|_| len + 1)
        }
        0xd9 => sized(1, 1),
        0xda => sized(1, 2),
        0xdb => sized(1, 4),
        0xd4..=0xd8 => {
            let body = 1usize << usize::from(marker - 0xd4);
            let total = body.checked_add(2)?;
            (bytes.len() >= total).then_some(total)
        }
        0xc7 => {
            let len = usize::try_from(be_int(bytes, 1, 1)?).ok()?;
            let total = len.checked_add(3)?;
            (bytes.len() >= total).then_some(total)
        }
        0xc8 => {
            let len = usize::try_from(be_int(bytes, 1, 2)?).ok()?;
            let total = len.checked_add(4)?;
            (bytes.len() >= total).then_some(total)
        }
        0xc9 => {
            let len = usize::try_from(be_int(bytes, 1, 4)?).ok()?;
            let total = len.checked_add(6)?;
            (bytes.len() >= total).then_some(total)
        }
        0x90..=0x9f => scan_container(bytes, 1, u64::from(marker & 0x0f), parent_depth, false),
        0x80..=0x8f => scan_container(bytes, 1, u64::from(marker & 0x0f), parent_depth, true),
        0xca => bytes.get(4).map(|_| 5),
        0xcb => bytes.get(8).map(|_| 9),
        0xdc => scan_container(bytes, 3, be_int(bytes, 1, 2)?, parent_depth, false),
        0xdd => scan_container(bytes, 5, be_int(bytes, 1, 4)?, parent_depth, false),
        0xde => scan_container(bytes, 3, be_int(bytes, 1, 2)?, parent_depth, true),
        0xdf => scan_container(bytes, 5, be_int(bytes, 1, 4)?, parent_depth, true),
        0xc1 => None,
    }
}

fn scan_container(
    bytes: &[u8],
    head: usize,
    count: u64,
    parent_depth: usize,
    paired: bool,
) -> Option<usize> {
    let depth = parent_depth.checked_add(1)?;
    if depth > MAX_RAW_WIRE_DEPTH {
        return None;
    }
    let mut remaining = usize::try_from(count).ok()?;
    if paired {
        remaining = remaining.checked_mul(2)?;
    }
    let mut offset = head;
    while remaining > 0 {
        offset += scan_value(&bytes[offset..], depth)?;
        remaining -= 1;
    }
    Some(offset)
}

fn str_value_at(frame: &[u8], offset: usize) -> Option<(usize, &[u8])> {
    let marker = *frame.get(offset)?;
    let (head, len) = match marker {
        0xa0..=0xbf => (1usize, usize::from(marker & 0x1f)),
        0xd9 => (2usize, usize::try_from(be_int(frame, offset + 1, 1)?).ok()?),
        0xda => (3usize, usize::try_from(be_int(frame, offset + 1, 2)?).ok()?),
        0xdb => (5usize, usize::try_from(be_int(frame, offset + 1, 4)?).ok()?),
        _ => return None,
    };
    let start = offset.checked_add(head)?;
    let end = start.checked_add(len)?;
    Some((head + len, frame.get(start..end)?))
}

fn numeric_kind_tag(frame: &[u8]) -> Option<bool> {
    let (mut count, mut offset) = match frame.first()? {
        0x80..=0x8f => (u64::from(frame[0] & 0x0f), 1usize),
        0xde => (be_int(frame, 1, 2)?, 3usize),
        0xdf => (be_int(frame, 1, 4)?, 5usize),
        _ => return Some(false),
    };
    while count > 0 {
        count -= 1;
        if let Some((key_total, key)) = str_value_at(frame, offset) {
            offset += key_total;
            if key == b"kind" {
                let value_marker = *frame.get(offset)?;
                return Some(!matches!(value_marker, 0xa0..=0xbf | 0xd9 | 0xda | 0xdb));
            }
        } else {
            offset += scan_value(&frame[offset..], 1)?;
        }
        offset += scan_value(&frame[offset..], 1)?;
    }
    Some(false)
}
