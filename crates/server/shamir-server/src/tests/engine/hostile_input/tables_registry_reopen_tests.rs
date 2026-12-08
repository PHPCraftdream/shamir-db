//! Hostile reopen tests for the wire-tables registry reader
//! `TablesRegistry::open` (inventory row I:211, task #2191 lane 5).
//!
//! Consumer: `crates/server/shamir-server/src/engine/tables_registry.rs:115`
//! `TablesRegistry::open` (pub; called on a real data directory).
//! Producer: the real writer `TablesRegistry::add` → `write_atomic` →
//! `rmp_serde::to_vec_named` (tables_registry.rs:139-145,159-160); every
//! seed byte is the stored bytes captured before corruption. Oracle: a
//! damaged registry must end in the typed `RegistryError::Decode` refusal
//! (or the documented `Ok(empty)` for an empty file), must not modify the
//! stored bytes, and the last good registry must still open after the
//! refusals.

use std::fs;
use std::path::Path;

use tempfile::TempDir;

use crate::engine::tables_registry::{RegistryError, TablesRegistry};
use crate::tests::boot::config::hostile_input::alloc::armed_bytes;
use crate::tests::boot::config::hostile_input::prng::{hex_head, Xorshift};
use crate::tests::boot::config::hostile_input::watchdog::run_case;

fn fail(case: &str, input: &[u8], why: &str) -> ! {
    panic!(
        "case '{case}': {why}; len={}; hex(head)={}",
        input.len(),
        hex_head(input)
    )
}

fn staged_dir() -> TempDir {
    tempfile::tempdir().expect("tempdir")
}

fn write_seed(dir: &Path) -> Vec<u8> {
    let registry = TablesRegistry::open(dir).expect("open empty registry");
    // `TablesRegistry::add` returns `Result<(), RegistryError>` (unit Ok),
    // NOT a bool: persistence failures are `Err`, presence is a no-op Ok.
    registry
        .add("db1", "repo1", "table_b")
        .expect("first add persists");
    registry.add("db1", "repo1", "table_a").expect("add");
    let bytes =
        fs::read(dir.join(crate::engine::tables_registry::FILENAME)).expect("read stored bytes");
    assert!(!bytes.is_empty(), "seed bytes must not be empty");
    bytes
}

fn entries(dir: &Path) -> Vec<(String, String)> {
    TablesRegistry::open(dir)
        .expect("reopen")
        .snapshot()
        .iter_entries()
        .map(|(db, repo, table)| (format!("{db}.{repo}"), table.to_owned()))
        .collect()
}

fn decode_error(error: RegistryError) -> Result<(), String> {
    match error {
        RegistryError::Decode(_) => Ok(()),
        other => Err(format!("wrong error variant {other}")),
    }
}

/// Control: the writer's stored bytes reopen to the written entries, and
/// the encoder is canonical (add of an existing table leaves the bytes
/// unchanged).
#[test]
fn control_seed_reopens() {
    run_case("control", &[], move || {
        let dir = staged_dir();
        let seed = write_seed(dir.path());
        assert_eq!(
            entries(dir.path()).len(),
            2,
            "control must read back both entries"
        );
        registry_add_noop(dir.path());
        let after =
            fs::read(dir.path().join(crate::engine::tables_registry::FILENAME)).expect("reread");
        assert_eq!(after, seed, "no-op add must keep canonical stored bytes");
    });
}

fn registry_add_noop(dir: &Path) {
    let registry = TablesRegistry::open(dir).expect("reopen");
    registry.add("db1", "repo1", "table_a").expect("noop add");
}

/// Empty input: the documented case — an empty file opens as an empty
/// registry (tables_registry.rs:119-121).
#[test]
fn empty_file_is_documented_empty_registry() {
    run_case("empty", &[], || {
        let dir = staged_dir();
        fs::write(
            dir.path().join(crate::engine::tables_registry::FILENAME),
            b"",
        )
        .expect("write empty");
        assert!(
            entries(dir.path()).is_empty(),
            "empty file must open as the empty registry"
        );
    });
}

