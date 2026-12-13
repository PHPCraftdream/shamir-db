//! Capture support for the native subscription legs in
//! `numeric/subscription.rs`: the independent named byte oracles, the
//! strict frame reader and the frame asserters. The tests stay in the
//! sibling module; nothing here is visible outside `numeric`.

use crate::common::NAMED_PONG;
use crate::numeric::native_wire::RawNative;

// --- independent named encoders (the byte oracles) ---------------------------
//
// These mirror the historical server shapes struct-for-struct; every length
// marker is produced by the encoder, never counted by hand. `sub` ids and
// seq numbers are always taken from the captured grant/frames.

/// Append the smallest encoding of `v` (the form `rmp` writes for
/// `u64`/`i64` values).
pub(super) fn enc_uint(out: &mut Vec<u8>, v: u64) {
    if v < 0x80 {
        out.push(v as u8);
    } else if v <= u64::from(u8::MAX) {
        out.push(0xcc);
        out.push(v as u8);
    } else if v <= u64::from(u16::MAX) {
        out.push(0xcd);
        out.extend_from_slice(&(v as u16).to_be_bytes());
    } else if v <= u64::from(u32::MAX) {
        out.push(0xce);
        out.extend_from_slice(&(v as u32).to_be_bytes());
    } else {
        out.push(0xcf);
        out.extend_from_slice(&v.to_be_bytes());
    }
}

/// Append one fixstr (≤ 31 bytes) — every string these oracles write.
pub(super) fn enc_str(out: &mut Vec<u8>, s: &str) {
    let bytes = s.as_bytes();
    assert!(bytes.len() <= 31, "oracle strings stay in fixstr range");
    out.push(0xa0 | bytes.len() as u8);
    out.extend_from_slice(bytes);
}

/// The legacy outer push frame (named `PushEnvelope`): map keys in
/// declaration order `push, sub, seq, data?`; the kind is the snake_case
/// string. `data == None` yields the three-entry control frame
/// (Ready/Closed); `Some(&[])` yields the four-entry Event frame whose
/// prefix through the `bin8` length byte is the Event header.
pub(super) fn named_push_frame(kind: &str, sub: u64, seq: u64, data: Option<&[u8]>) -> Vec<u8> {
    let mut out = Vec::new();
    out.push(if data.is_some() { 0x84 } else { 0x83 });
    enc_str(&mut out, "push");
    enc_str(&mut out, kind);
    enc_str(&mut out, "sub");
    enc_uint(&mut out, sub);
    enc_str(&mut out, "seq");
    enc_uint(&mut out, seq);
    if let Some(data) = data {
        enc_str(&mut out, "data");
        assert!(data.len() <= 255, "test data bins stay in bin8 range");
        out.push(0xc4);
        out.push(data.len() as u8);
        out.extend_from_slice(data);
    }
    out
}

/// The legacy flat string-keyed subscribe grant value map:
/// `{subscription_grant: true, sources_count: 1, sub: <id>}` in insertion
/// order (`subscription_grant` is 18 chars → `str8`). This is the SAME
/// byte slice the named and the default-off numeric reply embed at the
/// alias's value slot.
pub(super) fn named_grant_slice(sub: u64) -> Vec<u8> {
    assert!(sub < 0x80, "captured sub id stays in fixint range");
    // TMap insertion order: subscription_grant, sources_count, then the
    // handler inserts `sub`. All strings through enc_str (fixstr up to 31
    // bytes - `subscription_grant` is 18 chars, so 0xb2, NOT str8).
    let mut out = vec![0x83];
    enc_str(&mut out, "subscription_grant");
    out.push(0xc3);
    enc_str(&mut out, "sources_count");
    out.push(0x01);
    enc_str(&mut out, "sub");
    out.push(sub as u8);
    out
}

