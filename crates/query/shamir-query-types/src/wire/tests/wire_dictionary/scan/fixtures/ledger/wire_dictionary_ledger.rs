use super::super::wire_dictionary_scan_source::collect_rs_files;
use std::collections::{BTreeMap, BTreeSet};

use super::super::wire_dictionary_scan_tests::{Corpus, FIXED_ROOTS};
use super::super::wire_dictionary_scan_typegraph::{
    reachable_syn, scan_definition_at, snapshot_pinned_path, validate_snapshot_path_pin,
};
use super::steps::STEP_3;
use super::steps::STEP_4;
use super::steps::STEP_5;
use super::steps::STEP_6;
use super::steps::STEP_7;

const TERMINALS: &[&str] = &[
    "QueryValue",
    "RecordId",
    "SecretString",
    "InsertedRecord",
    "QueryRecord",
];
const SHARDS: &[(&str, &[&str])] = &[
    ("step_3", STEP_3),
    ("step_4", STEP_4),
    ("step_5", STEP_5),
    ("step_6", STEP_6),
    ("step_7", STEP_7),
];

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Status {
    Pending(u8),
    Converted,
    Classified,
}

pub(super) fn statuses_from_shards(
    shards: &[(&str, &[&str])],
    terminals: &[&str],
    named: &BTreeSet<String>,
) -> Result<BTreeMap<String, Status>, String> {
    let mut states = BTreeMap::new();
    for (shard, names) in shards {
        let step = shard
            .strip_prefix("step_")
            .and_then(|s| s.parse::<u8>().ok())
            .ok_or_else(|| format!("invalid shard name {shard}"))?;
        let mut local = BTreeSet::new();
        for name in *names {
            if !local.insert(*name) {
                return Err(format!("duplicate pending type {name} in shard {shard}"));
            }
            if states
                .insert((*name).to_string(), Status::Pending(step))
                .is_some()
            {
                return Err(format!(
                    "duplicate pending type {name} across shards (including {shard})"
                ));
            }
        }
    }
    for name in terminals {
        if states
            .insert((*name).to_string(), Status::Classified)
            .is_some()
        {
            return Err(format!("classified terminal {name} is also pending"));
        }
    }
    for name in states.keys() {
        if !named.contains(name) {
            return Err(format!("ledger entry {name} is not a named snapshot type"));
        }
    }
    Ok(states)
}

pub(super) fn statuses() -> Result<BTreeMap<String, Status>, String> {
    let named = snapshot_named_names()?;
    statuses_from_shards(SHARDS, TERMINALS, &named)
}

fn snapshot_named_names() -> Result<BTreeSet<String>, String> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(3)
        .ok_or_else(|| "repository root unavailable".to_string())?;
    let path = root.join("docs/guide-docs/client-server-protocol-spec/wire-dictionary.json");
    let text = std::fs::read_to_string(&path)
        .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let value: serde_json::Value =
        serde_json::from_str(&text).map_err(|e| format!("cannot parse {}: {e}", path.display()))?;
    let types = value
        .get("types")
        .and_then(serde_json::Value::as_object)
        .ok_or_else(|| "snapshot has no types object".to_string())?;
    Ok(types
        .iter()
        .filter(|(_, t)| t.get("verdict").and_then(serde_json::Value::as_str) == Some("named"))
        .map(|(n, _)| n.clone())
        .collect())
}
pub(super) fn validate_named_set(
    named: &BTreeSet<String>,
    states: &BTreeMap<String, Status>,
) -> Result<(), String> {
    for name in named {
        if !states.contains_key(name) {
            return Err(format!("named snapshot type {name} is unlisted in every conversion shard and terminal classification"));
        }
    }
    for name in states.keys() {
        if !named.contains(name) {
            return Err(format!("ledger entry {name} is not a named snapshot type"));
        }
    }
    Ok(())
}

pub(super) fn validate_stale_pending(
    states: &BTreeMap<String, Status>,
    converted: &BTreeSet<String>,
) -> Result<(), String> {
    for name in converted {
        if matches!(states.get(name), Some(Status::Pending(_))) {
            return Err(format!("stale pending entry for converted type {name}"));
        }
    }
    Ok(())
}

