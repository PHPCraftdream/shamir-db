//! Real-graph fixture and traversal unit tests for the wire-dictionary
//! pinning test (WIRE-DICT-1). Split out of
//! `wire_dictionary_scan_tests.rs` (file size cap): these tests prove the
//! truncation/append rule (CHECK 1) and the completeness machinery (CHECK
//! 2) non-vacuous against an ACTUAL scan of a minimal source fixture
//! through the REAL `collect_items` + REAL checks, plus unit tests for
//! `type_graph_edges` and the hand-built-graph traversal.
//!
//! TRUNCATION SEMANTICS (design, pinned here): a source SHORTER than the
//! snapshot is a REMOVAL and fails ("protocol version change required");
//! the ONLY tolerated length difference is a source with MORE trailing
//! members (pure APPEND, asserted to PASS); a member missing from the
//! MIDDLE fails; a REORDER fails.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use super::wire_dictionary_scan_source::{collect_items, ScanEntry};
use super::wire_dictionary_scan_tests::verify_decode_helpers;
use super::wire_dictionary_scan_tests::{
    check_completeness, check_one_type, check_snapshot_sanity, reachable, Corpus, SnapField,
    SnapHelper, Snapshot, SnapshotType, FIXED_ROOTS, PRIMITIVES,
};
use super::wire_dictionary_scan_typegraph::reachable_syn;

#[test]
fn fixture_missing_decode_helper_name_fails_real_verifier() {
    let mut owner = fixture_snap_type("struct", vec![]);
    owner.decode_helpers.push(SnapHelper {
        name: "MissingFixtureHelper".to_string(),
        file: "crates/query/shamir-query-types/src/wire/tests/wire_dictionary/wire_dictionary_scan_fixture_tests.rs".to_string(),
    });
    let snapshot = Snapshot {
        schema_version: 1,
        roots: fixture_roots(),
        types: BTreeMap::from([("FixtureOwner".to_string(), owner)]),
    };
    let err = verify_decode_helpers(&snapshot)
        .expect_err("a decode helper missing from its named file must fail verification");
    assert!(
        err.contains("FixtureOwner")
            && err.contains("MissingFixtureHelper")
            && err.contains("wire_dictionary_scan_fixture_tests.rs"),
        "failure must name owner, helper, and fixture path, got: {err}"
    );
}
type FixtureScan = (
    BTreeMap<String, ScanEntry>,
    BTreeMap<String, String>,
    BTreeMap<String, Vec<std::path::PathBuf>>,
);

/// Two INDEPENDENT leaf edges: DbRequest → A → B (via `Vec<B>` generic AND
/// `(B, u32)` tuple) and DbResponse → C. Each leaf is reachable ONLY
/// through its own edge, so the fail cases below isolate exactly one edge.
const FIXTURE_SRC: &str = "mod m { \
    pub struct DbRequest { a: A } \
    pub struct DbResponse { c: C } \
    pub struct A { b: Vec<B>, pair: (B, u32) } \
    pub struct B { x: u32 } \
    pub struct C { y: u32 } \
}";

/// The SAME graph with the MIDDLE field `b` removed from A (source shorter
/// by one member at position 0, `pair` shifted to #0).
const FIXTURE_SRC_MIDDLE_REMOVED: &str = "mod m { \
    pub struct DbRequest { a: A } \
    pub struct DbResponse { c: C } \
    pub struct A { pair: (B, u32) } \
    pub struct B { x: u32 } \
    pub struct C { y: u32 } \
}";

/// The fixture graph WITHOUT DbRequest — used to prove the root-definition
/// sanity rule (a seeded root name with no scanned definition fails).
const FIXTURE_SRC_NO_ROOT: &str = "mod m { \
    pub struct DbResponse { c: C } \
    pub struct A { b: B } \
    pub struct B { x: u32 } \
    pub struct C { y: u32 } \
}";

fn scan_of(src: &str) -> FixtureScan {
    scan_sources(&[(PathBuf::from("fixture.rs"), src)])
}

