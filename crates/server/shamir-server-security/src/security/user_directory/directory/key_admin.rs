//! Authentication-key admin operations on
//! [`FjallUserDirectory`](super::FjallUserDirectory): enrollment, revocation,
//! usage timestamps, credential metadata, password-login gating, and
//! account-wide credential quarantine — each mutation writes its data plus
//! one append-only audit record in a single atomic fjall batch, fsync'd
//! before the call returns. Declared as a child module of `directory` so it
//! can see the type's private fields and helpers.

use std::sync::atomic::Ordering;

use fjall::PersistMode;
use shamir_connect::common::crypto::try_random_array;
use shamir_connect::common::error::{Error, Result};
use shamir_query_types::auth::auth_key::AuthKeyAlgorithm;

use crate::auth_keys::audit::{decode_auth_key_audit, encode_auth_key_audit, AuthKeyAuditTarget};
use crate::auth_keys::record::{
    auth_key_fingerprint, decode_auth_key, encode_auth_key, encode_auth_key_key, is_valid_kid,
    AUTH_KEY_RECORD_VERSION, MAX_ACTIVE_AUTH_KEYS_PER_USER, MAX_AUTH_KEY_LABEL_BYTES,
};
use crate::auth_keys::{
    AuthCredentialMetadata, AuthKeyAuditAction, AuthKeyAuditRecord, AuthKeyEnrollmentOutcome,
    AuthKeyRecord, AuthKeyRevocationOutcome,
};
use crate::user_directory::record::{strict_decode_user, PersistedUser};

use super::FjallUserDirectory;

/// Maximum audit-actor string length.
const MAX_ACTOR_BYTES: usize = 128;
/// Kid-collision probe retry budget (2^-128 per attempt — pure headroom).
const KID_MINT_ATTEMPTS: u32 = 16;

impl FjallUserDirectory {
    /// List every authentication key (active AND revoked) for `username`,
    /// in fjall key order. Unknown user is `UserNotFound`.
    pub fn list_auth_keys(&self, username: &str) -> Result<Vec<AuthKeyRecord>> {
        let (user_id, _) = self.load_user_for_auth_key_op(username)?;
        self.list_auth_key_records(&user_id)
    }

    /// List every authentication key for `user_id`, in fjall key order.
    pub fn list_auth_keys_by_user_id(&self, user_id: &[u8; 16]) -> Result<Vec<AuthKeyRecord>> {
        self.list_auth_key_records(user_id)
    }

    /// Read one key by `(user_id, kid)`. A malformed `kid` is "absent",
    /// not an error; a corrupt stored record fails closed.
    pub fn lookup_auth_key(&self, user_id: &[u8; 16], kid: &str) -> Result<Option<AuthKeyRecord>> {
        self.read_auth_key_record(user_id, kid)
    }

    /// Enroll a new authentication key for `username`. Idempotent on retry
    /// with the same (algorithm, public key): the existing ACTIVE record is
    /// returned with `created == false` and no write, no audit record.
    pub fn enroll_auth_key(
        &self,
        username: &str,
        algorithm: AuthKeyAlgorithm,
        public_key: &[u8],
        label: &str,
        actor: &str,
        now_ns: u64,
    ) -> Result<AuthKeyEnrollmentOutcome> {
        self.validate_actor(actor)?;
        self.validate_label(label)?;
        let fingerprint = auth_key_fingerprint(algorithm, public_key)?;

        let _guard = self.write_lock.lock();
        let (user_id, mut user) = self.load_user_for_auth_key_op(username)?;
        let existing = self.list_auth_key_records(&user_id)?;

        // Idempotent retry: an ACTIVE record with identical key material
        // short-circuits before any state or audit write.
        if let Some(record) = existing.iter().find(|r| {
            r.is_active() && r.algorithm == algorithm && r.public_key.as_slice() == public_key
        }) {
            return Ok(AuthKeyEnrollmentOutcome {
                key: record.clone(),
                created: false,
            });
        }

        if user.disabled {
            return Err(Error::InvalidInput(
                "disabled user cannot enroll authentication keys",
            ));
        }
        if user.credentials_quarantined {
            return Err(Error::InvalidInput("credentials are quarantined"));
        }
        let active = existing.iter().filter(|r| r.is_active()).count();
        if active >= MAX_ACTIVE_AUTH_KEYS_PER_USER {
            return Err(Error::InvalidInput(
                "maximum active authentication keys reached",
            ));
        }

        let kid = self.generate_unique_kid(&user_id)?;
        let record = AuthKeyRecord {
            record_version: AUTH_KEY_RECORD_VERSION,
            kid: kid.clone(),
            algorithm,
            public_key: public_key.to_vec(),
            fingerprint: fingerprint.clone(),
            label: label.to_string(),
            created_at_ns: now_ns,
            last_used_at_ns: None,
            revoked_at_ns: None,
            credential_version: user.credential_epoch,
        };
        let seq = self.audit_seq.load(Ordering::Relaxed).saturating_add(1);
        let audit = AuthKeyAuditRecord::ok(
            seq,
            now_ns,
            actor,
            AuthKeyAuditAction::EnrollAuthKey,
            AuthKeyAuditTarget { user_id, username },
            Some((kid.as_str(), fingerprint.as_str())),
        );

        let value = encode_auth_key(&record)?;
        let key = encode_auth_key_key(&user_id, &record.kid);
        let mut batch = self.db.batch();
        batch.insert(&self.auth_keys, key.as_slice(), value.as_slice());
        self.stage_audit(&mut batch, &audit)?;
        batch
            .commit()
            .map_err(|e| Error::Encoding(format!("fjall: batch commit: {e}")))?;
        self.db
            .persist(PersistMode::SyncAll)
            .map_err(|e| Error::Encoding(format!("fjall: persist: {e}")))?;
        self.audit_seq.store(seq, Ordering::Relaxed);
        Ok(AuthKeyEnrollmentOutcome {
            key: record,
            created: true,
        })
    }