/// The legacy unsubscribe grant value map: `{unsubscribe_grant: true,
/// sub_id: <id>}` (17 chars → `str8`).
pub(super) fn named_unsubscribe_slice(sub_id: u64) -> Vec<u8> {
    assert!(sub_id < 0x80, "captured sub id stays in fixint range");
    // Runner insertion order: unsubscribe_grant, sub_id (17 chars, fixstr).
    let mut out = vec![0x82];
    enc_str(&mut out, "unsubscribe_grant");
    out.push(0xc3);
    enc_str(&mut out, "sub_id");
    out.push(sub_id as u8);
    out
}

/// The full `{rid, res}` reply envelope for the named Ping control.
pub(super) fn named_ping_envelope(rid: u8) -> Vec<u8> {
    let mut out = vec![0x82];
    enc_str(&mut out, "rid");
    out.push(rid);
    enc_str(&mut out, "res");
    out.push(0xc4);
    out.push(NAMED_PONG.len() as u8);
    out.extend_from_slice(NAMED_PONG);
    out
}

/// The grant byte slice with a PLACEHOLDER id byte, for locating the map
/// in a reply before the id is known: everything except the final `sub`
/// value byte.
pub(super) fn grant_prefix() -> Vec<u8> {
    let mut slice = named_grant_slice(0);
    slice.pop();
    slice
}

/// Number of (possibly overlapping) occurrences of `needle` in `haystack`.
pub(super) fn count_occurrences(haystack: &[u8], needle: &[u8]) -> usize {
    haystack
        .windows(needle.len())
        .filter(|window| *window == needle)
        .count()
}

/// Bounded hex dump for failure diagnostics: at most `max` bytes.
pub(super) fn hex_bounded(bytes: &[u8], max: usize) -> String {
    let shown = bytes.len().min(max);
    let mut out = String::new();
    for (index, byte) in bytes[..shown].iter().enumerate() {
        if index > 0 {
            out.push(' ');
        }
        out.push_str(&format!("{byte:02x}"));
    }
    if bytes.len() > shown {
        out.push_str(&format!(" ... (+{} bytes)", bytes.len() - shown));
    }
    out
}

/// The reply region around the ASCII key `subscription_grant` (the grant
/// the search looks for), or the first 96 bytes of the reply when the key
/// is absent - so a failing byte search names its cause from the log.
pub(super) fn grant_region(res: &[u8]) -> String {
    let key = b"subscription_grant";
    let at = res.windows(key.len()).position(|window| window == key);
    match at {
        Some(at) => {
            let lo = at.saturating_sub(48);
            let hi = (at + key.len() + 48).min(res.len());
            format!("region [{lo}..{hi}]: {}", hex_bounded(&res[lo..hi], 144))
        }
        None => format!("key absent; first 96 bytes: {}", hex_bounded(res, 96)),
    }
}

// --- strict named frame reader (capture support) -----------------------------

