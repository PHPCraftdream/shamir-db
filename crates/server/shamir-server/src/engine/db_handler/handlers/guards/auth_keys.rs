//! The four key-administration wire operations: list, begin enrollment,
//! complete enrollment, revoke. Plain synchronous functions — they only do
//! fjall/atomic work.
//!
//! Logging rule: never log public keys, signatures, nonces or challenge
//! ids; `db_error_response` already logs the refusal label.

use shamir_connect::common::crypto::ed25519_verify_strict;
use shamir_connect::common::error::Error;
use shamir_connect::common::time::UnixNanos;
use shamir_connect::common::types::{BindingMode, TransportKind};
use shamir_connect::common::username::NormalizedUsername;
use shamir_connect::server::admin::UserDirectory;
use shamir_connect::server::family::store::SessionFamilyStore;
use shamir_connect::server::session::{Session, SessionStore};
use shamir_query_types::auth::auth_key::AuthKeyAlgorithm;
use shamir_query_types::wire::DbResponse;
use shamir_server_security::auth_keys::{
    auth_key_fingerprint, authorize_key_admin, KeyAdminAction, KeyAdminCaller, KeyAdminChannel,
    KeyAdminDenial, ED25519_PUBLIC_KEY_BYTES, MAX_ACTIVE_AUTH_KEYS_PER_USER,
    MAX_AUTH_KEY_LABEL_BYTES,
};

use super::super::admin::AdminGlue;
use super::auth_key_challenges::{AuthKeyEnrollmentChallenges, ChallengeError, IssueEnrollment};

/// Per-operation context assembled by the dispatch bridge.
pub(crate) struct KeyAdminContext<'a> {
    pub admin: Option<&'a AdminGlue>,
    pub session: &'a Session,
    pub challenges: &'a AuthKeyEnrollmentChallenges,
    pub family_store: Option<&'a SessionFamilyStore>,
    pub session_store: Option<&'a SessionStore>,
}

/// How recent the session's primary login must be for key administration.
pub(crate) const KEY_ADMIN_FRESH_AUTH_WINDOW_NS: u64 = 5 * shamir_connect::common::time::ns::MINUTE;

/// Target account of a key-administration operation.
struct ResolvedTarget {
    user_id: [u8; 16],
    username: String,
}

/// Everything the per-op logic needs after the shared gates.
struct Prepared<'a> {
    admin: &'a AdminGlue,
    target: ResolvedTarget,
}

/// Map the wire transport onto the key-admin channel classification.
fn key_admin_channel(session: &Session) -> KeyAdminChannel {
    match (session.transport_kind, session.binding_mode) {
        (TransportKind::Unix, _) => KeyAdminChannel::LocalIpc,
        (TransportKind::WebSocket, BindingMode::TlsNoExport) => KeyAdminChannel::Browser,
        (TransportKind::Tcp, _) | (TransportKind::WebSocket, _) => KeyAdminChannel::Native,
    }
}

/// Map a directory error onto the shared refusal labels. Never puts key
/// material into the message.
fn map_dir_error(e: &Error) -> DbResponse {
    match e {
        Error::UserNotFound => crate::db_handler::db_error_response("not_found", "unknown user"),
        Error::InvalidInput(_) | Error::InvalidUsername(_) => {
            crate::db_handler::db_error_response("validation", "invalid key-admin request")
        }
        _ => crate::db_handler::db_error_response("internal_error", "directory operation failed"),
    }
}

/// Refuse on a key-admin policy denial with a short distinct message.
fn denial_response(denial: KeyAdminDenial) -> DbResponse {
    match denial {
        KeyAdminDenial::ChannelNotAllowed => crate::db_handler::db_error_response(
            "permission_denied",
            "key administration requires a native or local IPC channel",
        ),
        KeyAdminDenial::FreshAuthRequired => crate::db_handler::db_error_response(
            "permission_denied",
            "key administration requires a fresh primary login",
        ),
        KeyAdminDenial::NotAdministrator => crate::db_handler::db_error_response(
            "permission_denied",
            "key administration requires administrator rights",
        ),
    }
}

/// Bounded, secret-free audit actor string.
fn actor_string(session: &Session) -> String {
    format!("session-{}", hex::encode(&session.session_id[..8]))
}

