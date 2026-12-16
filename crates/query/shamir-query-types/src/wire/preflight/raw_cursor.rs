//! Raw cursor and depth walker over MessagePack bytes (brief #217, item 2):
//! structurally walks a raw body without decoding or allocating payload —
//! string/bin/ext payloads are skipped by declared length. All offsets and
//! lengths use checked arithmetic; a declared length running past the frame
//! is a typed [`RawCursorError::Truncated`] *before* any slicing.
//!
//! Traversal is iterative (explicit stack, no recursion), bounded by
//! [`MAX_RAW_WIRE_DEPTH`] — a physical MessagePack container bound (root =
//! level 1) deliberately **not** the logical [`MAX_FILTER_DEPTH`] = 64 — and
//! by the body length itself; there is no attacker-controlled recursion or
//! allocation beyond the fixed-capacity traversal stack.
use crate::read::filter::MAX_FILTER_DEPTH;

/// Physical MessagePack container depth bound for raw wire walking: the root
/// container counts as level 1; the level-`MAX_RAW_WIRE_DEPTH+1` container is
/// rejected with [`RawCursorError::DepthExceeded`]. Deliberately **NOT** the
/// logical [`MAX_FILTER_DEPTH`] = 64, which bounds filter-tree nesting.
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
                "messagepack nesting exceeds the depth bound ({MAX_RAW_WIRE_DEPTH})"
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

    /// Checked take of `n` bytes at the cursor, advancing it: the only
    /// slicing site in the module, bounds-checked before any slice so an
    /// over-long declared length yields [`RawCursorError::Truncated`].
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
/// Scalars (including str/bin/ext payloads) are consumed entirely; container
/// headers carry their declared child count, with child availability checked
/// incrementally at each visited slot (see the numeric walker's note on
/// conservative minimum-bytes estimates preempting caller decisions).
pub(super) fn read_frame(cursor: &mut RawCursor<'_>) -> Result<Frame, RawCursorError> {
    let marker = cursor.peek_marker()?;
    cursor.take(1)?;

    match marker {
        // positive/negative fixint; nil, false, true (0xc1 unused)
        0x00..=0x7f | 0xe0..=0xff | 0xc0 | 0xc2..=0xc3 => Ok(Frame::Scalar),
        // float 32 / float 64
        0xca | 0xcb => {
            cursor.take(if marker == 0xca { 4 } else { 8 })?;
            Ok(Frame::Scalar)
        }
        // uint 8/16/32/64 and int 8/16/32/64: payload width = 1 << (m & 3)
        0xcc..=0xcf | 0xd0..=0xd3 => {
            cursor.take(1 << (marker & 3))?;
            Ok(Frame::Scalar)
        }
        // fixstr: length in low five bits
        0xa0..=0xbf => {
            cursor.take(usize::from(marker & 0x1f))?;
            Ok(Frame::Scalar)
        }
        // str 8/16/32 and bin 8/16/32: length header of width 1/2/4 bytes
        0xd9 | 0xda | 0xdb | 0xc4 | 0xc5 | 0xc6 => {
            let len = take_len_width(cursor, if marker == 0xd9 || marker == 0xc4 {
                1
            } else if marker == 0xda || marker == 0xc5 {
                2
            } else {
                4
            })?;
            cursor.take(len)?;
            Ok(Frame::Scalar)
        }
        // ext 8/16/32 and fixext 1/2/4/8/16: the declared length N counts
        // DATA bytes only; the ext-type byte is a separate byte that follows
        // (for ext8/16/32 it sits between the length header and the payload),
        // so ext8/16/32 consume N + 1 bytes past the length header. The type
        // byte and payload are never interpreted.
        0xc7 | 0xc8 | 0xc9 | 0xd4..=0xd8 => {
            let len = if marker >= 0xd4 {
                // fixext d4..d8: fixed payload lengths 1/2/4/8/16.
                usize::from(1u8 << (marker - 0xd4))
            } else {
                take_len_width(cursor, if marker == 0xc7 {
                    1
                } else if marker == 0xc8 {
                    2
                } else {
                    4
                })?
            };
            cursor.take(len.checked_add(1).ok_or(RawCursorError::Truncated)?)?;
            Ok(Frame::Scalar)
        }
        // fixarray: count in low four bits
        0x90..=0x9f => Ok(Frame::Array(usize::from(marker & 0x0f))),
        // array 16 / 32
        0xdc => Ok(Frame::Array(usize::from(u16::from_be_bytes(
            cursor.take(2)?.try_into().expect("2-byte take"),
        )))),
        0xdd => Ok(Frame::Array(declared_len32(cursor)?)),
        // fixmap: entry count in low four bits
        0x80..=0x8f => Ok(Frame::Map(usize::from(marker & 0x0f))),
        // map 16 / 32
        0xde => Ok(Frame::Map(usize::from(u16::from_be_bytes(
            cursor.take(2)?.try_into().expect("2-byte take"),
        )))),
        0xdf => Ok(Frame::Map(declared_len32(cursor)?)),
        // 0xc1 is "never used" in MessagePack; everything else is unknown here.
        _ => Err(RawCursorError::Malformed),
    }
}

