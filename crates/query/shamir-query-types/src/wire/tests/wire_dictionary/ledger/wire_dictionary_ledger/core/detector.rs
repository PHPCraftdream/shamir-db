use std::collections::BTreeSet;
use std::path::Path;

use syn::parse::{Parse, ParseStream};
use syn::visit::Visit;

use crate::wire::tests::wire_dictionary::scan::wire_dictionary_scan_source::collect_rs_files;
use crate::wire::tests::wire_dictionary::scan::wire_dictionary_scan_tests::Corpus;
use crate::wire::tests::wire_dictionary::scan::wire_dictionary_scan_typegraph::{
    snapshot_path_for, validate_snapshot_path_pin,
};

#[derive(Default)]
struct Detector {
    converted: bool,
    type_name: String,
    allow_derive: bool,
    allow_proofs: bool,
    errors: Vec<String>,
}

impl<'ast> Visit<'ast> for Detector {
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

    fn visit_item_const(&mut self, item: &'ast syn::ItemConst) {
        if item.attrs.iter().any(is_cfg_test) {
            return;
        }
        syn::visit::visit_item_const(self, item);
    }

    fn visit_item_macro(&mut self, item: &'ast syn::ItemMacro) {
        if item.attrs.iter().any(is_cfg_test) {
            return;
        }
        syn::visit::visit_item_macro(self, item);
    }

    fn visit_item_struct(&mut self, item: &'ast syn::ItemStruct) {
        self.check_derive(&item.ident, &item.attrs);
        syn::visit::visit_item_struct(self, item);
    }

    fn visit_item_enum(&mut self, item: &'ast syn::ItemEnum) {
        self.check_derive(&item.ident, &item.attrs);
        syn::visit::visit_item_enum(self, item);
    }

    fn visit_item_union(&mut self, item: &'ast syn::ItemUnion) {
        self.check_derive(&item.ident, &item.attrs);
        syn::visit::visit_item_union(self, item);
    }

    fn visit_derive_input(&mut self, input: &'ast syn::DeriveInput) {
        self.check_derive(&input.ident, &input.attrs);
        syn::visit::visit_derive_input(self, input);
    }

    fn visit_item_impl(&mut self, item: &'ast syn::ItemImpl) {
        if !self.allow_proofs || item.attrs.iter().any(is_cfg_test) {
            return;
        }
        if let Some((_, trait_path, _)) = &item.trait_ {
            let trait_name = trait_path
                .segments
                .last()
                .map(|segment| segment.ident.to_string());
            let self_type = match item.self_ty.as_ref() {
                syn::Type::Path(path) => path
                    .path
                    .segments
                    .last()
                    .map(|segment| segment.ident.to_string()),
                _ => None,
            };
            if matches!(trait_name.as_deref(), Some("Serialize" | "Deserialize"))
                && self_type.as_deref() == Some(self.type_name.as_str())
            {
                let mut calls = WireModeCall(false);
                calls.visit_item_impl(item);
                self.converted |= calls.0;
            }
        }
        syn::visit::visit_item_impl(self, item);
    }

    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        if self.allow_proofs
            && mac
                .path
                .segments
                .last()
                .is_some_and(|segment| segment.ident == REGISTERED_CONVERSION_MACRO)
        {
            match syn::parse2::<ConversionMacroInput>(mac.tokens.clone()) {
                Ok(input) if input.source == self.type_name => self.converted = true,
                Ok(_) => {}
                Err(error) => self.errors.push(error.to_string()),
            }
        }
        syn::visit::visit_macro(self, mac);
    }
}

impl Detector {
    fn check_derive(&mut self, ident: &syn::Ident, attrs: &[syn::Attribute]) {
        if !self.allow_derive || ident != self.type_name.as_str() || attrs.iter().any(is_cfg_test) {
            return;
        }
        for attr in attrs {
            match has_wire_codec_derive(attr) {
                Ok(true) => self.converted = true,
                Ok(false) => {}
                Err(error) => self.errors.push(error.to_string()),
            }
        }
    }
}

const REGISTERED_CONVERSION_MACRO: &str = "external_enum";

struct ConversionMacroInput {
    source: syn::Ident,
}

impl Parse for ConversionMacroInput {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        let source = input.parse()?;
        input.parse::<syn::Token![=>]>()?;
        let _: syn::Ident = input.parse()?;
        let content;
        syn::braced!(content in input);
        // The variant list is not inspected; a nested stream must be drained.
        content.step(|cursor| {
            let mut rest = *cursor;
            while let Some((_, next)) = rest.token_tree() {
                rest = next;
            }
            Ok(((), rest))
        })?;
        Ok(Self { source })
    }
}

