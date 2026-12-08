//! STRICT-DECODERS (#2203 part a): bounded, non-allocating, iterative
//! MessagePack extent scanner.
//!
//! [`scan`] walks exactly ONE MessagePack value at the start of the input
//! and returns the byte length it occupies, or `None` when the input is
//! malformed, truncated, or violates a bound. It is used ahead of
//! `rmp_serde::from_slice` at the strict peer-decode sites to refuse
//! trailing bytes before any deserialization runs.
//!
//! Properties:
//! - **Non-allocating** — O(1) memory: a single counter of still-owed
//!   values, no stack, no `Vec`, no `String`.
//! - **Iterative and depth-free** — nesting never recurses and never
//!   needs a stack, so input nesting depth cannot blow the native call
//!   stack and is NOT limited here: depth limits belong to the typed
//!   decoders that follow (a scanner depth cap would refuse inputs those
//!   decoders accept or refuse with their own typed errors).
//! - **Bounded** — total input size is capped at [`DEFAULT_MAX_INPUT`]
//!   (the current accepted post-auth transport limit
//!   `limits::MAX_FRAME_SIZE_DATA`, spec §8); every iteration consumes at
//!   least one input byte, and a container that owes more values than the
//!   bytes left is refused at once, so work is linear in the input size.
//! - **Complete** — parses every MessagePack marker: fixint/fixstr/
//!   fixarray/fixmap, str8/16/32, bin8/16/32, float32/64, uint 8..64,
//!   int 8..64, array16/32, map16/32, ext8/16/32, fixext1/2/4/8/16,
//!   nil, true, false. The reserved marker `0xc1`, truncated headers,
//!   truncated payload bytes, and lengths overflowing the remaining
//!   input are all rejected.
//!
//! Algorithm: the scanner starts owing exactly one value. Each marker
//! consumes one owed value; a container adds its child count (maps add
//! `2 * pairs`, overflow-checked) to the debt; the extent is complete
//! when the debt reaches zero.

use crate::common::types::limits;

/// Maximum total accepted input size.
///
/// Matches the current accepted post-auth data-frame transport limit
/// (`limits::MAX_FRAME_SIZE_DATA`, spec §8). Inputs larger than this are
/// rejected outright, so a length prefix can never make the scanner walk
/// an unbounded slice.
pub const DEFAULT_MAX_INPUT: usize = limits::MAX_FRAME_SIZE_DATA;

/// Scan exactly one MessagePack value at the start of `buf` using the
/// default input bound ([`DEFAULT_MAX_INPUT`]).
///
/// Returns `Some(len)` where `len` is the byte length of the **first**
/// value, or `None` when the bytes are malformed, truncated, exceed the
/// input bound, or use the reserved marker.
///
/// Trailing bytes are NOT an error here — callers compare `len` with
/// `buf.len()` to enforce whole-input consumption. A `None` result
/// guarantees nothing about the rest of the buffer was interpreted.
pub fn scan(buf: &[u8]) -> Option<usize> {
    scan_bounded(buf, DEFAULT_MAX_INPUT)
}

/// Like [`scan`] but with an explicit input-size bound.
pub fn scan_bounded(buf: &[u8], max_input: usize) -> Option<usize> {
    if buf.len() > max_input {
        return None;
    }
    // Values still owed: the top level owes exactly one.
    let mut owed: usize = 1;
    let mut pos: usize = 0;
    while owed > 0 {
        // Every iteration consumes one owed value; its marker byte must
        // be present.
        let marker = *buf.get(pos)?;
        pos += 1;
        owed -= 1;
        match classify(marker, buf, pos)? {
            Extent::Scalar(total) => {
                // `total` includes every header byte after the marker
                // plus the payload; the marker itself was counted above.
                pos += total;
            }
            Extent::Container { header, count } => {
                // Count-header bytes (array16/32, map16/32) are consumed
                // up front, before any child value is walked.
                pos += header;
                owed = owed.checked_add(count)?;
                // Each owed value needs at least one marker byte: a debt
                // larger than the bytes left is truncated input.
                if owed > buf.len() - pos {
                    return None;
                }
            }
        }
    }
    Some(pos)
}