fn scan_sources(sources: &[(PathBuf, &str)]) -> FixtureScan {
    let mut scan = BTreeMap::new();
    let mut aliases = BTreeMap::new();
    let mut defining: BTreeMap<String, Vec<PathBuf>> = BTreeMap::new();
    let mut errs = Vec::new();
    for (path, src) in sources {
        let file = syn::parse_file(src).expect("fixture parses");
        collect_items(
            &file.items,
            &mut scan,
            &mut aliases,
            &mut defining,
            path,
            &mut errs,
        );
    }
    assert!(errs.is_empty(), "fixture scan errors: {errs:?}");
    (scan, aliases, defining)
}

fn fixture_scan() -> FixtureScan {
    scan_of(FIXTURE_SRC)
}

fn fixture_snap_type(kind: &str, fields: Vec<SnapField>) -> SnapshotType {
    SnapshotType {
        crate_name: "shamir-query-types".to_string(),
        path: Some("fixture.rs".to_string()),
        kind: kind.to_string(),
        impl_kind: "derived".to_string(),
        verdict: "named".to_string(),
        reason: String::new(),
        unreachable_reason: String::new(),
        decode_helpers: Vec::new(),
        requires: Vec::new(),
        serde: Vec::new(),
        fields,
        variants: Vec::new(),
    }
}

fn fixture_snap_field(name: &str, ty: &str) -> SnapField {
    SnapField {
        name: name.to_string(),
        wire: name.to_string(),
        ty: ty.to_string(),
        serde: Vec::new(),
    }
}

fn fixture_roots() -> Vec<String> {
    FIXED_ROOTS.iter().map(|r| r.to_string()).collect()
}

/// CHECK 1 fixture harness: real scan of the given source, a snapshot for A
/// that pins the given field list, then the REAL `check_one_type`
/// collector. Returns all collected mismatch strings (empty = passes).
fn check_fixture_a_src(src: &str, snap_fields: Vec<SnapField>) -> Vec<String> {
    let (scan, _aliases, _defining) = scan_of(src);
    let rec = scan.get("A").expect("fixture defines A");
    let snap = fixture_snap_type("struct", snap_fields);
    let mut mism = Vec::new();
    check_one_type("A", &snap, rec, &mut mism);
    mism
}

fn check_fixture_a(snap_fields: Vec<SnapField>) -> Vec<String> {
    check_fixture_a_src(FIXTURE_SRC, snap_fields)
}

/// A fixture Corpus with the given leaf REMOVED from the snapshot (all
/// other fixture types present) — the input for the per-edge fail cases.
fn fixture_corpus_without_leaf(leaf: &str) -> Corpus {
    let (scan, aliases, defining) = fixture_scan();
    let mut types = BTreeMap::new();
    for name in ["DbRequest", "DbResponse", "A", "B", "C"] {
        if name == leaf {
            continue;
        }
        types.insert(name.to_string(), fixture_snap_type("struct", vec![]));
    }
    Corpus {
        scan,
        aliases,
        defining,
        snapshot: Snapshot {
            schema_version: 1,
            roots: fixture_roots(),
            types,
        },
    }
}

/// EDGE ISOLATION (i): the B leaf removed from the snapshot while still
/// reachable through A's `Vec<B>` + `(B, u32)` edges must FAIL completeness
/// naming B — and ONLY B: C's own edge is intact, so C stays
/// reachable-and-passing (the failure names no C entry).
#[test]
fn fixture_missing_leaf_b_fails_completeness_isolated() {
    let c = fixture_corpus_without_leaf("B");
    check_snapshot_sanity(&c).unwrap_or_else(|e| panic!("sanity should pass: {e}"));
    let err = check_completeness(&c).expect_err("missing reachable B must fail completeness");
    assert!(
        err.contains("B") && err.contains("missing"),
        "failure must name the missing type B, got: {err}"
    );
    assert!(
        !err.contains("wire type C"),
        "C's edge is intact — the failure must not implicate C, got: {err}"
    );
}

/// EDGE ISOLATION (ii): the C leaf removed (reachable ONLY through
/// DbResponse's `c: C` edge) must FAIL completeness naming C and ONLY C —
/// B's edge is untouched.
#[test]
fn fixture_missing_leaf_c_fails_completeness_isolated() {
    let c = fixture_corpus_without_leaf("C");
    check_snapshot_sanity(&c).unwrap_or_else(|e| panic!("sanity should pass: {e}"));
    let err = check_completeness(&c).expect_err("missing reachable C must fail completeness");
    assert!(
        err.contains("wire type C"),
        "failure must name the missing type C, got: {err}"
    );
    assert!(
        !err.contains("wire type B"),
        "B's edge is intact — the failure must not implicate B, got: {err}"
    );
}