/// Read a length header of `width` bytes (1/2/4) as `usize`.
fn take_len_width(cursor: &mut RawCursor<'_>, width: usize) -> Result<usize, RawCursorError> {
    Ok(match width {
        1 => usize::from(cursor.take(1)?[0]),
        2 => usize::from(u16::from_be_bytes(
            cursor.take(2)?.try_into().expect("2-byte take"),
        )),
        _ => declared_len32(cursor)?,
    })
}

/// Read a 32-bit declared length as `usize` (saturating on narrow `usize`;
/// saturation fails as [`RawCursorError::Truncated`] on the first missing child).
fn declared_len32(cursor: &mut RawCursor<'_>) -> Result<usize, RawCursorError> {
    let raw = u32::from_be_bytes(cursor.take(4)?.try_into().expect("4-byte take"));
    Ok(usize::try_from(raw).unwrap_or(usize::MAX))
}

/// Skip one complete arbitrary MessagePack value iteratively (no recursion)
/// as the root of its own subtree at depth level 1 — e.g. to step over a
/// parameter value without decoding it.
pub(super) fn skip_value(cursor: &mut RawCursor<'_>) -> Result<(), RawCursorError> {
    skip_value_at_depth(cursor, 0)
}

/// Skip one complete arbitrary MessagePack value iteratively (no recursion)
/// against a caller-supplied base depth: `parent_depth` is the level of the
/// owning schema container, the first inner container occupies
/// `parent_depth + 1`, and containers past [`MAX_RAW_WIRE_DEPTH`] yield
/// [`RawCursorError::DepthExceeded`]. Scalars never add depth, so skips
/// share one physical depth ledger with the schema walk.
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
/// against the shared depth ledger (`parent_depth + stack.len() + 1`);
/// scalars take no level and are never checked.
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
/// rejecting duplicate decoded field ids within the same map; scalars and
/// arrays are permitted at the root, trailing bytes and over-deep nesting
/// are rejected.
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

/// Push a storage container onto the walk stack with the same depth ledger
/// as [`push_frame`] at base depth 0 (the root value is level 1).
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

/// Walk one numeric `FilterValue` envelope at the cursor with a fresh
/// logical filter-depth budget (numeric caps walk entry).
pub(crate) fn walk_filter_value(
    cursor: &mut RawCursor<'_>,
    parent_depth: usize,
) -> Result<(), RawCursorError> {
    walk_filter_value_fd(cursor, parent_depth, 0)
}

/// Walk one numeric `FilterValue` envelope at the cursor (shared depth
/// ledger semantics like [`skip_value_at_depth`]: `parent_depth` is the
/// level of the owner; the envelope map itself occupies level
/// `parent_depth + 1`). `fdepth` is the number of enclosing `Filter` nodes
/// already descended, capped by [`MAX_FILTER_DEPTH`]. The envelope must be
/// the bare unsigned `0` (tag 0, `Null`) or a ONE-entry map keyed by a
/// known FilterValue tag (`0 < tag <=` [`MAX_FILTER_VALUE_TAG`]): tag 6
/// recurses element-wise, tags 8–11 enforce their exact payload grammars,
/// tag 12/16 their exact payload maps (tag 16 index `0..=3`), and tags
/// 13–15 are structurally skipped — the typed strict decoder owns their
/// payload grammar.
fn walk_filter_value_fd(
    cursor: &mut RawCursor<'_>,
    parent_depth: usize,
    fdepth: usize,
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
    walk_filter_value_payload(cursor, level, tag, fdepth)
}