/// Every proper prefix of the stored bytes: typed `RegistryError::Decode`
/// refusal (prefixes start at 1: the empty file is the DOCUMENTED
/// `Ok(empty)` case and has its own test above); the stored bytes must be
/// unchanged after each refusal and the last good state must still open.
#[test]
fn prefixes_refuse_and_last_good_state_survives() {
    let dir = staged_dir();
    let seed = write_seed(dir.path());
    let good_path = dir.path().join(crate::engine::tables_registry::FILENAME);
    for cut in 1..seed.len() {
        let input = seed[..cut].to_vec();
        let case = format!("prefix@{cut}");
        let snapshot = input.clone();
        let good_path = good_path.clone();
        let root = dir.path().to_path_buf();
        // Separate diagnostic clones: run_case borrows both arguments, the
        // closure moves its own copies (E0505).
        let case_arg = case.clone();
        let diag = snapshot.clone();
        run_case(&case_arg, &diag, move || {
            fs::write(&good_path, &snapshot).expect("write prefix");
            match TablesRegistry::open(&root) {
                Err(error) => {
                    if let Err(why) = decode_error(error) {
                        fail(&case, &snapshot, &why);
                    }
                }
                Ok(_) => fail(
                    &case,
                    &snapshot,
                    &format!("truncated registry of len {} accepted", snapshot.len()),
                ),
            }
        });
    }
    // Last-good state: one separate named case reusing the same directory.
    let root = dir.path().to_path_buf();
    // Separate diagnostic clone: `run_case` borrows its input argument for
    // the watchdog message while the closure moves the restored producer
    // bytes (E0505).
    let diag = seed.clone();
    run_case("prefixes_last_good_restore", &diag, move || {
        fs::write(&good_path, &seed).expect("restore");
        assert_eq!(
            entries(&root).len(),
            2,
            "last good registry must survive the refusal sequence"
        );
    });
}

/// Single-byte replacements by 00/ff/7f/80 at every offset (seed is small,
/// stride 1): typed refusal or a reopen whose entries DIFFER from the seed
/// (MessagePack is checksum-free; a replaced value byte that still parses
/// is a different registry, not the seed one).
#[test]
fn single_byte_replacements_refuse_or_differ() {
    let dir = staged_dir();
    let seed = write_seed(dir.path());
    let baseline = entries(dir.path());
    let good_path = dir.path().join(crate::engine::tables_registry::FILENAME);
    for offset in 0..seed.len() {
        for &byte in &[0x00u8, 0xff, 0x7f, 0x80] {
            let mut input = seed.clone();
            if input[offset] == byte {
                continue; // mutation changed nothing: skip no-op flips
            }
            input[offset] = byte;
            let case = format!("repl@{offset}:{byte:02x}");
            let snapshot = input.clone();
            let baseline = baseline.clone();
            let good_path = good_path.clone();
            let root = dir.path().to_path_buf();
            // Separate diagnostic clones, see `prefixes_refuse`.
            let case_arg = case.clone();
            let diag = snapshot.clone();
            run_case(&case_arg, &diag, move || {
                fs::write(&good_path, &snapshot).expect("write mutant");
                match TablesRegistry::open(&root) {
                    Err(error) => {
                        if let Err(why) = decode_error(error) {
                            fail(&case, &snapshot, &why);
                        }
                    }
                    Ok(_) => {
                        let opened = entries(&root);
                        assert_ne!(
                            opened, baseline,
                            "replaced byte at {offset} reopened to the seed: byte ignored"
                        );
                        // Producer re-encode stability: re-encode the
                        // decoded snapshot with the writer's own encoder
                        // (to_vec_named, tables_registry.rs:160), reopen,
                        // and require the same entries.
                        let snapshot_value =
                            TablesRegistry::open(&root).expect("reopen").snapshot();
                        let reencoded =
                            rmp_serde::to_vec_named(&snapshot_value).expect("producer re-encode");
                        let stable_path = root.join(crate::engine::tables_registry::FILENAME);
                        fs::write(&stable_path, &reencoded).expect("write re-encoded");
                        let reopened_again = entries(&root);
                        assert_eq!(
                            reopened_again, opened,
                            "accepted mutation must be stable under producer re-encode"
                        );
                    }
                }
            });
        }
    }
}

