//! Raw cursor and depth walker over MessagePack bytes (brief #217, item 2).
//!
//! This module structurally walks a raw MessagePack body without decoding or
//! allocating any payload: strings, binary and extension payloads are skipped
//! by their declared lengths (for ext values the declared length counts data
//! bytes only; the ext-type byte is a separate, additional byte in the header
//! and is never interpreted). All offsets and lengths are
//! checked arithmetic; a declared length running past the frame is a typed
//! [`RawCursorError::Truncated`] *before* any slicing.
//!
//! Traversal is iterative (explicit stack, no recursion). The stack is bounded
//! by [`MAX_RAW_WIRE_DEPTH`], a physical MessagePack container depth bound
//! where the root container is level 1. This is intentionally **not** the
//! logical filter-depth limit `MAX_FILTER_DEPTH = 64`: a raw body may nest
//! containers far deeper than a semantic filter tree, so the two bounds are
//! independent and must not be conflated.
//!
//! No attacker-controlled recursion or allocation exists: the only heap use is
//! the fixed-capacity traversal stack, capped at [`MAX_RAW_WIRE_DEPTH`]
//! entries regardless of input size.

/// Physical MessagePack container depth bound for raw wire walking.
///
/// The root container counts as level 1; nesting deeper than this many
/// containers is rejected with [`RawCursorError::DepthExceeded`]. This is a
/// physical encoding bound only and is deliberately **NOT** the logical
/// `MAX_FILTER_DEPTH = 64`, which bounds semantic filter-tree nesting.
pub const MAX_RAW_WIRE_DEPTH: usize = 256;

/// Why a raw MessagePack body could not be structurally walked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RawCursorError {
    /// A marker, length header, or declared string/bin/ext payload extends
    /// past the end of the frame.
    Truncated,
    /// A marker byte that is not a valid MessagePack type, or trailing bytes
    /// after the root value.
    Malformed,
    /// Container nesting exceeded [`MAX_RAW_WIRE_DEPTH`].
    DepthExceeded,
}

impl core::fmt::Display for RawCursorError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            RawCursorError::Truncated => f.write_str("truncated messagepack frame"),
            RawCursorError::Malformed => {
                f.write_str("malformed messagepack marker or trailing bytes")
            }
            RawCursorError::DepthExceeded => write!(
                f,
                "messagepack container nesting exceeds raw wire depth bound ({MAX_RAW_WIRE_DEPTH})"
            ),
        }
    }
}

impl std::error::Error for RawCursorError {}

/// Bounds-checked cursor over a MessagePack byte frame.
///
/// Every read performs checked offset/length arithmetic; no read can slice
/// past `data.len()`.
pub(super) struct RawCursor<'a> {
    data: &'a [u8],
    pos: usize,
}

/// Classification of one MessagePack value from its marker (and header).
///
/// Scalars are fully consumed by the reader (payload included). Containers
/// carry their child slot counts; the caller walks the children.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Frame {
    /// A fully consumed scalar value (including str/bin/ext payloads).
    Scalar,
    /// An array with `count` child values.
    Array(usize),
    /// A map with `count` key/value pairs, i.e. `2 * count` child slots.
    Map(usize),
}

impl<'a> RawCursor<'a> {
    pub(super) fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    /// Current byte offset within the frame.
    #[cfg(test)]
    pub(super) fn position(&self) -> usize {
        self.pos
    }

    /// Peek the next marker byte without consuming it.
    pub(super) fn peek_marker(&self) -> Result<u8, RawCursorError> {
        self.data
            .get(self.pos)
            .copied()
            .ok_or(RawCursorError::Truncated)
    }