pub(super) fn adapter_lint_records(records: &[(&str, &str)]) -> Result<(), String> {
    for (path, source) in records {
        let path = path.replace('\\', "/");
        if path.starts_with("wire/codec/") || path.starts_with("tests/") || path.contains("/tests/")
        {
            continue;
        }
        for needle in ["IndexedKeys(", "StrictIds::new(", "StrictIds("] {
            if source.contains(needle) {
                return Err(format!(
                    "adapter use {needle:?} outside wire/codec/ in {path}"
                ));
            }
        }
    }
    Ok(())
}

const KNOWN_HOOKS: &[&str] = &[
    "manual_serialize",
    "manual_deserialize",
    "with",
    "serialize_with",
    "deserialize_with",
    "flatten",
    "from",
    "into",
    "try_from",
    "remote",
];
pub(super) fn validate_hooks(hooks: &[(&str, &str)]) -> Result<(), String> {
    for (owner, hook) in hooks {
        if !KNOWN_HOOKS.contains(hook) {
            return Err(format!("unknown wire hook `{hook}` on {owner}"));
        }
    }
    Ok(())
}

pub(super) fn is_covered(
    states: &BTreeMap<String, Status>,
    descendants: &[&str],
) -> Result<(bool, Option<u8>), String> {
    let mut highest = None;
    for name in descendants {
        match states.get(*name) {
            Some(Status::Pending(step)) => {
                highest = Some(highest.map_or(*step, |old: u8| old.max(*step)))
            }
            Some(Status::Converted | Status::Classified) => {}
            None => return Err(format!("unresolved named edge {name}")),
        }
    }
    Ok((highest.is_none(), highest))
}

pub(in super::super) fn check(c: &Corpus) -> Result<(), String> {
    let named: BTreeSet<String> = c
        .snapshot
        .types
        .iter()
        .filter(|(_, t)| t.verdict == "named")
        .map(|(n, _)| n.clone())
        .collect();
    let states = statuses_from_shards(SHARDS, TERMINALS, &named)?;
    validate_named_set(&named, &states)?;
    verify_effective_ids(c)?;
    let mut hooks = Vec::new();
    for (name, entry) in &c.scan {
        if !named.contains(name) {
            continue;
        }
        for (present, hook) in [
            (entry.container.with.is_some(), "with"),
            (entry.container.serialize_with.is_some(), "serialize_with"),
            (
                entry.container.deserialize_with.is_some(),
                "deserialize_with",
            ),
            (entry.container.flatten, "flatten"),
            (entry.container.from.is_some(), "from"),
            (entry.container.into.is_some(), "into"),
            (entry.container.try_from.is_some(), "try_from"),
            (
                entry.container.untagged
                    || entry.container.tag.is_some()
                    || entry.container.content.is_some(),
                "manual_deserialize",
            ),
        ] {
            if present {
                hooks.push((name.as_str(), hook));
            }
        }
        for member in entry
            .fields
            .iter()
            .chain(entry.variants.iter().flat_map(|v| v.fields.iter()))
        {
            for (present, hook) in [
                (member.flags.with.is_some(), "with"),
                (member.flags.serialize_with.is_some(), "serialize_with"),
                (member.flags.deserialize_with.is_some(), "deserialize_with"),
                (member.flags.flatten, "flatten"),
                (member.flags.from.is_some(), "from"),
                (member.flags.into.is_some(), "into"),
                (member.flags.try_from.is_some(), "try_from"),
            ] {
                if present {
                    hooks.push((name.as_str(), hook));
                }
            }
        }
    }
    for (name, t) in &c.snapshot.types {
        if t.crate_name == "shamir-query-types"
            && t.verdict == "named"
            && t.impl_kind == "hand_written"
        {
            hooks.push((name, "manual_serialize"));
            hooks.push((name, "manual_deserialize"));
        }
    }
    validate_hooks(&hooks)?;
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    collect_rs_files(&root, &mut files)?;
    let sources: Result<Vec<(String, String)>, String> = files
        .into_iter()
        .map(|f| {
            let source_path = f
                .strip_prefix(&root)
                .unwrap_or(&f)
                .to_string_lossy()
                .replace('\\', "/");
            let source = std::fs::read_to_string(&f)
                .map_err(|e| format!("cannot read {}: {e}", f.display()))?;
            Ok((source_path, source))
        })
        .collect();
    let sources = sources?;
    let records: Vec<(&str, &str)> = sources
        .iter()
        .map(|(p, s)| (p.as_str(), s.as_str()))
        .collect();
    adapter_lint_records(&records)?;
    let closure = reachable_syn(c, FIXED_ROOTS)
        .map_err(|e| format!("container closure unresolved edge: {e}"))?;
    let containers: Vec<String> = c
        .snapshot
        .types
        .iter()
        .filter(|(n, t)| {
            t.crate_name == "shamir-query-types" && t.verdict == "indexed" && closure.contains(*n)
        })
        .map(|(n, _)| n.clone())
        .collect();
    let mut covered = 0;
    let mut open = 0;
    for container in &containers {
        let graph = reachable_syn(c, &[container])
            .map_err(|e| format!("container {container} has unresolved edge: {e}"))?;
        let descendants: Vec<&str> = graph
            .iter()
            .filter(|n| named.contains(*n))
            .map(String::as_str)
            .collect();
        let (closed, highest) = is_covered(&states, &descendants)
            .map_err(|e| format!("container {container} has unresolved edge {e}"))?;
        if closed {
            covered += 1;
            eprintln!("container {container}: covered");
        } else {
            open += 1;
            eprintln!(
                "container {container}: open, highest pending step {}",
                highest.unwrap_or(0)
            );
        }
    }
    eprintln!("ratchet named={} pending={:?} classified={} converted=0 containers covered={covered} open={open} hooks={}",named.len(),SHARDS.iter().map(|(s,n)|(*s,n.len())).collect::<Vec<_>>(),TERMINALS.len(),hooks.len());
    Ok(())
}

