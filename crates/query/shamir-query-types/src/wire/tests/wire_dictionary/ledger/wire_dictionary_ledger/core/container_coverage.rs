use std::collections::{BTreeMap, BTreeSet};

use crate::wire::tests::wire_dictionary::scan::wire_dictionary_scan_tests::{Corpus, SnapAttr};
use crate::wire::tests::wire_dictionary::scan::wire_dictionary_scan_typegraph::reachable_syn;

use super::detector::converted_types;
use super::shard_checks::{statuses, validate_hooks, EXPECTED_HOOK_COUNT};
use super::status::{
    pending_counts, validate_named_set, validate_stale_pending, Status, TERMINALS,
};

#[derive(Debug, PartialEq, Eq)]
pub(in crate::wire::tests::wire_dictionary) struct LedgerReport {
    pub(in crate::wire::tests::wire_dictionary) named: usize,
    pub(in crate::wire::tests::wire_dictionary) pending_by_step: BTreeMap<u8, usize>,
    pub(in crate::wire::tests::wire_dictionary) classified: usize,
    pub(in crate::wire::tests::wire_dictionary) hooks: usize,
    pub(in crate::wire::tests::wire_dictionary) containers: usize,
    pub(in crate::wire::tests::wire_dictionary) covered: usize,
    pub(in crate::wire::tests::wire_dictionary) open: usize,
    pub(in crate::wire::tests::wire_dictionary) named_descendants: usize,
}

pub(in crate::wire::tests::wire_dictionary) fn is_covered(
    states: &BTreeMap<String, Status>,
    descendants: &[&str],
) -> Result<(bool, Option<u8>), String> {
    let mut highest = None;
    for name in descendants {
        match states.get(*name) {
            Some(Status::Pending { step, .. }) => {
                highest = Some(highest.map_or(*step, |old: u8| old.max(*step)))
            }
            Some(Status::Converted | Status::Classified) => {}
            None => return Err(format!("unresolved named edge {name}")),
        }
    }
    Ok((highest.is_none(), highest))
}

