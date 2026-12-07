//! Header-driven structural mutations of the real canonical encoding.
//!
//! Mutation targets are found by parsing the actual MessagePack headers of
//! `validation_to_query_value` + `QueryValue::to_bytes` output (never by
//! scanning or handwritten payloads; duplicate members are built by
//! copying a parsed, encoded member pair). Allocation notes are derived
//! from source, not guessed caps: the `QueryValue` deserializer caps only
//! the initial reserve at `SANE_PREALLOC_CAP = 4096`
//! (`shamir-types/src/types/value.rs:115-120`) and leaves eventual growth
//! uncapped; no declared-count or byte-length cap exists in that source.
//! Production decode behaviour referenced below lives in
//! `crates/engine/shamir-engine-validator/src/validator/codecs/decode.rs`
//! (root projection at lines 31-72, error list at 75-81, single error at
//! 85-122).
//!
//! Every case in this file is hostile and runs under the 2-second /
//! 32 MiB-stack watchdog with full case context on failure.
use shamir_types::types::value::QueryValue;

use crate::validator::{
    decode_validation_result, validation_to_query_value, Validation, ValidatorDecodeError,
};

use super::harness::{guard_case, hex_prefix, CaseCtx};

// ---- minimal MessagePack walker (only formats the encoder emits) ----------

fn take(b: &[u8], pos: usize, n: usize) -> Option<usize> {
    pos.checked_add(n).filter(|&e| e <= b.len())
}

fn be_u16(b: &[u8], pos: usize) -> Option<usize> {
    take(b, pos, 2).map(|e| u16::from_be_bytes([b[e - 2], b[e - 1]]) as usize)
}

fn be_u32(b: &[u8], pos: usize) -> Option<usize> {
    take(b, pos, 4).map(|e| u32::from_be_bytes([b[e - 4], b[e - 3], b[e - 2], b[e - 1]]) as usize)
}

/// Skip one complete MessagePack element, returning the end offset.
fn skip_one(b: &[u8], pos: usize) -> Option<usize> {
    if pos >= b.len() {
        return None;
    }
    let h = b[pos];
    match h {
        0x00..=0x7f | 0xc0 | 0xc2 | 0xc3 | 0xe0..=0xff => Some(pos + 1),
        0xcc | 0xd0 => take(b, pos + 1, 1),
        0xcd | 0xd1 => take(b, pos + 1, 2),
        0xce | 0xd2 => take(b, pos + 1, 4),
        0xcf | 0xd3 => take(b, pos + 1, 8),
        0xc4 | 0xd9 => {
            let e = take(b, pos + 1, 1)?;
            take(b, e, b[pos + 1] as usize)
        }
        0xc5 | 0xda => {
            let e = take(b, pos + 1, 2)?;
            take(b, e, be_u16(b, pos + 1)?)
        }
        0xc6 | 0xdb => {
            let e = take(b, pos + 1, 4)?;
            take(b, e, be_u32(b, pos + 1)?)
        }
        0x90..=0x9f => skip_seq(b, pos + 1, (h & 0x0f) as usize),
        0xdc => {
            let e = take(b, pos + 1, 2)?;
            skip_seq(b, e, be_u16(b, pos + 1)?)
        }
        0xdd => {
            let e = take(b, pos + 1, 4)?;
            skip_seq(b, e, be_u32(b, pos + 1)?)
        }
        0x80..=0x8f => skip_seq(b, pos + 1, 2 * (h & 0x0f) as usize),
        0xde => {
            let e = take(b, pos + 1, 2)?;
            skip_seq(b, e, 2 * be_u16(b, pos + 1)?)
        }
        0xdf => {
            let e = take(b, pos + 1, 4)?;
            skip_seq(b, e, 2 * be_u32(b, pos + 1)?)
        }
        _ => None,
    }
}

fn skip_seq(b: &[u8], pos: usize, n: usize) -> Option<usize> {
    let mut p = pos;
    for _ in 0..n {
        p = skip_one(b, p)?;
    }
    Some(p)
}

fn key_matches(b: &[u8], pos: usize, key: &str) -> bool {
    match b.get(pos) {
        Some(&h) if (0xa0..=0xbf).contains(&h) => {
            let len = (h - 0xa0) as usize;
            b.get(pos + 1..pos + 1 + len) == Some(key.as_bytes())
        }
        _ => false,
    }
}

fn map_header(b: &[u8], map_pos: usize) -> Option<(usize, usize)> {
    let h = *b.get(map_pos)?;
    let n = match h {
        0x80..=0x8f => (h & 0x0f) as usize,
        0xde => be_u16(b, map_pos + 1)?,
        0xdf => be_u32(b, map_pos + 1)?,
        _ => return None,
    };
    let hdr = match h {
        0xde => map_pos + 3,
        0xdf => map_pos + 5,
        _ => map_pos + 1,
    };
    Some((n, hdr))
}

