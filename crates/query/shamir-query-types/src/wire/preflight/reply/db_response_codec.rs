//! Hand-written [`super::DbResponse`] WireCodec (FW-3, FK1 §A.15).
//!
//! Extracted verbatim from `db_message.rs` — a private path module
//! (`#[path = "preflight/reply/db_response_codec.rs"]` in
//! `db_message.rs`) with no visibility, dependency, or logic changes.
//! The named form is implemented in the sibling
//! `db_response_named` module (no `serde(remote)` mirror, no
//! `serde_bytes` helper attributes); its payload reads go through
//! [`decode_payload`] below.

use super::db_response_payloads::*;
use super::{DbResponse, ReplResponse};

use crate::wire::preflight::reply::db_response_ids as ids;

use serde::ser::SerializeMap as _;

// Numeric mode replicates the derived external enum form for every
// non-`Error` variant and encodes `Error` flat: `{14: <WireFault>}` (no
// inner payload map). Byte fields serialize through `serde_bytes::Bytes`
// (a plain type, not a helper attribute) so they are emitted as msgpack
// `bin`. All helper types below are private; no visibility, dependency,
// or `#[allow]` changes.

impl serde::Serialize for DbResponse {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if !crate::wire::codec::is_wire_mode() {
            return super::db_response_named::serialize_named(self, serializer);
        }
        match self {
            Self::Pong => serializer.serialize_u64(ids::PONG),
            Self::VisibilityObserved {
                version,
                visibility,
            } => {
                let payload = __WireCodecDbResponseVisibilityObservedRef {
                    version,
                    visibility,
                };
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&ids::VISIBILITY_OBSERVED, &payload)?;
                map.end()
            }
            Self::AsOfVisibilityTimeout {
                fault,
                requested,
                visible_through,
                blocking_version,
            } => {
                let payload = __WireCodecDbResponseAsOfVisibilityTimeoutRef {
                    fault,
                    requested,
                    visible_through,
                    blocking_version,
                };
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&ids::AS_OF_VISIBILITY_TIMEOUT, &payload)?;
                map.end()
            }
            Self::Batch { response } => {
                let payload = __WireCodecDbResponseBatchRef { response };
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&ids::BATCH, &payload)?;
                map.end()
            }
            Self::UserCreated { name, user_id } => {
                let payload = __WireCodecDbResponseUserCreatedRef {
                    name,
                    user_id: serde_bytes::Bytes::new(user_id),
                };
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&ids::USER_CREATED, &payload)?;
                map.end()
            }
            Self::SuperuserSet { user, on } => {
                let payload = __WireCodecDbResponseSuperuserSetRef { user, on };
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&ids::SUPERUSER_SET, &payload)?;
                map.end()
            }
            Self::ReplicatorSet { user, on } => {
                let payload = __WireCodecDbResponseReplicatorSetRef { user, on };
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&ids::REPLICATOR_SET, &payload)?;
                map.end()
            }
            Self::ActivityPage { page } => {
                let payload = __WireCodecDbResponseActivityPageRef { page };
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&ids::ACTIVITY_PAGE, &payload)?;
                map.end()
            }
            Self::ShapeStatsPage { page } => {
                let payload = __WireCodecDbResponseShapeStatsPageRef { page };
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&ids::SHAPE_STATS_PAGE, &payload)?;
                map.end()
            }
            Self::ShapeStatsReset => serializer.serialize_u64(ids::SHAPE_STATS_RESET),
            // FW-3 (FK1 §A.15): flat external form — `{14: <WireFault>}` —
            // not the derived `{14: {fault: <WireFault>}}` wrapper.
            Self::Error { fault } => {
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&ids::ERROR, fault)?;
                map.end()
            }
            Self::TxOpened {
                tx_handle,
                snapshot_version,
                isolation,
            } => {
                let payload = __WireCodecDbResponseTxOpenedRef {
                    tx_handle,
                    snapshot_version,
                    isolation,
                };
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&ids::TX_OPENED, &payload)?;
                map.end()
            }
            Self::TxBatch { response } => {
                let payload = __WireCodecDbResponseTxBatchRef { response };
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&ids::TX_BATCH, &payload)?;
                map.end()
            }
            Self::TxCommitted { transaction } => {
                let payload = __WireCodecDbResponseTxCommittedRef { transaction };
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&ids::TX_COMMITTED, &payload)?;
                map.end()
            }
            Self::TxRolledBack { tx_handle } => {
                let payload = __WireCodecDbResponseTxRolledBackRef { tx_handle };
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&ids::TX_ROLLED_BACK, &payload)?;
                map.end()
            }
            Self::Repl(value) => {
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&ids::REPL, value)?;
                map.end()
            }
            Self::ChangePasswordChallenge {
                server_nonce_cp,
                salt,
                kdf_memory_kb,
                kdf_time,
                kdf_parallelism,
                kdf_argon2_version,
            } => {
                let payload = __WireCodecDbResponseChangePasswordChallengeRef {
                    server_nonce_cp: serde_bytes::Bytes::new(server_nonce_cp),
                    salt: serde_bytes::Bytes::new(salt),
                    kdf_memory_kb,
                    kdf_time,
                    kdf_parallelism,
                    kdf_argon2_version,
                };
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&ids::CHANGE_PASSWORD_CHALLENGE, &payload)?;
                map.end()
            }
            Self::ChangePasswordOk => serializer.serialize_u64(ids::CHANGE_PASSWORD_OK),
            Self::CursorPage {
                cursor_id,
                page,
                has_more,
            } => {
                let payload = __WireCodecDbResponseCursorPageRef {
                    cursor_id,
                    page,
                    has_more,
                };
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&ids::CURSOR_PAGE, &payload)?;
                map.end()
            }
            Self::CursorClosed { cursor_id } => {
                let payload = __WireCodecDbResponseCursorClosedRef { cursor_id };
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&ids::CURSOR_CLOSED, &payload)?;
                map.end()
            }
            Self::DdlOpStatus { status } => {
                let payload = __WireCodecDbResponseDdlOpStatusRef { status };
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&ids::DDL_OP_STATUS, &payload)?;
                map.end()
            }
            Self::CancelOutcome { outcome } => {
                let payload = __WireCodecDbResponseCancelOutcomeRef { outcome };
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&ids::CANCEL_OUTCOME, &payload)?;
                map.end()
            }
            Self::Status { status } => {
                let payload = __WireCodecDbResponseStatusRef { status };
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&ids::STATUS, &payload)?;
                map.end()
            }
            Self::Record { record } => {
                let payload = __WireCodecDbResponseRecordRef { record };
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&ids::RECORD, &payload)?;
                map.end()
            }
            Self::AuthKeysListed { keys } => {
                let payload = __WireCodecDbResponseAuthKeysListedRef { keys };
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&ids::AUTH_KEYS_LISTED, &payload)?;
                map.end()
            }
            Self::AuthKeyEnrollmentChallenge {
                challenge_id,
                nonce,
                expires_at_ns,
            } => {
                let payload = __WireCodecDbResponseAuthKeyEnrollmentChallengeRef {
                    challenge_id,
                    nonce: serde_bytes::Bytes::new(nonce),
                    expires_at_ns,
                };
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&ids::AUTH_KEY_ENROLLMENT_CHALLENGE, &payload)?;
                map.end()
            }
            Self::AuthKeyAdded { key } => {
                let payload = __WireCodecDbResponseAuthKeyAddedRef { key };
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&ids::AUTH_KEY_ADDED, &payload)?;
                map.end()
            }
            Self::RestSessionOpened {
                handle,
                generation,
                generation_nonce,
                certificate_sha256,
                expires_at_ns,
            } => {
                let payload = __WireCodecDbResponseRestSessionOpenedRef {
                    handle: serde_bytes::Bytes::new(handle),
                    generation,
                    generation_nonce: serde_bytes::Bytes::new(generation_nonce),
                    certificate_sha256: serde_bytes::Bytes::new(certificate_sha256),
                    expires_at_ns,
                };
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&ids::REST_SESSION_OPENED, &payload)?;
                map.end()
            }
            Self::RestNoncesIssued { nonces, ttl_ms } => {
                let payload = __WireCodecDbResponseRestNoncesIssuedRef {
                    nonces: serde_bytes::Bytes::new(nonces),
                    ttl_ms,
                };
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&ids::REST_NONCES_ISSUED, &payload)?;
                map.end()
            }
            Self::AuthKeyRevoked { kid } => {
                let payload = __WireCodecDbResponseAuthKeyRevokedRef { kid };
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&ids::AUTH_KEY_REVOKED, &payload)?;
                map.end()
            }
            Self::SessionsEnded(value) => {
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&ids::SESSIONS_ENDED, value)?;
                map.end()
            }
        }
    }
}

