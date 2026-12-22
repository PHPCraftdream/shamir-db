//! The key choice of a password change against a live server: both values end
//! every session and replace the password; `keep_active` leaves an enrolled key
//! usable, `revoke_all` kills it.

use std::net::SocketAddr;
use std::time::Duration;

use tempfile::TempDir;
use tokio::net::TcpStream;
use tokio_rustls::client::TlsStream;
use tokio_rustls::TlsConnector;
use zeroize::Zeroizing;

use shamir_client::{Client, ConnectOptions, CredentialKey, KeyConnectOptions};
use shamir_connect::common::changepw::{build_auth_message_cp, ChangePwAuthMessageInputs};
use shamir_connect::common::crypto::hmac_sha256;
use shamir_connect::common::envelope::ResponseEnvelope;
use shamir_connect::common::kdf_params::KdfParams;
use shamir_connect::common::scram::DerivedKeys;
use shamir_connect::common::types::{BindingMode, TransportKind};
use shamir_connect::common::username::NormalizedUsername;
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::wire::{ActiveKeysChoice, ChangePasswordSecrets, DbRequest, DbResponse};
use shamir_scram_test_support::{v2_scram_exchange, HeldSession};
use shamir_transport_tcp::framing::{read_frame, write_frame, MAX_FRAME_SIZE_DEFAULT};
use shamir_transport_tcp::tls::{
    extract_tls_exporter, make_client_config_app_authenticated, AppLayerServerAuth,
};

use crate::common;

const PASSWORD: &str = "correct horse battery staple";
const NEW_PASSWORD: &str = "donkey stapler paperclip";

fn password_options(addr: SocketAddr, password: &str) -> ConnectOptions {
    ConnectOptions {
        addr,
        server_name: "localhost".to_string(),
        username: "admin".to_string(),
        password: Zeroizing::new(password.as_bytes().to_vec()),
        accept_new_host: true,
        trusted_pin: None,
        connect_timeout: None,
        handshake_timeout: None,
        request_timeout: Some(Duration::from_secs(10)),
    }
}

fn key_options(
    addr: SocketAddr,
    trusted_pin: [u8; 32],
    kid: &str,
    credential: &CredentialKey,
) -> KeyConnectOptions {
    KeyConnectOptions {
        addr,
        server_name: "localhost".to_string(),
        username: "admin".to_string(),
        kid: kid.to_string(),
        credential: credential.clone(),
        trusted_pin,
        // The server binds the configured listener address.
        canonical_authority: "127.0.0.1:0".to_string(),
        origin: None,
        connect_timeout: None,
        handshake_timeout: None,
        request_timeout: Some(Duration::from_secs(10)),
    }
}

async fn request(
    tls: &mut TlsStream<TcpStream>,
    session: &HeldSession,
    request_id: u32,
    request: &DbRequest,
) -> DbResponse {
    let body = wire_encode(request).expect("encode request");
    write_frame(tls, &session.request(request_id, body))
        .await
        .expect("send request");
    let bytes = read_frame(tls, MAX_FRAME_SIZE_DEFAULT)
        .await
        .expect("read response");
    let envelope = ResponseEnvelope::from_msgpack(&bytes).expect("response envelope");
    wire_decode::<DbResponse>(&envelope.res).expect("decode response")
}

