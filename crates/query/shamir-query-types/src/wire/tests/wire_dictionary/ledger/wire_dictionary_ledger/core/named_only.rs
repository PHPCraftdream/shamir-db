use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use std::process::Command;
use syn::visit::Visit;

use crate::wire::tests::wire_dictionary::scan::wire_dictionary_scan_tests::Corpus;
use crate::wire::tests::wire_dictionary::scan::wire_dictionary_scan_typegraph::{
    snapshot_path_for, source_impl_kind_at, SourceImplKind,
};

pub(in crate::wire::tests::wire_dictionary) fn is_cfg_test(attr: &syn::Attribute) -> bool {
    if attr.path().is_ident("cfg") {
        return attr
            .parse_args::<syn::Meta>()
            .is_ok_and(|meta| meta_mentions_test(&meta));
    }
    if attr.path().is_ident("cfg_attr") {
        return attr
            .parse_args_with(
                syn::punctuated::Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated,
            )
            .is_ok_and(|metas| metas.first().is_some_and(meta_mentions_test));
    }
    false
}

fn meta_mentions_test(meta: &syn::Meta) -> bool {
    match meta {
        syn::Meta::Path(path) => path.is_ident("test"),
        syn::Meta::List(list) if !list.path.is_ident("not") => list
            .parse_args_with(
                syn::punctuated::Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated,
            )
            .is_ok_and(|nested| nested.iter().any(meta_mentions_test)),
        syn::Meta::List(_) | syn::Meta::NameValue(_) => false,
    }
}

struct HelperSourceChecks<'a> {
    helper: &'a str,
    owner: &'a str,
    definitions: usize,
    derives_deserialize: bool,
    derives_serialize: bool,
    manual_serialize: bool,
    owner_mentions_helper: bool,
    errors: Vec<String>,
}

impl HelperSourceChecks<'_> {
    fn inspect_definition(&mut self, ident: &syn::Ident, attrs: &[syn::Attribute]) {
        if attrs.iter().any(is_cfg_test) {
            return;
        }
        if ident != self.helper {
            return;
        }
        self.definitions += 1;
        match has_derive(attrs, "Deserialize") {
            Ok(found) => self.derives_deserialize |= found,
            Err(error) => self.errors.push(error.to_string()),
        }
        match has_derive(attrs, "Serialize") {
            Ok(found) => self.derives_serialize |= found,
            Err(error) => self.errors.push(error.to_string()),
        }
    }
}

impl<'ast> Visit<'ast> for HelperSourceChecks<'_> {
    fn visit_item_mod(&mut self, item: &'ast syn::ItemMod) {
        if item.attrs.iter().any(is_cfg_test) {
            return;
        }
        syn::visit::visit_item_mod(self, item);
    }

    fn visit_item_fn(&mut self, item: &'ast syn::ItemFn) {
        if item.attrs.iter().any(is_cfg_test) {
            return;
        }
        syn::visit::visit_item_fn(self, item);
    }

    fn visit_impl_item_fn(&mut self, item: &'ast syn::ImplItemFn) {
        if item.attrs.iter().any(is_cfg_test) {
            return;
        }
        syn::visit::visit_impl_item_fn(self, item);
    }

    fn visit_local(&mut self, item: &'ast syn::Local) {
        if item.attrs.iter().any(is_cfg_test) {
            return;
        }
        syn::visit::visit_local(self, item);
    }

    fn visit_expr(&mut self, item: &'ast syn::Expr) {
        if !expr_attrs(item).iter().any(is_cfg_test) {
            syn::visit::visit_expr(self, item);
        }
    }

    fn visit_item_struct(&mut self, item: &'ast syn::ItemStruct) {
        self.inspect_definition(&item.ident, &item.attrs);
        syn::visit::visit_item_struct(self, item);
    }

    fn visit_item_enum(&mut self, item: &'ast syn::ItemEnum) {
        self.inspect_definition(&item.ident, &item.attrs);
        syn::visit::visit_item_enum(self, item);
    }

    fn visit_item_impl(&mut self, item: &'ast syn::ItemImpl) {
        if item.attrs.iter().any(is_cfg_test) {
            return;
        }
        let self_type = match item.self_ty.as_ref() {
            syn::Type::Path(path) => path
                .path
                .segments
                .last()
                .map(|segment| segment.ident.to_string()),
            _ => None,
        };
        if self_type.as_deref() == Some(self.helper)
            && item.trait_.as_ref().is_some_and(|(_, path, _)| {
                path.segments
                    .last()
                    .is_some_and(|segment| segment.ident == "Serialize")
            })
        {
            self.manual_serialize = true;
        }
        if self_type.as_deref() == Some(self.owner) {
            let mut refs = HelperReference(self.helper, false);
            refs.visit_item_impl(item);
            self.owner_mentions_helper |= refs.1;
        }
        syn::visit::visit_item_impl(self, item);
    }
}