pub(in crate::wire::tests::wire_dictionary) fn report(
    corpus: &Corpus,
) -> Result<LedgerReport, String> {
    let named = corpus
        .snapshot
        .types
        .iter()
        .filter(|(_, ty)| ty.crate_name == "shamir-query-types" && ty.verdict == "named")
        .map(|(name, _)| name.clone())
        .collect::<BTreeSet<_>>();

    // Conversion is established before ledger validation so a moved type may
    // leave its shard; stale entries are still rejected with their real file.
    let converted = converted_types(corpus)?;
    let mut states = statuses()?;
    validate_stale_pending(&states, &converted)?;
    for name in &converted {
        states.insert(name.clone(), Status::Converted);
    }
    validate_named_set(&named, &states)?;

    let mut hooks = BTreeSet::new();
    for (name, snapshot) in &corpus.snapshot.types {
        if snapshot
            .serde
            .iter()
            .any(|attr| attr.name == "remote" && attr.value.as_deref() != Some("Self"))
        {
            return Err(format!("unsupported remote attribute on snapshot type {name}: only exact `remote = Self` with manual trait impls is supported"));
        }
        if snapshot.crate_name != "shamir-query-types"
            || !matches!(snapshot.verdict.as_str(), "named" | "indexed")
        {
            continue;
        }
        add_hooks(&mut hooks, name, &snapshot.serde);
        for field in &snapshot.fields {
            add_hooks(
                &mut hooks,
                &format!("{name}.field.{}", field.name),
                &field.serde,
            );
        }
        for variant in &snapshot.variants {
            let owner = format!("{name}.variant.{}", variant.name);
            add_hooks(&mut hooks, &owner, &variant.serde);
            for field in &variant.fields {
                add_hooks(
                    &mut hooks,
                    &format!("{owner}.field.{}", field.name),
                    &field.serde,
                );
            }
        }
        if snapshot.verdict == "named" && snapshot.impl_kind == "hand_written" {
            hooks.insert((name.clone(), "manual_serialize".into()));
            hooks.insert((name.clone(), "manual_deserialize".into()));
        }
        if corpus
            .scan
            .get(name)
            .is_some_and(|entry| entry.container.derive_wire_codec)
        {
            hooks.insert((name.clone(), "WireCodec".into()));
        }
    }
    let hook_count = hooks.len();
    if hook_count != EXPECTED_HOOK_COUNT {
        return Err(format!(
            "wire hook inventory changed: expected {EXPECTED_HOOK_COUNT} entries, found {hook_count}"
        ));
    }
    validate_hooks(
        &hooks
            .iter()
            .map(|(owner, hook)| (owner.as_str(), hook.as_str()))
            .collect::<Vec<_>>(),
    )?;

    let indexed = corpus
        .snapshot
        .types
        .iter()
        .filter(|(_, ty)| ty.crate_name == "shamir-query-types" && ty.verdict == "indexed")
        .map(|(name, _)| name.clone())
        .collect::<Vec<_>>();
    let mut containers = Vec::new();
    let mut graphs = BTreeMap::new();
    for candidate in indexed {
        let graph = reachable_syn(corpus, &[&candidate])
            .map_err(|error| format!("container {candidate} has unresolved edge: {error}"))?;
        for edge in &graph {
            if !corpus.snapshot.types.contains_key(edge) && !corpus.scan.contains_key(edge) {
                return Err(format!("container {candidate} has unresolved edge {edge}"));
            }
        }
        if graph.iter().any(|name| named.contains(name)) {
            containers.push(candidate.clone());
            graphs.insert(candidate, graph);
        }
    }

    let (mut covered, mut open) = (0, 0);
    let mut union = BTreeSet::new();
    for container in &containers {
        let graph = graphs
            .get(container)
            .ok_or_else(|| format!("missing graph for container {container}"))?;
        let descendants = graph
            .iter()
            .filter(|name| named.contains(*name))
            .map(String::as_str)
            .collect::<Vec<_>>();
        union.extend(descendants.iter().map(|name| (*name).to_owned()));
        let (is_closed, highest) = is_covered(&states, &descendants)
            .map_err(|error| format!("container {container} has unresolved edge {error}"))?;
        if is_closed {
            covered += 1;
        } else {
            open += 1;
            eprintln!(
                "container {container}: open, highest pending step {}",
                highest.unwrap_or(0)
            );
        }
    }

    let report = LedgerReport {
        named: named.len(),
        pending_by_step: pending_counts(&states),
        classified: TERMINALS.len(),
        hooks: hook_count,
        containers: containers.len(),
        covered,
        open,
        named_descendants: union.len(),
    };
    eprintln!(
        "ratchet named={} pending={:?} classified={} converted={} hooks={} containers={} covered={} open={} named_descendants={}",
        report.named,
        report.pending_by_step,
        report.classified,
        converted.len(),
        report.hooks,
        report.containers,
        report.covered,
        report.open,
        report.named_descendants
    );
    if report.named != 55
        || report.classified != 5
        || report.containers != 44
        || report.named_descendants != 35
        || report.hooks != EXPECTED_HOOK_COUNT
    {
        return Err(format!(
            "wire inventory mismatch: named={} classified={} containers={} named_descendants={} hooks={}",
            report.named, report.classified, report.containers, report.named_descendants, report.hooks
        ));
    }
    Ok(report)
}

fn add_hooks(out: &mut BTreeSet<(String, String)>, owner: &str, attrs: &[SnapAttr]) {
    for attr in attrs {
        if matches!(
            attr.name.as_str(),
            "with"
                | "serialize_with"
                | "deserialize_with"
                | "flatten"
                | "from"
                | "into"
                | "try_from"
                | "remote"
        ) {
            out.insert((owner.to_owned(), attr.name.clone()));
        }
    }
}

pub(in crate::wire::tests::wire_dictionary) fn check(corpus: &Corpus) -> Result<(), String> {
    report(corpus).map(|_| ())
}
