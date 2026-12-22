//! Which account a root run works as. The identity switch itself needs root:
//! here it is only recorded.

use std::io;
use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};
use std::path::Path;

use tempfile::TempDir;

use super::super::access::{AccessError, DataUse, OfflineAccess};
use super::super::data_owner::{choose_owner, enter_as, holder, plan_replace, Owned};

fn owned(uid: u32, gid: u32, mode: u32) -> Owned {
    Owned { uid, gid, mode }
}

#[test]
fn a_service_accounts_data_is_worked_on_as_that_account() {
    let service = owned(990, 991, 0o700);
    let root_dir = owned(0, 0, 0o755);

    for data_dir in [service, root_dir] {
        let owner = choose_owner(data_dir, service, service).expect("owner");
        assert_eq!(owner, Some((990, 991)));
    }
}

#[test]
fn data_that_is_roots_alone_keeps_root() {
    for dir in [owned(0, 0, 0o700), owned(0, 0, 0o775), owned(0, 5, 0o750)] {
        assert_eq!(choose_owner(dir, dir, dir).expect("owner"), None);
    }
}

#[test]
fn mixed_or_shared_ownership_is_refused() {
    let root = owned(0, 0, 0o700);
    let service = owned(990, 990, 0o700);
    let cases = [
        // users/ of root inside a directory the service account controls.
        (service, root, root),
        // A third account's users/ there.
        (service, owned(1001, 1001, 0o700), service),
        // root everywhere, but others can swap the entries.
        (owned(0, 0, 0o777), root, root),
        (owned(0, 990, 0o770), root, root),
        (root, root, service),
    ];
    for (data_dir, users, server_meta) in cases {
        let refused = choose_owner(data_dir, users, server_meta);
        assert!(
            matches!(refused, Err(AccessError::Ownership(_))),
            "{data_dir:?} {users:?} {server_meta:?}: {refused:?}"
        );
    }
}

#[test]
fn the_account_above_a_directory_holds_it() {
    let root = owned(0, 0, 0o755);
    let sticky = owned(0, 0, 0o1777);
    let service = owned(990, 991, 0o755);

    assert_eq!(holder(&[root, root]).expect("roots"), None);
    for chain in [[root, service, root], [sticky, service, service]] {
        assert_eq!(holder(&chain).expect("held"), Some((990, 991)));
    }
    let refused = [
        vec![root, service, owned(1001, 1001, 0o755)],
        vec![root, owned(0, 0, 0o777), root],
        // Sticky, but the names to come are anyone's.
        vec![root, sticky],
    ];
    for chain in refused {
        assert!(
            matches!(holder(&chain), Err(AccessError::Ownership(_))),
            "{chain:?}"
        );
    }
}

#[test]
fn a_swapped_in_directory_is_built_or_handed_to_the_data_owner() {
    let service = Some((990, 991));
    let other = Some((1001, 1001));

    assert_eq!(plan_replace(None, service).expect("root"), (None, service));
    assert_eq!(plan_replace(None, None).expect("root"), (None, None));
    for data in [service, None] {
        let plan = plan_replace(service, data).expect("account");
        assert_eq!(plan, (service, None));
    }
    assert!(matches!(
        plan_replace(other, service),
        Err(AccessError::Ownership(_))
    ));
}

/// The owner of a fresh directory: whoever runs the tests.
fn myself(dir: &Path) -> Option<(u32, u32)> {
    let meta = std::fs::metadata(dir).expect("metadata");
    (meta.uid() != 0).then(|| (meta.uid(), meta.gid()))
}

/// The entry as root sees it, with the identity it would take.
fn as_root(data_use: DataUse<'_>) -> (Result<OfflineAccess, AccessError>, Option<(u32, u32)>) {
    let mut taken = None;
    let access = enter_as(data_use, 0, |uid, gid| {
        taken = Some((uid, gid));
        Ok::<_, io::Error>(())
    });
    (access, taken)
}

fn service_data() -> TempDir {
    let temp = TempDir::new().expect("tempdir");
    for name in ["users", "server_meta"] {
        std::fs::create_dir(temp.path().join(name)).expect("dir");
    }
    temp
}

#[test]
fn a_root_run_becomes_the_owner_before_it_touches_the_data() {
    let temp = service_data();
    let data = temp.path().join("data");
    let me = myself(temp.path());
    let uses = [
        DataUse::Existing(temp.path()),
        DataUse::Inside(temp.path()),
        // The directory does not exist yet: whoever holds its place.
        DataUse::Inside(&data),
        DataUse::Replace(&data),
        DataUse::Create(&data),
    ];
    for data_use in uses {
        let (access, taken) = as_root(data_use);
        access.unwrap_or_else(|e| panic!("{data_use:?}: {e}"));
        // Run by root, the data is root's and nothing is given up.
        if me.is_some() {
            assert_eq!(taken, me, "{data_use:?}");
        }
    }
}

#[test]
fn an_unprivileged_run_takes_no_identity() {
    let temp = service_data();
    let mut taken = false;
    enter_as(DataUse::Inside(temp.path()), 1000, |_, _| {
        taken = true;
        Ok(())
    })
    .expect("nothing to give up");
    assert!(!taken);
}

#[test]
fn a_linked_users_directory_is_refused_for_any_command() {
    let temp = TempDir::new().expect("tempdir");
    let elsewhere = service_data();
    symlink(elsewhere.path().join("users"), temp.path().join("users")).expect("symlink");

    let (access, taken) = as_root(DataUse::Inside(temp.path()));

    assert!(matches!(access, Err(AccessError::Link(_))), "{access:?}");
    assert_eq!(taken, None);
}

/// A restore over a link the service account planted would replace whatever
/// it points at, as root.
#[test]
fn root_does_not_follow_a_link_someone_else_planted() {
    let temp = TempDir::new().expect("tempdir");
    std::fs::set_permissions(temp.path(), std::fs::Permissions::from_mode(0o755)).expect("chmod");
    if myself(temp.path()).is_none() {
        return;
    }
    let planted = temp.path().join("data");
    symlink("/usr", &planted).expect("symlink");

    let (access, taken) = as_root(DataUse::Replace(&planted));

    assert!(matches!(access, Err(AccessError::Link(_))), "{access:?}");
    assert_eq!(taken, None);
}
