//! Trailing-bytes refusal test for the resume-OK wire decode.
//!
//! The production decodes at `client/handshake/resume.rs` (bound and
//! unbound resume exchange) use `decode_strict`: one value and exact
//! consumption of the input. A hostile peer appending bytes inside the
//! frame body gets a typed refusal; this test drives BOTH real production
//! paths (`resume_wire_exchange` and `resume_wire_exchange_unbound`) over
//! real duplex peer exchanges. Seeds come only from the crate's own
//! producers: the bound path presents a valid producer identity proof for
//! the actual client nonce, then a valid producer ResumeOk seed with one
//! appended nil byte.

use shamir_connect::common::crypto::{sha256, Ed25519Keypair};
use shamir_connect::common::types::BindingMode;
use shamir_transport_tcp::framing::{read_frame, MAX_FRAME_SIZE_DEFAULT};
use tokio::io::AsyncWriteExt;
use zeroize::Zeroizing;

use super::harness::{frame, hex, ok_seed, proof_seed, watched, wire_halves};
use crate::client::handshake::{resume_wire_exchange, resume_wire_exchange_unbound};
use crate::client::ProtectedResumeBuffer;
use crate::error::ClientError;

const EXPORTER: [u8; 32] = [0x22_u8; 32];

/// The client's proof-init frame as the peer reads it.
#[derive(serde::Deserialize)]
struct ProofInitSeen {
    client_nonce: Vec<u8>,
}

fn assert_decode_refusal(path: &str, input: &[u8], result: Result<(), ClientError>) {
    match result {
        Err(ClientError::Decode(_)) => {}
        Err(other) => panic!(
            "trailing bytes after a valid resume-OK must be refused as \
             ClientError::Decode (client/handshake/resume.rs), path={path} \
             input={} got={other}",
            hex(input)
        ),
        Ok(()) => panic!(
            "trailing bytes after a valid resume-OK must be refused by the \
             production decode at client/handshake/resume.rs, path={path} \
             input={}",
            hex(input)
        ),
    }
}

/// Trailing bytes after a valid resume-OK payload must be refused by the
/// production decode at `client/handshake/resume.rs` (bound and
/// unbound resume exchange): a valid producer ResumeOk seed plus one
/// appended nil byte is refused as `ClientError::Decode` on BOTH paths.
#[tokio::test(flavor = "current_thread")]
async fn trailing_bytes_after_resume_ok_are_refused() {
    let seed_kp = Ed25519Keypair::from_seed(&[7_u8; 32]);
    let pinned_hash = sha256(&seed_kp.public_bytes());
    let (mut ok_bytes, _) = ok_seed();
    ok_bytes.push(0xc0); // one hostile trailing byte: msgpack nil
    let hostile_frame = frame(&ok_bytes);

    // ---- Bound path: real proof preamble, then the hostile resume-OK ----
    let (mut client_reader, mut client_writer, mut c2s, mut s2c) = wire_halves().await;
    let peer_frame = hostile_frame.clone();
    let peer = tokio::spawn(async move {
        let proof_init = read_frame(&mut c2s, MAX_FRAME_SIZE_DEFAULT)
            .await
            .expect("proof init");
        // The client draws a fresh nonce: the proof must sign THAT nonce.
        let seen: ProofInitSeen = rmp_serde::from_slice(&proof_init).expect("proof init decodes");
        let nonce: [u8; 32] = seen
            .client_nonce
            .as_slice()
            .try_into()
            .expect("32-byte client nonce");
        let proof = proof_seed(&seed_kp, &nonce, &EXPORTER);
        s2c.write_all(&frame(&proof)).await.expect("send proof");
        let init = read_frame(&mut c2s, MAX_FRAME_SIZE_DEFAULT)
            .await
            .expect("resume init after valid proof");
        assert!(!init.is_empty(), "ticket must be written after valid proof");
        s2c.write_all(&peer_frame).await.expect("send hostile ok");
    });
    let bound = watched("red/bound", &ok_bytes, async {
        resume_wire_exchange(
            &mut client_reader,
            &mut client_writer,
            ProtectedResumeBuffer(Zeroizing::new(vec![0xaa; 64])),
            pinned_hash,
            EXPORTER,
        )
        .await
        .map(|_| ())
    })
    .await;
    peer.await.expect("peer task");
    assert_decode_refusal("bound", &ok_bytes, bound);

    // ---- Unbound path: resume-init first, then the hostile resume-OK ----
    let (mut client_reader, mut client_writer, mut c2s, mut s2c) = wire_halves().await;
    let peer_frame = hostile_frame.clone();
    let peer = tokio::spawn(async move {
        let init = read_frame(&mut c2s, MAX_FRAME_SIZE_DEFAULT)
            .await
            .expect("resume init is the first frame when unbound");
        assert!(!init.is_empty());
        s2c.write_all(&peer_frame).await.expect("send hostile ok");
    });
    let unbound = watched("red/unbound", &ok_bytes, async {
        resume_wire_exchange_unbound(
            &mut client_reader,
            &mut client_writer,
            ProtectedResumeBuffer(Zeroizing::new(vec![0xab; 64])),
            BindingMode::None,
        )
        .await
        .map(|_| ())
    })
    .await;
    peer.await.expect("peer task");
    assert_decode_refusal("unbound", &ok_bytes, unbound);
}