/// Offset of the value for `key` inside the map whose header is at
/// `map_pos` (0 = the root map).
fn map_value_pos(b: &[u8], map_pos: usize, key: &str) -> Option<usize> {
    let (n, hdr) = map_header(b, map_pos)?;
    let mut p = hdr;
    for _ in 0..n {
        let vp = skip_one(b, p)?;
        if key_matches(b, p, key) {
            return Some(vp);
        }
        p = skip_one(b, vp)?;
    }
    None
}

/// Byte range [key_start, value_end) of the member pair for `key` inside
/// the map at `map_pos`, parsed from the actual encoding.
fn map_pair_range(b: &[u8], map_pos: usize, key: &str) -> Option<(usize, usize)> {
    let (n, hdr) = map_header(b, map_pos)?;
    let mut p = hdr;
    for _ in 0..n {
        let start = p;
        let vp = skip_one(b, p)?;
        let end = skip_one(b, vp)?;
        if key_matches(b, p, key) {
            return Some((start, end));
        }
        p = end;
    }
    None
}

/// Offset of the key for `key` inside the map at `map_pos`.
fn map_key_pos(b: &[u8], map_pos: usize, key: &str) -> Option<usize> {
    let (n, hdr) = map_header(b, map_pos)?;
    let mut p = hdr;
    for _ in 0..n {
        let vp = skip_one(b, p)?;
        if key_matches(b, p, key) {
            return Some(p);
        }
        // Advance past the VALUE (not to it): the next member starts at the
        // end of the value, otherwise only the first key is ever found.
        p = skip_one(b, vp)?;
    }
    None
}

fn splice(b: &[u8], pos: usize, header: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(b.len() - 1 + header.len());
    out.extend_from_slice(&b[..pos]);
    out.extend_from_slice(header);
    out.extend_from_slice(&b[pos + 1..]);
    out
}

fn seed() -> Validation {
    let mut v = Validation::accept();
    v.field_error(vec!["address".into()], "invalid_zip");
    v.error("missing_name");
    v.stop();
    v
}

fn canonical() -> Vec<u8> {
    validation_to_query_value(&seed())
        .to_bytes()
        .expect("encode")
        .to_vec()
}

/// Decode `bytes` under the watchdog and require the strict full-
/// consumption expectation: the MessagePack layer must refuse trailing
/// bytes. When the parser accepts, the returned Err text marks the case
/// as a suspected finding (see `red_oracle_msgpack_trailing_bytes`).
fn require_msgpack_refusal(bytes: Vec<u8>) -> Result<(), String> {
    match QueryValue::from_bytes(&bytes) {
        Err(_) => Ok(()),
        Ok(_) => Err(format!(
            "SUSPECTED FINDING: strict full-consumption expectation \
             violated — the MessagePack decoder accepted input with \
             trailing bytes (QueryValue::from_bytes, \
             shamir-types/src/types/value.rs:55); input_hex={}",
            hex_prefix(&bytes)
        )),
    }
}

/// Huge declared errors-array counts (array32 header spliced over the
/// real parsed errors value, content untouched): 100_000, 2^24 and
/// `u32::MAX`. The deserializer reserves at most `min(count, 4096)`
/// initially (`SANE_PREALLOC_CAP`, value.rs:115-120) but its eventual
/// growth is uncapped; no declared-count cap exists in the source. With
/// too few elements present this must be a typed error, never an
/// accepted value.
#[test]
fn huge_declared_errors_array_count_is_typed_error() {
    let bytes = canonical();
    let p = map_value_pos(&bytes, 0, "errors").expect("errors value header");
    assert_eq!(bytes[p], 0x92, "canonical errors value is a fixarray-2");
    for count in [100_000u32, 0x0100_0000, u32::MAX] {
        let header = [
            0xdd,
            (count >> 24) as u8,
            (count >> 16) as u8,
            (count >> 8) as u8,
            count as u8,
        ];
        let m = splice(&bytes, p, &header);
        let ctx = CaseCtx::at_offset(format!("huge_array_count_{count}"), &m, p);
        guard_case(ctx, move || {
            if QueryValue::from_bytes(&m).is_ok() {
                return Err("huge declared array count was accepted".to_string());
            }
            Ok(())
        });
    }
}