/// EDGE ISOLATION (pass case): with BOTH leaves present the REAL checks
/// pass — each fail case above is the same corpus minus exactly one leaf.
#[test]
fn fixture_complete_graph_with_both_leaves_passes_real_checks() {
    let (scan, aliases, defining) = fixture_scan();
    let mut types = BTreeMap::new();
    for name in ["DbRequest", "DbResponse", "A", "B", "C"] {
        types.insert(name.to_string(), fixture_snap_type("struct", vec![]));
    }
    let c = Corpus {
        scan,
        aliases,
        defining,
        snapshot: Snapshot {
            schema_version: 1,
            roots: fixture_roots(),
            types,
        },
    };
    check_snapshot_sanity(&c).unwrap_or_else(|e| panic!("{e}"));
    check_completeness(&c).unwrap_or_else(|e| panic!("{e}"));
}

/// ROOT SANITY (i): an empty-roots snapshot must FAIL sanity (completeness
/// would still run from the FIXED roots — it is never driven by the
/// snapshot's list).
#[test]
fn fixture_empty_roots_fail_sanity() {
    let (scan, aliases, defining) = fixture_scan();
    let types: BTreeMap<String, SnapshotType> = BTreeMap::new();
    let c = Corpus {
        scan,
        aliases,
        defining,
        snapshot: Snapshot {
            schema_version: 1,
            roots: Vec::new(),
            types,
        },
    };
    let err = check_snapshot_sanity(&c).expect_err("empty roots must fail sanity");
    assert!(err.contains("roots"), "failure must name roots, got: {err}");
}

/// ROOT SANITY (ii): a seeded root name WITHOUT a scanned definition fails
/// sanity — a root the traversal cannot start from.
#[test]
fn fixture_root_without_definition_fails_sanity() {
    // The scan defines DbResponse but NOT DbRequest; roots must still be
    // exactly the fixed set to reach this rule, so the set passes and the
    // missing definition is what fires.
    let (scan, aliases, defining) = scan_of(FIXTURE_SRC_NO_ROOT);
    let mut types = BTreeMap::new();
    for name in ["DbResponse", "A", "B", "C"] {
        types.insert(name.to_string(), fixture_snap_type("struct", vec![]));
    }
    let c = Corpus {
        scan,
        aliases,
        defining,
        snapshot: Snapshot {
            schema_version: 1,
            roots: fixture_roots(),
            types,
        },
    };
    let err = check_snapshot_sanity(&c).expect_err("undefined root must fail sanity");
    assert!(
        err.contains("DbRequest") && err.contains("no definition"),
        "failure must name the undefined root, got: {err}"
    );
}

// ---------------------------------------------------------------------------
// CHECK 1 length-rule fixtures: pure APPEND tolerated; removal / truncation
// / reorder all fail. All through the REAL `collect_items` scan + REAL
// `check_one_type` mismatch collector.
// ---------------------------------------------------------------------------

/// APPEND: the source (b, pair) may carry MORE trailing members than the
/// snapshot pins — the ONLY tolerated length difference, BY DESIGN.
#[test]
fn fixture_appended_trailing_field_passes() {
    // Snapshot pins only the first source field; `pair` is a trailing
    // source APPEND (a snapshot shorter than the source at the TAIL).
    let mism = check_fixture_a(vec![fixture_snap_field("b", "Vec<B>")]);
    assert!(
        mism.is_empty(),
        "a trailing source APPEND must be tolerated, got: {mism:?}"
    );
}

/// REMOVAL: the source is SHORTER than the snapshot — the snapshot expects
/// a member the source no longer declares at that position. That is a
/// REMOVAL and must fail ("protocol version change required"); a snapshot
/// shorter than the source at the tail is the APPEND case above and is
/// tolerated BY DESIGN.
#[test]
fn fixture_source_shortened_fails() {
    // Snapshot pins (b, pair, extra): longer than the source's (b, pair) —
    // i.e. the source is shorter than the snapshot by one member, which is
    // a removal, never a tolerated tail difference.
    let fields = vec![
        fixture_snap_field("b", "Vec<B>"),
        fixture_snap_field("pair", "(B, u32)"),
        fixture_snap_field("extra", "u64"), // source has no #2
    ];
    let mism = check_fixture_a(fields);
    assert!(
        !mism.is_empty(),
        "a source shorter than the snapshot (removal) must fail"
    );
    assert!(
        mism.iter()
            .any(|m| m.contains("protocol version change required")),
        "removal failure must demand a protocol version change, got: {mism:?}"
    );
    assert!(
        mism.iter().any(|m| m.contains("field list length")),
        "failure must be the field-list-length guard, got: {mism:?}"
    );
}