/// Walk the payload of one known FilterValue tag; `level` is the level the
/// envelope map occupies (payload containers start at `level + 1`) and
/// `fdepth` is the inherited logical `Filter` nesting count.
fn walk_filter_value_payload(
    cursor: &mut RawCursor<'_>,
    level: usize,
    tag: u64,
    fdepth: usize,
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
            walk_filter_value_fd(cursor, array_level, fdepth)?;
        }
        return Ok(());
    }
    if tag == 8 {
        // QueryRef: payload is exactly one RefStep map {0: op slot,
        // 1: step sequence} with strict unsigned navigation steps.
        return walk_ref_step(cursor, level);
    }
    if tag == 9 {
        // FnCall: simple string form or exact {0: name, 1?: args} map.
        return walk_fn_call(cursor, level, fdepth);
    }
    if tag == 10 {
        // Expr: payload is exactly one FilterExpr {0: op index, 1: args}.
        return walk_filter_expr(cursor, level, fdepth);
    }
    if tag == 11 {
        // Cond: payload is exactly one Cond {0: Filter, 1: then, 2: else}.
        return walk_cond(cursor, level, fdepth);
    }
    if tag == 12 {
        // Param: payload is exactly the one-entry map {0: unsigned slot}.
        let inner = enter_level(level)?;
        match read_frame(cursor)? {
            Frame::Map(1) => {}
            _ => return Err(RawCursorError::Malformed),
        }
        if read_unsigned_id(cursor)? != 0 {
            return Err(RawCursorError::Malformed);
        }
        read_unsigned_id(cursor)?;
        let _ = inner;
        return Ok(());
    }
    if tag == 16 {
        // Reactive: payload is exactly the one-entry map {0: unsigned event
        // field}, the built-in member selector index in 0..=3
        // (`ReactiveEventField::from_index`).
        let inner = enter_level(level)?;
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
        let _ = inner;
        return Ok(());
    }
    // Tags 13–15 carry no Filter/FilterValue recursion and are structurally
    // skipped at the envelope's level.
    skip_value_at_depth(cursor, level)
}

// ── Strict payload grammars for executable FilterValue tags 8–11 ──────────
//
// Exact structural wire shapes of RefStep, FnCall, FilterExpr and Cond:
// exact key sets (duplicates/unknown rejected), unsigned-only integers,
// recursion into every nested Filter/FilterValue; strings are content-
// opaque (the typed strict decoder owns string validity). Bounds are the
// shared [`MAX_RAW_WIRE_DEPTH`] ledger plus [`MAX_FILTER_DEPTH`] for
// `Filter` nodes.

/// Consume any MessagePack string (payload skipped, content opaque).
fn skip_str(cursor: &mut RawCursor<'_>) -> Result<(), RawCursorError> {
    if !matches!(cursor.peek_marker()?, 0xa0..=0xbf | 0xd9..=0xdb) {
        return Err(RawCursorError::Malformed);
    }
    read_frame(cursor)?;
    Ok(())
}

/// Consume a float32 element: float32/float64 markers only.
fn skip_f32(cursor: &mut RawCursor<'_>) -> Result<(), RawCursorError> {
    if !matches!(cursor.peek_marker()?, 0xca | 0xcb) {
        return Err(RawCursorError::Malformed);
    }
    read_frame(cursor)?;
    Ok(())
}

