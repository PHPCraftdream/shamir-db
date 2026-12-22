use std::fs;
use std::path::PathBuf;

fn rust_sources(root: &std::path::Path, out: &mut Vec<PathBuf>) {
    for item in fs::read_dir(root).unwrap() {
        let path = item.unwrap().path();
        if path.is_dir() {
            rust_sources(&path, out);
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            out.push(path);
        }
    }
}

#[test]
fn admission_guard_is_private_and_constructed_only_in_the_entry_file() {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut sources = Vec::new();
    rust_sources(&manifest, &mut sources);
    let entry = manifest.join("wire/codec/entry.rs");
    let guard_identifier = ["NetworkAdmission", "Guard"].concat();
    let install_call = [guard_identifier.as_str(), "::install"].concat();
    let declaration = ["struct ", guard_identifier.as_str()].concat();
    let install = "fn install(";
    let entry_text = fs::read_to_string(&entry).unwrap();
    assert_private_declaration(&entry_text, &declaration);
    assert_private_declaration(&entry_text, install);
    // Four entry points install the guard today: `wire_encode`, `local_encode`,
    // `wire_decode` and `local_decode`. All constructions stay inside this
    // entry file, keeping the guard private to the codec boundary.
    assert_eq!(entry_text.matches(&install_call).count(), 4);
    for path in &sources {
        if path != &entry {
            let source = fs::read_to_string(path).unwrap();
            assert!(
                !contains_identifier(&source, &guard_identifier),
                "guard identifier found outside entry in {}",
                path.display()
            );
        }
    }
}

fn assert_private_declaration(source: &str, declaration: &str) {
    let line = source
        .lines()
        .find(|line| line.contains(declaration))
        .unwrap_or_else(|| panic!("missing declaration {declaration}"));
    assert!(line.trim_start().starts_with(declaration));
}

fn contains_identifier(source: &str, identifier: &str) -> bool {
    source.match_indices(identifier).any(|(start, _)| {
        let before = source[..start].chars().next_back();
        let after = source[start + identifier.len()..].chars().next();
        !before.is_some_and(is_identifier_char) && !after.is_some_and(is_identifier_char)
    })
}

fn is_identifier_char(character: char) -> bool {
    character == '_' || character.is_ascii_alphanumeric()
}

#[test]
fn adapter_construction_occurs_only_in_codec_production_sources() {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut sources = Vec::new();
    rust_sources(&manifest, &mut sources);
    for path in sources {
        let display = path.to_string_lossy().replace('\\', "/");
        if display.contains("/tests/") {
            continue;
        }
        let source = fs::read_to_string(&path).unwrap();
        if !display.contains("/wire/codec/") {
            for token in ["IndexedKeys(", "StrictIds::new(", "StrictIds("] {
                assert!(
                    !source.contains(token),
                    "adapter use {token:?} outside codec in {display}"
                );
            }
        }
    }
}