/// MIDDLE REMOVAL: the source no longer declares `b` at position 0, so it
/// is SHORTER than the snapshot (b, pair) — the removal guard must fire AND
/// no positional compare may silently re-align `pair` to snapshot #0.
#[test]
fn fixture_middle_removal_fails() {
    let mism = check_fixture_a_src(
        FIXTURE_SRC_MIDDLE_REMOVED,
        vec![
            fixture_snap_field("b", "Vec<B>"),
            fixture_snap_field("pair", "(B, u32)"),
        ],
    );
    assert!(
        !mism.is_empty(),
        "a middle removal (source shortened) must fail"
    );
    assert!(
        mism.iter()
            .any(|m| m.contains("protocol version change required")),
        "removal failure must demand a protocol version change, got: {mism:?}"
    );
}

/// REORDER: same members, different order — the positional compare fails
/// on position 0 and reports ALL positional mismatches (collector, not
/// early-return).
#[test]
fn fixture_reorder_fails() {
    let mism = check_fixture_a(vec![
        fixture_snap_field("pair", "(B, u32)"),
        fixture_snap_field("b", "Vec<B>"),
    ]);
    assert!(
        mism.len() >= 2,
        "reorder must report at least the two swapped positions (all mismatches), got: {mism:?}"
    );
    assert!(
        mism.iter().any(|m| m.contains("field #0")) && mism.iter().any(|m| m.contains("field #1")),
        "reorder failure must name BOTH swapped positions, got: {mism:?}"
    );
}

/// Scan fixture source through the real collector and return every error.
fn fixture_scan_errors(src: &str) -> Vec<String> {
    let file = syn::parse_file(src).expect("fixture parses");
    let mut scan = BTreeMap::new();
    let mut aliases = BTreeMap::new();
    let mut defining = BTreeMap::new();
    let mut errs = Vec::new();
    collect_items(
        &file.items,
        &mut scan,
        &mut aliases,
        &mut defining,
        Path::new("fixture.rs"),
        &mut errs,
    );
    errs
}

/// FAIL CLOSED (cfg(test)): a serde-free struct is not known to be
/// unreachable from the wire graph, so item-level cfg(test) must fail too.
#[test]
fn fixture_cfg_test_on_struct_fails_scan() {
    let errs = fixture_scan_errors("mod m { #[cfg(test)] pub struct DbRequest { a: u32 } }");
    assert!(
        errs.iter().any(|e| {
            e.contains("fixture.rs") && e.contains("cfg") && e.contains("struct DbRequest")
        }),
        "failure must name the source path and struct shape, got: {errs:?}"
    );
}

/// FAIL CLOSED (cfg): cfg and cfg_attr on fields must both be reported by
/// the real collector with their source path and field shape.
#[test]
fn fixture_cfg_and_cfg_attr_on_fields_fail_scan() {
    for (attr, cfg_kind) in [
        ("#[cfg(test)]", "cfg"),
        ("#[cfg_attr(test, serde(default))]", "cfg_attr"),
    ] {
        let src = format!("mod m {{ pub struct DbRequest {{ {attr} a: u32 }} }}");
        let errs = fixture_scan_errors(&src);
        assert!(
            errs.iter().any(|e| {
                e.contains("fixture.rs") && e.contains(cfg_kind) && e.contains("DbRequest.a")
            }),
            "failure must name source path and field shape for {attr}, got: {errs:?}"
        );
    }
}