/// Minimal positional msgpack reader over a fixed byte slice: enough to
/// classify one mux frame (reply envelope vs named push) and to walk the
/// inner event payload strictly.
struct Cur<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Cur<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        if self.pos + n > self.bytes.len() {
            return Err(format!(
                "cursor overrun at {} of {}",
                self.pos,
                self.bytes.len()
            ));
        }
        let out = &self.bytes[self.pos..self.pos + n];
        self.pos += n;
        Ok(out)
    }

    fn byte(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }

    fn map_arity(&mut self) -> Result<usize, String> {
        let marker = self.byte()?;
        match marker {
            0x80..=0x8f => Ok((marker & 0x0f) as usize),
            0xde => Ok(u16::from_be_bytes(self.take(2)?.try_into().unwrap()) as usize),
            0xdf => Ok(u32::from_be_bytes(self.take(4)?.try_into().unwrap()) as usize),
            other => Err(format!("not a map header: 0x{other:02x}")),
        }
    }

    fn expect_map(&mut self, len: usize) -> Result<(), String> {
        let got = self.map_arity()?;
        assert_eq!(got, len, "map arity");
        Ok(())
    }

    fn read_str(&mut self) -> Result<String, String> {
        let marker = self.byte()?;
        let len = match marker {
            0xa0..=0xbf => (marker & 0x1f) as usize,
            0xd9 => u32::from(self.byte()?) as usize,
            0xda => u16::from_be_bytes(self.take(2)?.try_into().unwrap()) as usize,
            other => return Err(format!("not a string header: 0x{other:02x}")),
        };
        String::from_utf8(self.take(len)?.to_vec())
            .map_err(|e| format!("string payload is not UTF-8: {e}"))
    }

    fn expect_key(&mut self, name: &str) -> Result<(), String> {
        let key = self.read_str()?;
        assert_eq!(key, name, "map key order");
        Ok(())
    }

    fn read_uint(&mut self) -> Result<u64, String> {
        let marker = self.byte()?;
        match marker {
            0x00..=0x7f => Ok(u64::from(marker)),
            0xcc => Ok(u64::from(self.byte()?)),
            0xcd => Ok(u64::from(u16::from_be_bytes(
                self.take(2)?.try_into().unwrap(),
            ))),
            0xce => Ok(u64::from(u32::from_be_bytes(
                self.take(4)?.try_into().unwrap(),
            ))),
            0xcf => Ok(u64::from_be_bytes(self.take(8)?.try_into().unwrap())),
            other => Err(format!("not a uint: 0x{other:02x}")),
        }
    }

    fn read_bin(&mut self) -> Result<Vec<u8>, String> {
        let marker = self.byte()?;
        let len = match marker {
            0xc4 => u32::from(self.byte()?),
            0xc5 => u32::from(u16::from_be_bytes(self.take(2)?.try_into().unwrap())),
            0xc6 => u32::from_be_bytes(self.take(4)?.try_into().unwrap()),
            other => return Err(format!("not a bin header: 0x{other:02x}")),
        };
        Ok(self.take(len as usize)?.to_vec())
    }

    /// Skip one arbitrary msgpack value, keeping the reader total over the
    /// leaf shapes these payloads use.
    fn skip_value(&mut self) -> Result<(), String> {
        let marker = self.byte()?;
        match marker {
            0x00..=0x7f | 0xe0..=0xff | 0xc0 | 0xc2 | 0xc3 => Ok(()),
            0xa0..=0xbf => self.take((marker & 0x1f) as usize).map(|_| ()),
            0xd9 => {
                let len = u32::from(self.byte()?) as usize;
                self.take(len).map(|_| ())
            }
            0xda => {
                let len = u16::from_be_bytes(self.take(2)?.try_into().unwrap()) as usize;
                self.take(len).map(|_| ())
            }
            0xc4 => {
                let len = u32::from(self.byte()?) as usize;
                self.take(len).map(|_| ())
            }
            0xc5 => {
                let len = u16::from_be_bytes(self.take(2)?.try_into().unwrap()) as usize;
                self.take(len).map(|_| ())
            }
            0x80..=0x8f | 0xde => {
                let len = if marker == 0xde {
                    u16::from_be_bytes(self.take(2)?.try_into().unwrap()) as usize
                } else {
                    (marker & 0x0f) as usize
                };
                for _ in 0..len {
                    self.skip_value()?;
                    self.skip_value()?;
                }
                Ok(())
            }
            0x90..=0x9f | 0xdc => {
                let len = if marker == 0xdc {
                    u16::from_be_bytes(self.take(2)?.try_into().unwrap()) as usize
                } else {
                    (marker & 0x0f) as usize
                };
                for _ in 0..len {
                    self.skip_value()?;
                }
                Ok(())
            }
            other => Err(format!("unsupported msgpack byte 0x{other:02x}")),
        }
    }

    fn expect_end(&self) -> Result<(), String> {
        assert_eq!(self.pos, self.bytes.len(), "no trailing frame bytes");
        Ok(())
    }
}

/// One classified mux frame payload: either a `{rid, res}` reply envelope
/// or a named outer push frame.
#[derive(Clone)]
pub(super) enum Frame {
    Reply { rid: u64, res: Vec<u8> },
    Push(NamedPush),
}

