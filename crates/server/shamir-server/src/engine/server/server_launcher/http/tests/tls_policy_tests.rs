use super::{certificate_fields, validate_http_tls};
use crate::boot::config::TlsConfig;
use std::net::SocketAddr;

#[path = "tls_policy_hostile_tests.rs"]
mod tls_policy_hostile_tests;

fn write_certificate(pem: &str, key_pem: &str) -> (tempfile::TempDir, TlsConfig) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cert.pem");
    std::fs::write(&path, pem).unwrap();
    let key_path = dir.path().join("key.pem");
    std::fs::write(&key_path, key_pem).unwrap();
    (
        dir,
        TlsConfig {
            cert_path: path,
            key_path,
        },
    )
}

#[test]
fn generated_self_issued_certificate_is_rejected_remotely_unless_allowed() {
    let (cert, key) =
        shamir_transport_tcp::tls::generate_self_signed_server_cert(vec!["localhost".into()])
            .unwrap();
    let (_dir, config) = write_certificate(&cert, key.as_str());
    let remote: SocketAddr = "192.0.2.1:443".parse().unwrap();
    assert!(validate_http_tls(&config, remote, false).is_err());
    assert!(validate_http_tls(&config, remote, true).is_ok());
    assert!(validate_http_tls(&config, "127.0.0.1:443".parse().unwrap(), false).is_ok());
}

/// A short-form DER TLV: `tag | length | content`.
fn wrap_tlv(tag: u8, content: &[u8]) -> Vec<u8> {
    let mut out = vec![tag, content.len() as u8];
    out.extend_from_slice(content);
    out
}

/// Well-formed RFC 5280 UTCTime: 260101000000Z.
fn utc_time_tl() -> Vec<u8> {
    wrap_tlv(0x17, b"260101000000Z")
}

/// Well-formed RFC 5280 Validity SEQUENCE: exactly two Time TLVs,
/// notBefore = 260101000000Z, notAfter = 270101000000Z.
fn validity() -> Vec<u8> {
    let not_before = utc_time_tl();
    let not_after = wrap_tlv(0x17, b"270101000000Z");
    let mut content = not_before;
    content.extend_from_slice(&not_after);
    wrap_tlv(0x30, &content)
}

/// Well-formed signatureAlgorithm: SEQUENCE { OID 1.2 } (06 01 2a).
fn signature_algorithm() -> Vec<u8> {
    wrap_tlv(0x30, &[0x06, 0x01, 0x2a])
}

/// Well-formed signatureValue: BIT STRING with 0 unused bits and one
/// content byte (03 02 00 00).
fn signature_value() -> Vec<u8> {
    vec![0x03, 0x02, 0x00, 0x00]
}

/// Wraps `tbs_content` into a complete Certificate SEQUENCE:
/// SEQUENCE { TBS, signatureAlgorithm, signatureValue }.
fn build_certificate(tbs_content: &[u8]) -> Vec<u8> {
    let mut cert_content = wrap_tlv(0x30, tbs_content);
    cert_content.extend_from_slice(&signature_algorithm());
    cert_content.extend_from_slice(&signature_value());
    wrap_tlv(0x30, &cert_content)
}

#[test]
fn distinct_issuer_and_subject_are_not_refused() {
    let names = [0x30, 0x00];
    let other = [0x30, 0x02, 0x31, 0x00];
    let mut tbs_content = vec![0x02, 0x01, 0x01, 0x30, 0x00];
    tbs_content.extend_from_slice(&other);
    tbs_content.extend_from_slice(&validity());
    tbs_content.extend_from_slice(&names);
    tbs_content.extend_from_slice(&[0x30, 0x00]);
    let der = build_certificate(&tbs_content);
    let (issuer, subject, spki) = certificate_fields(&der).unwrap();
    assert_ne!(issuer, subject);
    assert_eq!(spki, &[0x30, 0x00]);
}

/// Permitted RFC 5280 OPTIONAL TBS fields are accepted in their fixed
/// order, each at most once: issuerUniqueID [1] and subjectUniqueID [2]
/// are IMPLICIT primitive BIT STRINGs (tags 0x81/0x82; content is the
/// unused-bits octet 0x00 plus data, so [0x00; 8] is a valid 7-byte
/// value), and extensions [3] is EXPLICIT (tag 0xa3) wrapping a non-empty
/// SEQUENCE of Extension SEQUENCEs; here one Extension: extnID = OID 1.2
/// (06 01 2a), no critical (DEFAULT FALSE omitted), extnValue = OCTET
/// STRING holding one byte (04 01 00). A real certificate carrying
/// extensions must keep parsing.
#[test]
fn optional_tbs_fields_including_extensions_are_not_refused() {
    let issuer_unique_id = wrap_tlv(0x81, &[0x00; 8]);
    let subject_unique_id = wrap_tlv(0x82, &[0x00; 8]);
    let extension = wrap_tlv(0x30, &[0x06, 0x01, 0x2a, 0x04, 0x01, 0x00]);
    let extensions = wrap_tlv(0xa3, &wrap_tlv(0x30, &extension));
    let spki = [0x30, 0x00];
    let mut tbs_content = vec![0x02, 0x01, 0x01, 0x30, 0x00, 0x30, 0x00];
    tbs_content.extend_from_slice(&validity());
    tbs_content.extend_from_slice(&[0x30, 0x00]);
    tbs_content.extend_from_slice(&spki);
    tbs_content.extend_from_slice(&issuer_unique_id);
    tbs_content.extend_from_slice(&subject_unique_id);
    tbs_content.extend_from_slice(&extensions);
    let der = build_certificate(&tbs_content);
    let (issuer, subject, parsed_spki) = certificate_fields(&der).unwrap();
    assert_eq!(issuer, subject, "fixture has no distinct names");
    assert_eq!(parsed_spki, &spki);
}