    /// Checked take of `n` bytes at the cursor, advancing it.
    ///
    /// This is the only slicing site in the module; the bounds check happens
    /// before any slice, so a declared length past the frame yields
    /// [`RawCursorError::Truncated`] without slicing (and the payload bytes
    /// are never copied anywhere — only skipped via the returned borrow of
    /// the original frame).
    fn take(&mut self, n: usize) -> Result<&'a [u8], RawCursorError> {
        let end = self.pos.checked_add(n).ok_or(RawCursorError::Truncated)?;
        let bytes = self
            .data
            .get(self.pos..end)
            .ok_or(RawCursorError::Truncated)?;
        self.pos = end;
        Ok(bytes)
    }

    /// Read a big-endian unsigned integer of `width` bytes as `u64`.
    fn take_uint(&mut self, width: usize) -> Result<u64, RawCursorError> {
        let bytes = self.take(width)?;
        let mut buf = [0u8; 8];
        buf[8 - width..].copy_from_slice(bytes);
        Ok(u64::from_be_bytes(buf))
    }
}

/// Read one MessagePack header at the cursor and classify it as a [`Frame`].
///
/// Scalars (including str/bin/ext payloads) are consumed entirely. Container
/// headers carry their declared child count with safe arithmetic only: child
/// availability is **not** prechecked against the remaining byte count.
/// Instead, a missing child is detected incrementally when the caller visits
/// that child slot and the next marker read hits the end of the frame as
/// [`RawCursorError::Truncated`]. This keeps traversal O(body length) — a
/// declared huge count over short input fails on the first missing child —
/// while never letting a conservative minimum-bytes estimate preempt a
/// caller's earlier decision on a physically present child (e.g. an alias-cap
/// rejection at the 1001st key of an under-padded map).
pub(super) fn read_frame(cursor: &mut RawCursor<'_>) -> Result<Frame, RawCursorError> {
    let marker = cursor.peek_marker()?;
    cursor.take(1)?;

    match marker {
        // positive fixint
        0x00..=0x7f => Ok(Frame::Scalar),
        // negative fixint
        0xe0..=0xff => Ok(Frame::Scalar),
        // nil, false, true (0xc1 is an unused/reserved marker)
        0xc0 | 0xc2..=0xc3 => Ok(Frame::Scalar),
        // float 32 / float 64
        0xca => {
            cursor.take(4)?;
            Ok(Frame::Scalar)
        }
        0xcb => {
            cursor.take(8)?;
            Ok(Frame::Scalar)
        }
        // uint 8/16/32/64
        0xcc => {
            cursor.take(1)?;
            Ok(Frame::Scalar)
        }
        0xcd => {
            cursor.take(2)?;
            Ok(Frame::Scalar)
        }
        0xce => {
            cursor.take(4)?;
            Ok(Frame::Scalar)
        }
        0xcf => {
            cursor.take(8)?;
            Ok(Frame::Scalar)
        }
        // int 8/16/32/64
        0xd0 => {
            cursor.take(1)?;
            Ok(Frame::Scalar)
        }
        0xd1 => {
            cursor.take(2)?;
            Ok(Frame::Scalar)
        }
        0xd2 => {
            cursor.take(4)?;
            Ok(Frame::Scalar)
        }
        0xd3 => {
            cursor.take(8)?;
            Ok(Frame::Scalar)
        }
        // fixstr: length in low five bits
        0xa0..=0xbf => {
            let len = usize::from(marker & 0x1f);
            cursor.take(len)?;
            Ok(Frame::Scalar)
        }
        // str 8/16/32
        0xd9 => {
            let len = usize::from(cursor.take(1)?[0]);
            cursor.take(len)?;
            Ok(Frame::Scalar)
        }
        0xda => {
            let len = usize::from(u16::from_be_bytes(
                cursor.take(2)?.try_into().expect("2-byte take"),
            ));
            cursor.take(len)?;
            Ok(Frame::Scalar)
        }
        0xdb => {
            let len = declared_len32(cursor)?;
            cursor.take(len)?;
            Ok(Frame::Scalar)
        }
        // bin 8/16/32
        0xc4 => {
            let len = usize::from(cursor.take(1)?[0]);
            cursor.take(len)?;
            Ok(Frame::Scalar)
        }
        0xc5 => {
            let len = usize::from(u16::from_be_bytes(
                cursor.take(2)?.try_into().expect("2-byte take"),
            ));
            cursor.take(len)?;
            Ok(Frame::Scalar)
        }
        0xc6 => {
            let len = declared_len32(cursor)?;
            cursor.take(len)?;
            Ok(Frame::Scalar)
        }
        // ext 8/16/32 and fixext 1/2/4/8/16: the declared length N counts
        // DATA bytes only; the ext-type byte is a separate byte that follows
        // (for ext8/16/32 it sits between the length header and the payload),
        // so ext8/16/32 consume N + 1 bytes past the length. The type byte
        // and payload are never interpreted.
        0xc7 => {
            let len = usize::from(cursor.take(1)?[0]);
            cursor.take(len.checked_add(1).ok_or(RawCursorError::Truncated)?)?;
            Ok(Frame::Scalar)
        }
        0xc8 => {
            let len = usize::from(u16::from_be_bytes(
                cursor.take(2)?.try_into().expect("2-byte take"),
            ));
            cursor.take(len.checked_add(1).ok_or(RawCursorError::Truncated)?)?;
            Ok(Frame::Scalar)
        }
        0xc9 => {
            let len = declared_len32(cursor)?;
            cursor.take(len.checked_add(1).ok_or(RawCursorError::Truncated)?)?;
            Ok(Frame::Scalar)
        }
        0xd4 => {
            cursor.take(2)?; // type byte + 1 payload byte
            Ok(Frame::Scalar)
        }
        0xd5 => {
            cursor.take(3)?;
            Ok(Frame::Scalar)
        }
        0xd6 => {
            cursor.take(5)?;
            Ok(Frame::Scalar)
        }
        0xd7 => {
            cursor.take(9)?;
            Ok(Frame::Scalar)
        }
        0xd8 => {
            cursor.take(17)?;
            Ok(Frame::Scalar)
        }
        // fixarray: count in low four bits
        0x90..=0x9f => {
            let count = usize::from(marker & 0x0f);
            Ok(Frame::Array(count))
        }
        // array 16 / 32
        0xdc => {
            let count = usize::from(u16::from_be_bytes(
                cursor.take(2)?.try_into().expect("2-byte take"),
            ));
            Ok(Frame::Array(count))
        }
        0xdd => {
            let count = declared_len32(cursor)?;
            Ok(Frame::Array(count))
        }
        // fixmap: entry count in low four bits
        0x80..=0x8f => {
            let count = usize::from(marker & 0x0f);
            Ok(Frame::Map(count))
        }
        // map 16 / 32
        0xde => {
            let count = usize::from(u16::from_be_bytes(
                cursor.take(2)?.try_into().expect("2-byte take"),
            ));
            Ok(Frame::Map(count))
        }
        0xdf => {
            let count = declared_len32(cursor)?;
            Ok(Frame::Map(count))
        }
        // 0xc1 is "never used" in MessagePack; everything else is unknown here.
        _ => Err(RawCursorError::Malformed),
    }
}