/// Header-parsed inflation: the outer marker of the rmp seed is PARSED
/// (fixmap, low nibble = declared map count) and the declared count is
/// rewritten beyond what the buffer holds; also a map32 header with
/// u32::MAX entries. Both must end in the typed refusal — never an
/// allocation proportional to the claim before the buffer end is checked.
#[test]
fn inflated_declared_map_count_refuses() {
    let dir = staged_dir();
    let seed = write_seed(dir.path());
    let marker = seed[0];
    assert!(
        (marker & 0xf0) == 0x80,
        "seed must start with a fixmap marker, got {marker:#04x}"
    );
    let declared = (marker & 0x0f) as usize;
    assert!(declared < 15, "fixture requires a fixmap count below 15");
    let base_good_path = dir.path().join(crate::engine::tables_registry::FILENAME);
    // Fixmap maximum: 15 declared entries, above the producer count.
    // (0x80 | 0x1f would be a fixARRAY marker, not a valid map count.)
    let mut input = seed.clone();
    input[0] = 0x8f;
    let snapshot = input.clone();
    let good_path = base_good_path.clone();
    let root = dir.path().to_path_buf();
    let diag = snapshot.clone(); // diagnostic clone, see `prefixes_refuse`
    run_case("inflated_fixmap_max", &diag, move || {
        fs::write(&good_path, &snapshot).expect("write inflated fixmap");
        match TablesRegistry::open(&root) {
            Err(error) => {
                if let Err(why) = decode_error(error) {
                    fail("inflated_fixmap_max", &snapshot, &why);
                }
            }
            Ok(_) => fail(
                "inflated_fixmap_max",
                &snapshot,
                "inflated map count accepted",
            ),
        }
    });
    // map16 with u16::MAX entries (full three-byte header rewrite).
    let mut input = Vec::with_capacity(seed.len() + 2);
    input.push(0xde);
    input.extend_from_slice(&u16::MAX.to_be_bytes());
    input.extend_from_slice(&seed[1..]);
    let snapshot = input.clone();
    let good_path = base_good_path.clone();
    let root = dir.path().to_path_buf();
    let diag = snapshot.clone(); // diagnostic clone, see `prefixes_refuse`
    run_case("map16_u16_max", &diag, move || {
        fs::write(&good_path, &snapshot).expect("write map16");
        match TablesRegistry::open(&root) {
            Err(error) => {
                if let Err(why) = decode_error(error) {
                    fail("map16_u16_max", &snapshot, &why);
                }
            }
            Ok(_) => fail("map16_u16_max", &snapshot, "map16 u16::MAX accepted"),
        }
    });
    // map32 with u32::MAX entries (full five-byte header rewrite).
    let mut input = Vec::with_capacity(seed.len() + 4);
    input.push(0xdf);
    input.extend_from_slice(&u32::MAX.to_be_bytes());
    input.extend_from_slice(&seed[1..]);
    let snapshot = input;
    let good_path = base_good_path.clone();
    let root = dir.path().to_path_buf();
    let diag = snapshot.clone(); // diagnostic clone, see `prefixes_refuse`
    run_case("map32_u32_max", &diag, move || {
        fs::write(&good_path, &snapshot).expect("write map32");
        match TablesRegistry::open(&root) {
            Err(error) => {
                if let Err(why) = decode_error(error) {
                    fail("map32_u32_max", &snapshot, &why);
                }
            }
            Ok(_) => fail("map32_u32_max", &snapshot, "map32 u32::MAX accepted"),
        }
    });
}

/// Nested-array value in an appended unknown map key. NOTE (reported
/// limitation): `RegistrySnapshot` uses `#[serde(flatten)]`
/// (tables_registry.rs:50-51), so unknown keys are collected TYPED as
/// `Vec<String>` instead of being walked as `IgnoredAny` — the 10k nesting
/// therefore hits the typed element mismatch early and this case proves
/// the typed refusal of a nested value, NOT serde depth handling. A true
/// depth-10k walk is not reachable for this consumer without widening
/// visibility or changing the DTO; reported, not fixed.
#[test]
fn unknown_key_nested_value_refuses() {
    run_case("nest_unknown_key", &[], move || {
        let dir = staged_dir();
        let seed = write_seed(dir.path());
        assert!(
            (seed[0] & 0xf0) == 0x80,
            "seed must start with a fixmap marker, got {:#04x}",
            seed[0]
        );
        let declared = (seed[0] & 0x0f) as usize;
        assert!(declared < 15, "fixture requires a fixmap count below 15");
        let mut input = Vec::new();
        input.push(0x80 | ((declared + 1) as u8)); // one extra unknown pair
        input.extend_from_slice(&seed[1..]); // producer pairs, verbatim
                                             // Unknown key: fixstr len 7 + exactly 7 key bytes ("ignored"), so
                                             // the key is fully consumed and the nested array below is read as
                                             // its VALUE (an `0xa6`/len-6 marker would desynchronise the reader
                                             // and leave the map complete with ~10k trailing junk bytes — a
                                             // structurally invalid map value, not a nested-field case).
        input.push(0xa7); // unknown key: fixstr len 7
        assert_eq!(
            (0xa7 & 0x1f) as usize,
            b"ignored".len(),
            "located key length must match the appended key bytes"
        );
        input.extend_from_slice(b"ignored");
        // One marker byte per level: real nesting.
        input.extend(std::iter::repeat_n(0x91, 10_000));
        input.push(0xa0); // leaf
        let good_path = dir.path().join(crate::engine::tables_registry::FILENAME);
        fs::write(&good_path, &input).expect("write nested unknown key");
        match TablesRegistry::open(dir.path()) {
            Err(error) => {
                if let Err(why) = decode_error(error) {
                    fail("nest_unknown_key", &input[..32], &why);
                }
            }
            Ok(_) => fail(
                "nest_unknown_key",
                &input[..32],
                "nested unknown value accepted",
            ),
        }
    });
}

