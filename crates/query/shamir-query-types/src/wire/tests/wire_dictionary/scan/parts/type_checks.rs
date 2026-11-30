use std::collections::BTreeSet;

use super::super::wire_dictionary_scan_source::{Member, ScanEntry};
use super::super::wire_dictionary_scan_tests::{Corpus, SnapAttr, SnapField, SnapshotType};
use super::super::wire_dictionary_scan_typegraph::scan_definition_at;
use super::serde_flags::SerdeFlags;

/// The canonical attribute PAIR set shape shared by the scanner's
/// `SerdeFlags::canonical()` and the snapshot's structured serde objects.
type SnapPairs = BTreeSet<(String, Option<String>)>;

/// The snapshot side of the CHECK 1 attribute compare: the structured
/// objects are ALREADY normalized — map each to its (name, value) pair.
/// No string splitting, no quote trimming: the JSON worker emits values
/// straight from syn tokenization.
fn snap_pairs(serde: &[SnapAttr]) -> SnapPairs {
    serde
        .iter()
        .map(|a| (a.name.clone(), a.value.clone()))
        .collect()
}

fn sets_diff(expected: &SnapPairs, actual: &SnapPairs) -> String {
    let missing: Vec<&(String, Option<String>)> = expected.difference(actual).collect();
    let extra: Vec<&(String, Option<String>)> = actual.difference(expected).collect();
    let mut out = String::new();
    if !missing.is_empty() {
        out.push_str(&format!(" snapshot missing {missing:?};"));
    }
    if !extra.is_empty() {
        out.push_str(&format!(" snapshot has extra {extra:?};"));
    }
    out
}

/// CHECK 1 name comparison is rename-aware: a snapshot field name matches
/// either the Rust identifier or any of its `rename`/`alias` values.
fn name_matches(source: &str, snapshot: &str, flags: &SerdeFlags) -> bool {
    source == snapshot || flags.has_rename(snapshot)
}

/// CHECK 1 driver — order pin for every in-crate snapshot type: derived
/// shape comparisons plus missing-scan mismatches for hand-written types,
/// reporting ALL mismatches in ONE failure. Function-local helpers carrying
/// `unreachable_reason` are not expected in the scan. The driver collects
/// all snapshot entries and asserts empty with the full list.
pub(in super::super) fn check_all_types(c: &Corpus) -> Vec<String> {
    let mut mism = Vec::new();
    for (name, snap) in &c.snapshot.types {
        if snap.crate_name != "shamir-query-types" {
            continue; // deliberately skipped: external type shape is not machine-verified by this crate scan
        }
        if snap.impl_kind == "hand_written" {
            if snap.unreachable_reason.is_empty() && !c.scan.contains_key(name) {
                mism.push(format!("hand-written wire type {name} is in the snapshot but has no scan entry — protocol version change required"));
            }
            continue; // handwritten wire shape has no positional derived-shape comparison
        }
        if !snap.unreachable_reason.is_empty() {
            continue; // function-local/decode-only definitions are verified separately
        }
        if let Err(error) =
            super::super::wire_dictionary_scan_typegraph::snapshot_pinned_path_result(
                name,
                snap,
                c.defining.get(name).map(Vec::as_slice).unwrap_or_default(),
            )
        {
            mism.push(error);
            continue;
        }
        let mut selected_entry = None;
        if snap.unreachable_reason.is_empty()
            && c.defining.get(name).is_some_and(|paths| paths.len() > 1)
        {
            let paths = c.defining.get(name).expect("ambiguity was checked");
            let path = super::super::wire_dictionary_scan_typegraph::snapshot_pinned_path_result(
                name, snap, paths,
            )
            .expect("path was validated immediately above");
            match scan_definition_at(path, name) {
                Ok((Some(rec), _)) => selected_entry = Some(rec),
                Ok((None, _)) => {
                    mism.push(format!(
                        "snapshot path pin for ambiguous wire type {name} selects {}, but no scan entry was found there — \
                         protocol version change required",
                        path.display()
                    ));
                    continue;
                }
                Err(e) => {
                    mism.push(format!("cannot rescan pinned wire type {name}: {e}"));
                    continue;
                }
            }
        }
        let rec = match selected_entry.as_ref().or_else(|| c.scan.get(name)) {
            Some(rec) => rec,
            None => {
                mism.push(format!(
                    "wire type {name} is in the snapshot but no longer defined in the crate — \
                     protocol version change required"
                ));
                continue;
            }
        };
        check_one_type(name, snap, rec, &mut mism);
    }
    mism
}

fn fail(mism: &mut Vec<String>, type_name: &str, position: &str, expected: &str, actual: &str) {
    mism.push(format!(
        "wire type {type_name} at {position}: expected {expected}, actual {actual} — \
         protocol version change required"
    ));
}