/// Read a 32-bit declared length as `usize` (saturating on narrow `usize`).
///
/// Saturation is safe: an over-large count cannot fit in the frame, so the
/// incremental child-visit marker read fails as [`RawCursorError::Truncated`]
/// on the first missing child.
fn declared_len32(cursor: &mut RawCursor<'_>) -> Result<usize, RawCursorError> {
    let raw = u32::from_be_bytes(cursor.take(4)?.try_into().expect("4-byte take"));
    Ok(usize::try_from(raw).unwrap_or(usize::MAX))
}

/// Skip one complete arbitrary MessagePack value iteratively (no recursion),
/// treating it as the root of its own subtree at depth level 1.
///
/// See [`skip_value_at_depth`] for the depth semantics; this is the
/// subtree-local entry point with base depth 0.
///
/// Container nesting is bounded by [`MAX_RAW_WIRE_DEPTH`] (root value = level
/// 1); deeper nesting yields [`RawCursorError::DepthExceeded`]. The only heap
/// allocation is the bounded traversal stack. Useful for sibling modules that
/// need to step over, e.g., a parameter value without decoding it.
pub(super) fn skip_value(cursor: &mut RawCursor<'_>) -> Result<(), RawCursorError> {
    skip_value_at_depth(cursor, 0)
}

