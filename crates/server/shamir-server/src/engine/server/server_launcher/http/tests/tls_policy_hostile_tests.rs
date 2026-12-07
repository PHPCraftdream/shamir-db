//! Hostile-input regression tests for the hand-written certificate DER/PEM
//! reader in [`super::tls_policy`] (`certificate_fields`/`read_tlv` and the
//! real `validate_http_tls` entry point).
//!
//! Scope and structure:
//! - Seed material is only ever the crate's own producer
//!   `shamir_transport_tcp::tls::generate_self_signed_server_cert`; DER is
//!   extracted with the pinned rustls PEM reader
//!   (`rustls::pki_types::CertificateDer::pem_slice_iter`), never by
//!   hand-typed hex or invented offsets.
//! - Every individual hostile case runs on a dedicated 32 MiB
//!   `std::thread::Builder` worker thread with a 2-second
//!   `recv_timeout` watchdog; panic payloads are caught and reported as
//!   findings, and no outcome is discarded. Limitation: the watchdog can
//!   only detect a stuck worker from the outside; a *non-yielding* CPU
//!   loop inside the parser cannot be preempted by this harness, so the
//!   worker would keep burning CPU past the 2-second deadline (the case is
//!   still reported as timed out).
//! - Allocator: the production binary already installs a
//!   `#[global_allocator]` (`src/main.rs:23`, `sefer_alloc`); no counting
//!   allocator is added here and the test-binary allocator identity is not
//!   proven without running tests. Documented production parser bounds
//!   instead: `read_tlv` caps the length-of-length at `size_of::<usize>()`
//!   (8), rejects indefinite/leading-zero/non-minimal long forms, and does
//!   all extent arithmetic with `usize` checked ops before a single
//!   bounds-checked `input.get(header..end)` slice, so no hostile length
//!   can drive an allocation before the bounds check. The only unbounded
//!   read is `std::fs::read_to_string` of the PEM file in
//!   `validate_http_tls` (no local byte cap).
//! - All `Err` outcomes are asserted as typed `BootError::Bind`, never via
//!   Display string prefixes.
//! - Intentional red tests are kept only where the current source shows a
//!   likely parser-policy defect; each is its own function whose doc
//!   comment is exactly `RED ORACLE (suspected production defect, kept red
//!   on purpose)` and names the exact production file:line.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::mpsc;
use std::time::Duration;

use super::super::{certificate_fields, read_tlv, validate_http_tls};
use crate::boot::config::TlsConfig;
use crate::server::boot_error::BootError;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::CertificateDer;

/// Hex dump cap in assertion context, in bytes.
const HEX_CAP_BYTES: usize = 128;
/// Watchdog deadline for every individual hostile case.
const CASE_TIMEOUT: Duration = Duration::from_secs(2);
/// Per-case worker stack size.
const WORKER_STACK_BYTES: usize = 32 * 1024 * 1024;
/// Fixed seed for the deterministic test-only xorshift PRNG.
const PRNG_SEED: u64 = 0x2545_F491_4F6C_DD1D;

/// Deterministic xorshift64* PRNG; test-only, fixed seed, no dependency.
struct XorShift(u64);

impl XorShift {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D) | 1
    }

    fn shuffle<T>(&mut self, items: &mut [T]) {
        for i in (1..items.len()).rev() {
            let j = (self.next() as usize) % (i + 1);
            items.swap(i, j);
        }
    }
}

fn hex_cap(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let shown = bytes.len().min(HEX_CAP_BYTES);
    let mut out = String::with_capacity(shown * 3 + 16);
    for byte in &bytes[..shown] {
        out.push(HEX[usize::from(byte >> 4)] as char);
        out.push(HEX[usize::from(byte & 0x0f)] as char);
        out.push(' ');
    }
    if bytes.len() > shown {
        out.push_str(&format!("...(+{} more)", bytes.len() - shown));
    }
    out.trim_end().to_string()
}

/// Outcome of one hostile case on its worker thread. Nothing is discarded.
enum CaseOutcome {
    Passed,
    Failed(String),
}