    /// Revoke an authentication key. Idempotent on an already-revoked key
    /// (`revoked == false`, no write, no audit). Refuses to revoke the user's
    /// last usable recovery credential (last active key with no usable
    /// password login).
    pub fn revoke_auth_key(
        &self,
        username: &str,
        kid: &str,
        actor: &str,
        now_ns: u64,
    ) -> Result<AuthKeyRevocationOutcome> {
        self.validate_actor(actor)?;

        let _guard = self.write_lock.lock();
        let (user_id, user) = self.load_user_for_auth_key_op(username)?;
        let Some(mut record) = self.read_auth_key_record(&user_id, kid)? else {
            return Err(Error::InvalidInput("unknown authentication key"));
        };
        if record.revoked_at_ns.is_some() {
            return Ok(AuthKeyRevocationOutcome {
                key: record,
                revoked: false,
            });
        }
        if user.credentials_quarantined {
            return Err(Error::InvalidInput("credentials are quarantined"));
        }

        let records = self.list_auth_key_records(&user_id)?;
        let active_count = records.iter().filter(|r| r.is_active()).count();
        let password_usable =
            !user.disabled && !user.password_login_disabled && !user.credentials_quarantined;
        if active_count <= 1 && !password_usable {
            return Err(Error::InvalidInput(
                "cannot revoke the last usable recovery credential",
            ));
        }

        record.revoked_at_ns = Some(now_ns);
        let value = encode_auth_key(&record)?;
        let key = encode_auth_key_key(&user_id, kid);
        let seq = self.audit_seq.load(Ordering::Relaxed).saturating_add(1);
        let audit = AuthKeyAuditRecord::ok(
            seq,
            now_ns,
            actor,
            AuthKeyAuditAction::RevokeAuthKey,
            AuthKeyAuditTarget { user_id, username },
            Some((record.kid.as_str(), record.fingerprint.as_str())),
        );
        let mut batch = self.db.batch();
        batch.insert(&self.auth_keys, key.as_slice(), value.as_slice());
        self.stage_audit(&mut batch, &audit)?;
        batch
            .commit()
            .map_err(|e| Error::Encoding(format!("fjall: batch commit: {e}")))?;
        self.db
            .persist(PersistMode::SyncAll)
            .map_err(|e| Error::Encoding(format!("fjall: persist: {e}")))?;
        self.audit_seq.store(seq, Ordering::Relaxed);
        Ok(AuthKeyRevocationOutcome {
            key: record,
            revoked: true,
        })
    }

