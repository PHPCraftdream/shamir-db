//! Codec-call AST evidence and tracked-test-file access (moved verbatim from
//! the former `core/named_only.rs`).

use std::path::{Path, PathBuf};

use std::process::Command;
use syn::visit::Visit;

struct CodecCallEvidence<'a> {
    type_name: &'a str,
    type_seen: bool,
    encode_calls: usize,
    decode_calls: usize,
}

impl<'ast> Visit<'ast> for CodecCallEvidence<'_> {
    fn visit_path(&mut self, path: &'ast syn::Path) {
        if path
            .segments
            .iter()
            .any(|segment| segment.ident == self.type_name)
        {
            self.type_seen = true;
        }
        syn::visit::visit_path(self, path);
    }

    fn visit_expr(&mut self, expr: &'ast syn::Expr) {
        if let syn::Expr::Call(call) = expr {
            if let syn::Expr::Path(path) = call.func.as_ref() {
                if let Some(segment) = path.path.segments.last() {
                    if segment.ident == "wire_encode" {
                        self.encode_calls += 1;
                    } else if segment.ident == "wire_decode" {
                        self.decode_calls += 1;
                    }
                }
            }
        }
        syn::visit::visit_expr(self, expr);
    }
}

/// Source-aware proof-boundary evidence: the requested type must occur as a
/// Rust identifier (a `syn` path segment, never a comment or string literal)
/// and `wire_encode`/`wire_decode` must occur as real `Expr::Call` call-sites
/// whose callee path ends in the exact ident; qualified paths and `::<T>`
/// turbofish forms count because Syn represents them as path AST, while a
/// `use` import is an item path and never an `Expr::Call`. This stays
/// textual/AST-only and is not a runtime semantics proof. Parse failure fails
/// closed.
pub(super) fn validate_codec_call_evidence(
    label: &str,
    name: &str,
    test_path: &str,
    text: &str,
) -> Result<(), String> {
    let ast = syn::parse_file(text).map_err(|error| {
        format!(
            "{label} drift proof {name} at {test_path}: test file does not parse as Rust: {error}"
        )
    })?;
    let mut checks = CodecCallEvidence {
        type_name: name,
        type_seen: false,
        encode_calls: 0,
        decode_calls: 0,
    };
    checks.visit_file(&ast);
    if checks.type_seen && checks.encode_calls > 0 && checks.decode_calls > 0 {
        return Ok(());
    }
    Err(format!(
        "{label} drift proof {name} at {test_path} must reference the type `{name}` as a Rust identifier and contain real wire_encode and wire_decode call-sites; comments, string literals, and `use` imports do not count"
    ))
}

pub(super) fn repository_root() -> Result<PathBuf, String> {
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

pub(super) fn tracked_test_file(root: &Path, relative: &str) -> Result<Option<String>, String> {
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