struct HelperReference<'a>(&'a str, bool);

impl<'ast> Visit<'ast> for HelperReference<'_> {
    fn visit_item_mod(&mut self, item: &'ast syn::ItemMod) {
        if item.attrs.iter().any(is_cfg_test) {
            return;
        }
        syn::visit::visit_item_mod(self, item);
    }

    fn visit_expr(&mut self, node: &'ast syn::Expr) {
        if !expr_attrs(node).iter().any(is_cfg_test) {
            syn::visit::visit_expr(self, node);
        }
    }

    fn visit_stmt(&mut self, node: &'ast syn::Stmt) {
        let attrs = match node {
            syn::Stmt::Local(local) => Some(local.attrs.as_slice()),
            syn::Stmt::Item(item) => Some(item_attrs(item)),
            syn::Stmt::Expr(expr, _) => Some(expr_attrs(expr)),
            syn::Stmt::Macro(mac) => Some(mac.attrs.as_slice()),
        };
        if !attrs.is_some_and(|attrs| attrs.iter().any(is_cfg_test)) {
            syn::visit::visit_stmt(self, node);
        }
    }

    fn visit_item(&mut self, node: &'ast syn::Item) {
        if !item_attrs(node).iter().any(is_cfg_test) {
            syn::visit::visit_item(self, node);
        }
    }

    fn visit_impl_item(&mut self, node: &'ast syn::ImplItem) {
        if !impl_item_attrs(node).iter().any(is_cfg_test) {
            syn::visit::visit_impl_item(self, node);
        }
    }

    fn visit_local(&mut self, node: &'ast syn::Local) {
        if !node.attrs.iter().any(is_cfg_test) {
            syn::visit::visit_local(self, node);
        }
    }

    fn visit_path(&mut self, path: &'ast syn::Path) {
        if path.segments.iter().any(|segment| segment.ident == self.0) {
            self.1 = true;
        }
        syn::visit::visit_path(self, path);
    }
}

pub(in crate::wire::tests::wire_dictionary) fn validate_named_only_helper_source(
    helper: &str,
    owner: &str,
    helper_source: &str,
    owner_source: &str,
) -> Result<(), String> {
    let helper_ast = syn::parse_file(helper_source)
        .map_err(|error| format!("cannot parse named-only helper source for {helper}: {error}"))?;
    let owner_ast = syn::parse_file(owner_source)
        .map_err(|error| format!("cannot parse named-only owner source for {owner}: {error}"))?;
    let mut checks = HelperSourceChecks {
        helper,
        owner,
        definitions: 0,
        derives_deserialize: false,
        derives_serialize: false,
        manual_serialize: false,
        owner_mentions_helper: false,
        errors: Vec::new(),
    };
    checks.visit_file(&helper_ast);
    let mut owner_checks = HelperSourceChecks {
        helper,
        owner,
        definitions: 0,
        derives_deserialize: false,
        derives_serialize: false,
        manual_serialize: false,
        owner_mentions_helper: false,
        errors: Vec::new(),
    };
    owner_checks.visit_file(&owner_ast);
    checks.owner_mentions_helper |= owner_checks.owner_mentions_helper;
    checks.manual_serialize |= owner_checks.manual_serialize;
    checks.errors.extend(owner_checks.errors);
    if let Some(error) = checks.errors.first() {
        return Err(format!("named-only helper {helper}: {error}"));
    }
    if checks.definitions != 1 {
        return Err(format!(
            "named-only helper {helper} must have exactly one definition in its pinned source"
        ));
    }
    if !checks.derives_deserialize {
        return Err(format!(
            "named-only helper {helper} must derive Deserialize"
        ));
    }
    if checks.derives_serialize {
        return Err(format!(
            "named-only helper {helper} must not derive Serialize"
        ));
    }
    if checks.manual_serialize {
        return Err(format!(
            "named-only helper {helper} must not have a manual Serialize impl"
        ));
    }
    if !checks.owner_mentions_helper {
        return Err(format!(
            "named-only owner {owner} does not reference helper {helper}"
        ));
    }
    Ok(())
}