/// The strict parse of one named outer push frame (the legacy
/// `PushEnvelope`): keys in declaration order `push, sub, seq`, then
/// exactly one `data` bin for Event, none for the control kinds.
#[derive(Clone)]
pub(super) struct NamedPush {
    pub(super) kind: String,
    pub(super) sub: u64,
    pub(super) seq: u64,
    pub(super) data: Option<Vec<u8>>,
}

/// Classify one raw mux-frame payload strictly: a string-keyed map whose
/// first key is `push` is the named outer frame; a map whose first key is
/// `rid` is the reply envelope. Anything else is a bug in the fixture or
/// the server — refused, never guessed.
fn classify(payload: &[u8]) -> Result<Frame, String> {
    let mut cur = Cur::new(payload);
    let arity = cur.map_arity()?;
    let first = cur.read_str()?;
    match first.as_str() {
        "push" => {
            let kind = cur.read_str()?;
            cur.expect_key("sub")?;
            let sub = cur.read_uint()?;
            cur.expect_key("seq")?;
            let seq = cur.read_uint()?;
            let data = if arity == 4 {
                cur.expect_key("data")?;
                Some(cur.read_bin()?)
            } else {
                assert_eq!(arity, 3, "control push carries exactly three members");
                None
            };
            cur.expect_end()?;
            Ok(Frame::Push(NamedPush {
                kind,
                sub,
                seq,
                data,
            }))
        }
        "rid" => {
            assert_eq!(arity, 2, "reply envelope is a two-entry map");
            let rid = cur.read_uint()?;
            cur.expect_key("res")?;
            let res = cur.read_bin()?;
            cur.expect_end()?;
            Ok(Frame::Reply { rid, res })
        }
        other => Err(format!("unclassifiable frame, first key {other:?}")),
    }
}

/// Frames read ahead of the frame under test (early subscription pushes
/// may legally precede the subscribe ack on the socket — the server
/// releases the activation gate before the ack write). Order is kept.
pub(super) type Stash = Vec<(Vec<u8>, Frame)>;

/// Read the next frame: from the stash first, else from the socket.
pub(super) fn next_frame(
    raw: &mut RawNative,
    stash: &mut Stash,
) -> Result<(Vec<u8>, Frame), String> {
    if let Some(frame) = stash.first().cloned() {
        stash.remove(0);
        return Ok(frame);
    }
    let payload = raw.recv_frame()?;
    let frame = classify(&payload)?;
    Ok((payload, frame))
}

/// Read frames until the reply for request id `rid` arrives; every push
/// frame on the way is stashed in order.
pub(super) fn next_reply(
    raw: &mut RawNative,
    stash: &mut Stash,
    rid: u32,
) -> Result<Vec<u8>, String> {
    loop {
        let (payload, frame) = next_frame(raw, stash)?;
        match frame {
            Frame::Reply { rid: got, res } if got == u64::from(rid) => return Ok(res),
            Frame::Reply { rid: got, .. } => {
                return Err(format!("reply rid {got}, expected {rid}"))
            }
            Frame::Push(_) => stash.push((payload, frame)),
        }
    }
}

/// The next named push for `sub`: popped from the stash, else read from
/// the socket (any other frame is a bug — refused, never skipped).
pub(super) fn next_push(
    raw: &mut RawNative,
    stash: &mut Stash,
    sub: u64,
) -> Result<(Vec<u8>, NamedPush), String> {
    let (payload, frame) = next_frame(raw, stash)?;
    match frame {
        Frame::Push(push) if push.sub == sub => Ok((payload, push)),
        Frame::Push(push) => Err(format!(
            "push for sub {} (expected {sub}), kind {}",
            push.sub, push.kind
        )),
        Frame::Reply { rid, .. } => Err(format!("unexpected reply rid {rid} while awaiting push")),
    }
}

