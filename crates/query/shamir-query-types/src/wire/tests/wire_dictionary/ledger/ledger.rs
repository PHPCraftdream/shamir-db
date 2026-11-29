use crate::wire::tests::wire_dictionary::scan::wire_dictionary_scan_source::collect_rs_files;
use crate::wire::tests::wire_dictionary::scan::wire_dictionary_scan_source::ScanEntry;
use crate::wire::tests::wire_dictionary::scan::wire_dictionary_scan_tests::{
    Corpus, SnapAttr, SnapshotType,
};
use crate::wire::tests::wire_dictionary::scan::wire_dictionary_scan_typegraph::{
    reachable_syn, scan_definition_at, snapshot_pinned_path, validate_snapshot_path_pin,
};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use syn::visit::Visit;

pub(in super::super) const TERMINALS: &[&str] = &[
    "QueryValue",
    "RecordId",
    "SecretString",
    "InsertedRecord",
    "QueryRecord",
];

#[derive(Debug, PartialEq, Eq)]
pub(in super::super) enum Status {
    Pending(u8),
    Converted,
    Classified,
}

pub(in super::super) fn statuses_from_shards(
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
                    "duplicate pending type {name} across shards (including {shard}"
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

fn ledger_shard_directory() -> Result<std::path::PathBuf, String> {
    let owner = super::super::scan::wire_dictionary_scan_authorization::pinned_path("DbRequest")?;
    let parent = owner
        .parent()
        .and_then(Path::parent)
        .ok_or_else(|| "DbRequest snapshot path has no source root".to_string())?;
    Ok(parent.join("wire/tests/wire_dictionary/ledger/shards"))
}
pub(in super::super) fn statuses() -> Result<BTreeMap<String, Status>, String> {
    let named = snapshot_named_names()?;
    let dir = ledger_shard_directory()?;
    let mut shards = Vec::new();
    for ent in std::fs::read_dir(&dir).map_err(|e| format!("cannot read {}: {e}", dir.display()))? {
        let p = ent.map_err(|e| e.to_string())?.path();
        if p.extension().and_then(|e| e.to_str()) != Some("txt") {
            continue;
        }
        let name = p
            .file_stem()
            .and_then(|s| s.to_str())
            .ok_or_else(|| format!("invalid shard path {}", p.display()))?
            .to_owned();
        let text =
            std::fs::read_to_string(&p).map_err(|e| format!("cannot read {}: {e}", p.display()))?;
        let values: Vec<String> = text.split_whitespace().map(str::to_owned).collect();
        let shard = name.clone();
        if !matches!(
            name.as_str(),
            "step_3" | "step_4" | "step_5" | "step_6" | "step_7"
        ) {
            return Err(format!("unexpected pending shard {name}"));
        }
        shards.push((shard, values));
    }
    shards.sort_by(|a, b| a.0.cmp(&b.0));
    let refs: Vec<(&str, Vec<&str>)> = shards
        .iter()
        .map(|(s, n)| (s.as_str(), n.iter().map(String::as_str).collect()))
        .collect();
    let refs: Vec<(&str, &[&str])> = refs.iter().map(|(s, n)| (*s, n.as_slice())).collect();
    statuses_from_shards(&refs, TERMINALS, &named)
}

fn snapshot_named_names() -> Result<BTreeSet<String>, String> {
    let path = super::super::scan::wire_dictionary_scan_authorization::snapshot_file()?;
    let text = std::fs::read_to_string(&path)
        .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let val: serde_json::Value =
        serde_json::from_str(&text).map_err(|e| format!("cannot parse {}: {e}", path.display()))?;
    let types = val
        .get("types")
        .and_then(serde_json::Value::as_object)
        .ok_or_else(|| "snapshot has no types object".to_string())?;
    Ok(types
        .iter()
        .filter(|(_, t)| t.get("verdict").and_then(serde_json::Value::as_str) == Some("named"))
        .map(|(n, _)| n.clone())
        .collect())
}

pub(in super::super) fn validate_named_set(
    named: &BTreeSet<String>,
    states: &BTreeMap<String, Status>,
) -> Result<(), String> {
    for n in named {
        if !states.contains_key(n) {
            return Err(format!("named snapshot type {n} is unlisted in every conversion shard and terminal classification"));
        }
    }
    for n in states.keys() {
        if !named.contains(n) {
            return Err(format!("ledger entry {n} is not a named snapshot type"));
        }
    }
    Ok(())
}
pub(in super::super) fn validate_stale_pending(
    states: &BTreeMap<String, Status>,
    converted: &BTreeSet<String>,
) -> Result<(), String> {
    for n in converted {
        if let Some(Status::Pending(s)) = states.get(n) {
            return Err(format!(
                "stale pending entry for converted type {n} in shard step_{s}"
            ));
        }
    }
    Ok(())
}
pub(in super::super) fn adapter_lint_records(records: &[(&str, &str)]) -> Result<(), String> {
    for (p, s) in records {
        let p = p.replace('\\', "/");
        if p.starts_with("wire/codec/") || p.starts_with("tests/") || p.contains("/tests/") {
            continue;
        }
        for token in ["IndexedKeys(", "StrictIds::new(", "StrictIds("] {
            if s.contains(token) {
                return Err(format!("adapter use {token:?} outside wire/codec/ in {p}"));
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
    "WireCodec",
];
pub(in super::super) fn validate_hooks(hooks: &[(&str, &str)]) -> Result<(), String> {
    for (o, h) in hooks {
        if !KNOWN_HOOKS.contains(h) {
            return Err(format!("unknown wire hook `{h}` on {o}"));
        }
    }
    Ok(())
}
pub(in super::super) fn is_covered(
    states: &BTreeMap<String, Status>,
    descendants: &[&str],
) -> Result<(bool, Option<u8>), String> {
    let mut highest = None;
    for n in descendants {
        match states.get(*n) {
            Some(Status::Pending(s)) => highest = Some(highest.map_or(*s, |old: u8| old.max(*s))),
            Some(Status::Converted | Status::Classified) => {}
            None => return Err(format!("unresolved named edge {n}")),
        }
    }
    Ok((highest.is_none(), highest))
}

pub(in super::super) const EXPECTED_HOOK_COUNT: usize = 86;

#[derive(Debug, PartialEq, Eq)]
pub(in super::super) struct LedgerReport {
    pub(in super::super) named: usize,
    pub(in super::super) pending_by_step: BTreeMap<u8, usize>,
    pub(in super::super) classified: usize,
    pub(in super::super) hooks: usize,
    pub(in super::super) containers: usize,
    pub(in super::super) covered: usize,
    pub(in super::super) open: usize,
    pub(in super::super) named_descendants: usize,
}
pub(in super::super) fn check(c: &Corpus) -> Result<(), String> {
    report(c)?;
    Ok(())
}

pub(in super::super) fn report(c: &Corpus) -> Result<LedgerReport, String> {
    let named: BTreeSet<String> = c
        .snapshot
        .types
        .iter()
        .filter(|(_, t)| t.verdict == "named")
        .map(|(n, _)| n.clone())
        .collect();
    let states = statuses()?;
    validate_named_set(&named, &states)?;
    let mut hooks: BTreeSet<(String, String)> = BTreeSet::new();
    for (name, snapshot_type) in &c.snapshot.types {
        if snapshot_type.crate_name != "shamir-query-types"
            || (snapshot_type.verdict != "named" && snapshot_type.verdict != "indexed")
        {
            continue;
        }
        let Some(entry) = pinned_scanned_entry(c, name, snapshot_type)? else {
            continue;
        };
        if entry.container.derive_wire_codec {
            hooks.insert((name.clone(), "WireCodec".into()));
        }
        let attrs = [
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
            (entry.container.remote.is_some(), "remote"),
        ];
        for (p, h) in attrs {
            if p {
                hooks.insert((name.clone(), h.to_string()));
            }
        }
        for variant in &entry.variants {
            for (present, hook) in [
                (variant.flags.with.is_some(), "with"),
                (variant.flags.serialize_with.is_some(), "serialize_with"),
                (variant.flags.deserialize_with.is_some(), "deserialize_with"),
                (variant.flags.flatten, "flatten"),
                (variant.flags.from.is_some(), "from"),
                (variant.flags.into.is_some(), "into"),
                (variant.flags.try_from.is_some(), "try_from"),
                (variant.flags.remote.is_some(), "remote"),
            ] {
                if present {
                    hooks.insert((format!("{name}.variant.{}", variant.name), hook.to_string()));
                }
            }
            for field in &variant.fields {
                for (present, hook) in [
                    (field.flags.with.is_some(), "with"),
                    (field.flags.serialize_with.is_some(), "serialize_with"),
                    (field.flags.deserialize_with.is_some(), "deserialize_with"),
                    (field.flags.flatten, "flatten"),
                    (field.flags.from.is_some(), "from"),
                    (field.flags.into.is_some(), "into"),
                    (field.flags.try_from.is_some(), "try_from"),
                    (field.flags.remote.is_some(), "remote"),
                ] {
                    if present {
                        hooks.insert((
                            format!("{name}.variant.{}.field.{}", variant.name, field.name),
                            hook.to_string(),
                        ));
                    }
                }
            }
        }
        for field in &entry.fields {
            for (present, hook) in [
                (field.flags.with.is_some(), "with"),
                (field.flags.serialize_with.is_some(), "serialize_with"),
                (field.flags.deserialize_with.is_some(), "deserialize_with"),
                (field.flags.flatten, "flatten"),
                (field.flags.from.is_some(), "from"),
                (field.flags.into.is_some(), "into"),
                (field.flags.try_from.is_some(), "try_from"),
                (field.flags.remote.is_some(), "remote"),
            ] {
                if present {
                    hooks.insert((format!("{name}.field.{}", field.name), hook.to_string()));
                }
            }
        }
    }
    for (name, t) in &c.snapshot.types {
        if t.crate_name == "shamir-query-types"
            && t.verdict == "named"
            && t.impl_kind == "hand_written"
        {
            hooks.insert((name.clone(), "manual_serialize".into()));
            hooks.insert((name.clone(), "manual_deserialize".into()));
        }
    }
    let hook_inventory = hook_inventory_from_snapshot(c)?;
    let hooks = hooks.iter().cloned().collect::<BTreeSet<_>>();
    if hooks != hook_inventory {
        return Err("scanner hook identities differ from source inventory".into());
    }
    let hook_count = hooks.len();
    if hook_count != EXPECTED_HOOK_COUNT {
        return Err(format!("wire hook inventory changed: expected {EXPECTED_HOOK_COUNT} entries, found {hook_count}"));
    }
    eprintln!(
        "wire hooks asserted={hook_count} owners={}",
        hooks
            .iter()
            .map(|(owner, _)| hook_base(owner))
            .collect::<BTreeSet<_>>()
            .len()
    );
    validate_hooks(
        &hooks
            .iter()
            .map(|(o, h)| (o.as_str(), h.as_str()))
            .collect::<Vec<_>>(),
    )?;
    let converted = converted_types(c)?;
    validate_stale_pending(&states, &converted)?;
    let hooks_for_ids: Vec<(String, String)> = hooks.iter().cloned().collect();
    verify_effective_ids(c, &hooks_for_ids)?;
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    collect_rs_files(&root, &mut files)?;
    let mut owned = Vec::new();
    for f in files {
        let p = f
            .strip_prefix(&root)
            .unwrap_or(&f)
            .to_string_lossy()
            .replace('\\', "/");
        owned.push((
            p,
            std::fs::read_to_string(&f).map_err(|e| format!("cannot read {}: {e}", f.display()))?,
        ));
    }
    adapter_lint_records(
        &owned
            .iter()
            .map(|(p, s)| (p.as_str(), s.as_str()))
            .collect::<Vec<_>>(),
    )?;
    let indexed: Vec<String> = c
        .snapshot
        .types
        .iter()
        .filter(|(_, t)| t.crate_name == "shamir-query-types" && t.verdict == "indexed")
        .map(|(n, _)| n.clone())
        .collect();
    let mut containers: Vec<String> = Vec::new();
    let mut graphs: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for candidate in indexed {
        let graph = reachable_syn(c, &[&candidate])
            .map_err(|e| format!("container {candidate} has unresolved edge: {e}"))?;
        if graph.iter().any(|n| named.contains(n)) {
            containers.push(candidate.clone());
            graphs.insert(candidate, graph);
        }
    }
    let mut covered = 0;
    let mut open = 0;
    let mut union = BTreeSet::new();
    for container in &containers {
        let graph = graphs
            .get(container)
            .ok_or_else(|| format!("missing graph for container {container}"))?;
        let descendants: Vec<&str> = graph
            .iter()
            .filter(|n| named.contains(*n))
            .map(String::as_str)
            .collect();
        for n in &descendants {
            union.insert((*n).to_owned());
        }
        let (closed, highest) = is_covered(&states, &descendants)
            .map_err(|e| format!("container {container} has unresolved edge {e}"))?;
        if closed {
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
    eprintln!("ratchet named={} pending={:?} classified={} converted={} hooks={} containers={} covered={} open={} named_descendants={}",report.named,report.pending_by_step,report.classified,converted.len(),report.hooks,report.containers,report.covered,report.open,report.named_descendants);
    if report.named != 55
        || report.classified != 5
        || report.containers != 44
        || report.named_descendants != 35
        || report.hooks != EXPECTED_HOOK_COUNT
    {
        return Err(format!("wire inventory mismatch: named={} classified={} containers={} named_descendants={} hooks={}", report.named, report.classified, report.containers, report.named_descendants, report.hooks));
    }
    Ok(report)
}
fn hook_base(owner: &str) -> &str {
    owner.split_once('.').map_or(owner, |(base, _)| base)
}

fn pinned_scanned_entry(
    c: &Corpus,
    name: &str,
    snapshot: &SnapshotType,
) -> Result<Option<ScanEntry>, String> {
    let Some(paths) = c.defining.get(name) else {
        return Ok(None);
    };
    let pin = snapshot
        .path
        .as_deref()
        .ok_or_else(|| format!("hook owner {name} has no snapshot path pin"))?;
    validate_snapshot_path_pin(name, Some(pin), Some(paths))?;
    if paths.len() > 1 {
        let selected = snapshot_pinned_path(snapshot, paths).ok_or_else(|| {
            format!("hook owner {name} pin `{pin}` does not select one definition")
        })?;
        return scan_definition_at(selected, name).map(|(entry, _)| entry);
    }
    Ok(c.scan.get(name).cloned())
}

fn hook_inventory_from_snapshot(c: &Corpus) -> Result<BTreeSet<(String, String)>, String> {
    let mut entries = BTreeSet::new();
    for (name, snapshot) in &c.snapshot.types {
        if snapshot.crate_name != "shamir-query-types"
            || (snapshot.verdict != "named" && snapshot.verdict != "indexed")
        {
            continue;
        }
        add_snapshot_hooks(&mut entries, name, &snapshot.serde);
        for field in &snapshot.fields {
            add_snapshot_hooks(
                &mut entries,
                &format!("{name}.field.{}", field.name),
                &field.serde,
            );
        }
        for variant in &snapshot.variants {
            let variant_owner = format!("{name}.variant.{}", variant.name);
            add_snapshot_hooks(&mut entries, &variant_owner, &variant.serde);
            for field in &variant.fields {
                add_snapshot_hooks(
                    &mut entries,
                    &format!("{variant_owner}.field.{}", field.name),
                    &field.serde,
                );
            }
        }
        if snapshot.verdict == "named" && snapshot.impl_kind == "hand_written" {
            entries.insert((name.clone(), "manual_serialize".into()));
            entries.insert((name.clone(), "manual_deserialize".into()));
        }
        // WireCodec is a derive macro, not a serde attribute. Keep it out of
        // the snapshot's serde pairs and inventory it from its source derive.
        if pinned_scanned_entry(c, name, snapshot)?
            .is_some_and(|entry| entry.container.derive_wire_codec)
        {
            entries.insert((name.clone(), "WireCodec".into()));
        }
    }
    Ok(entries)
}

fn add_snapshot_hooks(entries: &mut BTreeSet<(String, String)>, owner: &str, attrs: &[SnapAttr]) {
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
            entries.insert((owner.to_owned(), attr.name.clone()));
        }
    }
}

pub(in super::super) fn pending_counts(states: &BTreeMap<String, Status>) -> BTreeMap<u8, usize> {
    let mut counts = BTreeMap::new();
    for status in states.values() {
        if let Status::Pending(step) = status {
            *counts.entry(*step).or_insert(0) += 1;
        }
    }
    counts
}

struct WireModeCall(bool);
impl<'ast> Visit<'ast> for WireModeCall {
    fn visit_expr_call(&mut self, n: &'ast syn::ExprCall) {
        if let syn::Expr::Path(p) = n.func.as_ref() {
            if p.path.is_ident("is_wire_mode") {
                self.0 = true;
            }
        }
        syn::visit::visit_expr_call(self, n);
    }
}
fn has_wire_mode_conversion(source: &str, name: &str) -> Result<bool, String> {
    let ast =
        syn::parse_file(source).map_err(|e| format!("cannot parse conversion source: {e}"))?;
    for item in ast.items {
        if let syn::Item::Impl(i) = item {
            let Some((_, ref tr, _)) = i.trait_ else {
                continue;
            };
            if !tr
                .segments
                .last()
                .is_some_and(|s| s.ident == "Serialize" || s.ident == "Deserialize")
            {
                continue;
            }
            let ty = match i.self_ty.as_ref() {
                syn::Type::Path(p) => p.path.segments.last().map(|s| s.ident.to_string()),
                _ => None,
            };
            if ty.as_deref() == Some(name) {
                let mut v = WireModeCall(false);
                v.visit_item_impl(&i);
                if v.0 {
                    return Ok(true);
                }
            }
        }
    }
    Ok(false)
}
pub(in super::super) fn converted_types_from_source(
    source: &str,
    type_name: &str,
) -> Result<bool, String> {
    has_wire_mode_conversion(source, type_name)
}
fn converted_types(c: &Corpus) -> Result<BTreeSet<String>, String> {
    let mut out = BTreeSet::new();
    for (name, snapshot_type) in &c.snapshot.types {
        if snapshot_type.crate_name != "shamir-query-types" || snapshot_type.verdict != "named" {
            continue;
        }
        let paths = c.defining.get(name).ok_or_else(|| {
            format!("converted-proof owner {name} has no definition; update the snapshot path pin")
        })?;
        let pin = snapshot_type
            .path
            .as_deref()
            .ok_or_else(|| format!("converted-proof owner {name} has no snapshot path pin"))?;
        validate_snapshot_path_pin(name, Some(pin), Some(paths))?;
        let selected = snapshot_pinned_path(snapshot_type, paths).ok_or_else(|| format!("converted-proof owner {name} pin `{pin}` does not select one definition; update the snapshot path pin"))?;
        let (selected_entry, _) = scan_definition_at(selected, name)?;
        if selected_entry
            .as_ref()
            .is_some_and(|entry| entry.container.derive_wire_codec)
        {
            out.insert(name.clone());
            continue;
        }
        let source = std::fs::read_to_string(selected)
            .map_err(|e| format!("cannot read pinned source for {name} at {pin}: {e}"))?;
        if converted_types_from_source(&source, name)? {
            out.insert(name.clone());
        }
    }
    Ok(out)
}

fn verify_effective_ids(c: &Corpus, hooks: &[(String, String)]) -> Result<(), String> {
    let hooked: BTreeSet<&str> = hooks.iter().map(|(owner, _)| hook_base(owner)).collect();
    for (n, snap) in &c.snapshot.types {
        if snap.crate_name != "shamir-query-types"
            || (snap.verdict != "named" && snap.verdict != "indexed")
            || hooked.contains(n.as_str())
        {
            continue;
        }
        let paths = c.defining.get(n);
        let pin = snap
            .path
            .as_deref()
            .ok_or_else(|| format!("type {n} has no exact path pin for effective IDs"))?;
        validate_snapshot_path_pin(n, Some(pin), paths.map(Vec::as_slice))?;
        let rec = if let Some(paths) = paths.filter(|p| p.len() > 1) {
            let p = snapshot_pinned_path(snap, paths)
                .ok_or_else(|| format!("type {n} pin `{pin}` does not select one definition"))?;
            scan_definition_at(p, n)?
                .0
                .ok_or_else(|| format!("type {n} pin `{pin}` has no scanner entry"))?
        } else {
            c.scan
                .get(n)
                .cloned()
                .ok_or_else(|| format!("type {n} pin `{pin}` has no scanner entry"))?
        };
        if rec.fields.len() != snap.fields.len() || rec.variants.len() != snap.variants.len() {
            return Err(format!("effective ID counts differ for {n}"));
        }
        for (i, (a, b)) in rec.fields.iter().zip(&snap.fields).enumerate() {
            if a.name != b.name {
                return Err(format!("effective field id {i} mismatch for {n}"));
            }
        }
        for (i, (a, b)) in rec.variants.iter().zip(&snap.variants).enumerate() {
            if a.name != b.name || a.fields.len() != b.fields.len() {
                return Err(format!(
                    "effective variant/payload id mismatch for {n} at {i}"
                ));
            }
            for (j, (x, y)) in a.fields.iter().zip(&b.fields).enumerate() {
                if x.name != y.name {
                    return Err(format!("effective payload id {i}:{j} mismatch for {n}"));
                }
            }
        }
    }
    Ok(())
}
