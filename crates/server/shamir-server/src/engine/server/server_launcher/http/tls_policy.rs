//! Focused policy validation for HTTP TLS certificates.

use std::net::SocketAddr;
use std::sync::Arc;

use hex::encode as hex_encode;
use rustls::pki_types::pem::PemObject;
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use crate::boot::config::TlsConfig;
use crate::server::boot_error::BootError;

/// Validates the first certificate from a single PEM snapshot and builds the
/// server config from that same snapshot and its paired private-key snapshot.
///
/// Certificates issued by a distinct issuer are accepted. Self-issued leaf
/// certificates require explicit permission on remote listeners; permitted
/// remote use logs a SHA-256 pin of the complete SubjectPublicKeyInfo DER.
pub(in crate::engine::server::server_launcher) fn validate_http_tls(
    config: &TlsConfig,
    address: SocketAddr,
    allow_self_signed: bool,
) -> Result<Arc<rustls::ServerConfig>, BootError> {
    let pem = std::fs::read_to_string(&config.cert_path)
        .map_err(|error| BootError::Bind(format!("HTTP TLS certificate read: {error}")))?;
    let cert = rustls::pki_types::CertificateDer::pem_slice_iter(pem.as_bytes())
        .next()
        .ok_or_else(|| BootError::Bind("HTTP TLS certificate PEM contains no certificate".into()))?
        .map_err(|error| BootError::Bind(format!("HTTP TLS certificate PEM: {error}")))?;
    let (issuer, subject, spki) = certificate_fields(cert.as_ref()).ok_or_else(|| {
        BootError::Bind("HTTP TLS certificate has malformed DER structure".into())
    })?;
    if issuer == subject && !address.ip().is_loopback() && !allow_self_signed {
        return Err(BootError::Bind(
            "remote HTTP TLS listener refuses self-issued certificate; set allow_self_signed"
                .into(),
        ));
    }
    if issuer == subject && !address.ip().is_loopback() {
        let pin = hex_encode(Sha256::digest(spki));
        tracing::warn!(%address, spki_sha256 = %pin, "HTTP TLS self-issued certificate explicitly allowed");
    }
    let key_pem = Zeroizing::new(
        std::fs::read_to_string(&config.key_path)
            .map_err(|error| BootError::Bind(format!("HTTP TLS key read: {error}")))?,
    );
    shamir_transport_tcp::tls::make_server_config_from_pem(&pem, key_pem.as_str())
        .map_err(|error| BootError::Bind(format!("HTTP TLS config: {error}")))
}

fn certificate_fields(der: &[u8]) -> Option<(&[u8], &[u8], &[u8])> {
    let (tag, _, cert_value, rest) = read_tlv(der)?;
    if tag != 0x30 || !rest.is_empty() {
        return None;
    }
    // X.509 Certificate ::= SEQUENCE { tbsCertificate, signatureAlgorithm,
    // signatureValue }: exactly those three elements, in that order, with
    // nothing trailing.
    let (tag, _, tbs, rest) = read_tlv(cert_value)?;
    if tag != 0x30 {
        return None;
    }
    let (tag, _, signature_algorithm, rest) = read_tlv(rest)?;
    if tag != 0x30 || !algorithm_identifier_strict(signature_algorithm) {
        return None;
    }
    // signatureValue is a BIT STRING (tag 0x03): the content must carry the
    // unused-bits octet plus at least one signature byte, with valid
    // unused-bits constraints.
    let (tag, _, signature_value, rest) = read_tlv(rest)?;
    if tag != 0x03 || !bit_string_strict(signature_value) || !rest.is_empty() {
        return None;
    }
    tbs_fields_strict(tbs)
}

/// `AlgorithmIdentifier ::= SEQUENCE { algorithm OBJECT IDENTIFIER,
/// parameters ANY OPTIONAL }`: the required `algorithm` element must be a
/// structurally valid OID, followed by ZERO OR ONE parameter value (the
/// OPTIONAL is 0..1, never a list); a second value or any trailing data is
/// a refusal.
fn algorithm_identifier_strict(content: &[u8]) -> bool {
    let (tag, algorithm, rest) = match read_tlv(content) {
        Some((tag, _, content, rest)) => (tag, content, rest),
        None => return false,
    };
    if tag != 0x06 || !oid_strict(algorithm) {
        return false;
    }
    match read_tlv(rest) {
        // No parameters, or exactly one well-formed parameter value.
        None => rest.is_empty(),
        Some((_, _, _, remaining)) => remaining.is_empty(),
    }
}