/// FAIL CLOSED (cfg): a wire type gated by a non-`cfg(test)` predicate
/// fails the REAL scan (`collect_items`), with the file and the shape in
/// the error.
#[test]
fn fixture_cfg_gated_wire_type_fails_scan() {
    let src = "mod m { \
        #[cfg(feature = \"magic\")] \
        pub struct DbRequest { a: u32 } \
    }";
    let errs = fixture_scan_errors(src);
    assert!(
        !errs.is_empty(),
        "a cfg-gated wire type must fail the scan, got errors {errs:?}"
    );
    assert!(
        errs.iter().any(|e| e.contains("cfg")
            && e.contains("fixture.rs")
            && e.contains("struct DbRequest")),
        "failure must name the file and cfg shape, got: {errs:?}"
    );
}

// ---------------------------------------------------------------------------
// Unit tests for the completeness traversal itself (hand-built graphs)
// ---------------------------------------------------------------------------

#[test]
fn completeness_traversal_fails_on_a_missing_type() {
    // A → B → Missing: the closure MUST surface "Missing", so the
    // production completeness check would fail on this graph.
    let mut defs = BTreeMap::new();
    defs.insert(
        "A".to_string(),
        vec![("field b".to_string(), "B".to_string())],
    );
    defs.insert(
        "B".to_string(),
        vec![("field m".to_string(), "Missing".to_string())],
    );
    let reached = reachable(&["A"], &defs).expect("no malformed types");
    assert!(
        reached.contains("Missing"),
        "traversal must surface the undefined type `Missing`, got {reached:?}"
    );
    // the traversal itself is non-vacuous: it visits the intermediate edge
    assert!(
        reached.contains("B") && reached.contains("A"),
        "traversal must visit the roots and their members, got {reached:?}"
    );
}

#[test]
fn completeness_traversal_surfaces_unsupported_type_strings_with_context() {
    let mut defs = BTreeMap::new();
    defs.insert(
        "A".to_string(),
        vec![("field bad".to_string(), "#unsupported-type#".to_string())],
    );
    let err = reachable(&["A"], &defs).expect_err("unsupported type must fail");
    assert!(
        err.contains("A") && err.contains("field bad") && err.contains("#unsupported-type#"),
        "error must name the type and field, got: {err}"
    );
}

#[test]
fn completeness_traversal_on_a_fully_covered_graph_yields_only_defined_names() {
    // A → [B, Vec<B>], B → (A, u32) — every reached name is defined; the
    // closure must terminate on a self-referential graph too.
    let mut defs = BTreeMap::new();
    defs.insert(
        "A".to_string(),
        vec![
            ("field v".to_string(), "Vec<B>".to_string()),
            ("field b".to_string(), "B".to_string()),
        ],
    );
    defs.insert(
        "B".to_string(),
        vec![("field t".to_string(), "(A, u32)".to_string())],
    );
    let reached = reachable(&["A"], &defs).expect("no malformed types");
    for name in &reached {
        assert!(
            defs.contains_key(name) || PRIMITIVES.contains(&name.as_str()),
            "fully-covered graph must not reach undefined type `{name}`, got {reached:?}"
        );
    }
    assert!(
        reached.contains("B"),
        "traversal must resolve Vec<B> to B, got {reached:?}"
    );
    assert!(
        reached.contains("u32"),
        "tuple element u32 must be reached, got {reached:?}"
    );
}