/// Shared gates: clock, admin glue, target resolution, policy. Ordered so
/// a non-superuser probe for a foreign username is refused BEFORE any
/// directory lookup (no user-existence leak).
fn prepare<'a>(
    ctx: &KeyAdminContext<'a>,
    for_user: Option<&str>,
    action: KeyAdminAction,
    now_ns: u64,
) -> Result<Prepared<'a>, Box<DbResponse>> {
    let Some(admin) = ctx.admin else {
        return Err(Box::new(crate::db_handler::db_error_response(
            "not_supported",
            "handler built without AdminGlue (no user_dir)",
        )));
    };

    let fresh_primary_auth =
        now_ns.saturating_sub(ctx.session.created_at_ns) <= KEY_ADMIN_FRESH_AUTH_WINDOW_NS;
    let caller = KeyAdminCaller {
        user_id: ctx.session.user_id,
        superuser: ctx.session.permissions.is_superuser,
        fresh_primary_auth,
        channel: key_admin_channel(ctx.session),
    };

    let target = match for_user {
        None => ResolvedTarget {
            user_id: ctx.session.user_id,
            username: ctx.session.username.clone(),
        },
        Some(name) => {
            let normalized = match NormalizedUsername::from_raw(name) {
                Ok(n) => n,
                Err(_) => {
                    return Err(Box::new(crate::db_handler::db_error_response(
                        "validation",
                        "invalid target username",
                    )));
                }
            };
            if normalized.as_str() == ctx.session.username {
                ResolvedTarget {
                    user_id: ctx.session.user_id,
                    username: ctx.session.username.clone(),
                }
            } else {
                // Refuse non-administrators before the existence probe.
                if !ctx.session.permissions.is_superuser {
                    return Err(Box::new(denial_response(KeyAdminDenial::NotAdministrator)));
                }
                match admin.user_dir.user_id(normalized.as_str()) {
                    None => {
                        return Err(Box::new(crate::db_handler::db_error_response(
                            "not_found",
                            "unknown user",
                        )));
                    }
                    Some(id) => ResolvedTarget {
                        user_id: id,
                        username: normalized.as_str().to_owned(),
                    },
                }
            }
        }
    };

    if let Err(denial) = authorize_key_admin(&caller, target.user_id, action) {
        return Err(Box::new(denial_response(denial)));
    }

    Ok(Prepared { admin, target })
}

/// List every authentication key (active and revoked) of the target user.
pub(crate) fn list_auth_keys(ctx: KeyAdminContext<'_>, for_user: Option<String>) -> DbResponse {
    let now_ns = match UnixNanos::try_now() {
        Ok(now) => now.0,
        Err(_) => {
            return crate::db_handler::db_error_response("internal_error", "clock unavailable");
        }
    };
    let prepared = match prepare(&ctx, for_user.as_deref(), KeyAdminAction::List, now_ns) {
        Ok(p) => p,
        Err(response) => return *response,
    };
    match prepared
        .admin
        .user_dir
        .list_auth_keys_by_user_id(&prepared.target.user_id)
    {
        Ok(keys) => DbResponse::AuthKeysListed {
            keys: keys.iter().map(|k| k.to_view()).collect(),
        },
        Err(e) => map_dir_error(&e),
    }
}

