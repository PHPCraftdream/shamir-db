//! Envelope-mutation refusal corpus for `run_token_halves`, split from
//! the parent hostile file, plus the shallow unknown-field control that
//! keeps the deep nesting bomb's refusal evidence about the recursion
//! guard rather than blanket rejection of unknown map fields.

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
            (0x83, 3),
            "producer envelope must be fixmap3"
        );
        assert_eq!(
            rewrite_map_count(&seed, count).as_deref(),
            Some(&seed[..]),
            "same-count rewrite must be byte-identical"
        );
        let map32_max = usize::try_from(u32::MAX).expect("u32::MAX fits usize");
        for &c in [0usize, 1, 4, 15, 65_535, map32_max].iter() {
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

/// Shallow unknown-field control: one unknown map field appended to the
/// real producer `ping_envelope`, whose value is a SHALLOW (depth-1)
/// rmp-serde-encoded nested array. The decoder must accept the frame
/// (ignoring the unknown value), the actual `run_token_halves` consumer
/// must dispatch the scope-permitted `DbRequest::Ping`, a successful
/// `SuccessReply`/pong must come back, and the handler must execute
/// exactly once — proving that the deep nesting bomb's refusal is
/// evidence for the recursion-depth guard and NOT blanket rejection of
/// unknown map values.
#[test]
fn shallow_unknown_map_field_is_ignored_and_ping_dispatches() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    runtime.block_on(async {
        let fixture = TokenFixture::open().await;
        let shallow_array =
            rmp_serde::to_vec_named(&vec![1u8, 2u8, 3u8]).expect("encode shallow nested array");
        let frame = append_unknown_map_field(&ping_envelope(fixture.sid), "zz", &shallow_array)
            .expect("producer ping envelope map header");
        // Decoder sanity: the shallow unknown field is accepted (ignored)
        // by the SAME decoder the loop uses.
        assert!(
            RequestEnvelope::from_msgpack(&frame).is_ok(),
            "shallow unknown map field was refused by the envelope decoder"
        );
        let case = format!("shallow unknown map field; input={}", hex_head(&frame));
        let exec_before = fixture.executions();
        let mut harness = open_loop(&fixture);
        harness.feed(&case, frame).await;
        let reply = harness.wait_reply(&case).await;
        match &reply {
            Some(Reply::Success(success)) => {
                assert_eq!(success.rid, Some(7), "{case}: control rid echo mismatch");
                assert_eq!(
                    success.res, b"pong",
                    "{case}: control handler reply mismatch"
                );
            }
            other => panic!("{case}: shallow unknown-field Ping was not dispatched: {other:?}"),
        }
        harness.assert_no_more_replies(&case);
        assert_eq!(
            fixture.executions() - exec_before,
            1,
            "{case}: shallow unknown-field Ping must execute the handler exactly once"
        );
        harness.shutdown(&case).await;
    });
}