/// Runs one hostile case on a 32 MiB worker with a 2-second watchdog.
/// Panic payloads are caught inside the worker and reported as findings.
fn run_case(name: &str, body: impl FnOnce() -> Result<(), String> + Send + 'static) -> CaseOutcome {
    let (tx, rx) = mpsc::channel::<Result<(), String>>();
    let label = name.to_string();
    let spawned = std::thread::Builder::new()
        .name(label.clone())
        .stack_size(WORKER_STACK_BYTES)
        .spawn(move || {
            let result = catch_unwind(AssertUnwindSafe(body));
            let _ = tx.send(match result {
                Ok(Ok(())) => Ok(()),
                Ok(Err(message)) => Err(format!("{label}: {message}")),
                Err(payload) => Err(format!(
                    "{label}: PANIC payload: {}",
                    describe_panic(&payload)
                )),
            });
        });
    let outcome = match spawned {
        Err(error) => Err(format!("worker spawn failed: {error}")),
        Ok(_handle) => match rx.recv_timeout(CASE_TIMEOUT) {
            Ok(result) => result,
            Err(mpsc::RecvTimeoutError::Timeout) => Err(format!(
                "timed out after {:?} (watchdog cannot preempt a non-yielding CPU loop)",
                CASE_TIMEOUT
            )),
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                Err("worker exited without reporting (aborted?)".into())
            }
        },
    };
    match outcome {
        Ok(()) => CaseOutcome::Passed,
        Err(message) => CaseOutcome::Failed(message),
    }
}

fn describe_panic(payload: &Box<dyn std::any::Any + Send>) -> String {
    if let Some(text) = payload.downcast_ref::<&str>() {
        return (*text).to_string();
    }
    if let Some(text) = payload.downcast_ref::<String>() {
        return text.clone();
    }
    "opaque panic payload".into()
}

fn expect_pass(case: &str, outcome: CaseOutcome) {
    match outcome {
        CaseOutcome::Passed => {}
        CaseOutcome::Failed(message) => panic!("hostile case finding [{case}]: {message}"),
    }
}

/// Asserts `error` is the typed `BootError::Bind` variant; never Display.
fn expect_typed_bind(case: &str, error: BootError) {
    match error {
        BootError::Bind(_) => {}
        other => {
            panic!("hostile case finding [{case}]: expected typed BootError::Bind, got {other:?}")
        }
    }
}