pub(in crate::wire::tests::wire_dictionary) fn validate_named_only_helper_state(
    helper: &str,
    states: &std::collections::BTreeMap<String, super::status::Status>,
    converted: &BTreeSet<String>,
) -> Result<(), String> {
    if converted.contains(helper) {
        return Err(format!(
            "named-only helper {helper} is also detected as converted"
        ));
    }
    if !matches!(states.get(helper), Some(super::status::Status::Classified)) {
        return Err(format!("named-only helper {helper} is not classified"));
    }
    Ok(())
}

pub(in crate::wire::tests::wire_dictionary) fn validate_named_only_helpers(
    corpus: &Corpus,
    states: &std::collections::BTreeMap<String, super::status::Status>,
    converted: &BTreeSet<String>,
) -> Result<(), String> {
    for (helper, owner) in super::status::NAMED_ONLY_HELPERS {
        validate_named_only_helper_state(helper, states, converted)?;
        let helper_snapshot = corpus
            .snapshot
            .types
            .get(*helper)
            .ok_or_else(|| format!("named-only helper {helper} is not a snapshot type"))?;
        let helper_defs = corpus
            .defining
            .get(*helper)
            .ok_or_else(|| format!("named-only helper {helper} has no defining source"))?;
        let helper_path = snapshot_path_for(helper, helper_snapshot, helper_defs)?;
        let owner_snapshot = corpus
            .snapshot
            .types
            .get(*owner)
            .ok_or_else(|| format!("named-only owner {owner} is not a snapshot type"))?;
        let owner_defs = corpus
            .defining
            .get(*owner)
            .ok_or_else(|| format!("named-only owner {owner} has no defining source"))?;
        let owner_path = snapshot_path_for(owner, owner_snapshot, owner_defs)?;
        let helper_source = std::fs::read_to_string(&helper_path).map_err(|error| {
            format!(
                "cannot read named-only helper source {}: {error}",
                helper_path.display()
            )
        })?;
        let owner_source = std::fs::read_to_string(&owner_path).map_err(|error| {
            format!(
                "cannot read named-only owner source {}: {error}",
                owner_path.display()
            )
        })?;
        validate_named_only_helper_source(helper, owner, &helper_source, &owner_source)?;
    }
    Ok(())
}

/// Check calls as textual evidence only; this is not a semantic test proof.
pub(in crate::wire::tests::wire_dictionary) fn validate_plain_struct_drift_proof_evidence(
    name: &str,
    test_path: &str,
    snapshot_kind: &str,
    source_kind: SourceImplKind,
    tracked: bool,
    test_text: Option<&str>,
) -> Result<(), String> {
    if snapshot_kind != "struct" {
        return Err(format!(
            "plain-struct drift proof {name} requires snapshot kind struct"
        ));
    }
    if source_kind != SourceImplKind::PlainDerived {
        return Err(format!(
            "plain-struct drift proof {name} requires plain-derived source"
        ));
    }
    if !tracked {
        return Err(format!(
            "plain-struct drift proof {name} test path {test_path} is not tracked"
        ));
    }
    let text = test_text.ok_or_else(|| {
        format!("plain-struct drift proof {name} test path {test_path} is missing")
    })?;
    if !text.contains(name) || !text.contains("wire_encode") || !text.contains("wire_decode") {
        return Err(format!(
            "plain-struct drift proof {name} at {test_path} must textually include the type and calls to wire_encode and wire_decode"
        ));
    }
    Ok(())
}