/// Skip one complete arbitrary MessagePack value iteratively (no recursion),
/// counting container levels against a caller-supplied base depth.
///
/// `parent_depth` is the level of the schema container that owns the skipped
/// value (the body root container is level 1). The first container pushed
/// inside the skipped value occupies level `parent_depth + 1`; pushing any
/// container whose level would exceed [`MAX_RAW_WIRE_DEPTH`] yields
/// [`RawCursorError::DepthExceeded`]. Scalars never add depth, so a skipped
/// scalar is accepted at any base depth (including `parent_depth ==
/// MAX_RAW_WIRE_DEPTH`). This makes structural skips under the numeric
/// walker share one physical depth ledger with the schema walk instead of
/// restarting at a fresh local zero.
pub(super) fn skip_value_at_depth(
    cursor: &mut RawCursor<'_>,
    parent_depth: usize,
) -> Result<(), RawCursorError> {
    let frame = read_frame(cursor)?;
    let mut stack: Vec<(bool, usize)> = Vec::new();
    push_frame(&mut stack, frame, parent_depth)?;
    loop {
        let next = match stack.last_mut() {
            // Everything under the root value has been visited.
            None => return Ok(()),
            Some(top) if top.1 == 0 => {
                stack.pop();
                continue;
            }
            Some(top) => {
                top.1 -= 1;
                read_frame(cursor)?
            }
        };
        push_frame(&mut stack, next, parent_depth)?;
    }
}

/// Push a frame onto the traversal stack, enforcing [`MAX_RAW_WIRE_DEPTH`]
/// against the shared depth ledger.
///
/// The map flag is only carried for clarity of the stack entry; child slots
/// are already expanded (a map entry counts as two slots: key then value).
/// The level of the pushed container is
/// `parent_depth + stack.len() + 1`: `stack.len()` counts the containers
/// already open inside the skipped subtree and the `+1` is the container
/// being pushed. Scalars take no level and are never checked.
fn push_frame(
    stack: &mut Vec<(bool, usize)>,
    frame: Frame,
    parent_depth: usize,
) -> Result<(), RawCursorError> {
    let (is_map, slots) = match frame {
        Frame::Scalar => return Ok(()),
        Frame::Array(n) => (false, n),
        // Checked arithmetic: a map count that would overflow the slot count
        // cannot fit in the frame and is rejected as truncated.
        Frame::Map(n) => (true, n.checked_mul(2).ok_or(RawCursorError::Truncated)?),
    };
    let level = parent_depth
        .checked_add(stack.len())
        .and_then(|depth| depth.checked_add(1))
        .ok_or(RawCursorError::DepthExceeded)?;
    if level > MAX_RAW_WIRE_DEPTH {
        return Err(RawCursorError::DepthExceeded);
    }
    stack.push((is_map, slots));
    Ok(())
}

/// Read a storage value frame, rejecting MessagePack extension markers.
fn read_storage_frame(cursor: &mut RawCursor<'_>) -> Result<Frame, RawCursorError> {
    if matches!(cursor.peek_marker()?, 0xc7..=0xc9 | 0xd4..=0xd8) {
        return Err(RawCursorError::Malformed);
    }
    read_frame(cursor)
}

