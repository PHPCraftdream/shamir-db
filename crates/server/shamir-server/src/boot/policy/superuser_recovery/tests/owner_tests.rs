//! Which account a root run works as. Taking that identity needs root and is
//! not covered here.

use crate::superuser_recovery::data_owner::{choose_owner, Owned};
use crate::superuser_recovery::RecoveryError;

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
            matches!(refused, Err(RecoveryError::Ownership(_))),
            "{data_dir:?} {users:?} {server_meta:?}: {refused:?}"
        );
    }
}