/// Walk a nonempty array of unsigned ids (the bare `IdPath` wire form).
fn walk_id_path(cursor: &mut RawCursor<'_>, level: usize) -> Result<(), RawCursorError> {
    let inner = enter_level(level)?;
    let count = match read_frame(cursor)? {
        Frame::Array(count) if count > 0 => count,
        _ => return Err(RawCursorError::Malformed),
    };
    for _ in 0..count {
        read_unsigned_id(cursor)?;
    }
    let _ = inner;
    Ok(())
}

/// Walk one `FieldTarget`: bare nonempty id-path array, `{0: output slot}`
/// or `{1: unit}` (record identity), exact one-entry maps only.
fn walk_field_target(cursor: &mut RawCursor<'_>, level: usize) -> Result<(), RawCursorError> {
    if !is_map_marker(cursor.peek_marker()?) {
        return walk_id_path(cursor, level);
    }
    let inner = enter_level(level)?;
    match read_frame(cursor)? {
        Frame::Map(1) => {}
        _ => return Err(RawCursorError::Malformed),
    }
    match read_unsigned_id(cursor)? {
        0 => {
            read_unsigned_id(cursor)?;
        }
        1 => {
            if cursor.peek_marker()? != 0xc0 {
                return Err(RawCursorError::Malformed);
            }
            read_frame(cursor)?;
        }
        _ => return Err(RawCursorError::Malformed),
    }
    let _ = inner;
    Ok(())
}