/// Walk one storage MessagePack value, requiring every map key at every
/// nesting level to be a canonical BIN-encoded little-endian field id and
/// rejecting duplicate decoded field ids within the same map (arrays recurse
/// without changing the key rule; nested maps each track their own key set).
/// Scalars and arrays are permitted at the root; trailing bytes and nesting
/// beyond the raw wire depth bound are rejected.
pub(crate) fn walk_storage_value(body: &[u8]) -> Result<(), RawCursorError> {
    let mut cursor = RawCursor::new(body);
    let first = read_storage_frame(&mut cursor)?;
    let mut stack: Vec<StorageFrame> = Vec::new();
    push_storage_frame(&mut stack, first)?;
    loop {
        let Some(frame) = stack.last_mut() else {
            return if cursor.pos == body.len() {
                Ok(())
            } else {
                Err(RawCursorError::Malformed)
            };
        };
        if frame.remaining == 0 {
            stack.pop();
            continue;
        }
        if let (Some(seen), true) = (frame.seen.as_mut(), frame.remaining % 2 == 0) {
            let field_id = read_storage_key(&mut cursor)?;
            if seen.contains(&field_id) {
                return Err(RawCursorError::Malformed);
            }
            seen.push(field_id);
            frame.remaining -= 1;
            continue;
        }
        frame.remaining -= 1;
        let next = read_storage_frame(&mut cursor)?;
        push_storage_frame(&mut stack, next)?;
    }
}

/// One open storage container: the remaining child slots plus, for maps, the
/// decoded field ids seen so far (the per-map duplicate rejection set).
struct StorageFrame {
    remaining: usize,
    seen: Option<Vec<u64>>,
}

/// Push a storage container onto the walk stack with the same depth ledger as
/// [`push_frame`] at base depth 0 (the root value is level 1).
fn push_storage_frame(stack: &mut Vec<StorageFrame>, frame: Frame) -> Result<(), RawCursorError> {
    let (seen, slots) = match frame {
        Frame::Scalar => return Ok(()),
        Frame::Array(count) => (None, count),
        // Checked arithmetic: a map count that would overflow the slot count
        // cannot fit in the frame and is rejected as truncated.
        Frame::Map(count) => (
            Some(Vec::new()),
            count.checked_mul(2).ok_or(RawCursorError::Truncated)?,
        ),
    };
    if stack.len() + 1 > MAX_RAW_WIRE_DEPTH {
        return Err(RawCursorError::DepthExceeded);
    }
    stack.push(StorageFrame {
        remaining: slots,
        seen,
    });
    Ok(())
}

/// Consume a canonical BIN storage field key: 1/2/4/8 little-endian bytes,
/// nonzero and encoded at its shortest supported width. Returns the decoded
/// field id.
fn read_storage_key(cursor: &mut RawCursor<'_>) -> Result<u64, RawCursorError> {
    let marker = cursor.peek_marker()?;
    cursor.take(1)?;
    let len = match marker {
        0xc4 => usize::from(cursor.take(1)?[0]),
        0xc5 => usize::from(u16::from_be_bytes(
            cursor.take(2)?.try_into().expect("2-byte take"),
        )),
        0xc6 => declared_len32(cursor)?,
        _ => return Err(RawCursorError::Malformed),
    };
    if !matches!(len, 1 | 2 | 4 | 8) {
        return Err(RawCursorError::Malformed);
    }
    let bytes = cursor.take(len)?;
    let mut field_id = 0u64;
    for (shift, byte) in bytes.iter().enumerate() {
        field_id |= u64::from(*byte) << (shift * 8);
    }
    let canonical = match len {
        1 => field_id != 0,
        2 => field_id > u8::MAX.into(),
        4 => field_id > u16::MAX.into(),
        8 => field_id > u32::MAX.into(),
        _ => false,
    };
    if canonical {
        Ok(field_id)
    } else {
        Err(RawCursorError::Malformed)
    }
}

/// Is this marker a MessagePack map header (fixmap / map16 / map32)?
fn is_map_marker(marker: u8) -> bool {
    matches!(marker, 0x80..=0x8f | 0xde | 0xdf)
}

/// Numeric [`FilterValue`] wire tags (`read/filter/filter_value.rs`, numeric
/// serde): tag 0 is the bare unsigned `0` scalar; tags 1..=16 are one-entry
/// unsigned-keyed maps.
const MAX_FILTER_VALUE_TAG: u64 = 16;

