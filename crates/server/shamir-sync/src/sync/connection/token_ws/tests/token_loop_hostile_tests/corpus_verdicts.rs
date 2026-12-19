//! Envelope-mutation refusal corpus for `run_token_halves`, split from
//! Under the numeric-only contract, map-shaped envelope unknown-field probes
//! are replaced with positional-array contract tests.

use super::super::token_fixture::{
    append_unknown_map_field, nesting_bomb, proper_prefixes, random_frames, read_map_header,
    rewrite_map_count,
};
use super::*;

/// Empty frame, every proper prefix, the map-field nesting bomb, declared
/// map-count mutations of the REAL producer outer header (same-count
/// rewrite = byte-identity control), inflated sid/req declared lengths
/// and pseudo-random strings: every case gets an asserted verdict
/// (refusal without execution, or foreign-sid close with the fresh
/// control); each case runs on its own watchdog worker.
#[test]
fn refused_envelopes_have_asserted_verdicts() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    runtime.block_on(async {
        let fixture = Arc::new(TokenFixture::open().await);
        let seed = envelope_seed(fixture.sid);
        let mut corpus: Vec<(String, Vec<u8>)> = proper_prefixes(&seed)
            .into_iter()
            .enumerate()
            .map(|(cut, frame)| (format!("prefix cut={cut}"), frame))
            .collect();
        let bomb = append_unknown_map_field(&seed, "zz", &nesting_bomb(10_000))
            .expect("producer envelope map header");
        corpus.push(("map nesting bomb".to_owned(), bomb));
        // Declared map-count mutations of the producer outer frame.
        let (marker, count, _) =
            read_map_header(&seed).expect("producer envelope has a map header");
        assert_eq!(
            (marker, count),
            (0x94, 4),
            "producer envelope must be positional array4"
        );
        assert_eq!(
            rewrite_map_count(&seed, count).as_deref(),
            Some(&seed[..]),
            "same-count rewrite must be byte-identical"
        );
        let map32_max = usize::try_from(u32::MAX).expect("u32::MAX fits usize");
        for &c in [0usize, 1, 3, 15, 65_535, map32_max].iter() {
            let frame = rewrite_map_count(&seed, c).unwrap_or_else(|| panic!("rewrite {c}"));
            assert_ne!(frame, seed, "map count={c} rewrite changed no byte");
            corpus.push((format!("map count={c}"), frame));
        }
        for &len in [0u64, 1, 1 << 24, 1 << 31, u64::from(u32::MAX)].iter() {
            let frame = inflate_bin_declared_len(&seed, "sid", len)
                .unwrap_or_else(|| panic!("sid bin header not found"));
            corpus.push((format!("inflated sid len={len}"), frame));
        }
        for &len in [0u64, 1 << 31, u64::from(u32::MAX)].iter() {
            let frame = inflate_bin_declared_len(&seed, "req", len)
                .unwrap_or_else(|| panic!("req bin header not found"));
            corpus.push((format!("inflated req len={len}"), frame));
        }
        for (i, frame) in random_frames(seed.len(), 4, 0x9E37_79B9_7F4A_7C15)
            .into_iter()
            .enumerate()
        {
            corpus.push((format!("random #{i}"), frame));
        }
        for (name, frame) in corpus {
            let case = format!("token envelope {name}; input={}", hex_head(&frame));
            run_case_on_watchdog(Arc::clone(&fixture), case, frame, seed.clone());
        }
    });
}

fn append_unknown_numeric_map_field(mut body: Vec<u8>, value: &[u8]) -> Option<Vec<u8>> {
    // `wire_encode(DbRequest::Execute)` emits an externally tagged enum map
    // whose value is the Execute struct map. Extend that struct map, not the
    // outer enum map, so only its intentionally ignored unknown field changes.
    if body.first().copied()? != 0x81 {
        return None;
    }
    let inner = 2;
    let count = match *body.get(inner)? {
        marker @ 0x80..=0x8f => usize::from(marker & 0x0f),
        _ => return None,
    };
    let next_count = count.checked_add(1)?;
    if next_count > 15 {
        return None;
    }
    body[inner] = 0x80 | u8::try_from(next_count).ok()?;
    body.extend_from_slice(&[0x63]); // unknown numeric field id 99
    body.extend_from_slice(value);
    Some(body)
}

/// A shallow unknown numeric field id in the `Execute` struct map is
/// REFUSED fail-closed by the numeric-only strict decode (no dispatch,
/// typed `invalid_request` mirror); a separate Ping control confirms normal
/// Ping dispatch remains available on the same loop. Ping itself is scalar
/// in the numeric contract and cannot carry map fields.
#[test]
fn shallow_unknown_map_field_is_ignored_and_ping_dispatches() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    runtime.block_on(async {
        let fixture = TokenFixture::open().await;
        let shallow_array =
            rmp_serde::to_vec(&vec![1u8, 2u8, 3u8]).expect("encode shallow nested array");
        let request = append_unknown_numeric_map_field(execute_request(), &shallow_array)
            .expect("append unknown numeric field");
        let frame = RequestEnvelope::new(fixture.sid, Some(7), request)
            .to_msgpack()
            .expect("encode numeric request envelope");
        let decoded =
            RequestEnvelope::from_msgpack(&frame).expect("outer positional envelope remains valid");
        assert_eq!(
            decoded.req,
            append_unknown_numeric_map_field(execute_request(), &shallow_array)
                .expect("append unknown numeric field"),
            "shallow unknown numeric field was not preserved in req"
        );
        let case = format!("shallow unknown numeric field; input={}", hex_head(&frame));
        let exec_before = fixture.executions();
        let mut harness = open_loop(&fixture);
        harness.feed(&case, frame).await;
        match harness.wait_reply(&case).await {
            Some(Reply::Error(ErrorMirror { rid, error })) => {
                assert_eq!(rid, Some(7), "{case}: rid mismatch");
                assert_eq!(
                    error, "invalid_request",
                    "{case}: unknown numeric field id must fail closed"
                );
            }
            other => panic!("{case}: shallow unknown-field Execute must be refused: {other:?}"),
        }
        harness.assert_no_more_replies(&case);
        assert_eq!(
            fixture.executions() - exec_before,
            0,
            "{case}: refusal must not dispatch"
        );
        harness.feed(&case, ping_envelope(fixture.sid)).await;
        match harness.wait_reply(&case).await {
            Some(Reply::Success(success)) => {
                assert_eq!(success.rid, Some(7), "{case}: Ping control rid mismatch");
                assert_eq!(success.res, b"pong", "{case}: Ping control reply mismatch");
            }
            other => panic!("{case}: valid Ping control not dispatched: {other:?}"),
        }
        harness.assert_no_more_replies(&case);
        assert_eq!(
            fixture.executions() - exec_before,
            1,
            "{case}: Ping control runs once"
        );
        harness.shutdown(&case).await;
    });
}