    /// Record a usage timestamp on an active key (monotonic: an older or
    /// equal timestamp is a no-op). No audit record — usage timestamps are
    /// not security state. Returns whether the record was updated.
    pub fn record_auth_key_use(&self, user_id: &[u8; 16], kid: &str, now_ns: u64) -> Result<bool> {
        let _guard = self.write_lock.lock();
        let Some(mut record) = self.read_auth_key_record(user_id, kid)? else {
            return Ok(false);
        };
        if record.revoked_at_ns.is_some() {
            return Ok(false);
        }
        if record.last_used_at_ns.is_some_and(|t| t >= now_ns) {
            return Ok(false);
        }
        record.last_used_at_ns = Some(now_ns);
        let value = encode_auth_key(&record)?;
        let key = encode_auth_key_key(user_id, kid);
        self.auth_keys
            .insert(key.as_slice(), value.as_slice())
            .map_err(|e| Error::Encoding(format!("fjall: insert: {e}")))?;
        self.db
            .persist(PersistMode::SyncAll)
            .map_err(|e| Error::Encoding(format!("fjall: persist: {e}")))?;
        Ok(true)
    }

    /// Credential-lifecycle metadata for `username` (`None` if unknown).
    pub fn auth_credential_metadata(
        &self,
        username: &str,
    ) -> Result<Option<AuthCredentialMetadata>> {
        let blob = match self.read_blob(username)? {
            Some(b) => b,
            None => return Ok(None),
        };
        let user: PersistedUser = strict_decode_user(&blob)
            .map_err(|e| Error::Encoding(format!("auth metadata: decode user: {e}")))?;
        Ok(Some(Self::credential_metadata_of(&user)))
    }

    /// Whether password login may be attempted for `username` (false for unknown).
    pub fn password_login_enabled(&self, username: &str) -> Result<bool> {
        Ok(self
            .auth_credential_metadata(username)?
            .is_some_and(|metadata| metadata.password_login_enabled()))
    }

    /// Enable/disable password login for `username`. Disabling requires at
    /// least one ACTIVE authentication key so the account cannot lock itself
    /// out; either change bumps `credential_epoch` and invalidates existing
    /// tickets. Idempotent at the requested state (`Ok(false)`).
    pub fn set_password_login_disabled(
        &self,
        username: &str,
        disabled: bool,
        actor: &str,
        now_ns: u64,
    ) -> Result<bool> {
        self.validate_actor(actor)?;
        let _guard = self.write_lock.lock();
        let (user_id, mut user) = self.load_user_for_auth_key_op(username)?;
        if user.password_login_disabled == disabled {
            return Ok(false);
        }
        if disabled {
            let records = self.list_auth_key_records(&user_id)?;
            if !records.iter().any(|r| r.is_active()) {
                return Err(Error::InvalidInput(
                    "cannot disable password login without an active authentication key",
                ));
            }
        }
        user.password_login_disabled = disabled;
        user.credential_epoch = user.credential_epoch.saturating_add(1);
        if now_ns > user.tickets_invalid_before_ns {
            user.tickets_invalid_before_ns = now_ns;
        }
        let action = if disabled {
            AuthKeyAuditAction::DisablePasswordLogin
        } else {
            AuthKeyAuditAction::EnablePasswordLogin
        };
        self.commit_user_change(&user_id, username, &user, actor, now_ns, action)?;
        self.update_cache(&user_id, user.tickets_invalid_before_ns);
        Ok(true)
    }

    /// Quarantine (disable) every credential in the directory — the
    /// account-takeover response. Idempotent: users already quarantined are
    /// skipped, so a fully-quarantined directory writes nothing (`Ok(0)`).
    /// Returns the number of accounts changed.
    pub fn quarantine_all_credentials(&self, actor: &str, now_ns: u64) -> Result<usize> {
        self.validate_actor(actor)?;
        let _guard = self.write_lock.lock();

        let mut batch = self.db.batch();
        let mut changed = 0usize;
        let mut seq = self.audit_seq.load(Ordering::Relaxed);
        let mut cache_updates: Vec<([u8; 16], u64)> = Vec::new();

        for guard in self.users.iter() {
            let (name, blob) = guard
                .into_inner()
                .map_err(|e| Error::Encoding(format!("auth quarantine: users iteration: {e}")))?;
            let username = String::from_utf8_lossy(name.as_ref()).into_owned();
            let Ok(mut user) = strict_decode_user(blob.as_ref()) else {
                continue;
            };
            let Some(user_id) = user.user_id_array() else {
                continue;
            };
            if user.credentials_quarantined {
                continue;
            }
            user.credentials_quarantined = true;
            user.credential_epoch = user.credential_epoch.saturating_add(1);
            if now_ns > user.tickets_invalid_before_ns {
                user.tickets_invalid_before_ns = now_ns;
            }
            let bytes = rmp_serde::to_vec_named(&user)
                .map_err(|e| Error::Encoding(format!("auth quarantine: rmp encode: {e}")))?;
            seq = seq.saturating_add(1);
            let audit = AuthKeyAuditRecord::ok(
                seq,
                now_ns,
                actor,
                AuthKeyAuditAction::QuarantineCredentials,
                AuthKeyAuditTarget {
                    user_id,
                    username: username.as_str(),
                },
                None,
            );
            batch.insert(&self.users, name.as_ref(), bytes.as_slice());
            self.stage_audit(&mut batch, &audit)?;
            cache_updates.push((user_id, user.tickets_invalid_before_ns));
            changed += 1;
        }

        if changed == 0 {
            return Ok(0);
        }
        batch
            .commit()
            .map_err(|e| Error::Encoding(format!("fjall: batch commit: {e}")))?;
        self.db
            .persist(PersistMode::SyncAll)
            .map_err(|e| Error::Encoding(format!("fjall: persist: {e}")))?;
        for (id, floor) in &cache_updates {
            self.update_cache(id, *floor);
        }
        self.audit_seq.store(seq, Ordering::Relaxed);
        Ok(changed)
    }