/// Walk one numeric `FilterValue` envelope at the cursor (shared depth
/// ledger semantics like [`skip_value_at_depth`]: `parent_depth` is the
/// level of the owner; the envelope map itself occupies level
/// `parent_depth + 1`).
///
/// The envelope must be either the bare unsigned `0` (tag 0, `Null`) or a
/// ONE-entry map whose unsigned key is a known FilterValue tag (0 < tag <=
/// [`MAX_FILTER_VALUE_TAG`]). Only the shapes that can nest FilterValues
/// themselves are descended into: tag 6 (`Array`) recurses element-wise,
/// tag 12 (`Param`) requires the exact `{0: unsigned slot}` payload map, and
/// tag 16 (`Reactive`) requires the exact `{0: unsigned event field}` payload
/// map with the member index in `0..=3`; every other payload is structurally
/// skipped under the shared depth
/// ledger. The typed strict decoder remains the authority for the payload
/// grammar it owns (FieldTarget, RefStep, FnCall, FilterExpr, Cond, DVal).
pub(crate) fn walk_filter_value(
    cursor: &mut RawCursor<'_>,
    parent_depth: usize,
) -> Result<(), RawCursorError> {
    let marker = cursor.peek_marker()?;
    if marker == 0x00 {
        cursor.take(1)?;
        return Ok(());
    }
    if !is_map_marker(marker) {
        return Err(RawCursorError::Malformed);
    }
    let level = enter_level(parent_depth)?;
    let entries = match read_frame(cursor)? {
        Frame::Map(entries) => entries,
        _ => return Err(RawCursorError::Malformed),
    };
    if entries != 1 {
        return Err(RawCursorError::Malformed);
    }
    let tag = read_unsigned_id(cursor)?;
    if tag == 0 || tag > MAX_FILTER_VALUE_TAG {
        return Err(RawCursorError::Malformed);
    }
    walk_filter_value_payload(cursor, level, tag)
}

/// Walk the payload of one known FilterValue tag; `level` is the level the
/// envelope map occupies (payload containers start at `level + 1`).
fn walk_filter_value_payload(
    cursor: &mut RawCursor<'_>,
    level: usize,
    tag: u64,
) -> Result<(), RawCursorError> {
    if tag == 6 {
        // Array: the only FilterValue shape whose payload is a sequence of
        // FilterValues; recurse element-wise.
        let array_level = enter_level(level)?;
        let elements = match read_frame(cursor)? {
            Frame::Array(elements) => elements,
            _ => return Err(RawCursorError::Malformed),
        };
        for _ in 0..elements {
            walk_filter_value(cursor, array_level)?;
        }
        return Ok(());
    }
    if tag == 12 {
        // Param: payload is exactly the one-entry map {0: unsigned slot}.
        match read_frame(cursor)? {
            Frame::Map(1) => {}
            _ => return Err(RawCursorError::Malformed),
        }
        if read_unsigned_id(cursor)? != 0 {
            return Err(RawCursorError::Malformed);
        }
        read_unsigned_id(cursor)?;
        return Ok(());
    }
    if tag == 16 {
        // Reactive: payload is exactly the one-entry map {0: unsigned event
        // field}, the built-in member selector index in 0..=3
        // (`ReactiveEventField::from_index`).
        match read_frame(cursor)? {
            Frame::Map(1) => {}
            _ => return Err(RawCursorError::Malformed),
        }
        if read_unsigned_id(cursor)? != 0 {
            return Err(RawCursorError::Malformed);
        }
        if read_unsigned_id(cursor)? > 3 {
            return Err(RawCursorError::Malformed);
        }
        return Ok(());
    }
    // Every other payload is structurally skipped at the envelope's level.
    skip_value_at_depth(cursor, level)
}