/// Huge declared string byte-lengths (str32 header spliced over the
/// first error's code value, parsed from the real encoding): 2^31-1 and
/// `u32::MAX`. The deserializer has no byte-length cap in its source
/// beyond the reserve cap; with the content truncated this must be a
/// typed error, never an accepted value.
#[test]
fn huge_declared_string_length_is_typed_error() {
    let bytes = canonical();
    let errors = map_value_pos(&bytes, 0, "errors").expect("errors header");
    let first = skip_one(&bytes, errors).expect("first error offset");
    let code = map_value_pos(&bytes, first, "code").expect("code value header");
    assert!(
        (0xa0..=0xbf).contains(&bytes[code]),
        "canonical code value is a fixstr"
    );
    for len in [0x7fff_ffffu32, u32::MAX] {
        let header = [
            0xdbu8,
            (len >> 24) as u8,
            (len >> 16) as u8,
            (len >> 8) as u8,
            len as u8,
        ];
        let m = splice(&bytes, code, &header);
        let ctx = CaseCtx::at_offset(format!("huge_str_len_{len}"), &m, code);
        guard_case(ctx, move || {
            if QueryValue::from_bytes(&m).is_ok() {
                return Err("huge declared string length was accepted".to_string());
            }
            Ok(())
        });
    }
}

/// RED ORACLE (targeted): one byte appended to the otherwise complete
/// canonical encoding must be REFUSED by the MessagePack layer — strict
/// full-consumption expectation. Generic trailer fuzzing elsewhere
/// accepts stable-accepted outcomes, so it cannot flag ignored trailing
/// bytes; this test does. If the decoder accepts trailing bytes the
/// assertion below FAILS and that failure IS the suspected finding:
/// the decoder silently ignores trailing data
/// (`QueryValue::from_bytes`, shamir-types/src/types/value.rs:55).
#[test]
fn red_oracle_msgpack_trailing_bytes_must_be_refused() {
    let bytes = canonical();
    let mut m = bytes.clone();
    m.push(0xc0); // a complete standalone nil element as trailing data
    let ctx = CaseCtx::at_offset("red_trailing_bytes", &m, bytes.len());
    guard_case(ctx, move || require_msgpack_refusal(m))
}

/// RED ORACLE (targeted): a duplicated root member, built by parsing and
/// copying the real encoded "stop" member pair (never handwritten), must
/// be REFUSED — strict duplicate-key refusal expectation at the
/// MessagePack layer. This oracle actually decodes the duplicate-byte
/// input and compares it against the canonical decode: if the decoder
/// ACCEPTS the duplicate input and produces the same decoded value as
/// the canonical encoding, the assertion below FAILS and that failure IS
/// the suspected finding — duplicates silently collapse or override in
/// `QueryValue::from_bytes`
/// (`shamir-types/src/types/value.rs:55`) / the root map projection
/// (`decode.rs:49-68`).
#[test]
fn red_oracle_duplicate_root_member_must_be_refused() {
    let bytes = canonical();
    let (start, end) = map_pair_range(&bytes, 0, "stop").expect("parsed stop member pair");
    let mut m = Vec::with_capacity(bytes.len() + (end - start));
    m.extend_from_slice(&bytes[..end]);
    m.extend_from_slice(&bytes[start..end]);
    assert_eq!(m[0], 0x82, "canonical root is a fixmap-2");
    m[0] = 0x83; // declare three members: errors, stop, stop(copy)
    let ctx = CaseCtx::at_offset("red_duplicate_member", &m, end);
    let canonical_bytes = bytes;
    guard_case(ctx, move || {
        let dup_qv = match QueryValue::from_bytes(&m) {
            Err(_) => return Ok(()), // duplicate refused at the msgpack layer
            Ok(qv) => qv,
        };
        let dup = match decode_validation_result(&dup_qv) {
            Err(_) => return Ok(()), // duplicate refused at the validator layer
            Ok(outcome) => outcome,
        };
        let canon_qv = QueryValue::from_bytes(&canonical_bytes)
            .map_err(|e| format!("canonical bytes failed to decode: {e}"))?;
        let canon = decode_validation_result(&canon_qv)
            .map_err(|e| format!("canonical value failed to decode: {e}"))?;
        if dup.errors == canon.errors && dup.stop == canon.stop {
            Err(
                "SUSPECTED FINDING: duplicated root member ACCEPTED with the \
                 same decoded value as the canonical encoding — duplicate keys \
                 silently collapse in QueryValue::from_bytes \
                 (shamir-types/src/types/value.rs:55) / root projection \
                 (decode.rs:49-68)"
                    .to_string(),
            )
        } else {
            Err(
                "duplicated root member accepted but decoded DIFFERENTLY from \
                 the canonical encoding — override/collapse behaviour at \
                 QueryValue::from_bytes (value.rs:55) / decode.rs:49-68"
                    .to_string(),
            )
        }
    })
}