/// Both RFC 5280 Time forms are accepted inside the Validity SEQUENCE,
/// including the MIXED case: notBefore as GeneralizedTime
/// (YYYYMMDDHHMMSSZ, 14 digits + Z) and notAfter as UTCTime
/// (YYMMDDHHMMSSZ, 12 digits + Z), and the all-GeneralizedTime form.
#[test]
fn mixed_and_generalized_time_forms_are_not_refused() {
    let generalized = wrap_tlv(0x18, b"20260101000000Z"); // 14 digits + Z
    let utc = wrap_tlv(0x17, b"270101000000Z"); // 12 digits + Z
    let spki = [0x30, 0x00];
    for (not_before, not_after, name) in [
        (generalized.clone(), utc, "mixed generalized/utc"),
        (
            generalized.clone(),
            wrap_tlv(0x18, b"20270101000000Z"),
            "all generalized",
        ),
    ] {
        let mut validity_content = not_before;
        validity_content.extend_from_slice(&not_after);
        let validity = wrap_tlv(0x30, &validity_content);
        let mut tbs_content = vec![0x02, 0x01, 0x01, 0x30, 0x00, 0x30, 0x00];
        tbs_content.extend_from_slice(&validity);
        tbs_content.extend_from_slice(&[0x30, 0x00]);
        tbs_content.extend_from_slice(&spki);
        let der = build_certificate(&tbs_content);
        let (issuer, subject, parsed_spki) = certificate_fields(&der)
            .unwrap_or_else(|| panic!("[{name}] valid certificate refused"));
        assert_eq!(issuer, subject, "[{name}] fixture has no distinct names");
        assert_eq!(parsed_spki, &spki, "[{name}] spki mismatch");
    }
}

#[test]
fn malformed_der_is_rejected_without_panicking() {
    for der in [
        &[][..],
        &[0x30][..],
        &[0x30, 0x80][..],
        &[0x30, 0x82, 0xff, 0xff][..],
    ] {
        assert!(certificate_fields(der).is_none());
    }
}