/// Assert one event frame: named outer (byte-exact header against the
/// independent encoder), and the inner payload walked STRICTLY — five
/// members in declaration order `table, op, key, value, commit_version`,
/// `table == items`, `op == put`, `commit_version == version`, and the
/// value map carries `marker == marker`.
pub(super) fn assert_event_frame(
    payload: &[u8],
    push: &NamedPush,
    seq: u64,
    marker: &str,
    version: u64,
) {
    assert_eq!(push.kind, "event", "outer kind");
    assert_eq!(
        push.seq, seq,
        "outer seq: captured seq {} for sub {} (snapshot 0, ready 1, live 2..)",
        push.seq, push.sub
    );
    let data = push.data.as_deref().expect("event carries one data bin");
    // Whole-frame byte-exact: the encoder builds the COMPLETE frame with
    // the real data bin (no header arithmetic, no placeholder popping).
    let expected = named_push_frame("event", push.sub, push.seq, Some(data));
    assert_eq!(
        payload,
        expected,
        "event frame byte-exact; actual: {}; expected: {}",
        hex_bounded(payload, 160),
        hex_bounded(&expected, 160)
    );
    // Inner payload walked strictly.
    let mut cur = Cur::new(data);
    cur.expect_map(5).expect("event data map arity 5");
    cur.expect_key("table").expect("event data key order");
    assert_eq!(cur.read_str().expect("table"), "items");
    cur.expect_key("op").expect("event data key order");
    assert_eq!(cur.read_str().expect("op"), "put");
    cur.expect_key("key").expect("event data key order");
    cur.skip_value().expect("event key value");
    cur.expect_key("value").expect("event data key order");
    assert_marker(&mut cur, marker);
    cur.expect_key("commit_version")
        .expect("event data key order");
    assert_eq!(cur.read_uint().expect("commit_version"), version);
    cur.expect_end().expect("event data end");
}

/// Parse a value map under `cur` and assert its `marker` field equals
/// `expected`.
fn assert_marker(cur: &mut Cur<'_>, expected: &str) {
    let arity = cur.map_arity().expect("value map arity");
    let mut marker: Option<String> = None;
    for _ in 0..arity {
        let key = cur.read_str().expect("value map key");
        if key == "marker" {
            marker = Some(cur.read_str().expect("marker value"));
        } else {
            cur.skip_value().expect("value map member");
        }
    }
    assert_eq!(
        marker.as_deref(),
        Some(expected),
        "event value marker field"
    );
}

/// Assert one control push frame byte-exactly against the independent
/// encoder, using the values captured from the frame itself.
pub(super) fn assert_control_frame(frame: &[u8], push: &NamedPush, kind: &str) {
    assert_eq!(push.kind, kind, "outer kind");
    assert!(push.data.is_none(), "control frame carries no data bin");
    // Seq is captured, never frozen: the byte-exact compare below uses it.
    // (snapshot Event s=0, Ready s=1, further pushes 2..)
    let expected = named_push_frame(kind, push.sub, push.seq, None);
    assert_eq!(frame, expected, "{kind} frame byte-exact");
}

/// Locate the legacy grant map inside a reply body: the grant prefix must
/// occur exactly once and the byte after it is the granted `sub` id.
pub(super) fn capture_grant_sub(res: &[u8]) -> u64 {
    let prefix = grant_prefix();
    assert_eq!(
        count_occurrences(res, &prefix),
        1,
        "legacy grant map occurs exactly once; expected slice: {}; {}",
        hex_bounded(&prefix, 96),
        grant_region(res)
    );
    let at = res
        .windows(prefix.len())
        .position(|window| window == prefix)
        .expect("grant prefix position");
    let sub = u64::from(res[at + prefix.len()]);
    assert_eq!(
        count_occurrences(res, &named_grant_slice(sub)),
        1,
        "full grant slice (captured id) occurs exactly once; expected slice: {}; {}",
        hex_bounded(&named_grant_slice(sub), 96),
        grant_region(res)
    );
    sub
}
