use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use syn::ext::IdentExt;
use syn::visit::Visit;
use syn::Item;

/// (module scope, helper target, pinned snapshot owner).
const REGISTERED_HELPER_TARGETS: &[(&str, &str, &str)] = &[
    ("wire::repl", "serde_bytes", "ReplRequest"),
    (
        "wire::scalars::change_password_secrets",
        "serde_bytes",
        "ChangePasswordSecrets",
    ),
    ("wire::db_message", "serde_bytes", "DbRequest"),
    ("wire::db_message", "record_id_wire", "DbRequest"),
    ("wire::db_message", "deserialize_tx_isolation", "DbRequest"),
    ("read::clause::limit", "opt_record_id_base58", "Pagination"),
    (
        "read::clause::limit",
        "opt_record_id_base58",
        "PaginationInfo",
    ),
    (
        "read::clause::ddl",
        "crate::wire::record_id_string",
        "DdlOpStatus",
    ),
    (
        "read::clause::ddl",
        "crate::wire::record_id_string",
        "DdlOpKind",
    ),
    (
        "read::clause::ddl",
        "crate::wire::record_id_string",
        "DdlOpState",
    ),
    (
        "read::core::query_result",
        "id_as_base58_string",
        "QueryResult",
    ),
    (
        "read::core::query_result",
        "id_as_base58_string",
        "CorruptRecordRef",
    ),
    (
        "read::core::query_result",
        "crate::wire::record_id_string::option",
        "QueryResult",
    ),
    (
        "read::core::select",
        "deserialize_aggregate_input",
        "Select",
    ),
    (
        "read::core::select",
        "deserialize_aggregate_input",
        "SelectItem",
    ),
    ("read::filter::filter_enum", "de_field_path", "Filter"),
    (
        "read::filter::filter_value",
        "serde_bytes::serialize",
        "FilterValue",
    ),
    (
        "durability::durability_override",
        "nonzero_u64_wire",
        "DurabilityOverride",
    ),
    (
        "admin::types::changes_since_response::response",
        "super::u64_wire::deserialize",
        "ChangesSinceResponse",
    ),
    (
        "admin::types::changes_since_response::response",
        "super::u64_wire::deserialize_option",
        "ChangesSinceResponse",
    ),
    (
        "admin::types::changes_since_response::event",
        "super::u64_wire::deserialize",
        "ChangesSinceEvent",
    ),
    (
        "admin::types::changes_since_response::record_change",
        "bytes_as_bin",
        "ChangesSinceRecordChange",
    ),
    (
        "admin::types::changes_since_response::record_change",
        "bytes_as_bin",
        "ChangeOpKind",
    ),
    (
        "admin::types::changes_since_response::record_change",
        "opt_bytes_as_bin",
        "ChangesSinceRecordChange",
    ),
    (
        "admin::types::schema_migration::protocol::request",
        "crate::wire::record_id_string",
        "SchemaMigrationSubmission",
    ),
    (
        "admin::types::schema_migration::protocol::request",
        "crate::wire::record_id_string",
        "SchemaMigrationTarget",
    ),
    (
        "admin::types::schema_migration::protocol::request",
        "crate::wire::record_id_string",
        "SchemaMigrationPredecessor",
    ),
    (
        "admin::types::db::buffer_config",
        "deserialize_double_option",
        "BufferConfigDto",
    ),
    (
        "admin::types::db::buffer_config",
        "deserialize_double_option",
        "BufferConfigPatch",
    ),
    (
        "admin::types::db::buffer_config",
        "deserialize_double_option",
        "SetBufferConfigOp",
    ),
    (
        "admin::types::db::buffer_config",
        "deserialize_double_option",
        "GetBufferConfigOp",
    ),
    (
        "admin::types::db::buffer_config",
        "deserialize_double_option",
        "AlterBufferConfigOp",
    ),
    (
        "admin::types::ddl::index_ops",
        "deserialize_fts_tokenizer",
        "CreateIndexOp",
    ),
    (
        "admin::types::ddl::index_ops",
        "deserialize_vector_metric",
        "CreateIndexOp",
    ),
    (
        "admin::types::ddl::index_ops",
        "deserialize_vector_quantization",
        "CreateIndexOp",
    ),
    (
        "admin::types::ddl::index_ops",
        "crate::wire::record_id_string::option",
        "CreateIndexOp",
    ),
    (
        "admin::types::ddl::index_ops",
        "deserialize_fts_tokenizer",
        "DropIndexOp",
    ),
    (
        "admin::types::ddl::index_ops",
        "deserialize_vector_metric",
        "DropIndexOp",
    ),
    (
        "admin::types::ddl::index_ops",
        "deserialize_vector_quantization",
        "DropIndexOp",
    ),
    (
        "admin::types::ddl::index_ops",
        "crate::wire::record_id_string::option",
        "DropIndexOp",
    ),
    (
        "admin::types::ddl::index_ops",
        "deserialize_fts_tokenizer",
        "RenameIndexOp",
    ),
    (
        "admin::types::ddl::index_ops",
        "deserialize_vector_metric",
        "RenameIndexOp",
    ),
    (
        "admin::types::ddl::index_ops",
        "deserialize_vector_quantization",
        "RenameIndexOp",
    ),
    (
        "admin::types::ddl::index_ops",
        "crate::wire::record_id_string::option",
        "RenameIndexOp",
    ),
    (
        "ops::batch::req::batch_request",
        "deserialize_isolation",
        "BatchRequest",
    ),
    (
        "ops::batch::req::batch_request",
        "deserialize_durability",
        "BatchRequest",
    ),
    (
        "ops::batch::req::batch_request",
        "deserialize_index_visibility",
        "BatchRequest",
    ),
    (
        "ops::batch::req::batch_request",
        "capped_string_map",
        "BatchRequest",
    ),
    (
        "ops::batch::req::batch_request",
        "capped_string_vec_opt",
        "BatchRequest",
    ),
];