/// Enter one more container level, enforcing [`MAX_RAW_WIRE_DEPTH`].
fn enter_level(parent_depth: usize) -> Result<usize, RawCursorError> {
    let level = parent_depth
        .checked_add(1)
        .ok_or(RawCursorError::DepthExceeded)?;
    if level > MAX_RAW_WIRE_DEPTH {
        return Err(RawCursorError::DepthExceeded);
    }
    Ok(level)
}

/// Walk one EXT+1 executable operand at the cursor: the header must be
/// ext8/16/32 (fixext widths cannot carry a map-form FilterValue envelope),
/// the ext-type byte must be exactly `+1`, and the payload must be exactly
/// one numeric executable `FilterValue` (top-level tag 8..=12; `$ref` tag 7
/// is legal only in an admitted nested context). The payload must be fully
/// consumed by the operand walk (no trailing bytes). The embedded payload
/// bytes are bounded by the declared ext length and are walked on a
/// sub-cursor over that fixed slice; the depth ledger is inherited: the
/// operand's containers ledger from the caller's `parent_depth` under the
/// shared [`MAX_RAW_WIRE_DEPTH`] bound, not from a fresh local zero.
fn walk_ext_operand(cursor: &mut RawCursor<'_>, parent_depth: usize) -> Result<(), RawCursorError> {
    let marker = cursor.peek_marker()?;
    cursor.take(1)?;
    let len = match marker {
        0xc7 => usize::from(cursor.take(1)?[0]),
        0xc8 => usize::from(u16::from_be_bytes(
            cursor.take(2)?.try_into().expect("2-byte take"),
        )),
        0xc9 => declared_len32(cursor)?,
        _ => return Err(RawCursorError::Malformed),
    };
    let type_byte = cursor.take(1)?[0];
    if type_byte != 1 {
        return Err(RawCursorError::Malformed);
    }
    let payload = cursor.take(len)?;
    let mut sub = RawCursor::new(payload);
    walk_executable_filter_value(&mut sub, parent_depth)?;
    if sub.pos != len {
        // Trailing bytes inside the declared operand payload.
        return Err(RawCursorError::Malformed);
    }
    Ok(())
}

/// Walk one top-level numeric executable `FilterValue`: a one-entry map
/// envelope whose tag is one of the executable operand tags 8..=12
/// (`$query`/`$fn`/`$expr`/`$cond`/`$param`); the literal `$ref` tag 7 is
/// NOT admitted at the top level of an EXT+1 operand. `parent_depth` is the
/// owning parent level; the envelope map occupies `parent_depth + 1`.
fn walk_executable_filter_value(
    cursor: &mut RawCursor<'_>,
    parent_depth: usize,
) -> Result<(), RawCursorError> {
    if !is_map_marker(cursor.peek_marker()?) {
        return Err(RawCursorError::Malformed);
    }
    let level = enter_level(parent_depth)?;
    match read_frame(cursor)? {
        Frame::Map(1) => {}
        _ => return Err(RawCursorError::Malformed),
    }
    let tag = read_unsigned_id(cursor)?;
    if !(8..=12).contains(&tag) {
        return Err(RawCursorError::Malformed);
    }
    walk_filter_value_payload(cursor, level, tag)
}

/// Read one storage/template value frame at a VALUE position of the template
/// walk: non-ext markers classify as usual, fixext markers are rejected, and
/// an ext8/16/32 marker is accepted ONLY as a legal EXT+1 executable operand
/// ([`walk_ext_operand`], which consumes the whole ext value). `parent_depth`
/// is the level of the owner of the value being read, so nested EXT payload
/// containers ledger from that shared base instead of restarting at 0.
fn read_template_storage_frame(
    cursor: &mut RawCursor<'_>,
    parent_depth: usize,
) -> Result<Frame, RawCursorError> {
    match cursor.peek_marker()? {
        0xc7..=0xc9 => {
            walk_ext_operand(cursor, parent_depth)?;
            Ok(Frame::Scalar)
        }
        0xd4..=0xd8 => Err(RawCursorError::Malformed),
        _ => read_frame(cursor),
    }
}