/// The SDK has no password change yet: run the two steps by hand.
async fn change_password(addr: SocketAddr, active_keys: ActiveKeysChoice) {
    let connector = TlsConnector::from(
        make_client_config_app_authenticated(AppLayerServerAuth::exporter_bound())
            .expect("client tls config"),
    );
    let server_name = rustls::pki_types::ServerName::try_from("localhost").expect("server name");
    let tcp = TcpStream::connect(addr).await.expect("tcp connect");
    let mut tls = connector
        .connect(server_name, tcp)
        .await
        .expect("tls connect");
    let exporter = extract_tls_exporter(&tls).expect("tls exporter");
    let session = v2_scram_exchange(&mut tls, "admin", PASSWORD.as_bytes(), exporter).await;

    let client_nonce_cp = [0x33u8; 32];
    let challenge = DbRequest::ChangePasswordChallenge {
        client_nonce_cp: client_nonce_cp.to_vec(),
    };
    let DbResponse::ChangePasswordChallenge {
        server_nonce_cp,
        salt,
        kdf_memory_kb,
        kdf_time,
        kdf_parallelism,
        kdf_argon2_version,
    } = request(&mut tls, &session, 1, &challenge).await
    else {
        panic!("expected a change password challenge");
    };
    let kdf_params = KdfParams {
        memory_kb: kdf_memory_kb,
        time: kdf_time,
        parallelism: kdf_parallelism,
        argon2_version: kdf_argon2_version,
    };
    let salt: [u8; 16] = salt.try_into().expect("16-byte salt");
    let server_nonce_cp: [u8; 32] = server_nonce_cp.try_into().expect("32-byte nonce");
    let old = DerivedKeys::derive(PASSWORD.as_bytes(), &salt, &kdf_params).expect("derive old");
    let auth_message = build_auth_message_cp(ChangePwAuthMessageInputs {
        username: &NormalizedUsername::from_raw("admin").expect("username"),
        session_id: &session,
        client_nonce_cp: &client_nonce_cp,
        server_nonce_cp: &server_nonce_cp,
        salt: &salt,
        kdf_params,
        transport_kind: TransportKind::Tcp,
        binding_mode: BindingMode::TlsExporter,
        channel_binding_at_auth: &exporter,
    })
    .expect("auth message");
    let signature = hmac_sha256(&old.stored_key.0, &auth_message);
    let proof: Vec<u8> = old
        .client_key
        .iter()
        .zip(signature)
        .map(|(key, signature)| key ^ signature)
        .collect();

    let new_salt = [0xBBu8; 16];
    let new =
        DerivedKeys::derive(NEW_PASSWORD.as_bytes(), &new_salt, &kdf_params).expect("derive new");
    let verify = DbRequest::ChangePasswordVerify(ChangePasswordSecrets {
        client_proof_old: proof,
        new_salt: new_salt.to_vec(),
        new_stored_key: new.stored_key.0.to_vec(),
        new_server_key: new.server_key.to_vec(),
        active_keys,
    });
    let reply = request(&mut tls, &session, 2, &verify).await;
    assert!(
        matches!(reply, DbResponse::ChangePasswordOk),
        "expected ChangePasswordOk, got {reply:?}"
    );
}

async fn change_password_with_an_enrolled_key(active_keys: ActiveKeysChoice) {
    let temp = TempDir::new().expect("tempdir");
    let handle = common::spawn_ephemeral(&temp, PASSWORD.as_bytes()).await;
    let addr = handle.first_tls_exporter_addr().expect("bound");

    let owner = Client::connect(password_options(addr, PASSWORD))
        .await
        .expect("password login");
    let credential = CredentialKey::from_seed([7; 32]);
    let challenge = owner
        .begin_auth_key_enrollment(None, &credential, "laptop")
        .await
        .expect("begin enrollment");
    let transcript = owner
        .auth_key_enrollment_transcript(None, &credential.public_key(), &challenge)
        .expect("transcript");
    let signature = credential.sign(&transcript).to_vec();
    let kid = owner
        .add_auth_key(None, &challenge.challenge_id, &credential, signature)
        .await
        .expect("enroll")
        .kid;
    let pin = owner.server_pub_key_pin();
    let by_key = Client::connect_key(key_options(addr, pin, &kid, &credential))
        .await
        .expect("key login");
    by_key.ping().await.expect("ping before the change");

    change_password(addr, active_keys).await;

    assert!(owner.ping().await.is_err(), "the password session ended");
    assert!(by_key.ping().await.is_err(), "the key session ended");
    assert!(
        Client::connect(password_options(addr, PASSWORD))
            .await
            .is_err(),
        "the old password is dead"
    );
    let after = Client::connect(password_options(addr, NEW_PASSWORD))
        .await
        .expect("the new password works");
    let keys = after.list_auth_keys(None).await.expect("list keys");
    let key = keys.iter().find(|key| key.kid == kid).expect("listed");
    let again = Client::connect_key(key_options(addr, pin, &kid, &credential)).await;
    match active_keys {
        ActiveKeysChoice::KeepActive => {
            assert_eq!(key.revoked_at_ns, None);
            let again = again.expect("the kept key still logs in");
            again.ping().await.expect("its session sends a request");
        }
        ActiveKeysChoice::RevokeAll => {
            assert!(key.revoked_at_ns.is_some(), "listed as revoked");
            assert!(again.is_err(), "the revoked key is refused");
        }
    }

    handle.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn change_password_keeping_the_keys_leaves_the_key_usable() {
    change_password_with_an_enrolled_key(ActiveKeysChoice::KeepActive).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn change_password_revoking_the_keys_kills_the_key() {
    change_password_with_an_enrolled_key(ActiveKeysChoice::RevokeAll).await;
}