    /// Release the credential quarantine for one account (post-incident
    /// recovery). Idempotent when not quarantined (`Ok(false)`); a release
    /// bumps `credential_epoch` and invalidates tickets.
    pub fn release_credential_quarantine(
        &self,
        username: &str,
        actor: &str,
        now_ns: u64,
    ) -> Result<bool> {
        self.validate_actor(actor)?;
        let _guard = self.write_lock.lock();
        let (user_id, mut user) = self.load_user_for_auth_key_op(username)?;
        if !user.credentials_quarantined {
            return Ok(false);
        }
        user.credentials_quarantined = false;
        user.credential_epoch = user.credential_epoch.saturating_add(1);
        if now_ns > user.tickets_invalid_before_ns {
            user.tickets_invalid_before_ns = now_ns;
        }
        self.commit_user_change(
            &user_id,
            username,
            &user,
            actor,
            now_ns,
            AuthKeyAuditAction::ReleaseQuarantine,
        )?;
        self.update_cache(&user_id, user.tickets_invalid_before_ns);
        Ok(true)
    }

    /// All auth-key audit records, in key (sequence) order. Malformed keys,
    /// undecodable values, or seq/key disagreements fail closed.
    pub fn list_auth_key_audit_records(&self) -> Result<Vec<AuthKeyAuditRecord>> {
        let mut out = Vec::new();
        for guard in self.auth_audit.iter() {
            let (key, value) = guard
                .into_inner()
                .map_err(|e| Error::Encoding(format!("auth audit: iteration: {e}")))?;
            if key.len() != 8 {
                return Err(Error::Encoding("auth audit: malformed key".to_string()));
            }
            let mut seq_bytes = [0u8; 8];
            seq_bytes.copy_from_slice(&key);
            let seq = u64::from_be_bytes(seq_bytes);
            let record = decode_auth_key_audit(value.as_ref())?;
            if record.seq != seq {
                return Err(Error::Encoding("auth audit: seq mismatch".to_string()));
            }
            out.push(record);
        }
        Ok(out)
    }

    // ------------------------------------------------------------------
    // Private helpers
    // ------------------------------------------------------------------

    /// Validate an audit actor string: non-empty, bounded, no control chars.
    fn validate_actor(&self, actor: &str) -> Result<()> {
        if actor.is_empty() || actor.len() > MAX_ACTOR_BYTES || actor.chars().any(char::is_control)
        {
            return Err(Error::InvalidInput("invalid audit actor"));
        }
        Ok(())
    }

    /// Validate a caller-supplied key label: bounded, no control chars.
    fn validate_label(&self, label: &str) -> Result<()> {
        if label.len() > MAX_AUTH_KEY_LABEL_BYTES {
            return Err(Error::InvalidInput("auth key label too long"));
        }
        if label.chars().any(char::is_control) {
            return Err(Error::InvalidInput("auth key label has control characters"));
        }
        Ok(())
    }

    /// Snapshot of the credential-lifecycle fields of one user record.
    fn credential_metadata_of(user: &PersistedUser) -> AuthCredentialMetadata {
        AuthCredentialMetadata {
            credential_epoch: user.credential_epoch,
            password_login_disabled: user.password_login_disabled,
            credentials_quarantined: user.credentials_quarantined,
            imported_disabled: user.disabled,
        }
    }