/// Structurally valid OBJECT IDENTIFIER content: at least one byte, the
/// final byte terminates a subidentifier (high bit clear), and no
/// subidentifier uses non-minimal base-128 padding (a 0x80 byte that
/// carries no value bits).
fn oid_strict(content: &[u8]) -> bool {
    if content.is_empty() || content[content.len() - 1] & 0x80 != 0 {
        return false;
    }
    // Every base-128 subidentifier must terminate (guaranteed by the final
    // byte check) and be MINIMALLY encoded: a subidentifier must not begin
    // with a `0x80` octet, which carries no value bits (e.g. `06 02 80 01`).
    // A subidentifier STARTS after the previous one TERMINATED (continuation
    // bit clear), so `subidentifier_start` is set when `byte & 0x80 == 0`.
    let mut subidentifier_start = true;
    for &byte in content {
        if subidentifier_start && byte == 0x80 {
            return false;
        }
        subidentifier_start = byte & 0x80 == 0;
    }
    true
}

/// BIT STRING content: the unused-bits octet plus at least one data byte;
/// at most 7 unused bits; if bits are unused, they must be zero in the
/// final data byte (DER requirement).
fn bit_string_strict(content: &[u8]) -> bool {
    let (unused_bits, data) = match content.split_first() {
        Some((unused_bits, data)) => (*unused_bits, data),
        None => return false,
    };
    if unused_bits > 7 || data.is_empty() {
        return false;
    }
    if unused_bits == 0 {
        return true;
    }
    let mask = 0xffu8 >> (8 - unused_bits);
    data[data.len() - 1] & mask == 0
}

/// Walks the TBS SEQUENCE with strict DER consumption (RFC 5280
/// TBSCertificate): every structural element must be a well-formed SEQUENCE
/// in the fixed order (optional [0] version, serialNumber, signature,
/// issuer, validity, subject, subjectPublicKeyInfo), the validity element
/// must be a Validity SEQUENCE of exactly two well-formed UTCTime or
/// GeneralizedTime TLVs (`validity_sequence_strict`), and after the SPKI
/// the only legal trailing elements are the OPTIONAL issuerUniqueID [1]
/// (IMPLICIT BIT STRING, tag 0x81), subjectUniqueID [2] (tag 0x82) and
/// extensions [3] (EXPLICIT, tag 0xa3 wrapping a non-empty SEQUENCE of
/// Extension SEQUENCEs), each at most once and in that order. Anything
/// else trailing — or a duplicate/out-of-order optional field — is a
/// refusal.
fn tbs_fields_strict(tbs: &[u8]) -> Option<(&[u8], &[u8], &[u8])> {
    let mut fields = tbs;
    if fields.first() == Some(&0xa0) {
        let (_, _, _, remaining) = read_tlv(fields)?;
        fields = remaining;
    }
    let (_, _, _, fields) = read_tlv(fields)?; // serialNumber
                                               // TBS `signature` AlgorithmIdentifier: SEQUENCE tag only here; the
                                               // content-level AlgorithmIdentifier checks are pinned on the
                                               // certificate-level `signatureAlgorithm`/`signatureValue` pair below
                                               // (`algorithm_identifier_strict`), where the correction applies.
    let (tag, _, _, fields) = read_tlv(fields)?; // signature
    if tag != 0x30 {
        return None;
    }
    let (tag, issuer, _, fields) = read_tlv(fields)?;
    if tag != 0x30 {
        return None;
    }
    let (tag, _, validity, fields) = read_tlv(fields)?;
    if tag != 0x30 || !validity_sequence_strict(validity) {
        return None;
    }
    let (tag, subject, _, fields) = read_tlv(fields)?;
    if tag != 0x30 {
        return None;
    }
    let (tag, spki, _, rest) = read_tlv(fields)?;
    if tag != 0x30 || !tbs_optional_fields_strict(rest) {
        return None;
    }
    Some((issuer, subject, spki))
}