/// 64 pseudo-random byte strings from the fixed-seed xorshift: typed
/// refusal, and the stored bytes are never modified by a refused open.
#[test]
fn pseudo_random_inputs_refuse_without_modification() {
    let mut rng = Xorshift::new(0x5EED_0211);
    let dir = staged_dir();
    let seed = write_seed(dir.path());
    let good_path = dir.path().join(crate::engine::tables_registry::FILENAME);
    for n in 0..64u32 {
        let len = (rng.next_u64() as usize % 96) + 1;
        let input = rng.pseudo_bytes(len);
        let case = format!("rand#{n}");
        let snapshot = input.clone();
        let good_path = good_path.clone();
        let root = dir.path().to_path_buf();
        // Separate diagnostic clones, see `prefixes_refuse`.
        let case_arg = case.clone();
        let diag = snapshot.clone();
        run_case(&case_arg, &diag, move || {
            fs::write(&good_path, &snapshot).expect("write random");
            match TablesRegistry::open(&root) {
                Err(error) => {
                    if let Err(why) = decode_error(error) {
                        fail(&case, &snapshot, &why);
                    }
                }
                Ok(_) => fail(&case, &snapshot, "random input accepted"),
            }
            let on_disk = fs::read(&good_path).expect("reread");
            assert_eq!(
                on_disk, snapshot,
                "a refused open must not modify the stored bytes"
            );
        });
    }
    // Last-good state: one separate named case reusing the same directory.
    let root = dir.path().to_path_buf();
    let diag = seed.clone(); // diagnostic clone, see `prefixes_refuse`
    run_case("random_last_good_restore", &diag, move || {
        fs::write(&good_path, &seed).expect("restore");
        assert_eq!(entries(&root).len(), 2, "last good registry must survive");
    });
}

/// Allocation bound derived from the code: `rmp_serde::from_slice`
/// reserves at most MAX_PREALLOC_BYTES (1 MiB, serde `size_hint::cautious`)
/// for the hinted collections, plus the seed's owned strings (< 4 KiB).
/// `fs::read` (tables_registry.rs:118) has NO byte cap — SUSPECTED DEFECT
/// reported: a huge registry file is read fully before decoding.
#[test]
fn allocation_bound() {
    run_case("alloc", &[], move || {
        let dir = staged_dir();
        let seed = write_seed(dir.path());
        let good_path = dir.path().join(crate::engine::tables_registry::FILENAME);
        let mut input = seed.clone();
        input[0] = 0xdf; // map32 header on a truncated body: refusal path
        fs::write(&good_path, &input).expect("write refusal case");
        let (_, used) = armed_bytes(|| match TablesRegistry::open(dir.path()) {
            Err(RegistryError::Decode(_)) => {}
            Err(error) => fail(
                "alloc_refusal_stage",
                &input,
                &format!("wrong variant {error}"),
            ),
            Ok(_) => fail("alloc_refusal_stage", &input, "corrupt registry accepted"),
        });
        assert!(
            used <= (1 << 20) + 8192,
            "refusal open allocated {used} bytes, derived bound is 1 MiB + 8 KiB"
        );
    });
}

/// RED ORACLE (suspected production defect, kept red on purpose).
///
/// `rmp_serde::from_slice` (tables_registry.rs:122) is suspected to IGNORE
/// trailing bytes after a complete MessagePack value: the canonical
/// registry bytes plus one trailing byte would then open to the SAME
/// registry — two different byte strings accepted for one registry state
/// (production file and line: tables_registry.rs:122). The registry writer
/// is canonical (`write_atomic`, tables_registry.rs:159-160, writes
/// exactly `to_vec_named` output), so a trailing byte MUST be a typed
/// refusal. If this test fails in CI, the leniency is the finding; do not
/// weaken this test.
#[test]
fn red_trailing_byte_must_refuse() {
    run_case("red_trailing", &[], move || {
        let dir = staged_dir();
        let seed = write_seed(dir.path());
        let mut input = seed.clone();
        input.push(0xc0); // one trailing nil byte
        let good_path = dir.path().join(crate::engine::tables_registry::FILENAME);
        fs::write(&good_path, &input).expect("write trailing mutant");
        match TablesRegistry::open(dir.path()) {
            Err(RegistryError::Decode(_)) => {}
            Err(error) => fail("red_trailing", &input, &format!("wrong variant {error}")),
            Ok(_) => panic!(
                "RED ORACLE TRIGGERED: trailing byte accepted by \
                 TablesRegistry::open (tables_registry.rs:122)"
            ),
        }
    });
}