/// Content-level signature checks and the exact Extension shape
/// (`tls_policy.rs` `algorithm_identifier_strict`, `bit_string_strict`,
/// `oid_strict`, `extension_strict`): the certificate-level
/// `signatureAlgorithm` must be `SEQUENCE { algorithm OBJECT IDENTIFIER,
/// parameters ANY OPTIONAL }` (structurally valid OID, well-formed optional
/// parameters, nothing trailing), the `signatureValue` BIT STRING must
/// carry the unused-bits octet plus at least one data byte with <= 7
/// unused bits (zero, if any), and each Extension must be exactly
/// `{ extnID OID, critical BOOLEAN OPTIONAL DEFAULT FALSE, extnValue OCTET
/// STRING }`, fully consumed, with 0..1 parameters — DER omits DEFAULT
/// values, so an explicit `critical FALSE` is refused while an absent or
/// explicit TRUE critical is accepted. Real generated certificates keep
/// parsing:
/// `generated_self_issued_certificate_is_rejected_remotely_unless_allowed`
/// and the hostile-suite positive controls pin rcgen SAN/critical
/// acceptance, and `optional_tbs_fields_including_extensions_are_not_refused`
/// accepts a well-formed extension.
#[test]
fn signature_algorithm_value_and_extension_shapes_are_refused() {
    let oid = &[0x06, 0x01, 0x2a][..]; // OID 1.2
    let octet = &[0x04, 0x01, 0x00][..]; // extnValue OCTET STRING
                                         // Certificate builder: fixed TBS (serialNumber, signature, issuer,
                                         // validity, subject, SPKI) plus `trailing` (e.g. the [3] extensions
                                         // wrapper), then `alg`/`value` as the certificate-level
                                         // signatureAlgorithm/signatureValue pair.
    let build = |trailing: &[u8], alg: &[u8], value: &[u8]| -> Vec<u8> {
        let mut tbs = vec![0x02, 0x01, 0x01, 0x30, 0x00, 0x30, 0x00];
        tbs.extend_from_slice(&validity());
        tbs.extend_from_slice(&[0x30, 0x00, 0x30, 0x00]);
        tbs.extend_from_slice(trailing);
        let mut cert_content = wrap_tlv(0x30, &tbs);
        cert_content.extend_from_slice(alg);
        cert_content.extend_from_slice(value);
        wrap_tlv(0x30, &cert_content)
    };
    let ext = |extension: &[u8]| -> Vec<u8> {
        let trailing = wrap_tlv(0xa3, &wrap_tlv(0x30, &wrap_tlv(0x30, extension)));
        build(&trailing, &signature_algorithm(), &signature_value())
    };
    let alg_oid = wrap_tlv(0x30, oid);
    let alg_null = wrap_tlv(0x30, &[oid, &[0x05, 0x00]].concat());
    let alg_no_oid = wrap_tlv(0x30, &[0x05, 0x00]);
    let alg_dangling = wrap_tlv(0x30, &[0x06, 0x01, 0x80]);
    let alg_empty = wrap_tlv(0x30, &[]);
    let alg_truncated = wrap_tlv(0x30, &[0x06, 0x01, 0x2a, 0x02]);
    let alg_two_params = wrap_tlv(0x30, &[oid, &[0x05, 0x00], &[0x05, 0x00]].concat());
    // (name, certificate DER, must-parse)
    let cases: Vec<(&str, Vec<u8>, bool)> = vec![
        (
            "alg empty sequence",
            build(&[], &alg_empty, &signature_value()),
            false,
        ),
        (
            "alg without required OID",
            build(&[], &alg_no_oid, &signature_value()),
            false,
        ),
        (
            "alg OID empty content",
            build(&[], &wrap_tlv(0x30, &[0x06, 0x00]), &signature_value()),
            false,
        ),
        (
            "alg OID dangling continuation",
            build(&[], &alg_dangling, &signature_value()),
            false,
        ),
        (
            "alg truncated parameter",
            build(&[], &alg_truncated, &signature_value()),
            false,
        ),
        (
            "alg with NULL parameter",
            build(&[], &alg_null, &signature_value()),
            true,
        ),
        (
            "alg with a SECOND parameter",
            build(&[], &alg_two_params, &signature_value()),
            false,
        ),
        (
            "control plain alg/value parse",
            build(&[], &alg_oid, &signature_value()),
            true,
        ),
        (
            "sig value unused-bits octet only",
            build(&[], &alg_oid, &[0x03, 0x01, 0x00]),
            false,
        ),
        (
            "sig value empty BIT STRING contents",
            build(&[], &alg_oid, &[0x03, 0x00]),
            false,
        ),
        (
            "sig value eight unused bits",
            build(&[], &alg_oid, &[0x03, 0x02, 0x08, 0x00]),
            false,
        ),
        (
            "sig value nonzero unused bits",
            build(&[], &alg_oid, &[0x03, 0x02, 0x01, 0xff]),
            false,
        ),
        (
            "extnID not an OID",
            ext(&[&[0x02, 0x01, 0x00], octet].concat()),
            false,
        ),
        (
            "extnID OID dangling continuation",
            ext(&[&[0x06, 0x02, 0x2a, 0x80], octet].concat()),
            false,
        ),
        (
            "extnID OID non-minimal subidentifier",
            ext(&[&[0x06, 0x02, 0x80, 0x01], octet].concat()),
            false,
        ),
        (
            "extnID OID leading 0x80 after a subidentifier",
            ext(&[&[0x06, 0x03, 0x2a, 0x80, 0x01], octet].concat()),
            false,
        ),
        (
            "critical BOOLEAN bad length",
            ext(&[oid, &[0x01, 0x02, 0xff, 0x00], octet].concat()),
            false,
        ),
        (
            "critical BOOLEAN non-boolean",
            ext(&[oid, &[0x01, 0x01, 0x7f], octet].concat()),
            false,
        ),
        ("missing extnValue", ext(oid), false),
        (
            "empty extnValue",
            ext(&[oid, &[0x04, 0x00]].concat()),
            false,
        ),
        (
            "extnValue wrong tag",
            ext(&[oid, &[0x05, 0x00]].concat()),
            false,
        ),
        (
            "trailing bytes after extnValue",
            ext(&[oid, octet, &[0x00]].concat()),
            false,
        ),
        (
            "critical FALSE BOOLEAN DER-refused",
            ext(&[oid, &[0x01, 0x01, 0x00], octet].concat()),
            false,
        ),
        (
            "critical TRUE BOOLEAN accepted",
            ext(&[oid, &[0x01, 0x01, 0xff], octet].concat()),
            true,
        ),
        (
            "control critical omitted accepted",
            ext(&[oid, octet].concat()),
            true,
        ),
    ];
    for (name, der, must_parse) in cases {
        let parsed = certificate_fields(&der);
        assert_eq!(
            parsed.is_some(),
            must_parse,
            "[{name}] unexpected parse outcome"
        );
    }
}