/// Dropping the last declared root member removes "stop" (insertion order
/// "errors" then "stop" in `encode.rs:106-107`; IndexMap preserves order,
/// shamir-collections `src/lib.rs:72`). Accepted, with stop defaulting to
/// false (`decode.rs:61-64`) and errors preserved.
#[test]
fn dropped_root_member_leaves_errors_and_default_stop() {
    let bytes = canonical();
    assert_eq!(bytes[0], 0x82, "canonical root is a fixmap-2");
    let m = splice(&bytes, 0, &[0x81]);
    let expected = seed().errors;
    guard_case(
        CaseCtx::at_offset("dropped_root_member", &m, 0),
        move || {
            let qv = QueryValue::from_bytes(&m)
                .map_err(|e| format!("fixmap-1 must stay valid msgpack: {e}"))?;
            let out = decode_validation_result(&qv)
                .map_err(|e| format!("dropped-member value must decode: {e}"))?;
            if out.stop {
                return Err("dropped stop must default to false".to_string());
            }
            if out.errors != expected {
                return Err("errors must be preserved".to_string());
            }
            Ok(())
        },
    );
}

/// Declaring an extra root member without providing it must be a typed
/// decoder error, never an accepted value.
#[test]
fn extra_declared_root_member_is_typed_error() {
    let bytes = canonical();
    let m = splice(&bytes, 0, &[0x83]);
    let ctx = CaseCtx::at_offset("extra_declared_member", &m, 0);
    guard_case(ctx, move || {
        if QueryValue::from_bytes(&m).is_ok() {
            return Err("extra declared member was accepted".to_string());
        }
        Ok(())
    });
}

/// Renaming "stop" to an unknown member: accepted, stop defaults to
/// false, errors preserved (unknown members are ignored).
#[test]
fn unknown_root_member_is_ignored() {
    let bytes = canonical();
    let p = map_key_pos(&bytes, 0, "stop").expect("stop key offset");
    let mut m = bytes.clone();
    let last = p + 1 + "stop".len() - 1;
    assert_eq!(m[last], b'p');
    m[last] = b'q';
    let expected = seed().errors;
    guard_case(
        CaseCtx::at_offset("unknown_root_member", &m, p),
        move || {
            let qv = QueryValue::from_bytes(&m)
                .map_err(|e| format!("renamed key must stay valid msgpack: {e}"))?;
            let out = decode_validation_result(&qv)
                .map_err(|e| format!("renamed-key value must decode: {e}"))?;
            if out.stop {
                return Err("renamed stop must default to false".to_string());
            }
            if out.errors != expected {
                return Err("errors must be preserved after rename".to_string());
            }
            Ok(())
        },
    );
}

/// Type substitutions on the "stop" value: still valid MessagePack, but
/// the validator decoder must reject non-bool stop values
/// (`decode.rs:61-65`).
#[test]
fn stop_type_substitutions_are_rejected() {
    let bytes = canonical();
    let p = map_value_pos(&bytes, 0, "stop").expect("stop value offset");
    for (b, what) in [(0x01u8, "int"), (0xc0, "nil")] {
        let mut m = bytes.clone();
        m[p] = b;
        let ctx = CaseCtx::at_byte(format!("stop_subst_{what}"), &m, p, b);
        guard_case(ctx, move || {
            let qv = match QueryValue::from_bytes(&m) {
                Ok(qv) => qv,
                Err(e) => return Err(format!("{what} substitution broke msgpack: {e}")),
            };
            match decode_validation_result(&qv) {
                Err(ValidatorDecodeError::BadStopType) => Ok(()),
                Err(e) => Err(format!(
                    "{what} stop substitution: expected BadStopType, got {e}"
                )),
                Ok(_) => Err(format!("{what} stop value was accepted")),
            }
        });
    }
}

/// Type substitutions on the "errors" value (nil / int instead of the
/// list): valid MessagePack, rejected with UnexpectedRootType
/// (`decode.rs:54-57`).
#[test]
fn errors_type_substitutions_are_rejected() {
    let bytes = canonical();
    let p = map_value_pos(&bytes, 0, "errors").expect("errors value offset");
    for (b, what) in [(0x01u8, "int"), (0xc0, "nil")] {
        let mut m = bytes.clone();
        m[p] = b;
        let ctx = CaseCtx::at_byte(format!("errors_subst_{what}"), &m, p, b);
        guard_case(ctx, move || {
            let qv = match QueryValue::from_bytes(&m) {
                Ok(qv) => qv,
                Err(e) => return Err(format!("{what} substitution broke msgpack: {e}")),
            };
            match decode_validation_result(&qv) {
                Err(ValidatorDecodeError::UnexpectedRootType) => Ok(()),
                Err(e) => Err(format!(
                    "{what} errors substitution: expected UnexpectedRootType, got {e}"
                )),
                Ok(_) => Err(format!("{what} errors value was accepted")),
            }
        });
    }
}