/// Begin key enrollment: validate the key material, mint a single-use
/// challenge bound to this server instance and the approving session.
pub(crate) fn begin_enrollment(
    ctx: KeyAdminContext<'_>,
    for_user: Option<String>,
    algorithm: AuthKeyAlgorithm,
    public_key: Vec<u8>,
    label: String,
) -> DbResponse {
    let now_ns = match UnixNanos::try_now() {
        Ok(now) => now.0,
        Err(_) => {
            return crate::db_handler::db_error_response("internal_error", "clock unavailable");
        }
    };
    let prepared = match prepare(&ctx, for_user.as_deref(), KeyAdminAction::Add, now_ns) {
        Ok(p) => p,
        Err(response) => return *response,
    };
    let admin = prepared.admin;
    let target = &prepared.target;

    if public_key.len() != ED25519_PUBLIC_KEY_BYTES {
        return crate::db_handler::db_error_response("validation", "invalid public key length");
    }
    let fingerprint = match auth_key_fingerprint(algorithm, &public_key) {
        Ok(f) => f,
        Err(_) => {
            return crate::db_handler::db_error_response("validation", "invalid public key");
        }
    };
    if label.len() > MAX_AUTH_KEY_LABEL_BYTES || label.chars().any(char::is_control) {
        return crate::db_handler::db_error_response("validation", "invalid key label");
    }

    let Some(state) = admin.user_dir.state_by_user_id(&target.user_id) else {
        return crate::db_handler::db_error_response("not_found", "unknown user");
    };
    if state.disabled || state.credentials_quarantined {
        return crate::db_handler::db_error_response(
            "permission_denied",
            "account cannot enroll authentication keys",
        );
    }

    let active_count = match admin.user_dir.list_auth_keys_by_user_id(&target.user_id) {
        Ok(keys) => keys.iter().filter(|k| k.is_active()).count(),
        Err(e) => return map_dir_error(&e),
    };
    if active_count >= MAX_ACTIVE_AUTH_KEYS_PER_USER {
        return crate::db_handler::db_error_response(
            "validation",
            "maximum active authentication keys reached",
        );
    }

    let issued = ctx.challenges.issue(
        IssueEnrollment {
            target_user_id: target.user_id,
            target_username: target.username.clone(),
            algorithm,
            fingerprint,
            label,
            approving_session: ctx.session.session_id,
            credential_epoch: state.credential_epoch,
        },
        now_ns,
    );
    match issued {
        Ok(challenge) => DbResponse::AuthKeyEnrollmentChallenge {
            challenge_id: challenge.challenge_id,
            nonce: challenge.nonce.to_vec(),
            expires_at_ns: challenge.expires_at_ns,
        },
        Err(ChallengeError::Capacity) => crate::db_handler::db_error_response(
            "validation",
            "too many pending enrollment challenges",
        ),
        Err(_) => {
            crate::db_handler::db_error_response("internal_error", "challenge issuance failed")
        }
    }
}

/// Complete a key enrollment: consume the challenge, verify the binding and
/// the signature over the nonce, then commit through the directory with a
/// commit-time epoch recheck.
pub(crate) fn add_auth_key(
    ctx: KeyAdminContext<'_>,
    for_user: Option<String>,
    challenge_id: String,
    public_key: Vec<u8>,
    signature: Vec<u8>,
) -> DbResponse {
    let now_ns = match UnixNanos::try_now() {
        Ok(now) => now.0,
        Err(_) => {
            return crate::db_handler::db_error_response("internal_error", "clock unavailable");
        }
    };
    let prepared = match prepare(&ctx, for_user.as_deref(), KeyAdminAction::Add, now_ns) {
        Ok(p) => p,
        Err(response) => return *response,
    };
    let admin = prepared.admin;
    let target = &prepared.target;

    // 1. Single-use consumption (before any other check).
    let record = match ctx.challenges.consume(&challenge_id, now_ns) {
        Ok(record) => record,
        Err(ChallengeError::Expired) => {
            return crate::db_handler::db_error_response(
                "validation",
                "enrollment challenge expired",
            );
        }
        Err(ChallengeError::UnknownOrUsed) => {
            return crate::db_handler::db_error_response(
                "validation",
                "enrollment challenge is unknown or already used",
            );
        }
        Err(_) => {
            return crate::db_handler::db_error_response(
                "internal_error",
                "challenge consumption failed",
            );
        }
    };

    // 2. Server-instance binding.
    if ctx.challenges.instance_binding() != Some(record.server_binding) {
        return crate::db_handler::db_error_response(
            "conflicting_binding",
            "challenge was issued by another server instance",
        );
    }

    // 3. Challenge-to-request binding checks.
    let mismatch = record.target_user_id != target.user_id
        || record.target_username != target.username
        || record.approving_session != ctx.session.session_id
        || public_key.len() != ED25519_PUBLIC_KEY_BYTES
        || auth_key_fingerprint(record.algorithm, &public_key).ok()
            != Some(record.fingerprint.clone());
    if mismatch {
        return crate::db_handler::db_error_response(
            "conflicting_binding",
            "request does not match the enrollment challenge",
        );
    }

    // 4. Signature over the nonce — BEFORE any directory mutation.
    let Ok(pk) = <[u8; 32]>::try_from(public_key.as_slice()) else {
        return crate::db_handler::db_error_response("validation", "invalid public key length");
    };
    let Ok(sig) = <[u8; 64]>::try_from(signature.as_slice()) else {
        return crate::db_handler::db_error_response("validation", "invalid signature length");
    };
    if !ed25519_verify_strict(&pk, &record.nonce, &sig) {
        return crate::db_handler::db_error_response(
            "auth_failed",
            "enrollment signature rejected",
        );
    }

    // 5. Commit-time recheck: account state and credential epoch must be
    //    unchanged since the challenge was issued.
    let state_ok = admin
        .user_dir
        .state_by_user_id(&target.user_id)
        .is_some_and(|state| {
            !state.disabled
                && !state.credentials_quarantined
                && state.credential_epoch == record.credential_epoch
        });
    if !state_ok {
        return crate::db_handler::db_error_response(
            "conflicting_binding",
            "account credentials changed during enrollment",
        );
    }

    // Bounded, secret-free actor (no key/signature/nonce bytes).
    let actor = actor_string(ctx.session);
    let outcome = match admin.user_dir.enroll_auth_key(
        &target.username,
        record.algorithm,
        &public_key,
        &record.label,
        &actor,
        now_ns,
    ) {
        Ok(outcome) => outcome,
        Err(e) => {
            return match &e {
                Error::UserNotFound => {
                    crate::db_handler::db_error_response("not_found", "unknown user")
                }
                Error::InvalidInput(_) | Error::InvalidUsername(_) => {
                    crate::db_handler::db_error_response(
                        "validation",
                        "enrollment refused by directory policy",
                    )
                }
                _ => {
                    crate::db_handler::db_error_response("internal_error", "key enrollment failed")
                }
            };
        }
    };

    // 6. Post-commit race check: the stored key must carry the epoch the
    //    challenge was bound to; otherwise the epoch moved underneath us.
    if outcome.key.credential_version != record.credential_epoch {
        let _ = admin
            .user_dir
            .revoke_auth_key(&target.username, &outcome.key.kid, &actor, now_ns);
        return crate::db_handler::db_error_response(
            "conflicting_binding",
            "account credentials changed during enrollment",
        );
    }
    DbResponse::AuthKeyAdded {
        key: outcome.key.to_view(),
    }
}

