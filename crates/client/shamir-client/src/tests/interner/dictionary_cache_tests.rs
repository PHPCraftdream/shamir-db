//! FK1-D §4: authorization-delivered dictionary cache tests.

use shamir_connect::common::wire::RepoDictionarySnapshot;

use crate::error::ClientError;
use crate::interner_cache::DictionaryCache;

fn snapshot(
    db: &str,
    repo: &str,
    inc: [u8; 16],
    watermark: u64,
    entries: &[(u64, &str)],
) -> RepoDictionarySnapshot {
    RepoDictionarySnapshot {
        database: db.to_owned(),
        repo: repo.to_owned(),
        incarnation: inc,
        watermark,
        complete: true,
        entries: entries
            .iter()
            .map(|(id, name)| (*id, (*name).to_owned()))
            .collect(),
    }
}

fn incomplete(db: &str, repo: &str, inc: [u8; 16]) -> RepoDictionarySnapshot {
    RepoDictionarySnapshot {
        database: db.to_owned(),
        repo: repo.to_owned(),
        incarnation: inc,
        watermark: 0,
        complete: false,
        entries: Vec::new(),
    }
}

const INC_A: [u8; 16] = [1; 16];
const INC_B: [u8; 16] = [2; 16];

#[test]
fn populate_from_auth_snapshots() {
    let cache = DictionaryCache::new();
    let snapshots = [
        snapshot("db", "r1", INC_A, 2, &[(1, "a"), (2, "b")]),
        snapshot("db", "r2", INC_B, 1, &[(1, "x")]),
    ];
    cache
        .apply_snapshots(&snapshots)
        .expect("complete snapshots apply");
    let (inc, map) = cache.repo_dictionary("db", "r1").expect("r1 cached");
    assert_eq!(inc, INC_A);
    assert_eq!(map.id_of("a"), Some(1));
    assert_eq!(map.id_of("b"), Some(2));
    assert_eq!(map.name_of(1), Some("a".to_owned()));
    assert_eq!(map.name_of(2), Some("b".to_owned()));
    assert!(map.is_populated());
    assert_eq!(
        map.entries(),
        vec![(1, "a".to_owned()), (2, "b".to_owned())]
    );
    assert_eq!(cache.incarnation_of("db", "r2"), Some(INC_B));
}

#[test]
fn refresh_with_new_incarnation_replaces() {
    let cache = DictionaryCache::new();
    cache
        .apply_snapshots(&[snapshot("db", "r", INC_A, 1, &[(1, "a")])])
        .expect("first apply");
    cache
        .apply_snapshots(&[snapshot("db", "r", INC_B, 2, &[(1, "a"), (2, "b")])])
        .expect("fresh auth replaces wholesale");
    let (inc, map) = cache.repo_dictionary("db", "r").expect("r cached");
    assert_eq!(inc, INC_B);
    assert_eq!(
        map.entries(),
        vec![(1, "a".to_owned()), (2, "b".to_owned())]
    );
}

#[test]
fn miss_returns_none() {
    let cache = DictionaryCache::new();
    cache
        .apply_snapshots(&[snapshot("db", "r", INC_A, 1, &[(1, "a")])])
        .expect("apply");
    assert!(cache.repo_dictionary("db", "other").is_none());
    assert!(cache.incarnation_of("other", "r").is_none());
}

#[test]
fn stale_incarnation_discarded() {
    let cache = DictionaryCache::new();
    cache
        .apply_snapshots(&[snapshot("db", "r", INC_A, 1, &[(1, "old")])])
        .expect("apply Inc A");
    // Inc B snapshot lacking the old entry: the old mapping must NOT survive.
    cache
        .apply_snapshots(&[snapshot("db", "r", INC_B, 2, &[(2, "new")])])
        .expect("apply Inc B");
    let (_, map) = cache.repo_dictionary("db", "r").expect("r cached");
    assert_eq!(map.name_of(1), None);
    assert_eq!(map.name_of(2), Some("new".to_owned()));
}

#[test]
fn incomplete_snapshot_leaves_unpopulated() {
    let cache = DictionaryCache::new();
    cache
        .apply_snapshots(&[incomplete("db", "r", INC_A)])
        .expect("incomplete apply");
    let (inc, map) = cache.repo_dictionary("db", "r").expect("inc recorded");
    assert_eq!(inc, INC_A);
    assert!(map.entries().is_empty());
    assert!(!map.is_populated());
}

#[test]
fn incomplete_with_entries_refused() {
    let cache = DictionaryCache::new();
    let mut bad = incomplete("db", "r", INC_A);
    bad.entries.push((1, "a".to_owned()));
    match cache.apply_snapshots(&[bad]) {
        Err(ClientError::Protocol(msg)) => {
            assert!(msg.contains("incomplete"), "unexpected message: {msg}");
        }
        other => panic!("expected ClientError::Protocol, got {other:?}"),
    }
}
