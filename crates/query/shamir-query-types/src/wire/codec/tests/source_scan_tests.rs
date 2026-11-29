use std::fs;
use std::path::PathBuf;

fn codec_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/wire/codec")
}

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
fn mode_guard_is_private_and_constructed_only_in_the_entry_file() {
    let root = codec_path();
    let mut sources = Vec::new();
    rust_sources(&root, &mut sources);
    let entry = root.join("entry.rs");
    let entry_text = fs::read_to_string(&entry).unwrap();
    assert!(entry_text.contains("struct WireModeGuard"));
    assert!(!entry_text.contains("pub struct WireModeGuard"));
    assert!(!entry_text.contains("pub(crate) struct WireModeGuard"));
    assert!(entry_text.contains("fn install()"));
    assert!(!entry_text.contains("pub fn install"));
    assert!(!entry_text.contains("pub(crate) fn install"));
    assert_eq!(entry_text.matches("WireModeGuard::install").count(), 2);
    assert_eq!(entry_text.matches("WireModeGuard::install").count(), 2);
    for path in &sources {
        let display = path.to_string_lossy().replace('\\', "/");
        if display.ends_with("/source_scan_tests.rs") {
            continue;
        }
        let source = fs::read_to_string(path).unwrap();
        if path != &entry {
            assert!(
                !source.contains("WireModeGuard::install"),
                "guard constructed from {}",
                path.display()
            );
            assert!(
                !source.contains("WireModeGuard {"),
                "guard constructed from {}",
                path.display()
            );
        }
    }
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