impl<'de> serde::Deserialize<'de> for DbResponse {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        if !crate::wire::codec::is_wire_mode() {
            return super::db_response_named::deserialize_named(deserializer);
        }
        struct Id(u64);
        impl<'de> serde::Deserialize<'de> for Id {
            fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                struct V;
                impl<'de> serde::de::Visitor<'de> for V {
                    type Value = Id;
                    fn expecting(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
                        f.write_str("unsigned enum identifier")
                    }
                    fn visit_u8<E: serde::de::Error>(self, id: u8) -> Result<Id, E> {
                        Ok(Id(u64::from(id)))
                    }
                    fn visit_u16<E: serde::de::Error>(self, id: u16) -> Result<Id, E> {
                        Ok(Id(u64::from(id)))
                    }
                    fn visit_u32<E: serde::de::Error>(self, id: u32) -> Result<Id, E> {
                        Ok(Id(u64::from(id)))
                    }
                    fn visit_u64<E: serde::de::Error>(self, id: u64) -> Result<Id, E> {
                        Ok(Id(id))
                    }
                }
                serde::Deserializer::deserialize_identifier(d, V)
            }
        }
        struct V;
        impl<'de> serde::de::Visitor<'de> for V {
            type Value = DbResponse;
            fn expecting(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
                f.write_str("unsigned enum id or one-entry map")
            }
            fn visit_u8<E: serde::de::Error>(self, id: u8) -> Result<Self::Value, E> {
                self.visit_u64(u64::from(id))
            }
            fn visit_u16<E: serde::de::Error>(self, id: u16) -> Result<Self::Value, E> {
                self.visit_u64(u64::from(id))
            }
            fn visit_u32<E: serde::de::Error>(self, id: u32) -> Result<Self::Value, E> {
                self.visit_u64(u64::from(id))
            }
            fn visit_u64<E: serde::de::Error>(self, id: u64) -> Result<Self::Value, E> {
                match id {
                    ids::PONG => Ok(DbResponse::Pong),
                    ids::SHAPE_STATS_RESET => Ok(DbResponse::ShapeStatsReset),
                    ids::CHANGE_PASSWORD_OK => Ok(DbResponse::ChangePasswordOk),
                    ids::RESERVED_API_TOKEN_CREATED
                    | ids::RESERVED_API_TOKENS_LISTED
                    | ids::RESERVED_API_TOKEN_REVOKED
                    | ids::RESERVED_API_USER_TOKENS_REVOKED => Err(serde::de::Error::custom(
                        crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_IDENTIFIER,
                    )),
                    ids::VISIBILITY_OBSERVED
                    | ids::AS_OF_VISIBILITY_TIMEOUT
                    | ids::BATCH
                    | ids::USER_CREATED
                    | ids::SUPERUSER_SET
                    | ids::REPLICATOR_SET
                    | ids::ACTIVITY_PAGE
                    | ids::SHAPE_STATS_PAGE
                    | ids::ERROR
                    | ids::TX_OPENED
                    | ids::TX_BATCH
                    | ids::TX_COMMITTED
                    | ids::TX_ROLLED_BACK
                    | ids::REPL
                    | ids::CHANGE_PASSWORD_CHALLENGE
                    | ids::CURSOR_PAGE
                    | ids::CURSOR_CLOSED
                    | ids::DDL_OP_STATUS
                    | ids::CANCEL_OUTCOME
                    | ids::STATUS
                    | ids::RECORD
                    | ids::AUTH_KEYS_LISTED
                    | ids::AUTH_KEY_ENROLLMENT_CHALLENGE
                    | ids::AUTH_KEY_ADDED
                    | ids::AUTH_KEY_REVOKED
                    | ids::SESSIONS_ENDED
                    | ids::REST_SESSION_OPENED
                    | ids::REST_NONCES_ISSUED => Err(serde::de::Error::custom(
                        crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE,
                    )),
                    _ => Err(serde::de::Error::custom(
                        crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_IDENTIFIER,
                    )),
                }
            }
            fn visit_i8<E: serde::de::Error>(self, _: i8) -> Result<Self::Value, E> {
                Err(serde::de::Error::custom(
                    crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_IDENTIFIER,
                ))
            }
            fn visit_i16<E: serde::de::Error>(self, _: i16) -> Result<Self::Value, E> {
                Err(serde::de::Error::custom(
                    crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_IDENTIFIER,
                ))
            }
            fn visit_i32<E: serde::de::Error>(self, _: i32) -> Result<Self::Value, E> {
                Err(serde::de::Error::custom(
                    crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_IDENTIFIER,
                ))
            }
            fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<Self::Value, E> {
                Err(serde::de::Error::custom(
                    crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_IDENTIFIER,
                ))
            }
            fn visit_i128<E: serde::de::Error>(self, _: i128) -> Result<Self::Value, E> {
                Err(serde::de::Error::custom(
                    crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_IDENTIFIER,
                ))
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<Self::Value, A::Error> {
                let id = map
                    .next_key::<Id>()?
                    .ok_or_else(|| {
                        serde::de::Error::custom(
                            crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE,
                        )
                    })?
                    .0;
                let value = match id {
                    ids::PONG => map.next_value::<()>().map(|()| DbResponse::Pong),
                    ids::VISIBILITY_OBSERVED => map
                        .next_value::<__WireCodecDbResponseVisibilityObservedPayload>()
                        .map(|payload| DbResponse::VisibilityObserved {
                            version: payload.version,
                            visibility: payload.visibility,
                        }),
                    ids::AS_OF_VISIBILITY_TIMEOUT => map
                        .next_value::<__WireCodecDbResponseAsOfVisibilityTimeoutPayload>()
                        .map(|payload| DbResponse::AsOfVisibilityTimeout {
                            fault: payload.fault,
                            requested: payload.requested,
                            visible_through: payload.visible_through,
                            blocking_version: payload.blocking_version,
                        }),
                    ids::BATCH => {
                        map.next_value::<__WireCodecDbResponseBatchPayload>()
                            .map(|payload| DbResponse::Batch {
                                response: payload.response,
                            })
                    }
                    ids::USER_CREATED => map
                        .next_value::<__WireCodecDbResponseUserCreatedPayload>()
                        .map(|payload| DbResponse::UserCreated {
                            name: payload.name,
                            user_id: payload.user_id.into_vec(),
                        }),
                    ids::SUPERUSER_SET => map
                        .next_value::<__WireCodecDbResponseSuperuserSetPayload>()
                        .map(|payload| DbResponse::SuperuserSet {
                            user: payload.user,
                            on: payload.on,
                        }),
                    ids::REPLICATOR_SET => map
                        .next_value::<__WireCodecDbResponseReplicatorSetPayload>()
                        .map(|payload| DbResponse::ReplicatorSet {
                            user: payload.user,
                            on: payload.on,
                        }),
                    ids::RESERVED_API_TOKEN_CREATED
                    | ids::RESERVED_API_TOKENS_LISTED
                    | ids::RESERVED_API_TOKEN_REVOKED
                    | ids::RESERVED_API_USER_TOKENS_REVOKED => Err(serde::de::Error::custom(
                        crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_IDENTIFIER,
                    )),
                    ids::ACTIVITY_PAGE => map
                        .next_value::<__WireCodecDbResponseActivityPagePayload>()
                        .map(|payload| DbResponse::ActivityPage { page: payload.page }),
                    ids::SHAPE_STATS_PAGE => map
                        .next_value::<__WireCodecDbResponseShapeStatsPagePayload>()
                        .map(|payload| DbResponse::ShapeStatsPage { page: payload.page }),
                    ids::SHAPE_STATS_RESET => {
                        map.next_value::<()>().map(|()| DbResponse::ShapeStatsReset)
                    }
                    // FW-3 (FK1 §A.15): decode ONLY the flat external form
                    // `{14: <WireFault>}` — the derived inner payload map
                    // shape is rejected as an invalid identifier.
                    ids::ERROR => map
                        .next_value::<Box<crate::wire::WireFault>>()
                        .map(|fault| DbResponse::Error { fault }),
                    ids::TX_OPENED => map
                        .next_value::<__WireCodecDbResponseTxOpenedPayload>()
                        .map(|payload| DbResponse::TxOpened {
                            tx_handle: payload.tx_handle,
                            snapshot_version: payload.snapshot_version,
                            isolation: payload.isolation,
                        }),
                    ids::TX_BATCH => {
                        map.next_value::<__WireCodecDbResponseTxBatchPayload>()
                            .map(|payload| DbResponse::TxBatch {
                                response: payload.response,
                            })
                    }
                    ids::TX_COMMITTED => map
                        .next_value::<__WireCodecDbResponseTxCommittedPayload>()
                        .map(|payload| DbResponse::TxCommitted {
                            transaction: payload.transaction,
                        }),
                    ids::TX_ROLLED_BACK => map
                        .next_value::<__WireCodecDbResponseTxRolledBackPayload>()
                        .map(|payload| DbResponse::TxRolledBack {
                            tx_handle: payload.tx_handle,
                        }),
                    ids::REPL => map.next_value::<ReplResponse>().map(DbResponse::Repl),
                    ids::CHANGE_PASSWORD_CHALLENGE => map
                        .next_value::<__WireCodecDbResponseChangePasswordChallengePayload>()
                        .map(|payload| DbResponse::ChangePasswordChallenge {
                            server_nonce_cp: payload.server_nonce_cp.into_vec(),
                            salt: payload.salt.into_vec(),
                            kdf_memory_kb: payload.kdf_memory_kb,
                            kdf_time: payload.kdf_time,
                            kdf_parallelism: payload.kdf_parallelism,
                            kdf_argon2_version: payload.kdf_argon2_version,
                        }),
                    ids::CHANGE_PASSWORD_OK => map
                        .next_value::<()>()
                        .map(|()| DbResponse::ChangePasswordOk),
                    ids::CURSOR_PAGE => map
                        .next_value::<__WireCodecDbResponseCursorPagePayload>()
                        .map(|payload| DbResponse::CursorPage {
                            cursor_id: payload.cursor_id,
                            page: payload.page,
                            has_more: payload.has_more,
                        }),
                    ids::CURSOR_CLOSED => map
                        .next_value::<__WireCodecDbResponseCursorClosedPayload>()
                        .map(|payload| DbResponse::CursorClosed {
                            cursor_id: payload.cursor_id,
                        }),
                    ids::DDL_OP_STATUS => map
                        .next_value::<__WireCodecDbResponseDdlOpStatusPayload>()
                        .map(|payload| DbResponse::DdlOpStatus {
                            status: payload.status,
                        }),
                    ids::CANCEL_OUTCOME => map
                        .next_value::<__WireCodecDbResponseCancelOutcomePayload>()
                        .map(|payload| DbResponse::CancelOutcome {
                            outcome: payload.outcome,
                        }),
                    ids::STATUS => {
                        map.next_value::<__WireCodecDbResponseStatusPayload>()
                            .map(|payload| DbResponse::Status {
                                status: payload.status,
                            })
                    }
                    ids::RECORD => {
                        map.next_value::<__WireCodecDbResponseRecordPayload>()
                            .map(|payload| DbResponse::Record {
                                record: payload.record,
                            })
                    }
                    ids::AUTH_KEYS_LISTED => map
                        .next_value::<__WireCodecDbResponseAuthKeysListedPayload>()
                        .map(|payload| DbResponse::AuthKeysListed { keys: payload.keys }),
                    ids::AUTH_KEY_ENROLLMENT_CHALLENGE => map
                        .next_value::<__WireCodecDbResponseAuthKeyEnrollmentChallengePayload>()
                        .map(|payload| DbResponse::AuthKeyEnrollmentChallenge {
                            challenge_id: payload.challenge_id,
                            nonce: payload.nonce.into_vec(),
                            expires_at_ns: payload.expires_at_ns,
                        }),
                    ids::AUTH_KEY_ADDED => map
                        .next_value::<__WireCodecDbResponseAuthKeyAddedPayload>()
                        .map(|payload| DbResponse::AuthKeyAdded { key: payload.key }),
                    ids::REST_SESSION_OPENED => map
                        .next_value::<__WireCodecDbResponseRestSessionOpenedPayload>()
                        .map(|payload| DbResponse::RestSessionOpened {
                            handle: payload.handle.into_vec(),
                            generation: payload.generation,
                            generation_nonce: payload.generation_nonce.into_vec(),
                            certificate_sha256: payload.certificate_sha256.into_vec(),
                            expires_at_ns: payload.expires_at_ns,
                        }),
                    ids::REST_NONCES_ISSUED => map
                        .next_value::<__WireCodecDbResponseRestNoncesIssuedPayload>()
                        .map(|payload| DbResponse::RestNoncesIssued {
                            nonces: payload.nonces.into_vec(),
                            ttl_ms: payload.ttl_ms,
                        }),
                    ids::AUTH_KEY_REVOKED => map
                        .next_value::<__WireCodecDbResponseAuthKeyRevokedPayload>()
                        .map(|payload| DbResponse::AuthKeyRevoked { kid: payload.kid }),
                    ids::SESSIONS_ENDED => map.next_value().map(DbResponse::SessionsEnded),
                    _ => Err(serde::de::Error::custom(
                        crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_IDENTIFIER,
                    )),
                }?;
                if map.next_key::<serde::de::IgnoredAny>()?.is_some() {
                    return Err(serde::de::Error::custom(
                        crate::wire::codec::external_enum::EXTERNAL_ENUM_MULTIPLE_ENTRIES,
                    ));
                }
                Ok(value)
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                _: A,
            ) -> Result<Self::Value, A::Error> {
                Err(serde::de::Error::custom(
                    crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE,
                ))
            }
            fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<Self::Value, E> {
                Err(serde::de::Error::custom(
                    crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE,
                ))
            }
            fn visit_f32<E: serde::de::Error>(self, _: f32) -> Result<Self::Value, E> {
                Err(serde::de::Error::custom(
                    crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE,
                ))
            }
            fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<Self::Value, E> {
                Err(serde::de::Error::custom(
                    crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE,
                ))
            }
            fn visit_char<E: serde::de::Error>(self, _: char) -> Result<Self::Value, E> {
                Err(serde::de::Error::custom(
                    crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE,
                ))
            }
            fn visit_str<E: serde::de::Error>(self, _: &str) -> Result<Self::Value, E> {
                Err(serde::de::Error::custom(
                    crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE,
                ))
            }
            fn visit_borrowed_str<E: serde::de::Error>(
                self,
                _: &'de str,
            ) -> Result<Self::Value, E> {
                Err(serde::de::Error::custom(
                    crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE,
                ))
            }
            fn visit_string<E: serde::de::Error>(self, _: String) -> Result<Self::Value, E> {
                Err(serde::de::Error::custom(
                    crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE,
                ))
            }
            fn visit_bytes<E: serde::de::Error>(self, _: &[u8]) -> Result<Self::Value, E> {
                Err(serde::de::Error::custom(
                    crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE,
                ))
            }
            fn visit_borrowed_bytes<E: serde::de::Error>(
                self,
                _: &'de [u8],
            ) -> Result<Self::Value, E> {
                Err(serde::de::Error::custom(
                    crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE,
                ))
            }
            fn visit_byte_buf<E: serde::de::Error>(self, _: Vec<u8>) -> Result<Self::Value, E> {
                Err(serde::de::Error::custom(
                    crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE,
                ))
            }
            fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Err(serde::de::Error::custom(
                    crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE,
                ))
            }
            fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Err(serde::de::Error::custom(
                    crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE,
                ))
            }
        }
        serde::Deserializer::deserialize_any(deserializer, V)
    }
}