/// CHECK 1 — order pin for one derived type. Reports ALL mismatches by
/// pushing into `mism` (never early-returns past a list-length guard).
pub(in super::super) fn check_one_type(
    name: &str,
    snap: &SnapshotType,
    rec: &ScanEntry,
    mism: &mut Vec<String>,
) {
    if rec.kind != snap.kind {
        fail(
            mism,
            name,
            "type kind",
            &format!("kind {}", snap.kind),
            &format!("kind {}", rec.kind),
        );
    }
    // container-level serde attributes: normalized set equality
    let expected = rec.container.canonical();
    let actual = snap_pairs(&snap.serde);
    if expected != actual {
        fail(
            mism,
            name,
            "container serde attributes",
            &format!("exactly {expected:?}"),
            &format!("exactly {actual:?} ({})", sets_diff(&expected, &actual)),
        );
    }
    if snap.kind == "enum" {
        check_variants(name, snap, rec, mism);
    } else {
        // struct / newtype / tuple / unit — all compare their field lists
        check_fields(name, "field list", &snap.fields, &rec.fields, mism);
    }
}

fn check_fields(
    type_name: &str,
    position: &str,
    snap_fields: &[SnapField],
    src_fields: &[Member],
    mism: &mut Vec<String>,
) {
    let snapshot_len = snap_fields.len();
    if snapshot_len > src_fields.len() {
        // The snapshot expects more members: source removal/truncation is a
        // wire change; only source-side trailing appends are allowed.
        fail(
            mism,
            type_name,
            &format!("{position} field list length"),
            &format!(
                "exactly {snapshot_len} fields (append-only: source may only ADD trailing \
                 members; a truncation or field removal — protocol version change required)"
            ),
            &format!(
                "only {} fields (source shortened or truncated)",
                src_fields.len()
            ),
        );
    }
    for i in 0..snap_fields.len().min(src_fields.len()) {
        let snap_field = &snap_fields[i];
        let src = &src_fields[i];
        let position = &format!("{position} field #{i}");
        if !name_matches(&src.name, &snap_field.name, &src.flags) {
            fail(
                mism,
                type_name,
                position,
                &format!("field named `{}`", snap_field.name),
                &format!("field named `{}`", src.name),
            );
        }
        // effective wire name: scanner-computed vs pinned
        if src.wire != snap_field.wire {
            fail(
                mism,
                type_name,
                position,
                &format!("wire name `{}`", snap_field.wire),
                &format!(
                    "wire name `{}` (rename/rename_all computed from source)",
                    src.wire
                ),
            );
        }
        // member type as written in source
        if src.ty != snap_field.ty {
            fail(
                mism,
                type_name,
                position,
                &format!("type `{}`", snap_field.ty),
                &format!("type `{}`", src.ty),
            );
        }
        // full wire-shape attribute set: normalized set equality
        let expected = src.flags.canonical();
        let actual = snap_pairs(&snap_field.serde);
        if expected != actual {
            fail(
                mism,
                type_name,
                &format!("{position} (`{}`) serde attributes", snap_field.name),
                &format!("exactly {expected:?}"),
                &format!("exactly {actual:?} ({})", sets_diff(&expected, &actual)),
            );
        }
    }
    // source entries after the snapshot's last field: append-only, allowed
}

fn check_variants(type_name: &str, snap: &SnapshotType, rec: &ScanEntry, mism: &mut Vec<String>) {
    let snapshot_len = snap.variants.len();
    if snapshot_len > rec.variants.len() {
        // Snapshot-longer is a source removal/truncation, not an append.
        fail(
            mism,
            type_name,
            "variant list length",
            &format!(
                "exactly {snapshot_len} variants (append-only: source may only ADD trailing \
                 variants; a truncation or variant removal — protocol version change required)"
            ),
            &format!(
                "only {} variants (source shortened or truncated)",
                rec.variants.len()
            ),
        );
    }
    for i in 0..snap.variants.len().min(rec.variants.len()) {
        let snap_variant = &snap.variants[i];
        let src = &rec.variants[i];
        let position = &format!("variant #{i}");
        if !name_matches(&src.name, &snap_variant.name, &src.flags) {
            fail(
                mism,
                type_name,
                position,
                &format!("variant named `{}`", snap_variant.name),
                &format!("variant named `{}`", src.name),
            );
        }
        if src.wire != snap_variant.wire {
            fail(
                mism,
                type_name,
                &format!("{position} (`{}`) wire name", snap_variant.name),
                &format!("wire name `{}`", snap_variant.wire),
                &format!(
                    "wire name `{}` (rename/rename_all computed from source)",
                    src.wire
                ),
            );
        }
        if src.shape != snap_variant.shape {
            fail(
                mism,
                type_name,
                &format!("{position} (`{}`) shape", snap_variant.name),
                &format!("shape {}", snap_variant.shape),
                &format!("shape {}", src.shape),
            );
        }
        let expected = src.flags.canonical();
        let actual = snap_pairs(&snap_variant.serde);
        if expected != actual {
            fail(
                mism,
                type_name,
                &format!("{position} (`{}`) serde attributes", snap_variant.name),
                &format!("exactly {expected:?}"),
                &format!("exactly {actual:?} ({})", sets_diff(&expected, &actual)),
            );
        }
        // variant payload fields, same positional + wire-name + attr rules
        check_fields(
            type_name,
            &format!("variant #{} (`{}`)", i, snap_variant.name),
            &snap_variant.fields,
            &src.fields,
            mism,
        );
    }
}