    /// Load and strictly decode a user record for a key-admin operation,
    /// failing `UserNotFound` / `Encoding` exactly like the other admin ops.
    fn load_user_for_auth_key_op(&self, username: &str) -> Result<([u8; 16], PersistedUser)> {
        let blob = match self.read_blob(username)? {
            Some(b) => b,
            None => return Err(Error::UserNotFound),
        };
        let user: PersistedUser = strict_decode_user(&blob)
            .map_err(|e| Error::Encoding(format!("auth key op: decode user: {e}")))?;
        let user_id = user
            .user_id_array()
            .ok_or_else(|| Error::Encoding("auth key op: corrupt user_id".to_string()))?;
        Ok((user_id, user))
    }

    /// Read one stored key record; a malformed `kid` maps to `None` (never
    /// an error), a corrupt stored record fails closed.
    fn read_auth_key_record(&self, user_id: &[u8; 16], kid: &str) -> Result<Option<AuthKeyRecord>> {
        if !is_valid_kid(kid) {
            return Ok(None);
        }
        let key = encode_auth_key_key(user_id, kid);
        let entry = self
            .auth_keys
            .get(key.as_slice())
            .map_err(|e| Error::Encoding(format!("auth keys: get: {e}")))?;
        Ok(entry.map(|v| decode_auth_key(kid, v.as_ref())).transpose())
    }

    /// All stored key records (active + revoked) for `user_id`, in fjall
    /// key order. Any undecodable record fails closed.
    fn list_auth_key_records(&self, user_id: &[u8; 16]) -> Result<Vec<AuthKeyRecord>> {
        let mut out = Vec::new();
        for guard in self.auth_keys.prefix(&user_id[..]) {
            let (key, value) = guard
                .into_inner()
                .map_err(|e| Error::Encoding(format!("auth keys: iteration: {e}")))?;
            let kid = std::str::from_utf8(&key.as_ref()[16..])
                .map_err(|_| Error::Encoding("auth keys: malformed key".to_string()))?;
            out.push(decode_auth_key(kid, value.as_ref())?);
        }
        Ok(out)
    }

    /// Mint a `kid` that collides with no existing stored record (revoked
    /// records stay stored, so the probe runs against the live store).
    fn generate_unique_kid(&self, user_id: &[u8; 16]) -> Result<String> {
        for _ in 0..KID_MINT_ATTEMPTS {
            let bytes: [u8; 16] = try_random_array::<16>()?;
            let kid = format!("k-{}", hex::encode(bytes));
            let key = encode_auth_key_key(user_id, &kid);
            let taken = self
                .auth_keys
                .contains_key(key.as_slice())
                .map_err(|e| Error::Encoding(format!("auth keys: contains_key: {e}")))?;
            if !taken {
                return Ok(kid);
            }
        }
        Err(Error::Encoding(
            "auth key kid mint: exhausted retry budget".to_string(),
        ))
    }

    /// One-batch commit of a mutated user blob plus its audit record, then
    /// fsync and advance the audit sequence. Caller updates the tickets
    /// cache afterwards (only on success).
    fn commit_user_change(
        &self,
        user_id: &[u8; 16],
        username: &str,
        user: &PersistedUser,
        actor: &str,
        now_ns: u64,
        action: AuthKeyAuditAction,
    ) -> Result<()> {
        let bytes = rmp_serde::to_vec_named(user)
            .map_err(|e| Error::Encoding(format!("auth key op: rmp encode: {e}")))?;
        let seq = self.audit_seq.load(Ordering::Relaxed).saturating_add(1);
        let audit = AuthKeyAuditRecord::ok(
            seq,
            now_ns,
            actor,
            action,
            AuthKeyAuditTarget {
                user_id: *user_id,
                username,
            },
            None,
        );
        let mut batch = self.db.batch();
        batch.insert(&self.users, username.as_bytes(), bytes.as_slice());
        self.stage_audit(&mut batch, &audit)?;
        batch
            .commit()
            .map_err(|e| Error::Encoding(format!("fjall: batch commit: {e}")))?;
        self.db
            .persist(PersistMode::SyncAll)
            .map_err(|e| Error::Encoding(format!("fjall: persist: {e}")))?;
        self.audit_seq.store(seq, Ordering::Relaxed);
        Ok(())
    }

    /// Append one audit record to the shared batch (key = BE seq).
    fn stage_audit(
        &self,
        batch: &mut fjall::OwnedWriteBatch,
        record: &AuthKeyAuditRecord,
    ) -> Result<()> {
        let value = encode_auth_key_audit(record)?;
        let key = record.seq.to_be_bytes();
        batch.insert(&self.auth_audit, &key[..], value.as_slice());
        Ok(())
    }
}

#[cfg(test)]
mod tests;