/// Iterate the strictly-indexed fields of a numeric struct payload: a map
/// with at most `total` entries, every key an unsigned declaration index
/// `< total`, no duplicate and no unknown key (omitted keys are the caller's
/// concern).
fn walk_struct_fields(
    cursor: &mut RawCursor<'_>,
    level: usize,
    total: u64,
    mut visit: impl FnMut(&mut RawCursor<'_>, usize, u64) -> Result<(), RawCursorError>,
) -> Result<(), RawCursorError> {
    let inner = enter_level(level)?;
    let entries = match read_frame(cursor)? {
        Frame::Map(entries) if u64::try_from(entries).map_or(false, |n| n <= total) => entries,
        _ => return Err(RawCursorError::Malformed),
    };
    let mut seen = 0u64;
    for _ in 0..entries {
        let key = read_unsigned_id(cursor)?;
        if key >= total || seen & (1 << key) != 0 {
            return Err(RawCursorError::Malformed);
        }
        seen |= 1 << key;
        visit(cursor, inner, key)?;
    }
    Ok(())
}

/// Walk an array of `FilterValue` envelopes at `level`.
fn walk_filter_value_array(
    cursor: &mut RawCursor<'_>,
    level: usize,
    fdepth: usize,
) -> Result<(), RawCursorError> {
    let inner = enter_level(level)?;
    let count = match read_frame(cursor)? {
        Frame::Array(count) => count,
        _ => return Err(RawCursorError::Malformed),
    };
    for _ in 0..count {
        walk_filter_value_fd(cursor, inner, fdepth)?;
    }
    Ok(())
}

/// Walk one strict batch `NavStep`: bare unsigned 2/3/5 (All/Count/Identity)
/// or exact one-entry map `{0: nonempty IdPath}`, `{1: unsigned index}`
/// (signed `IndexFromEnd` rejected in both directions), `{4: unsigned
/// output slot}` or `{6: unsigned nested result slot}`.
fn walk_nav_step(cursor: &mut RawCursor<'_>, level: usize) -> Result<(), RawCursorError> {
    if !is_map_marker(cursor.peek_marker()?) {
        return match read_unsigned_id(cursor)? {
            2 | 3 | 5 => Ok(()),
            _ => Err(RawCursorError::Malformed),
        };
    }
    let inner = enter_level(level)?;
    match read_frame(cursor)? {
        Frame::Map(1) => {}
        _ => return Err(RawCursorError::Malformed),
    }
    match read_unsigned_id(cursor)? {
        0 => walk_id_path(cursor, inner)?,
        1 | 4 | 6 => {
            read_unsigned_id(cursor)?;
        }
        _ => return Err(RawCursorError::Malformed),
    }
    let _ = inner;
    Ok(())
}

/// Walk one `RefStep`: exact two-field map `{0: unsigned op slot,
/// 1: [strict NavStep, ...]}`; both fields required.
fn walk_ref_step(cursor: &mut RawCursor<'_>, level: usize) -> Result<(), RawCursorError> {
    let mut saw_steps = false;
    walk_struct_fields(cursor, level, 2, |cursor, inner, key| {
        if key == 0 {
            read_unsigned_id(cursor)?;
        } else {
            saw_steps = true;
            let arr = enter_level(inner)?;
            let count = match read_frame(cursor)? {
                Frame::Array(count) => count,
                _ => return Err(RawCursorError::Malformed),
            };
            for _ in 0..count {
                walk_nav_step(cursor, arr)?;
            }
        }
        Ok(())
    })?;
    if !saw_steps {
        return Err(RawCursorError::Malformed);
    }
    Ok(())
}

/// Walk one `FnCall`: the simple form is any string; the complex form is the
/// exact map `{0: name string, 1?: [FilterValue, ...]}` (`args` is omitted
/// on the wire when empty).
fn walk_fn_call(cursor: &mut RawCursor<'_>, level: usize, fdepth: usize) -> Result<(), RawCursorError> {
    if !is_map_marker(cursor.peek_marker()?) {
        return skip_str(cursor);
    }
    walk_struct_fields(cursor, level, 2, |cursor, inner, key| match key {
        0 => skip_str(cursor),
        1 => walk_filter_value_array(cursor, inner, fdepth),
        _ => Err(RawCursorError::Malformed),
    })
}

/// Walk one `FilterExpr`: exact map `{0: unit-op index 0..=19, 1: args}`.
fn walk_filter_expr(cursor: &mut RawCursor<'_>, level: usize, fdepth: usize) -> Result<(), RawCursorError> {
    walk_struct_fields(cursor, level, 2, |cursor, inner, key| match key {
        0 => match read_unsigned_id(cursor)? {
            0..=19 => Ok(()),
            _ => Err(RawCursorError::Malformed),
        },
        1 => walk_filter_value_array(cursor, inner, fdepth),
        _ => Err(RawCursorError::Malformed),
    })
}

/// Walk one `Cond`: exact map `{0: Filter, 1: then FilterValue,
/// 2: else FilterValue}`; the condition Filter charges one logical depth.
fn walk_cond(cursor: &mut RawCursor<'_>, level: usize, fdepth: usize) -> Result<(), RawCursorError> {
    walk_struct_fields(cursor, level, 3, |cursor, inner, key| match key {
        0 => walk_filter(cursor, inner, fdepth + 1),
        1 | 2 => walk_filter_value_fd(cursor, inner, fdepth),
        _ => Err(RawCursorError::Malformed),
    })
}

/// Walk one `Filter` tree node at `fdepth` logical nesting (1-based):
/// externally tagged one-entry map keyed by the variant's declaration index
/// in `read/filter/filter_enum/filter_type.rs` (Eq=0 … Computed=26), value
/// the variant's struct payload keyed by field declaration index, with
/// omittable `skip_serializing_if` Option fields.
fn walk_filter(cursor: &mut RawCursor<'_>, level: usize, fdepth: usize) -> Result<(), RawCursorError> {
    if fdepth > MAX_FILTER_DEPTH {
        return Err(RawCursorError::DepthExceeded);
    }
    let inner = enter_level(level)?;
    match read_frame(cursor)? {
        Frame::Map(1) => {}
        _ => return Err(RawCursorError::Malformed),
    }
    let variant = read_unsigned_id(cursor)?;
    // Comparison / FieldEq: {0: Target, 1: FilterValue}.
    let mut cmp = |cursor: &mut RawCursor<'_>, inner: usize, key: u64| match key {
        0 => walk_field_target(cursor, inner),
        1 => walk_filter_value_fd(cursor, inner, fdepth),
        _ => Err(RawCursorError::Malformed),
    };
    // Like/ILike/Regex: {0: Target, 1: pattern string}.
    let mut pattern = |cursor: &mut RawCursor<'_>, inner: usize, key: u64| match key {
        0 => walk_field_target(cursor, inner),
        1 => skip_str(cursor),
        _ => Err(RawCursorError::Malformed),
    };
    // In/NotIn/ContainsAny/ContainsAll: {0: Target, 1: [FilterValue]}.
    let mut set = |cursor: &mut RawCursor<'_>, inner: usize, key: u64| match key {
        0 => walk_field_target(cursor, inner),
        1 => walk_filter_value_array(cursor, inner, fdepth),
        _ => Err(RawCursorError::Malformed),
    };
    // IsNull/IsNotNull/Exists/NotExists: {0: Target}.
    let mut presence = |cursor: &mut RawCursor<'_>, inner: usize, key: u64| match key {
        0 => walk_field_target(cursor, inner),
        _ => Err(RawCursorError::Malformed),
    };
    match variant {
        0..=5 | 22 => walk_struct_fields(cursor, inner, 2, cmp),
        6..=8 => walk_struct_fields(cursor, inner, 2, pattern),
        9 | 10 | 17 | 18 => walk_struct_fields(cursor, inner, 1, presence),
        11 | 12 | 14 | 15 => walk_struct_fields(cursor, inner, 2, set),
        13 => walk_struct_fields(cursor, inner, 2, cmp),
        // Between: {0: Target, 1: from, 2: to}.
        16 => walk_struct_fields(cursor, inner, 3, |cursor, inner, key| match key {
            0 => walk_field_target(cursor, inner),
            1 | 2 => walk_filter_value_fd(cursor, inner, fdepth),
            _ => Err(RawCursorError::Malformed),
        }),
        // And/Or: {0: [Filter, ...]}; Not: {0: Filter}.
        19 | 20 => walk_struct_fields(cursor, inner, 1, |cursor, inner, key| {
            if key != 0 {
                return Err(RawCursorError::Malformed);
            }
            let arr = enter_level(inner)?;
            let count = match read_frame(cursor)? {
                Frame::Array(count) => count,
                _ => return Err(RawCursorError::Malformed),
            };
            for _ in 0..count {
                walk_filter(cursor, arr, fdepth + 1)?;
            }
            Ok(())
        }),
        21 => walk_struct_fields(cursor, inner, 1, |cursor, inner, key| {
            if key != 0 {
                return Err(RawCursorError::Malformed);
            }
            walk_filter(cursor, inner, fdepth + 1)
        }),
        // ValueCompare: {0: left, 1: cmp op index 0..=5, 2: right}.
        23 => walk_struct_fields(cursor, inner, 3, |cursor, inner, key| match key {
            0 | 2 => walk_filter_value_fd(cursor, inner, fdepth),
            1 => match read_unsigned_id(cursor)? {
                0..=5 => Ok(()),
                _ => Err(RawCursorError::Malformed),
            },
            _ => Err(RawCursorError::Malformed),
        }),
        // Fts: {0: Target, 1: query str, 2: mode str (serde default, always
        // present), 3?: limit u32}.
        24 => walk_struct_fields(cursor, inner, 4, |cursor, inner, key| match key {
            0 => walk_field_target(cursor, inner),
            1 | 2 => skip_str(cursor),
            3 => {
                read_unsigned_id(cursor)?;
                Ok(())
            }
            _ => Err(RawCursorError::Malformed),
        }),
        // VectorSimilarity: {0: Target, 1: [f32], 2: k u32, 3?: ef_search,
        // 4?: oversample f32} — the V1.1 Option fields may be omitted.
        25 => walk_struct_fields(cursor, inner, 5, |cursor, inner, key| match key {
            0 => walk_field_target(cursor, inner),
            1 => {
                let arr = enter_level(inner)?;
                let count = match read_frame(cursor)? {
                    Frame::Array(count) => count,
                    _ => return Err(RawCursorError::Malformed),
                };
                for _ in 0..count {
                    skip_f32(cursor)?;
                }
                Ok(())
            }
            2 | 3 => {
                read_unsigned_id(cursor)?;
                Ok(())
            }
            4 => skip_f32(cursor),
            _ => Err(RawCursorError::Malformed),
        }),
        // Computed: {0: expr_op str, 1: Target, 2?: expr_args (omittable),
        // 3: cmp str, 4: value}.
        26 => walk_struct_fields(cursor, inner, 5, |cursor, inner, key| match key {
            0 | 3 => skip_str(cursor),
            1 => walk_field_target(cursor, inner),
            2 => walk_filter_value_array(cursor, inner, fdepth),
            4 => walk_filter_value_fd(cursor, inner, fdepth),
            _ => Err(RawCursorError::Malformed),
        }),
        _ => Err(RawCursorError::Malformed),
    }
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