fn repository_root() -> Result<PathBuf, String> {
    let output = Command::new("git")
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .args(["rev-parse", "--show-toplevel"])
        .output()
        .map_err(|error| format!("cannot locate repository root: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "cannot locate repository root: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(PathBuf::from(
        String::from_utf8_lossy(&output.stdout).trim(),
    ))
}

fn tracked_test_file(root: &Path, relative: &str) -> Result<Option<String>, String> {
    let relative_path = Path::new(relative);
    if relative_path.is_absolute()
        || relative_path
            .components()
            .any(|part| !matches!(part, std::path::Component::Normal(_)))
    {
        return Err(format!(
            "invalid repository-relative drift test path {relative}"
        ));
    }
    let listed = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["ls-files", "--error-unmatch", "--"])
        .arg(relative)
        .output()
        .map_err(|error| format!("cannot verify tracked drift test {relative}: {error}"))?;
    if !listed.status.success() {
        return Ok(None);
    }
    std::fs::read_to_string(root.join(relative))
        .map(Some)
        .map_err(|error| format!("cannot read tracked drift test {relative}: {error}"))
}

pub(in crate::wire::tests::wire_dictionary) fn validate_plain_struct_drift_proofs_for(
    corpus: &Corpus,
    proofs: &[(&str, &str)],
) -> Result<(), String> {
    let root = repository_root()?;
    for (name, test_path) in proofs {
        let snapshot = corpus
            .snapshot
            .types
            .get(*name)
            .ok_or_else(|| format!("plain-struct drift proof {name} is not a snapshot type"))?;
        let definitions = corpus
            .defining
            .get(*name)
            .ok_or_else(|| format!("plain-struct drift proof {name} has no source definition"))?;
        let source_path = snapshot_path_for(name, snapshot, definitions)?;
        let source_kind = source_impl_kind_at(&source_path, name)?;
        let text = tracked_test_file(&root, test_path)?;
        validate_plain_struct_drift_proof_evidence(
            name,
            test_path,
            &snapshot.kind,
            source_kind,
            text.is_some(),
            text.as_deref(),
        )?;
    }
    Ok(())
}

pub(in crate::wire::tests::wire_dictionary) fn validate_plain_struct_drift_proofs(
    corpus: &Corpus,
) -> Result<(), String> {
    validate_plain_struct_drift_proofs_for(corpus, super::status::PLAIN_STRUCT_DRIFT_PROOFS)
}

pub(in crate::wire::tests::wire_dictionary) fn has_derive(
    attrs: &[syn::Attribute],
    wanted: &str,
) -> syn::Result<bool> {
    fn in_meta(meta: &syn::Meta, wanted: &str) -> syn::Result<bool> {
        match meta {
            syn::Meta::List(list) if list.path.is_ident("derive") => {
                let paths = list.parse_args_with(
                    syn::punctuated::Punctuated::<syn::Path, syn::Token![,]>::parse_terminated,
                )?;
                Ok(paths.iter().any(|path| {
                    path.segments
                        .last()
                        .is_some_and(|segment| segment.ident == wanted)
                }))
            }
            syn::Meta::List(list) if list.path.is_ident("cfg_attr") => {
                let metas = list.parse_args_with(
                    syn::punctuated::Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated,
                )?;
                for nested in metas.iter().skip(1) {
                    if in_meta(nested, wanted)? {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            _ => Ok(false),
        }
    }

    for attr in attrs {
        if attr.path().is_ident("derive") {
            let paths = attr.parse_args_with(
                syn::punctuated::Punctuated::<syn::Path, syn::Token![,]>::parse_terminated,
            )?;
            if paths.iter().any(|path| {
                path.segments
                    .last()
                    .is_some_and(|segment| segment.ident == wanted)
            }) {
                return Ok(true);
            }
        } else if attr.path().is_ident("cfg_attr") {
            let metas = attr.parse_args_with(
                syn::punctuated::Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated,
            )?;
            for nested in metas.iter().skip(1) {
                if in_meta(nested, wanted)? {
                    return Ok(true);
                }
            }
        }
    }
    Ok(false)
}

pub(in crate::wire::tests::wire_dictionary) fn item_attrs(item: &syn::Item) -> &[syn::Attribute] {
    match item {
        syn::Item::Const(i) => &i.attrs,
        syn::Item::Enum(i) => &i.attrs,
        syn::Item::ExternCrate(i) => &i.attrs,
        syn::Item::Fn(i) => &i.attrs,
        syn::Item::ForeignMod(i) => &i.attrs,
        syn::Item::Impl(i) => &i.attrs,
        syn::Item::Macro(i) => &i.attrs,
        syn::Item::Mod(i) => &i.attrs,
        syn::Item::Static(i) => &i.attrs,
        syn::Item::Struct(i) => &i.attrs,
        syn::Item::Trait(i) => &i.attrs,
        syn::Item::TraitAlias(i) => &i.attrs,
        syn::Item::Type(i) => &i.attrs,
        syn::Item::Union(i) => &i.attrs,
        syn::Item::Use(i) => &i.attrs,
        _ => &[],
    }
}

pub(in crate::wire::tests::wire_dictionary) fn expr_attrs(expr: &syn::Expr) -> &[syn::Attribute] {
    match expr {
        syn::Expr::Array(e) => &e.attrs,
        syn::Expr::Assign(e) => &e.attrs,
        syn::Expr::Async(e) => &e.attrs,
        syn::Expr::Await(e) => &e.attrs,
        syn::Expr::Binary(e) => &e.attrs,
        syn::Expr::Block(e) => &e.attrs,
        syn::Expr::Break(e) => &e.attrs,
        syn::Expr::Call(e) => &e.attrs,
        syn::Expr::Cast(e) => &e.attrs,
        syn::Expr::Closure(e) => &e.attrs,
        syn::Expr::Const(e) => &e.attrs,
        syn::Expr::Continue(e) => &e.attrs,
        syn::Expr::Field(e) => &e.attrs,
        syn::Expr::ForLoop(e) => &e.attrs,
        syn::Expr::If(e) => &e.attrs,
        syn::Expr::Index(e) => &e.attrs,
        syn::Expr::Infer(e) => &e.attrs,
        syn::Expr::Let(e) => &e.attrs,
        syn::Expr::Lit(e) => &e.attrs,
        syn::Expr::Loop(e) => &e.attrs,
        syn::Expr::Macro(e) => &e.attrs,
        syn::Expr::Match(e) => &e.attrs,
        syn::Expr::Paren(e) => &e.attrs,
        syn::Expr::Path(e) => &e.attrs,
        syn::Expr::Range(e) => &e.attrs,
        syn::Expr::Reference(e) => &e.attrs,
        syn::Expr::Repeat(e) => &e.attrs,
        syn::Expr::Return(e) => &e.attrs,
        syn::Expr::Struct(e) => &e.attrs,
        syn::Expr::Try(e) => &e.attrs,
        syn::Expr::TryBlock(e) => &e.attrs,
        syn::Expr::Tuple(e) => &e.attrs,
        syn::Expr::Unary(e) => &e.attrs,
        syn::Expr::Unsafe(e) => &e.attrs,
        syn::Expr::While(e) => &e.attrs,
        syn::Expr::Yield(e) => &e.attrs,
        syn::Expr::Group(_) | syn::Expr::Verbatim(_) => &[],
        _ => &[],
    }
}

pub(in crate::wire::tests::wire_dictionary) fn impl_item_attrs(
    item: &syn::ImplItem,
) -> &[syn::Attribute] {
    match item {
        syn::ImplItem::Const(i) => &i.attrs,
        syn::ImplItem::Fn(i) => &i.attrs,
        syn::ImplItem::Macro(i) => &i.attrs,
        syn::ImplItem::Type(i) => &i.attrs,
        _ => &[],
    }
}