/// Validates the OPTIONAL fields permitted after the SPKI by RFC 5280, in
/// their fixed order, each at most once: issuerUniqueID [1] (0x81) and
/// subjectUniqueID [2] (0x82) are IMPLICIT primitive BIT STRINGs with
/// non-empty content, and extensions [3] (0xa3, EXPLICIT) must wrap a
/// non-empty SEQUENCE of Extension SEQUENCEs
/// (`Extensions ::= SEQUENCE SIZE (1..MAX) OF Extension`). Unknown tags,
/// duplicates and out-of-order fields are refusals; the whole TBS must be
/// consumed.
fn tbs_optional_fields_strict(rest: &[u8]) -> bool {
    let mut trailing = rest;
    let mut seen_issuer_unique_id = false;
    let mut seen_subject_unique_id = false;
    let mut seen_extensions = false;
    while !trailing.is_empty() {
        let (tag, content, remaining) = match read_tlv(trailing) {
            Some((tag, _, content, remaining)) => (tag, content, remaining),
            None => return false,
        };
        match tag {
            0x81 if !seen_issuer_unique_id && !seen_subject_unique_id && !seen_extensions => {
                seen_issuer_unique_id = true;
                if !bit_string_strict(content) {
                    return false;
                }
            }
            0x82 if !seen_subject_unique_id && !seen_extensions => {
                seen_subject_unique_id = true;
                if !bit_string_strict(content) {
                    return false;
                }
            }
            0xa3 if !seen_extensions => {
                seen_extensions = true;
                if !extensions_sequence_strict(content) {
                    return false;
                }
            }
            _ => return false,
        }
        trailing = remaining;
    }
    true
}

/// The [3] EXPLICIT wrapper must contain a non-empty SEQUENCE whose every
/// element is a strict Extension (`Extension ::= SEQUENCE { extnID OBJECT
/// IDENTIFIER, critical BOOLEAN OPTIONAL, extnValue OCTET STRING }`, fully
/// consumed — see [`extension_strict`]):
/// `Extensions ::= SEQUENCE SIZE (1..MAX) OF Extension` forbids the empty
/// extension list.
fn extensions_sequence_strict(content: &[u8]) -> bool {
    let (tag, extensions, inner_rest) = match read_tlv(content) {
        Some((tag, _, content, rest)) => (tag, content, rest),
        None => return false,
    };
    if tag != 0x30 || !inner_rest.is_empty() || extensions.is_empty() {
        return false;
    }
    let mut remainder = extensions;
    while !remainder.is_empty() {
        let (extension_tag, extension, remaining) = match read_tlv(remainder) {
            Some((tag, _, content, rest)) => (tag, content, rest),
            None => return false,
        };
        if extension_tag != 0x30 || !extension_strict(extension) {
            return false;
        }
        remainder = remaining;
    }
    true
}

/// One Extension, exactly and fully consumed:
/// `Extension ::= SEQUENCE { extnID OBJECT IDENTIFIER, critical BOOLEAN
/// OPTIONAL DEFAULT FALSE, extnValue OCTET STRING }` — a structurally
/// valid OID, then DER DEFAULT handling: an explicit `critical FALSE` is
/// a refusal (DEFAULT values MUST be omitted in DER), only an explicit
/// `critical TRUE` (01 01 ff) or an omitted critical octet is accepted,
/// then a well-formed OCTET STRING carrying the DER-encoded extension
/// value, and nothing following.
fn extension_strict(extension: &[u8]) -> bool {
    let (tag, extn_id, rest) = match read_tlv(extension) {
        Some((tag, _, content, rest)) => (tag, content, rest),
        None => return false,
    };
    if tag != 0x06 || !oid_strict(extn_id) {
        return false;
    }
    let mut rest = rest;
    if rest.first() == Some(&0x01) {
        let (tag, critical, remaining) = match read_tlv(rest) {
            Some((tag, _, critical, remaining)) => (tag, critical, remaining),
            None => return false,
        };
        if tag != 0x01 || critical.len() != 1 || critical[0] != 0xff {
            return false;
        }
        rest = remaining;
    }
    let (tag, value, remaining) = match read_tlv(rest) {
        Some((tag, _, value, remaining)) => (tag, value, remaining),
        None => return false,
    };
    // extnValue carries DER-encoded extension data: it must be a
    // well-formed OCTET STRING with NON-EMPTY content, fully consumed.
    tag == 0x04 && !value.is_empty() && remaining.is_empty()
}