/// Walk one EXT+1 executable operand at the cursor: the header may be ext
/// 8/16/32 or any fixext width (d4–d8, payload lengths 1/2/4/8/16 — the
/// encoder's MessagePack EXT serializer picks the smallest header that
/// fits), the ext-type byte must be exactly `+1`, and the payload must be
/// exactly one numeric executable `FilterValue` (top-level tag 8..=12;
/// `$ref` tag 7 is legal only in an admitted nested context), parsed via a
/// `$ref` tag 7 is legal only in an admitted nested context), parsed via a
/// subcursor that must consume the payload exactly; container levels ledger
/// from the shared `parent_depth`.
fn walk_ext_operand(
    cursor: &mut RawCursor<'_>,
    parent_depth: usize,
) -> Result<(), RawCursorError> {
    let marker = cursor.peek_marker()?;
    cursor.take(1)?;
    let len = match marker {
        0xc7 => usize::from(cursor.take(1)?[0]),
        0xc8 => usize::from(u16::from_be_bytes(
            cursor.take(2)?.try_into().expect("2-byte take"),
        )),
        0xc9 => declared_len32(cursor)?,
        // fixext d4..d8: payload lengths 1/2/4/8/16 (type byte follows).
        0xd4..=0xd8 => usize::from(1u8 << (marker - 0xd4)),
        _ => return Err(RawCursorError::Malformed),
    };
    let type_byte = cursor.take(1)?[0];
    if type_byte != 1 {
        return Err(RawCursorError::Malformed);
    }
    let payload = cursor.take(len)?;
    let mut sub = RawCursor::new(payload);
    walk_executable_filter_value(&mut sub, parent_depth, 0)?;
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
    fdepth: usize,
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
    walk_filter_value_payload(cursor, level, tag, fdepth)
}