/// Decode one named-form variant payload (the entries that follow the
/// `kind` tag, re-encoded to MessagePack by the named codec) back into a
/// [`DbResponse`], using the same derived payload structs as the numeric
/// path. Used only by the sibling named-mode module; unit and newtype
/// variants are handled there.
pub(super) fn decode_payload(kind: &str, bytes: &[u8]) -> Result<DbResponse, String> {
    fn payload<P: serde::de::DeserializeOwned>(bytes: &[u8]) -> Result<P, String> {
        rmp_serde::from_slice(bytes).map_err(|_| "named payload decode failed".to_owned())
    }
    match kind {
        "visibility_observed" => {
            let p: __WireCodecDbResponseVisibilityObservedPayload = payload(bytes)?;
            Ok(DbResponse::VisibilityObserved {
                version: p.version,
                visibility: p.visibility,
            })
        }
        "as_of_visibility_timeout" => {
            let p: __WireCodecDbResponseAsOfVisibilityTimeoutPayload = payload(bytes)?;
            Ok(DbResponse::AsOfVisibilityTimeout {
                fault: p.fault,
                requested: p.requested,
                visible_through: p.visible_through,
                blocking_version: p.blocking_version,
            })
        }
        "batch" => {
            let p: __WireCodecDbResponseBatchPayload = payload(bytes)?;
            Ok(DbResponse::Batch {
                response: p.response,
            })
        }
        "user_created" => {
            let p: __WireCodecDbResponseUserCreatedPayload = payload(bytes)?;
            Ok(DbResponse::UserCreated {
                name: p.name,
                user_id: p.user_id.into_vec(),
            })
        }
        "superuser_set" => {
            let p: __WireCodecDbResponseSuperuserSetPayload = payload(bytes)?;
            Ok(DbResponse::SuperuserSet {
                user: p.user,
                on: p.on,
            })
        }
        "replicator_set" => {
            let p: __WireCodecDbResponseReplicatorSetPayload = payload(bytes)?;
            Ok(DbResponse::ReplicatorSet {
                user: p.user,
                on: p.on,
            })
        }
        "activity_page" => {
            let p: __WireCodecDbResponseActivityPagePayload = payload(bytes)?;
            Ok(DbResponse::ActivityPage { page: p.page })
        }
        "shape_stats_page" => {
            let p: __WireCodecDbResponseShapeStatsPagePayload = payload(bytes)?;
            Ok(DbResponse::ShapeStatsPage { page: p.page })
        }
        "tx_opened" => {
            let p: __WireCodecDbResponseTxOpenedPayload = payload(bytes)?;
            Ok(DbResponse::TxOpened {
                tx_handle: p.tx_handle,
                snapshot_version: p.snapshot_version,
                isolation: p.isolation,
            })
        }
        "tx_batch" => {
            let p: __WireCodecDbResponseTxBatchPayload = payload(bytes)?;
            Ok(DbResponse::TxBatch {
                response: p.response,
            })
        }
        "tx_committed" => {
            let p: __WireCodecDbResponseTxCommittedPayload = payload(bytes)?;
            Ok(DbResponse::TxCommitted {
                transaction: p.transaction,
            })
        }
        "tx_rolled_back" => {
            let p: __WireCodecDbResponseTxRolledBackPayload = payload(bytes)?;
            Ok(DbResponse::TxRolledBack {
                tx_handle: p.tx_handle,
            })
        }
        "change_password_challenge" => {
            let p: __WireCodecDbResponseChangePasswordChallengePayload = payload(bytes)?;
            Ok(DbResponse::ChangePasswordChallenge {
                server_nonce_cp: p.server_nonce_cp.into_vec(),
                salt: p.salt.into_vec(),
                kdf_memory_kb: p.kdf_memory_kb,
                kdf_time: p.kdf_time,
                kdf_parallelism: p.kdf_parallelism,
                kdf_argon2_version: p.kdf_argon2_version,
            })
        }
        "cursor_page" => {
            let p: __WireCodecDbResponseCursorPagePayload = payload(bytes)?;
            Ok(DbResponse::CursorPage {
                cursor_id: p.cursor_id,
                page: p.page,
                has_more: p.has_more,
            })
        }
        "cursor_closed" => {
            let p: __WireCodecDbResponseCursorClosedPayload = payload(bytes)?;
            Ok(DbResponse::CursorClosed {
                cursor_id: p.cursor_id,
            })
        }
        "ddl_op_status" => {
            let p: __WireCodecDbResponseDdlOpStatusPayload = payload(bytes)?;
            Ok(DbResponse::DdlOpStatus { status: p.status })
        }
        "cancel_outcome" => {
            let p: __WireCodecDbResponseCancelOutcomePayload = payload(bytes)?;
            Ok(DbResponse::CancelOutcome { outcome: p.outcome })
        }
        "status" => {
            let p: __WireCodecDbResponseStatusPayload = payload(bytes)?;
            Ok(DbResponse::Status { status: p.status })
        }
        "record" => {
            let p: __WireCodecDbResponseRecordPayload = payload(bytes)?;
            Ok(DbResponse::Record { record: p.record })
        }
        "auth_keys_listed" => {
            let p: __WireCodecDbResponseAuthKeysListedPayload = payload(bytes)?;
            Ok(DbResponse::AuthKeysListed { keys: p.keys })
        }
        "auth_key_enrollment_challenge" => {
            let p: __WireCodecDbResponseAuthKeyEnrollmentChallengePayload = payload(bytes)?;
            Ok(DbResponse::AuthKeyEnrollmentChallenge {
                challenge_id: p.challenge_id,
                nonce: p.nonce.into_vec(),
                expires_at_ns: p.expires_at_ns,
            })
        }
        "auth_key_added" => {
            let p: __WireCodecDbResponseAuthKeyAddedPayload = payload(bytes)?;
            Ok(DbResponse::AuthKeyAdded { key: p.key })
        }
        "rest_session_opened" => {
            let p: __WireCodecDbResponseRestSessionOpenedPayload = payload(bytes)?;
            Ok(DbResponse::RestSessionOpened {
                handle: p.handle.into_vec(),
                generation: p.generation,
                generation_nonce: p.generation_nonce.into_vec(),
                certificate_sha256: p.certificate_sha256.into_vec(),
                expires_at_ns: p.expires_at_ns,
            })
        }
        "rest_nonces_issued" => {
            let p: __WireCodecDbResponseRestNoncesIssuedPayload = payload(bytes)?;
            Ok(DbResponse::RestNoncesIssued {
                nonces: p.nonces.into_vec(),
                ttl_ms: p.ttl_ms,
            })
        }
        "auth_key_revoked" => {
            let p: __WireCodecDbResponseAuthKeyRevokedPayload = payload(bytes)?;
            Ok(DbResponse::AuthKeyRevoked { kid: p.kid })
        }
        // Fixed diagnostic: the kind tag is untrusted input and is never
        // echoed back.
        _ => Err("unknown named kind".to_owned()),
    }
}