fn is_cfg_test(attr: &syn::Attribute) -> bool {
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
        syn::Meta::List(list) => list
            .parse_args_with(
                syn::punctuated::Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated,
            )
            .is_ok_and(|nested| nested.iter().any(meta_mentions_test)),
        syn::Meta::NameValue(_) => false,
    }
}

fn has_wire_codec_derive(attr: &syn::Attribute) -> syn::Result<bool> {
    if attr.path().is_ident("derive") {
        let paths = attr.parse_args_with(
            syn::punctuated::Punctuated::<syn::Path, syn::Token![,]>::parse_terminated,
        )?;
        return Ok(paths.iter().any(|path| {
            path.segments
                .last()
                .is_some_and(|segment| segment.ident == "WireCodec")
        }));
    }
    if attr.path().is_ident("cfg_attr") {
        let metas = attr.parse_args_with(
            syn::punctuated::Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated,
        )?;
        for meta in metas {
            if let syn::Meta::List(list) = meta {
                if list.path.is_ident("derive") {
                    let paths = list.parse_args_with(
                        syn::punctuated::Punctuated::<syn::Path, syn::Token![,]>::parse_terminated,
                    )?;
                    if paths.iter().any(|path| {
                        path.segments
                            .last()
                            .is_some_and(|segment| segment.ident == "WireCodec")
                    }) {
                        return Ok(true);
                    }
                }
            }
        }
    }
    Ok(false)
}

struct WireModeCall(bool);

impl<'ast> Visit<'ast> for WireModeCall {
    fn visit_expr_call(&mut self, node: &'ast syn::ExprCall) {
        if let syn::Expr::Path(path) = node.func.as_ref() {
            if path
                .path
                .segments
                .last()
                .is_some_and(|segment| segment.ident == "is_wire_mode")
            {
                self.0 = true;
            }
        }
        syn::visit::visit_expr_call(self, node);
    }
}

pub(in crate::wire::tests::wire_dictionary) fn converted_types_from_source(
    source: &str,
    type_name: &str,
) -> Result<bool, String> {
    let ast = syn::parse_file(source)
        .map_err(|error| format!("cannot parse conversion source: {error}"))?;
    let mut detector = Detector {
        type_name: type_name.to_owned(),
        allow_derive: true,
        allow_proofs: true,
        ..Detector::default()
    };
    detector.visit_file(&ast);
    if let Some(error) = detector.errors.first() {
        return Err(format!("conversion source error: {error}"));
    }
    Ok(detector.converted)
}

pub(in crate::wire::tests::wire_dictionary) fn converted_types(
    corpus: &Corpus,
) -> Result<BTreeSet<String>, String> {
    let mut converted = BTreeSet::new();
    let source_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    collect_rs_files(&source_root, &mut files)?;
    let mut parsed = Vec::new();
    for file in files {
        if file.starts_with(source_root.join("wire/tests")) {
            continue;
        }
        let source = std::fs::read_to_string(&file)
            .map_err(|error| format!("cannot read {}: {error}", file.display()))?;
        let ast = syn::parse_file(&source)
            .map_err(|error| format!("cannot parse {}: {error}", file.display()))?;
        parsed.push((file, ast));
    }

    for (name, snapshot) in &corpus.snapshot.types {
        if snapshot.crate_name != "shamir-query-types" || snapshot.verdict != "named" {
            continue;
        }
        let definitions = corpus.defining.get(name).ok_or_else(|| {
            format!("converted-proof owner {name} has no definition; update the snapshot path pin")
        })?;
        let pin = snapshot.path.as_deref().ok_or_else(|| {
            format!("converted-proof owner {name} has no snapshot path pin; update the snapshot path pin")
        })?;
        validate_snapshot_path_pin(name, Some(pin), Some(definitions))
            .map_err(|error| format!("{error}; update the snapshot path pin"))?;
        let selected = snapshot_path_for(name, snapshot, definitions).map_err(|error| {
            format!("converted-proof {name}: {error}; update the snapshot path pin")
        })?;
        if !selected.starts_with(&source_root) {
            return Err(format!(
                "converted-proof {name} pin `{}` is outside crate source; update the snapshot path pin",
                selected.display()
            ));
        }
        let mut detected = false;
        for (file, ast) in &parsed {
            let mut detector = Detector {
                type_name: name.clone(),
                allow_derive: *file == selected,
                allow_proofs: file.starts_with(source_root.join("wire"))
                    && !file.starts_with(source_root.join("wire/tests")),
                ..Detector::default()
            };
            detector.visit_file(ast);
            if let Some(error) = detector.errors.first() {
                return Err(format!(
                    "cannot inspect conversion source {} for {name}: {error}",
                    file.display()
                ));
            }
            detected |= detector.converted;
        }
        if detected {
            converted.insert(name.clone());
        }
    }
    Ok(converted)
}
