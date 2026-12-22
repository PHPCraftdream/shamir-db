//! A new way into one superuser account, for the administrator of the host.
//!
//! Runs with the server stopped, under the data-dir maintenance lock; on Unix
//! with the rights of the data's owner, not root's. The named superuser gets a
//! new one-time bootstrap token as its password; its keys and sessions end and
//! it may set its own password once again. The change is audited in the user
//! directory (`RecoverSuperuser`).

use std::fmt;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use shamir_connect::common::crypto::{sha256, try_random_array};
use shamir_connect::common::error::Error;
use shamir_connect::common::kdf_params::KdfParams;
use shamir_connect::common::time::UnixNanos;
use shamir_connect::server::admin::UserDirectory;
use shamir_sync::format_stamp::{inspect_gate, EpochPolicy, StampError};
use zeroize::Zeroizing;

#[cfg(unix)]
use super::data_owner::enter;
#[cfg(windows)]
use super::reparse::enter;
use crate::bootstrap::{password_verifier, BOOTSTRAP_TOKEN_FILE, BOOTSTRAP_TOKEN_TTL_NS};
use crate::config::KdfConfig;
use crate::server_meta::{open_existing, MetaError, ServerMetaStore};
use crate::user_directory::FjallUserDirectory;

/// Arguments of one superuser recovery.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SuperuserRecoveryArgs {
    /// Existing superuser that gets the new token.
    pub user: String,
    /// Audit actor recorded with the recovery.
    pub actor: String,
}

/// Outcome of one superuser recovery.
pub struct SuperuserRecoveryReport {
    /// Account that was recovered.
    pub user: String,
    /// The new one-time token: the account's password until its first login.
    pub token: Zeroizing<String>,
    /// How many login keys were revoked.
    pub revoked_keys: usize,
}

impl fmt::Debug for SuperuserRecoveryReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SuperuserRecoveryReport")
            .field("user", &self.user)
            .field("token", &"<REDACTED>")
            .field("revoked_keys", &self.revoked_keys)
            .finish()
    }
}