/// Revoke one authentication key. On success the user's live sessions are
/// ended: the family store offers only per-user revocation, so this is the
/// stricter all-family kill for the account.
pub(crate) fn revoke_auth_key(
    ctx: KeyAdminContext<'_>,
    for_user: Option<String>,
    kid: String,
) -> DbResponse {
    let now_ns = match UnixNanos::try_now() {
        Ok(now) => now.0,
        Err(_) => {
            return crate::db_handler::db_error_response("internal_error", "clock unavailable");
        }
    };
    let prepared = match prepare(&ctx, for_user.as_deref(), KeyAdminAction::Revoke, now_ns) {
        Ok(p) => p,
        Err(response) => return *response,
    };
    let admin = prepared.admin;
    let target = &prepared.target;

    // Existence pre-check (a malformed kid reads as absent).
    match admin.user_dir.lookup_auth_key(&target.user_id, &kid) {
        Ok(Some(_)) => {}
        Ok(None) => {
            return crate::db_handler::db_error_response("not_found", "unknown authentication key");
        }
        Err(e) => return map_dir_error(&e),
    }

    let actor = actor_string(ctx.session);
    match admin
        .user_dir
        .revoke_auth_key(&target.username, &kid, &actor, now_ns)
    {
        Ok(_) => {}
        Err(e) => {
            let last_recovery = e.to_string().contains("last usable recovery credential");
            return match &e {
                _ if last_recovery => crate::db_handler::db_error_response(
                    "validation",
                    "cannot revoke the last usable recovery credential",
                ),
                Error::UserNotFound => {
                    crate::db_handler::db_error_response("not_found", "unknown user")
                }
                Error::InvalidInput(_) | Error::InvalidUsername(_) => {
                    crate::db_handler::db_error_response(
                        "validation",
                        "revocation refused by directory policy",
                    )
                }
                _ => {
                    crate::db_handler::db_error_response("internal_error", "key revocation failed")
                }
            };
        }
    }

    // Kill every live family and session of the target user.
    if let Some(family_store) = ctx.family_store {
        family_store.revoke_by_user(&target.user_id);
    }
    if let Some(session_store) = ctx.session_store {
        for sid in session_store.snapshot_by_user(&target.user_id) {
            let _ = session_store.remove(&sid);
        }
    }

    DbResponse::AuthKeyRevoked { kid }
}