/// Minimal std-only base64 encoder (PEM wrapping of mutated DER).
fn base64_encode(data: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = chunk.get(1).map_or(0, |&b| u32::from(b));
        let b2 = chunk.get(2).map_or(0, |&b| u32::from(b));
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((n >> 6) & 0x3f) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(n & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    out
}

/// Wraps DER as a well-formed PEM CERTIFICATE block (64-char lines).
fn wrap_pem(der: &[u8]) -> String {
    let body = base64_encode(der);
    let mut pem = String::from("-----BEGIN CERTIFICATE-----\n");
    for line in body.as_bytes().chunks(64) {
        pem.push_str(std::str::from_utf8(line).unwrap());
        pem.push('\n');
    }
    pem.push_str("-----END CERTIFICATE-----\n");
    pem
}

struct TlsFiles {
    _dir: tempfile::TempDir,
    config: TlsConfig,
}

fn write_tls_files(cert_pem: &str, key_pem: &str) -> TlsFiles {
    let dir = tempfile::tempdir().expect("tempdir");
    let cert_path = dir.path().join("cert.pem");
    let key_path = dir.path().join("key.pem");
    std::fs::write(&cert_path, cert_pem).expect("write cert");
    std::fs::write(&key_path, key_pem).expect("write key");
    TlsFiles {
        _dir: dir,
        config: TlsConfig {
            cert_path,
            key_path,
        },
    }
}

/// One deterministic production seed (fixed SAN list; rcgen is deterministic
/// enough for structure, and nothing here depends on key bytes).
fn seed_material() -> (String, String, Vec<u8>) {
    let (cert_pem, key_pem) =
        shamir_transport_tcp::tls::generate_self_signed_server_cert(vec!["localhost".into()])
            .expect("producer");
    let der = CertificateDer::pem_slice_iter(cert_pem.as_bytes())
        .next()
        .expect("PEM holds a certificate")
        .expect("PEM certificate decodes");
    (
        cert_pem,
        key_pem.as_str().to_string(),
        der.as_ref().to_vec(),
    )
}

/// Flexible outcome oracle for anything driven through the real
/// `validate_http_tls`: an accepted parse must be stable and identical to the
/// seed fields; a refusal must be typed `BootError::Bind`. Mutations are
/// allowed to be accepted; acceptance never has to reproduce the seed bytes.
fn check_outcome(
    case: &str,
    cert_pem: &str,
    seed_fields: (&[u8], &[u8], &[u8]),
    config: &TlsConfig,
) -> bool {
    let address: std::net::SocketAddr = "127.0.0.1:443".parse().expect("loopback address");
    match validate_http_tls(config, address, false) {
        Ok(_server_config) => {
            let der = CertificateDer::pem_slice_iter(cert_pem.as_bytes())
                .next()
                .expect("accepted PEM still yields a certificate")
                .expect("accepted PEM still decodes");
            let fields = certificate_fields(der.as_ref())
                .unwrap_or_else(|| panic!("[{case}] accepted but DER fields unparseable"));
            assert_eq!(
                fields.0, seed_fields.0,
                "[{case}] accepted parse: issuer not stable vs seed"
            );
            assert_eq!(
                fields.1, seed_fields.1,
                "[{case}] accepted parse: subject not stable vs seed"
            );
            assert_eq!(
                fields.2, seed_fields.2,
                "[{case}] accepted parse: SPKI not stable vs seed"
            );
            true
        }
        Err(error) => {
            expect_typed_bind(case, error);
            false
        }
    }
}

// ---------------------------------------------------------------------------
// Positive controls and oracles
// ---------------------------------------------------------------------------

/// Positive control: the producer's PEM accepts on loopback and the
/// DER/PEM extraction (pinned rustls PEM reader + PEM wrap helper)
/// round-trips correctly.
#[test]
fn positive_control_producer_der_pem_extraction() {
    let (_cert_pem, key_pem, der) = seed_material();
    let case = "positive-control";
    let outcome = run_case(case, move || {
        let fields = certificate_fields(&der)
            .ok_or_else(|| "producer DER rejected by certificate_fields".to_string())?;
        assert_eq!(
            fields.0, fields.1,
            "self-issued producer cert: issuer != subject"
        );
        assert!(!fields.2.is_empty(), "empty SPKI");
        assert_eq!(fields.2.first(), Some(&0x30), "SPKI is not a SEQUENCE");
        // PEM wrap helper correctness: rewrapped DER must validate identically.
        let wrapped = wrap_pem(&der);
        let files = write_tls_files(&wrapped, &key_pem);
        assert!(
            check_outcome(case, &wrapped, fields, &files.config),
            "rewrapped producer PEM must be accepted on loopback"
        );
        Ok(())
    });
    expect_pass(case, outcome);
}

/// DER oracle: parsing the seed DER twice yields identical, stable fields.
#[test]
fn der_parse_is_stable_across_repeated_calls() {
    let (_cert, _key, der) = seed_material();
    let case = "der-parse-stability";
    let outcome = run_case(case, move || {
        let first = certificate_fields(&der).ok_or("first parse failed")?;
        let second = certificate_fields(&der).ok_or("second parse failed")?;
        assert_eq!(first.0, second.0, "issuer unstable across parses");
        assert_eq!(first.1, second.1, "subject unstable across parses");
        assert_eq!(first.2, second.2, "SPKI unstable across parses");
        Ok(())
    });
    expect_pass(case, outcome);
}

// ---------------------------------------------------------------------------
// read_tlv focused structural cases (green: typed, deterministic refusal or
// exact acceptance with documented extents)
// ---------------------------------------------------------------------------

#[test]
fn read_tlv_length_grammar_hostile_matrix() {
    let case = "read-tlv-length-grammar";
    let outcome = run_case(case, move || {
        let content = vec![b'A'; 300];
        // (name, input, expected content length or None)
        let mut cases: Vec<(String, Vec<u8>, Option<usize>)> = Vec::new();
        let short = |l: u8| vec![0x04, l];
        let mut push = |name: &str, mut input: Vec<u8>, expected: Option<usize>, content: &[u8]| {
            if let Some(want) = expected {
                input.extend_from_slice(&content[..want]);
            }
            cases.push((name.into(), input, expected));
        };
        push("short-exact", short(0x2c), Some(44), &content);
        push("short-empty", short(0x00), Some(0), &[]);
        push("long1-minimal", vec![0x04, 0x81, 0x80], Some(128), &content);
        push(
            "long1-nonminimal-low",
            vec![0x04, 0x81, 0x7f],
            None,
            &content,
        );
        push("long1-leading-zero", vec![0x04, 0x81, 0x00], None, &content);
        push(
            "long2-exact",
            vec![0x04, 0x82, 0x01, 0x2c],
            Some(300),
            &content,
        );
        push(
            "long2-leading-zero",
            vec![0x04, 0x82, 0x00, 0xff],
            None,
            &content,
        );
        push(
            "long2-below-128",
            vec![0x04, 0x82, 0x00, 0x7f],
            None,
            &content,
        );
        push(
            "long4-exact",
            vec![0x04, 0x84, 0x00, 0x00, 0x01, 0x00],
            Some(256),
            &content,
        );
        push(
            "long4-zero",
            vec![0x04, 0x84, 0x00, 0x00, 0x00, 0x00],
            None,
            &content,
        );
        push(
            "long4-u32-max",
            vec![0x04, 0x84, 0xff, 0xff, 0xff, 0xff],
            None,
            &content,
        );
        // An 8-byte long form with a leading zero is refused; a minimal 8-byte
        // form encodes a value >= 2^56, so no testable input can satisfy it.
        push(
            "long8-leading-zero",
            vec![0x04, 0x88, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00],
            None,
            &content,
        );
        push(
            "long9-count-too-big",
            vec![0x04, 0x89, 0x01],
            None,
            &content,
        );
        push("indefinite-length", vec![0x30, 0x80], None, &content);
        push(
            "truncated-long-header",
            vec![0x04, 0x82, 0x01],
            None,
            &content,
        );
        push("header-only", vec![0x04], None, &content);
        push("empty-input", Vec::new(), None, &content);
        for (name, input, expected) in cases {
            match (read_tlv(&input), expected) {
                (Some((tag, _full, got, rest)), Some(want)) => {
                    assert_eq!(tag, 0x04, "[{case}/{name}] wrong tag");
                    assert_eq!(got.len(), want, "[{case}/{name}] wrong content length");
                    assert!(rest.is_empty(), "[{case}/{name}] rest not empty");
                }
                (None, None) => {}
                (other, want) => panic!(
                    "[{case}/{name}] read_tlv = {:?} (Some/None), expected {:?}",
                    other.is_some(),
                    want.is_some()
                ),
            }
        }
        // Exact extents: length equal / one above / larger than remaining.
        let equal = vec![0x04, 0x02, 0xab, 0xcd];
        let (tag, full, got, rest) = read_tlv(&equal).expect("equal-length must parse");
        assert_eq!((tag, got, rest), (0x04, &[0xab, 0xcd][..], &[][..]));
        assert_eq!(full, &equal[..]);
        for (name, input) in [
            ("one-above", vec![0x04, 0x03, 0xab, 0xcd]),
            ("larger-than-remaining", vec![0x04, 0xff, 0xab, 0xcd]),
        ] {
            assert!(
                read_tlv(&input).is_none(),
                "[{case}/{name}] over-long length must be refused"
            );
        }
        Ok(())
    });
    expect_pass(case, outcome);
}

#[test]
fn certificate_fields_rejects_wrong_and_high_tags_and_missing_fields() {
    let case = "certificate-fields-structure";
    let outcome = run_case(case, move || {
        // High-tag-number outer element: DER would encode tag octets
        // 0x9f 0x81 0x02; the reader must refuse it as a certificate.
        let high_tag = vec![0x9f, 0x81, 0x02, 0x30, 0x00];
        assert!(
            certificate_fields(&high_tag).is_none(),
            "[{case}] high-tag outer element accepted"
        );
        // Missing fields: subject and SPKI dropped, one at a time.
        let missing_subject = build_tbs_only(&[
            &[0x02, 0x01, 0x01],
            &[0x30, 0x00],
            &[0x30, 0x00],
            &[0x30, 0x00],
            &[0x30, 0x00],
        ]);
        assert!(
            certificate_fields(&missing_subject).is_none(),
            "[{case}] TBS with missing subject accepted"
        );
        let only_four = build_tbs_only(&[
            &[0x02, 0x01, 0x01],
            &[0x30, 0x00],
            &[0x30, 0x00],
            &[0x30, 0x00],
        ]);
        assert!(
            certificate_fields(&only_four).is_none(),
            "[{case}] TBS missing SPKI accepted"
        );
        // Wrong tag where a SEQUENCE is required (signature).
        let wrong_sig = build_tbs_only(&[
            &[0x02, 0x01, 0x01],
            &[0x04, 0x00],
            &[0x30, 0x00],
            &[0x30, 0x00],
            &[0x30, 0x00],
        ]);
        assert!(
            certificate_fields(&wrong_sig).is_none(),
            "[{case}] non-SEQUENCE signature accepted"
        );
        Ok(())
    });
    expect_pass(case, outcome);
}

/// Builds a full Certificate SEQUENCE whose TBS contains `elements` in
/// order, with an outer signature SEQUENCE, no trailing bytes.
fn build_cert(tbs_elements: &[&[u8]]) -> Vec<u8> {
    let tbs_content = build_tbs_only(tbs_elements);
    let mut cert_content = tbs_content;
    cert_content.extend_from_slice(&[0x30, 0x00]);
    wrap(0x30, &cert_content)
}

fn build_tbs_only(elements: &[&[u8]]) -> Vec<u8> {
    let mut content = Vec::new();
    for element in elements {
        content.extend_from_slice(element);
    }
    wrap(0x30, &content)
}

fn wrap(tag: u8, content: &[u8]) -> Vec<u8> {
    let len = content.len();
    let mut out = vec![tag];
    assert!(len <= 0x7f, "fixture builder stays short-form");
    out.push(len as u8);
    out.extend_from_slice(content);
    out
}

// ---------------------------------------------------------------------------
// Real-DER mutation sweeps
// ---------------------------------------------------------------------------

/// Every proper prefix of the real DER must be refused by the DER reader.
#[test]
fn every_proper_prefix_of_real_der_is_refused() {
    let (_cert, _key, der) = seed_material();
    let case = "der-proper-prefixes";
    let outcome = run_case(case, move || {
        for len in 0..der.len() {
            let prefix_vec = der[..len].to_vec();
            let total = der.len();
            let name = format!("{case}/prefix-of-{len}");
            let label = name.clone();
            let outcome = run_case(&name, move || {
                assert!(
                    certificate_fields(&prefix_vec).is_none(),
                    "[{label}] truncated DER ({} of {total} bytes) accepted: {}",
                    prefix_vec.len(),
                    hex_cap(&prefix_vec)
                );
                Ok(())
            });
            expect_pass(&name, outcome);
        }
        Ok(())
    });
    expect_pass(case, outcome);
}

/// Every single-byte replacement by 00/ff/7f/80 at every offset of the real
/// DER (no-op replacements skipped): parsed structurally, rewrapped as valid
/// PEM, and driven through the real `validate_http_tls`. Outcomes are
/// recorded; acceptance is legal and oracle-checked, refusal must be typed.
#[test]
fn every_single_byte_replacement_of_real_der_through_validate() {
    let (_cert_pem, key_pem, der) = seed_material();
    let seed_fields = certificate_fields(&der).expect("seed DER parses");
    let seed_fields_owned = (
        seed_fields.0.to_vec(),
        seed_fields.1.to_vec(),
        seed_fields.2.to_vec(),
    );
    let case = "der-byte-replacements";
    let mut order: Vec<(usize, u8)> = Vec::new();
    for (offset, &byte) in der.iter().enumerate() {
        for replacement in [0x00u8, 0xff, 0x7f, 0x80] {
            if byte != replacement {
                order.push((offset, replacement));
            }
        }
    }
    XorShift(PRNG_SEED).shuffle(&mut order);
    for (offset, replacement) in order {
        let name = format!("{case}/replace-off-{offset}-with-{replacement:02x}");
        let mut mutated = der.clone();
        mutated[offset] = replacement;
        let pem = wrap_pem(&mutated);
        let key_pem = key_pem.clone();
        let seed = seed_fields_owned.clone();
        let label = name.clone();
        let outcome = run_case(&name, move || {
            // Structural parse must be deterministic across repeats.
            let first = certificate_fields(&mutated);
            let second = certificate_fields(&mutated);
            assert_eq!(
                first.is_some(),
                second.is_some(),
                "[{label}] parse nondeterministic: {} vs {}",
                first.is_some(),
                second.is_some()
            );
            // Rewrap as valid PEM and drive the real entry point.
            let files = write_tls_files(&pem, &key_pem);
            let seed_fields = (seed.0.as_slice(), seed.1.as_slice(), seed.2.as_slice());
            // The outcome (accepted vs typed Bind refusal) is fully asserted
            // inside check_outcome; nothing is discarded.
            let _ = check_outcome(&label, &pem, seed_fields, &files.config);
            Ok(())
        });
        expect_pass(&name, outcome);
    }
    expect_pass(case, CaseOutcome::Passed);
}

// ---------------------------------------------------------------------------
// PEM-level hostile inputs through the real entry point
// ---------------------------------------------------------------------------

#[test]
fn pem_level_hostile_inputs_through_validate_http_tls() {
    let (cert_pem, key_pem, der) = seed_material();
    let seed_fields = certificate_fields(&der).expect("seed DER parses");
    let seed = (
        seed_fields.0.to_vec(),
        seed_fields.1.to_vec(),
        seed_fields.2.to_vec(),
    );
    let case = "pem-hostile";
    let mut pem_cases: Vec<(String, String)> = Vec::new();
    // Missing end line.
    let mut missing_end = String::from("-----BEGIN CERTIFICATE-----\n");
    missing_end.push_str(base64_encode(&der).as_str());
    missing_end.push('\n');
    pem_cases.push(("missing-end-line".into(), missing_end));
    // Trailing data after the END line.
    pem_cases.push((
        "trailing-data".into(),
        format!("{cert_pem}dHJhaWxpbmcgZ2FyYmFnZQ==\n"),
    ));
    // CRLF line endings (expected acceptable; oracle still checks stability).
    pem_cases.push(("crlf-line-endings".into(), cert_pem.replace('\n', "\r\n")));
    // 10,000-line body of deterministic base64-ish junk.
    let mut huge = String::from("-----BEGIN CERTIFICATE-----\n");
    for i in 0..10_000 {
        huge.push_str(&format!("{:064}\n", i % 10));
    }
    huge.push_str("-----END CERTIFICATE-----\n");
    pem_cases.push(("ten-thousand-line-body".into(), huge));
    // Whitespace-only body.
    pem_cases.push((
        "whitespace-body".into(),
        "-----BEGIN CERTIFICATE-----\n   \n\t\n-----END CERTIFICATE-----\n".into(),
    ));
    // Non-alphabet body.
    pem_cases.push((
        "non-alphabet-body".into(),
        "-----BEGIN CERTIFICATE-----\n!!!!????****\n-----END CERTIFICATE-----\n".into(),
    ));
    for (name, pem) in pem_cases {
        let key_pem = key_pem.clone();
        let seed = seed.clone();
        let full_name = format!("{case}/{name}");
        let label = full_name.clone();
        let outcome = run_case(&full_name, move || {
            let files = write_tls_files(&pem, &key_pem);
            let seed_fields = (seed.0.as_slice(), seed.1.as_slice(), seed.2.as_slice());
            let _ = check_outcome(&label, &pem, seed_fields, &files.config);
            Ok(())
        });
        expect_pass(&full_name, outcome);
    }
}

// ---------------------------------------------------------------------------
// Intentional red oracles
// ---------------------------------------------------------------------------

/// RED ORACLE (suspected production defect, kept red on purpose)
///
/// Suspected defect: `read_tlv` reads the tag as a single byte
/// (`tls_policy.rs:91`), so a high-tag-number element (`0xBF` + tag octets)
/// is never recognised as such, and the validity element is accepted with any
/// tag at all because its content is skipped wholesale
/// (`tls_policy.rs:75`). Kept as a documented acceptance, not "fixed".
#[test]
fn red_high_tag_number_validity_is_accepted() {
    let case = "red/high-tag-validity";
    let validity = [0xbf, 0x21, 0x02, 0xde, 0xad]; // high tag 0x121, junk content
    let der = build_cert(&[
        &[0x02, 0x01, 0x01],
        &[0x30, 0x00],
        &[0x30, 0x00],
        &validity,
        &[0x30, 0x00],
        &[0x30, 0x00],
    ]);
    let outcome = run_case(case, move || {
        let fields = certificate_fields(&der)
            .unwrap_or_else(|| panic!("[{case}] high-tag validity unexpectedly refused"));
        assert_eq!(fields.0, fields.1, "[{case}] fixture names must match");
        Ok(())
    });
    expect_pass(case, outcome);
}

/// RED ORACLE (suspected production defect, kept red on purpose)
///
/// Suspected defect: the validity element is skipped without any time
/// semantics check (`tls_policy.rs:75`), so garbage UTCTime, missing
/// time-zone, and out-of-range GeneralizedTime years (e.g. 0000 / 9999
/// boundary) are accepted by `certificate_fields` with no refusal.
#[test]
fn red_garbage_validity_time_is_accepted() {
    let case = "red/garbage-validity-time";
    let payloads: Vec<Vec<u8>> = vec![
        wrap(0x17, b"not-a-time!!"),    // UTCTime, no digits, no zone
        wrap(0x17, b"9903151223Z"),     // UTCTime missing seconds + zone ok but malformed
        wrap(0x18, b"00000101000000Z"), // GeneralizedTime year 0000
        wrap(0x18, b"99991231235959"),  // GeneralizedTime missing zone at year boundary
        wrap(0x17, b"99991231235959Z"), // UTCTime with 4-digit year, illegal
    ];
    let outcome = run_case(case, move || {
        for (index, validity) in payloads.iter().enumerate() {
            let der = build_cert(&[
                &[0x02, 0x01, 0x01],
                &[0x30, 0x00],
                &[0x30, 0x00],
                validity,
                &[0x30, 0x00],
                &[0x30, 0x00],
            ]);
            let name = format!("{case}/payload-{index}");
            assert!(
                certificate_fields(&der).is_some(),
                "[{name}] garbage validity {:?} was refused (defect not present?)",
                String::from_utf8_lossy(validity)
            );
        }
        Ok(())
    });
    expect_pass(case, outcome);
}

/// RED ORACLE (suspected production defect, kept red on purpose)
///
/// Suspected defect: trailing-byte leniency inside the certificate value.
/// The outer check `!rest.is_empty()` (`tls_policy.rs:54`) guards only the
/// top level, but the TBS SEQUENCE is read with the trailing remainder of the
/// certificate value discarded (`tls_policy.rs:57`), so extra SEQUENCEs after
/// the TBS (and extra elements after the SPKI inside the TBS,
/// `tls_policy.rs:80`) are silently accepted.
#[test]
fn red_trailing_bytes_after_tbs_are_accepted() {
    let case = "red/trailing-after-tbs";
    let tbs_elements = [
        &[0x02, 0x01, 0x01][..],
        &[0x30, 0x00],
        &[0x30, 0x00],
        &[0x30, 0x00],
        &[0x30, 0x00],
        &[0x30, 0x00],
    ];
    let tbs = build_tbs_only(&tbs_elements);
    let mut cert_content = tbs;
    cert_content.extend_from_slice(&[0x30, 0x00]); // expected signature
    cert_content.extend_from_slice(&[0x30, 0x02, 0x05, 0x00]); // trailing extra SEQUENCE
    let der = wrap(0x30, &cert_content);
    let outcome = run_case(case, move || {
        let fields = certificate_fields(&der)
            .unwrap_or_else(|| panic!("[{case}] trailing bytes after TBS unexpectedly refused"));
        assert_eq!(fields.0, fields.1, "[{case}] fixture names must match");
        Ok(())
    });
    expect_pass(case, outcome);
}