/// Strict RFC 5280 Validity: a SEQUENCE containing EXACTLY two Time TLVs
/// (`notBefore`, `notAfter`, in that order, nothing else). Each Time must
/// be a well-formed UTCTime or GeneralizedTime.
fn validity_sequence_strict(content: &[u8]) -> bool {
    let mut remainder = content;
    let mut times = 0usize;
    while !remainder.is_empty() {
        let (tag, time, remaining) = match read_tlv(remainder) {
            Some((tag, _, content, rest)) => (tag, content, rest),
            None => return false,
        };
        if !validity_time_is_well_formed(tag, time) {
            return false;
        }
        times += 1;
        remainder = remaining;
    }
    times == 2
}

/// Strict RFC 5280 time validation: UTCTime is exactly YYMMDDHHMMSSZ (13
/// ASCII bytes, two-digit year: 00-49 -> 20xx, 50-99 -> 19xx);
/// GeneralizedTime is exactly YYYYMMDDHHMMSSZ (15 ASCII bytes, four-digit
/// year, year not 0000). No fractional seconds and no offsets in either
/// form; the calendar is validated for real (leap years, month lengths, so
/// February 31 or April 31 are refusals) and the clock fields are
/// range-checked; the terminating zone byte must be `Z`.
fn validity_time_is_well_formed(tag: u8, content: &[u8]) -> bool {
    let (digits, year_len) = match tag {
        0x17 => (content, 2usize),
        0x18 => (content, 4usize),
        _ => return false,
    };
    let zone = match digits.split_last() {
        Some((b'Z', digits)) => digits,
        _ => return false,
    };
    // UTCTime: YYMMDDHHMMSSZ -> 12 digits (10 + 2-digit year);
    // GeneralizedTime: YYYYMMDDHHMMSSZ -> 14 digits (10 + 4-digit year).
    if zone.len() != 10 + year_len || !zone.iter().all(u8::is_ascii_digit) {
        return false;
    }
    let num = |slice: &[u8]| -> usize {
        slice
            .iter()
            .fold(0usize, |acc, b| acc * 10 + usize::from(b - b'0'))
    };
    let year = match year_len {
        2 => {
            let two_digit = num(&zone[..2]);
            if two_digit >= 50 {
                1900 + two_digit
            } else {
                2000 + two_digit
            }
        }
        _ => num(&zone[..4]),
    };
    let month = num(&zone[year_len..year_len + 2]);
    let day = num(&zone[year_len + 2..year_len + 4]);
    let hour = num(&zone[year_len + 4..year_len + 6]);
    if year == 0 || !(1..=12).contains(&month) || day == 0 || day > days_in_month(year, month) {
        return false;
    }
    if hour > 23 {
        return false;
    }
    let rest = &zone[year_len + 6..];
    let (minute, second) = (num(&rest[..2]), num(&rest[2..]));
    minute <= 59 && second <= 59
}

/// Days in `month` (1-12) of `year`, honouring the Gregorian leap-year
/// rule (divisible by 4, except centuries unless divisible by 400).
fn days_in_month(year: usize, month: usize) -> usize {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400)) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

type Tlv<'a> = (u8, &'a [u8], &'a [u8], &'a [u8]);

/// Returns tag, complete TLV, content, and unconsumed input.
fn read_tlv(input: &[u8]) -> Option<Tlv<'_>> {
    let tag = *input.first()?;
    let first_len = *input.get(1)?;
    let (length, header) = if first_len & 0x80 == 0 {
        (usize::from(first_len), 2usize)
    } else {
        let count = usize::from(first_len & 0x7f);
        if count == 0 || count > std::mem::size_of::<usize>() {
            return None;
        }
        let length_bytes = input.get(2..2usize.checked_add(count)?)?;
        if length_bytes.first() == Some(&0) {
            return None;
        }
        let mut length = 0usize;
        for byte in length_bytes {
            length = length.checked_mul(256)?.checked_add(usize::from(*byte))?;
        }
        if length < 128 {
            return None;
        }
        (length, 2usize.checked_add(count)?)
    };
    let end = header.checked_add(length)?;
    let content = input.get(header..end)?;
    let rest = input.get(end..)?;
    Some((tag, input.get(..end)?, content, rest))
}

#[cfg(test)]
#[path = "tests/tls_policy_tests.rs"]
mod tests;