pub(in super::super) fn snapshot_file() -> Result<PathBuf, String> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(3)
        .ok_or_else(|| "repository root unavailable".to_string())?;
    Ok(root.join("docs/guide-docs/client-server-protocol-spec/wire-dictionary.json"))
}
pub(in super::super) fn pinned_path(type_name: &str) -> Result<PathBuf, String> {
    let snapshot = snapshot_file()?;
    let text = std::fs::read_to_string(&snapshot)
        .map_err(|e| format!("cannot read {}: {e}", snapshot.display()))?;
    let json: serde_json::Value = serde_json::from_str(&text)
        .map_err(|e| format!("cannot parse {}: {e}", snapshot.display()))?;
    let pin = json
        .get("types")
        .and_then(|v| v.get(type_name))
        .and_then(|v| v.get("path"))
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| format!("type {type_name} has no snapshot path pin"))?;
    Ok(Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("src")
        .join(pin.strip_prefix("src/").unwrap_or(pin)))
}
pub(in super::super) fn pinned_helper_path(
    type_name: &str,
    relative: &str,
) -> Result<PathBuf, String> {
    Ok(pinned_path(type_name)?
        .parent()
        .ok_or_else(|| format!("type {type_name} pin has no parent"))?
        .join(relative))
}
pub(in super::super) fn batchop_macro_path() -> Result<PathBuf, String> {
    let path = pinned_helper_path("BatchOp", "op_kind.rs")?;
    if path.is_file() {
        return Ok(path);
    }
    Err("BatchOp path pin does not identify the op_kind.rs helper".to_string())
}
fn registration_file(file: &Path) -> String {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    file.strip_prefix(&src)
        .or_else(|_| file.strip_prefix("src"))
        .unwrap_or(file)
        .to_string_lossy()
        .replace('\\', "/")
}
pub(super) fn registered_helper_target(file: &Path, module_scope: &str, target: &str) -> bool {
    let actual = registration_file(file);
    REGISTERED_HELPER_TARGETS
        .iter()
        .any(|(scope, helper, owner)| {
            if *scope != module_scope || *helper != target {
                return false;
            }
            let Ok(path) = pinned_path(owner) else {
                return false;
            };
            let Ok(rel) = path.strip_prefix(Path::new(env!("CARGO_MANIFEST_DIR")).join("src"))
            else {
                return false;
            };
            actual == rel.to_string_lossy().replace('\\', "/")
        })
}
pub(super) fn file_module_path(file: &Path) -> Vec<String> {
    let n = registration_file(file);
    let mut m: Vec<String> = n
        .split('/')
        .filter(|p| *p != "src")
        .map(str::to_owned)
        .collect();
    if let Some(f) = m.pop() {
        let s = Path::new(&f)
            .file_stem()
            .and_then(|n| n.to_str())
            .unwrap_or("");
        if s != "mod" && s != "lib" && s != "main" {
            m.push(s.to_string());
        }
    }
    m
}
pub(super) fn record_inline_type(
    name: &str,
    module_scope: &str,
    in_inline_module: bool,
    file: &Path,
    defining: &mut BTreeMap<String, Vec<PathBuf>>,
) {
    if !in_inline_module {
        return;
    }
    let k = format!("\0wire-dict-inline-type:{name}");
    let l = PathBuf::from(format!("{}\n{module_scope}", file.display()));
    let v = defining.entry(k).or_default();
    if !v.contains(&l) {
        v.push(l);
    }
}
#[derive(Default)]
struct QualifiedTypePathCollector {
    references: Vec<(String, String)>,
}
impl<'ast> Visit<'ast> for QualifiedTypePathCollector {
    fn visit_type_path(&mut self, ty: &'ast syn::TypePath) {
        if ty.qself.is_none() && ty.path.segments.len() > 1 {
            if let Some(last) = ty.path.segments.last() {
                let name = last.ident.unraw().to_string();
                let mut path = if ty.path.leading_colon.is_some() {
                    "::".to_string()
                } else {
                    String::new()
                };
                path.push_str(
                    &ty.path
                        .segments
                        .iter()
                        .map(|s| s.ident.unraw().to_string())
                        .collect::<Vec<_>>()
                        .join("::"),
                );
                self.references.push((name, path));
            }
        }
        syn::visit::visit_type_path(self, ty);
    }
}
fn collect_qualified_type_paths(items: &[Item], out: &mut QualifiedTypePathCollector) {
    for item in items {
        match item {
            Item::Struct(i) => {
                for f in &i.fields {
                    out.visit_type(&f.ty)
                }
            }
            Item::Enum(i) => {
                for v in &i.variants {
                    for f in &v.fields {
                        out.visit_type(&f.ty)
                    }
                }
            }
            Item::Type(i) => out.visit_type(&i.ty),
            Item::Mod(i) => {
                if let Some((_, inner)) = &i.content {
                    collect_qualified_type_paths(inner, out)
                }
            }
            _ => {}
        }
    }
}
pub(super) fn record_qualified_type_references(
    items: &[Item],
    file: &Path,
    defining: &mut BTreeMap<String, Vec<PathBuf>>,
) {
    let mut c = QualifiedTypePathCollector::default();
    collect_qualified_type_paths(items, &mut c);
    for (n, p) in c.references {
        let k = format!("\0wire-dict-qualified-type-reference:{n}");
        let r = PathBuf::from(format!("{}\n{p}", file.display()));
        let v = defining.entry(k).or_default();
        if !v.contains(&r) {
            v.push(r);
        }
    }
}
pub(in crate::wire::tests::wire_dictionary::scan) fn check_inline_qualified_type_references(
    defining: &BTreeMap<String, Vec<PathBuf>>,
    errs: &mut Vec<String>,
) {
    for (k, refs) in defining {
        let Some(n) = k.strip_prefix("\0wire-dict-qualified-type-reference:") else {
            continue;
        };
        let Some(locs) = defining.get(&format!("\0wire-dict-inline-type:{n}")) else {
            continue;
        };
        for r in refs {
            let rt = r.to_string_lossy();
            let Some((rf, qp)) = rt.split_once('\n') else {
                continue;
            };
            for l in locs {
                let lt = l.to_string_lossy();
                let Some((df, ms)) = lt.split_once('\n') else {
                    continue;
                };
                let e=format!("{rf}: qualified type path `{qp}` resolves by base name `{n}` to an inline type defined in {df}, inline module {ms}; its source identity is not modeled");
                if !errs.contains(&e) {
                    errs.push(e);
                }
            }
        }
    }
}