/// Payload extent implied by a marker. `pos` points just past the marker
/// byte, so every byte count here EXCLUDES the marker itself:
/// - `Scalar(total)` — `total` bytes follow the marker: any count-header
///   bytes (str8/16/32, bin8/16/32, ext8/16/32) PLUS the payload.
/// - `Container { header, count }` — `header` count-header bytes
///   (array16/32, map16/32) followed by `count` child values.
enum Extent {
    Scalar(usize),
    Container { header: usize, count: usize },
}

/// Resolve one marker into its [`Extent`], reading any length header.
/// Returns `None` on the reserved marker, truncated headers, or lengths
/// exceeding the remaining input.
fn classify(marker: u8, buf: &[u8], pos: usize) -> Option<Extent> {
    let rest = buf.len() - pos;
    // fixed-length forms
    let scalar = |total: usize| {
        if total <= rest {
            Some(Extent::Scalar(total))
        } else {
            None
        }
    };
    // Length-prefixed scalar: width-byte header + payload, all counted.
    let len_scalar = |size: u8| {
        let (n, width) = read_len(size, buf, pos)?;
        scalar(width.checked_add(n)?)
    };
    // Fixed-size containers carry no header bytes past the marker.
    let container = |count: usize| Some(Extent::Container { header: 0, count });
    match marker {
        // positive fixint
        0x00..=0x7f => scalar(0),
        // fixmap: n key/value pairs = 2n children
        0x80..=0x8f => container(2usize.checked_mul((marker & 0x0f) as usize)?),
        // fixarray
        0x90..=0x9f => container((marker & 0x0f) as usize),
        // fixstr
        0xa0..=0xbf => scalar((marker & 0x1f) as usize),
        0xc0 | 0xc2 | 0xc3 => scalar(0),          // nil, false, true
        0xc1 => None,                             // reserved — never valid
        0xc4..=0xc6 => len_scalar(marker - 0xc4), // bin 8/16/32
        0xc7..=0xc9 => {
            // ext 8/16/32: length header + type byte + data
            let (n, width) = read_len(marker - 0xc7, buf, pos)?;
            scalar(width.checked_add(n)?.checked_add(1)?)
        }
        0xca | 0xcb => scalar(if marker == 0xca { 4 } else { 8 }), // float
        0xcc..=0xcf => scalar(1usize << (marker - 0xcc)),          // uint 8..64
        0xd0..=0xd3 => scalar(1usize << (marker - 0xd0)),          // int 8..64
        0xd4..=0xd8 => {
            // fixext 1/2/4/8/16: type byte + data
            let n = 1usize << (marker - 0xd4);
            scalar(n.checked_add(1)?)
        }
        0xd9..=0xdb => len_scalar(marker - 0xd9), // str 8/16/32
        0xdc | 0xdd => {
            // array 16/32
            let (n, width) = read_len(marker - 0xdc, buf, pos)?;
            Some(Extent::Container {
                header: width,
                count: n,
            })
        }
        0xde | 0xdf => {
            // map 16/32: n key/value pairs = 2n children
            let (n, width) = read_len(marker - 0xde, buf, pos)?;
            Some(Extent::Container {
                header: width,
                count: 2usize.checked_mul(n)?,
            })
        }
        // negative fixint
        0xe0..=0xff => scalar(0),
    }
}

/// Read an unsigned length header of `size` bytes (0 = u8, 1 = u16,
/// 3 = u32) starting at `pos`; big-endian. Returns the length and the
/// header width in bytes. Rejects truncated headers.
fn read_len(size: u8, buf: &[u8], pos: usize) -> Option<(usize, usize)> {
    let width = match size {
        0 => 1,
        1 => 2,
        3 => 4,
        _ => return None,
    };
    if buf.len() - pos < width {
        return None;
    }
    let mut n: usize = 0;
    for b in &buf[pos..pos + width] {
        n = n.checked_mul(256)?.checked_add(*b as usize)?;
    }
    Some((n, width))
}