/// Exact qualified-path disambiguation fixture. Two source files under a
/// temporary crate `src` directory deliberately share `Target`; the snapshot
/// pins `alpha.fixture`, but `beta.fixture` is scanned first. The reachable
/// field names the alpha module explicitly, exposing traversal of the wrong
/// first scan entry.
#[test]
fn fixture_qualified_ambiguous_path_selects_exact_pinned_definition() {
    struct FixtureDir(PathBuf);
    impl Drop for FixtureDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    let crate_src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    static NEXT_FIXTURE: AtomicUsize = AtomicUsize::new(0);
    let dir_name = format!(
        "wire_dictionary_fixture_{}_{}",
        std::process::id(),
        NEXT_FIXTURE.fetch_add(1, Ordering::Relaxed)
    );
    let fixture_dir = crate_src.join(&dir_name);
    fs::create_dir(&fixture_dir).expect("create temporary fixture source directory");
    let _cleanup = FixtureDir(fixture_dir.clone());

    let root_src = format!(
        "pub struct DbRequest {{ target: crate::{dir_name}::alpha::Target }} pub struct DbResponse {{}}"
    );
    let alpha_src = "pub struct Target { selected: PinnedChild } pub struct PinnedChild {}";
    let beta_src = "pub struct Target { unselected: WrongChild } pub struct WrongChild {}";
    let root_path = fixture_dir.join("root.fixture");
    let alpha_path = fixture_dir.join("alpha.fixture");
    let beta_path = fixture_dir.join("beta.fixture");
    fs::write(&root_path, &root_src).expect("write root fixture source");
    fs::write(&alpha_path, alpha_src).expect("write alpha fixture source");
    fs::write(&beta_path, beta_src).expect("write beta fixture source");

    let sources = [
        (beta_path, beta_src),
        (alpha_path, alpha_src),
        (root_path, root_src.as_str()),
    ];
    let (scan, aliases, defining) = scan_sources(&sources);
    assert_eq!(defining["Target"].len(), 2);

    let make_corpus = |pin: &str| {
        let mut types = BTreeMap::new();
        for name in [
            "DbRequest",
            "DbResponse",
            "Target",
            "PinnedChild",
            "WrongChild",
        ] {
            let mut snap = fixture_snap_type("struct", vec![]);
            if name == "Target" {
                snap.path = Some(pin.to_string());
            }
            types.insert(name.to_string(), snap);
        }
        Corpus {
            scan: scan.clone(),
            aliases: aliases.clone(),
            defining: defining.clone(),
            snapshot: Snapshot {
                schema_version: 1,
                roots: fixture_roots(),
                types,
            },
        }
    };

    let path_prefix = format!("src/{dir_name}/");
    let pinned = make_corpus(&format!("{path_prefix}alpha.fixture"));
    let reached = reachable_syn(&pinned, &["DbRequest", "DbResponse"])
        .expect("the exact qualified path and matching snapshot pin must resolve");
    assert!(
        reached.contains("PinnedChild"),
        "pinned definition was not traversed: {reached:?}"
    );
    assert!(
        !reached.contains("WrongChild"),
        "unselected definition was traversed: {reached:?}"
    );

    let wrong_pin = make_corpus(&format!("{path_prefix}beta.fixture"));
    let err = reachable_syn(&wrong_pin, &["DbRequest", "DbResponse"])
        .expect_err("a qualified path resolving elsewhere than the pin must fail");
    assert!(
        err.contains(&format!("crate::{dir_name}::alpha::Target")) && err.contains("beta.fixture"),
        "wrong-pin error must name path and selected candidate: {err}"
    );

    let no_pin = make_corpus(&format!("{path_prefix}elsewhere.fixture"));
    let err = reachable_syn(&no_pin, &["DbRequest", "DbResponse"])
        .expect_err("an ambiguous qualified path without an exact pin must fail");
    assert!(
        err.contains(&format!("crate::{dir_name}::alpha::Target"))
            && err.contains("alpha.fixture")
            && err.contains("beta.fixture"),
        "no-pin error must name path and candidates: {err}"
    );
}

/// FINAL fixture test — the REAL checker, not a hand-built graph: the full
/// fixture snapshot pins A's member types (`Vec<B>` generic AND `(B, u32)`
/// tuple, plus `c: C` on DbResponse) and passes `check_completeness`,
/// proving both edge kinds resolve through the production traversal.
#[test]
fn fixture_real_checker_covers_generic_and_tuple_edges() {
    let (scan, aliases, defining) = fixture_scan();
    let mut types = BTreeMap::new();
    for name in ["DbRequest", "DbResponse", "A", "B", "C"] {
        types.insert(name.to_string(), fixture_snap_type("struct", vec![]));
    }
    types.insert(
        "A".to_string(),
        fixture_snap_type(
            "struct",
            vec![
                fixture_snap_field("b", "Vec<B>"),
                fixture_snap_field("pair", "(B, u32)"),
            ],
        ),
    );
    types.insert(
        "DbResponse".to_string(),
        fixture_snap_type("struct", vec![fixture_snap_field("c", "C")]),
    );
    let c = Corpus {
        scan,
        aliases,
        defining,
        snapshot: Snapshot {
            schema_version: 1,
            roots: fixture_roots(),
            types,
        },
    };
    check_snapshot_sanity(&c).unwrap_or_else(|e| panic!("{e}"));
    check_completeness(&c).unwrap_or_else(|e| panic!("{e}"));
}