/// Read one storage/template value frame at a VALUE position of the template
/// walk: non-ext markers classify as usual, and any ext marker (ext 8/16/32
/// or fixext d4–d8) is accepted ONLY as a legal EXT+1 executable operand
/// ([`walk_ext_operand`], which consumes the whole ext value). `parent_depth`
/// is the level of the owner of the value being read, so nested EXT payload
/// containers ledger from that shared base instead of restarting at 0.
fn read_template_storage_frame(
    cursor: &mut RawCursor<'_>,
    parent_depth: usize,
) -> Result<Frame, RawCursorError> {
    match cursor.peek_marker()? {
        0xc7..=0xc9 | 0xd4..=0xd8 => {
            walk_ext_operand(cursor, parent_depth)?;
            Ok(Frame::Scalar)
        }
        _ => read_frame(cursor),
    }
}

/// Walk one template storage value: strict [`walk_storage_value`] semantics
/// with exactly ONE extension — any ext value (ext8/16/32 or fixext d4–d8)
/// at any value position is admitted when and only when it is a legal EXT+1
/// executable operand per `field-id-wire.md` §9. No generic EXT form:
/// other ext-type bytes, malformed operand envelopes, unknown operand tags,
/// trailing operand bytes and illegal nested shapes are all
/// [`RawCursorError::Malformed`].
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

// ── Strict payload grammars for executable FilterValue tags 8–11 ──────────
//
// Exact structural wire shapes of RefStep, FnCall, FilterExpr and Cond:
// exact key sets (duplicates/unknown rejected), unsigned-only integers,
// recursion into every nested Filter/FilterValue; strings are content-
// opaque (the typed strict decoder owns string validity). Bounds are the
// shared [`MAX_RAW_WIRE_DEPTH`] ledger plus [`MAX_FILTER_DEPTH`] for
// `Filter` nodes.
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
