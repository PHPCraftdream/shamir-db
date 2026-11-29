use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use crate::wire::tests::wire_dictionary::scan::wire_dictionary_scan_tests::corpus;

pub(in crate::wire::tests::wire_dictionary) const EXPECTED_HOOK_COUNT: usize = 86;

pub(in crate::wire::tests::wire_dictionary) use super::status::Status;

pub(in crate::wire::tests::wire_dictionary) fn validate_hooks(
    hooks: &[(&str, &str)],
) -> Result<(), String> {
    let corpus = corpus();
    for (owner, hook) in hooks {
        if !matches!(
            *hook,
            "manual_serialize"
                | "manual_deserialize"
                | "with"
                | "serialize_with"
                | "deserialize_with"
                | "flatten"
                | "from"
                | "into"
                | "try_from"
                | "remote"
                | "WireCodec"
        ) {
            return Err(format!("unknown wire hook `{hook}` on {owner}"));
        }
        let base = owner.split('.').next().unwrap_or(owner);
        let snapshot = corpus
            .snapshot
            .types
            .get(base)
            .ok_or_else(|| format!("wire hook `{hook}` has non-snapshot owner {owner}"))?;
        if *hook == "remote" {
            if *owner != base {
                return Err(format!("unsupported remote attribute owner {owner}: remote is only valid on the pinned type"));
            }
            if snapshot.serde.iter().any(|attr| attr.name == "remote")
                && corpus
                    .scan
                    .get(base)
                    .is_none_or(|entry| entry.container.remote.as_deref() != Some("Self"))
            {
                return Err(format!("unsupported remote attribute on {owner}: only exact source `remote = Self` with manual trait impls is accepted"));
            }
            if snapshot.impl_kind != "hand_written" {
                return Err(format!("unsupported remote attribute on {owner}: remote requires manual Serialize/Deserialize implementation"));
            }
        }
    }
    Ok(())
}

pub(in crate::wire::tests::wire_dictionary) fn statuses() -> Result<BTreeMap<String, Status>, String>
{
    let named = corpus()
        .snapshot
        .types
        .iter()
        .filter(|(_, ty)| ty.crate_name == "shamir-query-types" && ty.verdict == "named")
        .map(|(name, _)| name.clone())
        .collect::<BTreeSet<_>>();
    let directory = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("src/wire/tests/wire_dictionary/ledger/shards");
    let entries = std::fs::read_dir(&directory)
        .map_err(|error| format!("cannot read {}: {error}", directory.display()))?;
    let mut shards = Vec::new();
    for entry in entries {
        let path = entry
            .map_err(|error| {
                format!(
                    "cannot read shard entry in {}: {error}",
                    directory.display()
                )
            })?
            .path();
        if path.extension().and_then(|extension| extension.to_str()) != Some("txt") {
            continue;
        }
        let name = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .ok_or_else(|| format!("invalid shard path {}", path.display()))?
            .to_owned();
        let text = std::fs::read_to_string(&path)
            .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
        let names = text
            .split_whitespace()
            .map(str::to_owned)
            .collect::<Vec<String>>();
        if names.is_empty() {
            return Err(format!("pending shard {} is empty", path.display()));
        }
        shards.push((name, names));
    }
    shards.sort_by(|left, right| left.0.cmp(&right.0));
    let values = shards
        .iter()
        .map(|(_, names)| names.iter().map(String::as_str).collect::<Vec<&str>>())
        .collect::<Vec<_>>();
    let references = shards
        .iter()
        .zip(values.iter())
        .map(|((name, _), names)| (name.as_str(), names.as_slice()))
        .collect::<Vec<_>>();
    super::status::statuses_from_shards(&references, super::status::TERMINALS, &named)
}

pub(in crate::wire::tests::wire_dictionary) fn statuses_from_shards(
    shards: &[(&str, &[&str])],
    terminals: &[&str],
    named: &BTreeSet<String>,
) -> Result<BTreeMap<String, Status>, String> {
    super::status::statuses_from_shards(shards, terminals, named)
}
