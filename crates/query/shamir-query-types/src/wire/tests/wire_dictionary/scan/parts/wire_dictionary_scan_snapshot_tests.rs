use super::parts::FIXED_ROOTS;
use super::wire_dictionary_scan_tests::{
    check_all_types, check_completeness, check_hand_written_exist, check_snapshot_sanity, corpus,
};

#[test]
fn snapshot_order_pins_declaration_order_of_every_derived_wire_type() {
    let c = corpus();
    // Run the aggregate driver before the independent CHECK 0/3 existence
    // guards so missing scan entries are reported as mismatch lines here.
    let mism = check_all_types(c);
    assert!(
        mism.is_empty(),
        "wire-dictionary mismatches:\n{}",
        mism.join("\n")
    );
    check_snapshot_sanity(c).unwrap_or_else(|e| panic!("{e}"));
}

#[test]
fn snapshot_is_complete_no_silent_new_wire_type() {
    let c = corpus();
    check_snapshot_sanity(c).unwrap_or_else(|e| panic!("{e}"));
    check_completeness(c).unwrap_or_else(|e| panic!("{e}"));
    super::wire_dictionary_ledger::check(c).unwrap_or_else(|e| panic!("wire ratchet failed: {e}"));
}

#[test]
fn snapshot_hand_written_types_still_exist_in_the_crate() {
    let c = corpus();
    check_snapshot_sanity(c).unwrap_or_else(|e| panic!("{e}"));
    check_hand_written_exist(c).unwrap_or_else(|e| panic!("{e}"));
}

/// The legacy `SeedRepositoryStatus` DTO stays named-only: it is UNREACHABLE
/// from the fixed live roots even now that reply-record ID 8 is live (the ID
/// 8 payload is `SeedSubscriptionLiveStatus`, never the old DTO), and it
/// documents that with a non-empty `unreachable_reason`. Any new production
/// edge to the old DTO flips reachability, the reason goes stale, and
/// `check_completeness` fails — this test pins the negative proof itself.
#[test]
fn seed_repository_status_stays_unreachable_from_live_roots_including_reply_id_8() {
    let c = corpus();
    let snap = c
        .snapshot
        .types
        .get("SeedRepositoryStatus")
        .expect("the named-only SeedRepositoryStatus entry");
    assert!(
        !snap.unreachable_reason.is_empty(),
        "SeedRepositoryStatus must document why it is unreachable",
    );
    assert_eq!(snap.crate_name, "shamir-query-types");
    let reached = super::wire_dictionary_scan_typegraph::reachable_syn(c, FIXED_ROOTS)
        .unwrap_or_else(|e| panic!("completeness traversal failed: {e}"));
    assert!(
        !reached.contains("SeedRepositoryStatus"),
        "SeedRepositoryStatus became reachable from the live roots — \
         classify it or rewire it deliberately; the named-only proof is stale",
    );
    // The live ID 8 payload names the LIVE envelope, not the old DTO.
    let live = c
        .snapshot
        .types
        .get("SeedSubscriptionLiveStatus")
        .expect("the live ID 8 envelope entry");
    assert_eq!(
        live.path.as_deref(),
        Some("src/admin/types/repl/seed_subscription/live_status.rs")
    );
}