/// Walk one template storage value: the strict [`walk_storage_value`]
/// semantics (canonical BIN `K(F)` map keys, per-map duplicate rejection,
/// depth bound, trailing-byte rejection) with exactly ONE extension: an
/// ext8/16/32 value at any value position (root, map value, array element)
/// is admitted when and only when it is a legal EXT+1 executable operand
/// per `field-id-wire.md` §9 — ext-type byte `+1`, payload exactly one
/// numeric executable `FilterValue` (top-level tags 8..=12). No generic EXT
/// form is allowed: fixext widths, other ext-type bytes, malformed operand
/// envelopes, unknown tags at the operand top, trailing operand bytes and
/// illegal nested shapes are all [`RawCursorError::Malformed`].
pub(crate) fn walk_template_storage_value(body: &[u8]) -> Result<(), RawCursorError> {
    let mut cursor = RawCursor::new(body);
    let first = read_template_storage_frame(&mut cursor, 0)?;
    let mut stack: Vec<StorageFrame> = Vec::new();
    push_storage_frame(&mut stack, first)?;
    loop {
        let Some(frame) = stack.last_mut() else {
            return if cursor.pos == body.len() {
                Ok(())
            } else {
                Err(RawCursorError::Malformed)
            };
        };
        if frame.remaining == 0 {
            stack.pop();
            continue;
        }
        if let (Some(seen), true) = (frame.seen.as_mut(), frame.remaining % 2 == 0) {
            let field_id = read_storage_key(&mut cursor)?;
            if seen.contains(&field_id) {
                return Err(RawCursorError::Malformed);
            }
            seen.push(field_id);
            frame.remaining -= 1;
            continue;
        }
        frame.remaining -= 1;
        let next = read_template_storage_frame(&mut cursor, stack.len())?;
        push_storage_frame(&mut stack, next)?;
    }
}

/// Structurally walk a raw MessagePack body without decoding its values.
///
/// - The root container counts as depth level 1; the 257th nested container
///   is rejected with [`RawCursorError::DepthExceeded`]. Scalars never add
///   depth.
/// - Traversal is bounded by the body length (the cursor can never read past
///   it) and the stack is bounded by [`MAX_RAW_WIRE_DEPTH`] entries; there is
///   no attacker-controlled recursion or allocation.
/// - Trailing bytes after the root value, and any malformed marker (including
///   `0xc1`), are rejected with [`RawCursorError::Malformed`].
/// - Payload bytes of strings, bins, and ext values are skipped by declared
///   length without allocation or interpretation.
pub fn walk_raw_body(body: &[u8]) -> Result<(), RawCursorError> {
    let mut cursor = RawCursor::new(body);
    skip_value(&mut cursor)?;
    if cursor.pos != body.len() {
        return Err(RawCursorError::Malformed);
    }
    Ok(())
}

/// Read an unsigned integer identifier at the cursor.
///
/// Accepts only positive fixint (`0x00..=0x7f`) and uint8/16/32/64
/// (`0xcc..=0xcf`); any other marker — including negative fixint and the int
/// family — is [`RawCursorError::Malformed`], as is a truncated width payload.
pub(super) fn read_unsigned_id(cursor: &mut RawCursor<'_>) -> Result<u64, RawCursorError> {
    let marker = cursor.peek_marker()?;
    match marker {
        0x00..=0x7f => {
            cursor.take(1)?;
            Ok(u64::from(marker))
        }
        0xcc => {
            cursor.take(1)?;
            cursor.take_uint(1)
        }
        0xcd => {
            cursor.take(1)?;
            cursor.take_uint(2)
        }
        0xce => {
            cursor.take(1)?;
            cursor.take_uint(4)
        }
        0xcf => {
            cursor.take(1)?;
            cursor.take_uint(8)
        }
        _ => Err(RawCursorError::Malformed),
    }
}