fn verify_effective_ids(c: &Corpus) -> Result<(), String> {
    for (name, snap) in &c.snapshot.types {
        if snap.crate_name != "shamir-query-types"
            || (snap.verdict != "named" && snap.verdict != "indexed")
        {
            continue;
        }
        let paths = c.defining.get(name);
        let pin = snap
            .path
            .as_deref()
            .ok_or_else(|| format!("type {name} has no exact path pin for effective IDs"))?;
        validate_snapshot_path_pin(name, Some(pin), paths.map(Vec::as_slice))?;
        let rec = if let Some(paths) = paths.filter(|p| p.len() > 1) {
            let path = snapshot_pinned_path(snap, paths)
                .ok_or_else(|| format!("type {name} pin `{pin}` does not select one definition"))?;
            scan_definition_at(path, name)?
                .0
                .ok_or_else(|| format!("type {name} pin `{pin}` has no scanner entry"))?
        } else {
            c.scan
                .get(name)
                .cloned()
                .ok_or_else(|| format!("type {name} pin `{pin}` has no scanner entry"))?
        };
        if rec.fields.len() != snap.fields.len() || rec.variants.len() != snap.variants.len() {
            return Err(format!("effective ID counts differ for {name}"));
        }
        for (i, (a, b)) in rec.fields.iter().zip(&snap.fields).enumerate() {
            if a.name != b.name {
                return Err(format!("effective field id {i} mismatch for {name}"));
            }
        }
        for (i, (a, b)) in rec.variants.iter().zip(&snap.variants).enumerate() {
            if a.name != b.name || a.fields.len() != b.fields.len() {
                return Err(format!(
                    "effective variant/payload id mismatch for {name} at {i}"
                ));
            }
            for (j, (x, y)) in a.fields.iter().zip(&b.fields).enumerate() {
                if x.name != y.name {
                    return Err(format!("effective payload id {i}:{j} mismatch for {name}"));
                }
            }
        }
    }
    Ok(())
}