/// Why nothing was recovered.
#[derive(Debug, thiserror::Error)]
pub enum RecoveryError {
    /// The process is neither root nor an elevated Administrator.
    #[error(
        "recover-superuser must run as root (Unix) or as an elevated Administrator (Windows); \
         nothing was changed"
    )]
    NotPrivileged,
    /// A live server appears to hold the data-dir maintenance lock.
    #[error("server appears to be running against data dir {0}")]
    Locked(PathBuf),
    /// Unexpected maintenance-lock acquisition failure.
    #[error("maintenance lock: {0}")]
    Lock(#[from] std::io::Error),
    /// The system clock could not produce a timestamp.
    #[error("system clock unavailable")]
    Clock,
    /// `--user` or `--actor` was empty.
    #[error("empty user or actor")]
    EmptyArgument,
    /// The directory holds no user directory and server metadata.
    #[error("no server data in {0}")]
    NoServerData(PathBuf),
    /// A symlink or reparse point where the command would write through it.
    #[error("{0} is a link; recover-superuser does not work through links")]
    Link(PathBuf),
    /// An entry of the data directory could not be inspected.
    #[error("cannot open {0}: {1}")]
    Access(PathBuf, #[source] std::io::Error),
    /// Unix: no account can safely be chosen to work as.
    #[error("unsafe data ownership: {0}; fix owner and mode, then run again")]
    Ownership(&'static str),
    /// Unix: the identity of the data's owner could not be taken.
    #[error("could not take the identity of the data owner: {0}")]
    Identity(#[source] std::io::Error),
    /// This binary must not write the data directory's format.
    #[error("data directory format: {0}")]
    Format(#[from] StampError),
    /// The user directory did not open.
    #[error("open users directory: {0}")]
    Open(#[from] fjall::Error),
    /// Deriving or storing the new credential failed.
    #[error("superuser credential: {0}")]
    Credential(#[from] Error),
    /// The bootstrap-token record could not be read or written.
    #[error("bootstrap token record: {0}")]
    BootstrapToken(#[from] MetaError),
    /// No such account.
    #[error("no user named {0}")]
    UnknownUser(String),
    /// The account is not a superuser.
    #[error("user {0} is not a superuser")]
    NotSuperuser(String),
    /// An imported identity that can never log in.
    #[error("user {0} is a disabled imported identity")]
    Disabled(String),
    /// The single token record belongs to another account that still needs it.
    #[error(
        "an unused bootstrap token of user {0} is still valid: log in with it, or wait until it \
         expires, then run the command again"
    )]
    TokenOutstanding(String),
}

/// Give the superuser `args.user` of the stopped server's data directory a new
/// one-time token. `is_privileged` is asked before anything is touched; the
/// command line passes [`super::process_is_privileged`].
///
/// On Unix a root caller is left running as the data's owner, all threads and
/// for good.
pub fn run(
    data_dir: &Path,
    args: &SuperuserRecoveryArgs,
    kdf: &KdfConfig,
    is_privileged: impl FnOnce() -> bool,
) -> Result<SuperuserRecoveryReport, RecoveryError> {
    if !is_privileged() {
        return Err(RecoveryError::NotPrivileged);
    }
    if args.user.is_empty() || args.actor.is_empty() {
        return Err(RecoveryError::EmptyArgument);
    }
    // Before the lock: nothing is opened or created until this passes.
    let (data_dir, _held) = enter(data_dir)?;
    let data_dir = data_dir.as_path();
    let _lock = shamir_sync::durability::maintenance_lock::acquire_with(data_dir, |_| {
        RecoveryError::Locked(data_dir.to_path_buf())
    })?;
    inspect_gate(data_dir, &EpochPolicy::compiled())?;
    let kdf = KdfParams {
        memory_kb: kdf.memory_kb,
        time: kdf.time,
        parallelism: kdf.parallelism,
        argon2_version: kdf.argon2_version,
    };
    reset_access(data_dir, args, &kdf)
}

/// The writes of [`run`].
fn reset_access(
    data_dir: &Path,
    args: &SuperuserRecoveryArgs,
    kdf: &KdfParams,
) -> Result<SuperuserRecoveryReport, RecoveryError> {
    let now_ns = UnixNanos::try_now()
        .map_err(|_| RecoveryError::Clock)?
        .as_u64();
    let directory = FjallUserDirectory::open(data_dir.join("users"))?;
    let user = args.user.as_str();
    let state = directory
        .user_id(user)
        .and_then(|id| directory.state_by_user_id(&id))
        .ok_or_else(|| RecoveryError::UnknownUser(user.to_string()))?;
    if !state.superuser {
        return Err(RecoveryError::NotSuperuser(user.to_string()));
    }
    if state.disabled {
        return Err(RecoveryError::Disabled(user.to_string()));
    }
    let meta = open_existing(data_dir.join("server_meta"))?;
    free_token_record(&directory, &meta, user, kdf, now_ns)?;

    let token = new_token()?;
    let verifier = password_verifier(token.as_bytes(), kdf)?;
    // The account first: a failure before the token is shown leaves a password
    // nobody knows, and the command can be run again.
    let revoked_keys = directory.reset_superuser_access(user, &verifier, &args.actor, now_ns)?;
    let token_file = data_dir.join(BOOTSTRAP_TOKEN_FILE);
    meta.set_bootstrap_token(
        user,
        sha256(token.as_bytes()),
        now_ns.saturating_add(BOOTSTRAP_TOKEN_TTL_NS),
        token_file.clone(),
    )?;
    // A file left from the first boot holds a dead token.
    if let Err(e) = std::fs::remove_file(&token_file) {
        if e.kind() != ErrorKind::NotFound {
            tracing::warn!(
                ?e,
                "recovery: failed to delete the old bootstrap token file"
            );
        }
    }
    Ok(SuperuserRecoveryReport {
        user: user.to_string(),
        token,
        revoked_keys,
    })
}

/// There is one token record. Overwriting the unused token of another account
/// would leave that token as its password for good.
fn free_token_record(
    directory: &FjallUserDirectory,
    meta: &ServerMetaStore,
    user: &str,
    kdf: &KdfParams,
    now_ns: u64,
) -> Result<(), RecoveryError> {
    let token = meta.read_bootstrap_token_state(now_ns)?;
    let Some(other) = token.username.filter(|name| token.active && name != user) else {
        return Ok(());
    };
    // A chosen password or a removed account: the record is left over.
    if !matches!(directory.password_chosen(&other), Ok(false)) {
        return Ok(());
    }
    if !token.expired {
        return Err(RecoveryError::TokenOutstanding(other));
    }
    // Its login is refused already; the next boot would end it the same way.
    let unknown = new_token()?;
    directory.replace_verifier(&other, &password_verifier(unknown.as_bytes(), kdf)?)?;
    Ok(())
}

/// 32 random bytes in the bootstrap token's alphabet.
fn new_token() -> Result<Zeroizing<String>, Error> {
    let raw: [u8; 32] = try_random_array().map_err(Error::from)?;
    Ok(Zeroizing::new(URL_SAFE_NO_PAD.encode(raw)))
}
