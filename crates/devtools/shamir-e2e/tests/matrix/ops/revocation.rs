//! Revocations against a live server: the account's other connections close,
//! their transactions and cursors are gone and a reconnect is refused, while
//! an unaffected account or key keeps working.
//!
//! The activity listing is read before the ended client sends anything: it
//! shows what the change itself ended, not what a later request cleans up.

use futures::StreamExt;
use shamir_client::builder::batch::Batch;
use shamir_client::builder::ddl::{self, res, GroupRef};
use shamir_client::builder::write::upsert;
use shamir_client::builder::{doc, Query};
use shamir_client::{
    Client, ClientError, ConnectOptions, CredentialKey, CursorStream, KeyConnectOptions, Signable,
    Transaction,
};
use shamir_query_types::admin::activity::{
    ActivityKind, ActivityRow, ActivityScope, ListActivityReq,
};
use shamir_query_types::read::{OpSlot, ScopeTable};
use shamir_types::access::principal64;
use zeroize::Zeroizing;

use crate::common::{
    boot, create_db_and_items, options, reconnect_options, repo_field_dict, Matrix,
};

const DB: &str = "revoked_state";
const MEMBER: &str = "member";
const COLLEAGUE: &str = "colleague";
const BYSTANDER: &str = "bystander";
const PASSWORD: &str = "a long member pass phrase";
const SEEDED: usize = 2;

fn secret(password: &str) -> Zeroizing<Vec<u8>> {
    Zeroizing::new(password.as_bytes().to_vec())
}

fn account_options(matrix: &Matrix, username: &str, password: &str) -> ConnectOptions {
    ConnectOptions {
        username: username.into(),
        password: secret(password),
        ..options(matrix.plain)
    }
}

/// A session over plain TCP, so that it can also reconnect.
async fn login(matrix: &Matrix, username: &str) -> Client {
    Client::connect_plain(account_options(matrix, username, PASSWORD))
        .await
        .expect("login")
}

async fn upsert_row(client: &Client, sku: &str) -> shamir_client::BatchRequest {
    let dict = repo_field_dict(client, DB, "main", &["sku", "qty"]).await;
    let mut batch = Batch::new();
    batch.id(40);
    batch
        .try_upsert(
            "w",
            upsert("items")
                .scoped(dict)
                .key(doc! { "sku" => sku })
                .value(doc! { "sku" => sku, "qty" => 1 }),
        )
        .expect("upsert op builds");
    batch.build()
}

/// Committed rows of `items`.
async fn committed_rows(client: &Client) -> usize {
    let dict = repo_field_dict(client, DB, "main", &["sku", "qty"]).await;
    let mut batch = Batch::new();
    batch.id(41);
    batch
        .try_query("r", Query::from("items").with_scope(dict))
        .expect("query builds");
    let response = client.execute(DB, batch.build()).await.expect("read");
    response
        .results
        .get(&OpSlot(0))
        .expect("rows")
        .records
        .len()
}

/// The bootstrap superuser with the seeded table, open to every account, the
/// three accounts and their principal ids.
async fn setup(matrix: &Matrix) -> (Client, [u64; 3]) {
    let admin = Client::connect(options(matrix.tcp))
        .await
        .expect("admin login");
    create_db_and_items(&admin, DB).await;
    // New resources are private to their creator: open them to the accounts.
    for resource in [
        res::database(DB),
        res::store(DB, "main"),
        res::table(DB, "main", "items"),
    ] {
        apply(&admin, ddl::chmod(resource, 0o777)).await;
    }
    for sku in ["a", "b"] {
        let request = upsert_row(&admin, sku).await;
        admin.execute(DB, request).await.expect("seed");
    }
    let mut principals = [0; 3];
    for (slot, name) in [MEMBER, COLLEAGUE, BYSTANDER].into_iter().enumerate() {
        let user_id = admin
            .create_scram_user(name, Zeroizing::new(PASSWORD.to_string()), Vec::new())
            .await
            .expect("create the account");
        principals[slot] = principal64(user_id.try_into().expect("16-byte user id"));
    }
    (admin, principals)
}

/// An open transaction with one staged write, and an open cursor.
async fn hold<'c>(client: &'c Client, sku: &str) -> (Transaction<'c>, CursorStream<'c>) {
    let staged = upsert_row(client, sku).await;
    let transaction = client.transaction(DB, "main", None).await.expect("begin");
    transaction.execute(staged).await.expect("staged write");
    let dict = repo_field_dict(client, DB, "main", &["sku", "qty"]).await;
    let (incarnation, _) = client.repo_dictionary(DB, "main").expect("dictionary");
    let query = Query::from("items")
        .with_scope(dict)
        .build()
        .expect("query build");
    let scope = ScopeTable {
        repo: "main".into(),
        incarnation: incarnation.to_vec(),
    };
    let mut cursor = client.stream_cursor(DB, query, 1, vec![scope]);
    cursor.next().await.expect("first row").expect("first page");
    (transaction, cursor)
}

/// Rows of `user` in one activity registry.
async fn count(admin: &Client, user: &str, kind: ActivityKind) -> usize {
    let page = admin
        .list_activity(
            DB,
            ListActivityReq {
                scope: ActivityScope::All,
                kind,
                limit: None,
                continuation: None,
            },
        )
        .await
        .expect("list activity");
    page.rows
        .into_iter()
        .filter(|row| match row {
            ActivityRow::Session { user: name, .. }
            | ActivityRow::Request { user: name, .. }
            | ActivityRow::Transaction { user: name, .. }
            | ActivityRow::Cursor { user: name, .. } => name == user,
        })
        .count()
}

/// Sessions, transactions and cursors of `user`.
async fn state_of(admin: &Client, user: &str) -> [usize; 3] {
    [
        count(admin, user, ActivityKind::Sessions).await,
        count(admin, user, ActivityKind::Transactions).await,
        count(admin, user, ActivityKind::Cursors).await,
    ]
}

/// The server closed the connection: not a refusal answered on a live one.
async fn assert_closed(client: &Client) {
    let outcome = client.ping().await;
    assert!(
        !matches!(
            outcome,
            Ok(()) | Err(ClientError::Db { .. } | ClientError::Server { .. })
        ),
        "the connection must be closed, got {outcome:?}"
    );
}

async fn assert_cut(matrix: &Matrix, client: &Client) {
    assert_closed(client).await;
    let reconnected = client
        .reconnect_plain(reconnect_options(matrix.plain))
        .await;
    assert!(reconnected.is_err(), "an ended session must not reconnect");
}

/// Apply one gated admin operation as `client`.
async fn apply(client: &Client, op: impl Signable) {
    let op = client.sign_op("default", op).expect("sign");
    let mut batch = Batch::new();
    batch.id(42);
    batch.op("op", op);
    let request = batch.try_build().expect("batch builds");
    client.execute("default", request).await.expect("admin op");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_password_change_ends_every_session_of_the_account() {
    let matrix = boot().await;
    let (admin, _) = setup(&matrix).await;
    let bystander = login(&matrix, BYSTANDER).await;
    let bystander_held = hold(&bystander, "bystander-open").await;

    let mut password = PASSWORD.to_string();
    for (round, keys) in [
        shamir_query_types::wire::ActiveKeysChoice::KeepActive,
        shamir_query_types::wire::ActiveKeysChoice::RevokeAll,
    ]
    .into_iter()
    .enumerate()
    {
        let other = Client::connect_plain(account_options(&matrix, MEMBER, &password))
            .await
            .expect("the other session");
        let held = hold(&other, "member-open").await;
        let changer = Client::connect(ConnectOptions {
            username: MEMBER.into(),
            password: secret(&password),
            ..options(matrix.tcp)
        })
        .await
        .expect("the changing session");
        assert_eq!(state_of(&admin, MEMBER).await, [2, 1, 1]);

        let next = format!("another member pass phrase {round}");
        changer
            .change_password(secret(&password), secret(&next), keys)
            .await
            .expect("the caller gets its answer");

        assert_eq!(state_of(&admin, MEMBER).await, [0, 0, 0]);
        assert_cut(&matrix, &other).await;
        assert_eq!(state_of(&admin, BYSTANDER).await, [1, 1, 1]);
        assert_eq!(committed_rows(&admin).await, SEEDED, "staged writes go");
        password = next;
        drop(held);
        other.close().await;
        changer.close().await;
    }

    bystander.ping().await.expect("another user is unaffected");
    drop(bystander_held);
    bystander.close().await;
    admin.close().await;
    matrix.shutdown().await;
}

async fn enroll(client: &Client, credential: &CredentialKey) -> String {
    let challenge = client
        .begin_auth_key_enrollment(None, credential, "device")
        .await
        .expect("begin enrollment");
    let transcript = client
        .auth_key_enrollment_transcript(None, &credential.public_key(), &challenge)
        .expect("transcript");
    let signature = credential.sign(&transcript).to_vec();
    client
        .add_auth_key(None, &challenge.challenge_id, credential, signature)
        .await
        .expect("enroll")
        .kid
}

fn key_options(
    matrix: &Matrix,
    owner: &Client,
    kid: &str,
    credential: &CredentialKey,
) -> KeyConnectOptions {
    let password = options(matrix.tcp);
    KeyConnectOptions {
        addr: password.addr,
        server_name: password.server_name,
        username: MEMBER.into(),
        kid: kid.to_string(),
        credential: credential.clone(),
        trusted_pin: owner.server_pub_key_pin(),
        // The server binds the configured listener address.
        canonical_authority: "127.0.0.1:0".to_string(),
        origin: None,
        connect_timeout: password.connect_timeout,
        handshake_timeout: password.handshake_timeout,
        request_timeout: password.request_timeout,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn revoking_a_key_ends_only_the_sessions_of_that_key() {
    let matrix = boot().await;
    let (admin, _) = setup(&matrix).await;
    let owner = Client::connect(ConnectOptions {
        username: MEMBER.into(),
        password: secret(PASSWORD),
        ..options(matrix.tcp)
    })
    .await
    .expect("password login");
    let lost = CredentialKey::from_seed([11; 32]);
    let kept = CredentialKey::from_seed([12; 32]);
    let lost_kid = enroll(&owner, &lost).await;
    let kept_kid = enroll(&owner, &kept).await;
    let by_lost = Client::connect_key(key_options(&matrix, &owner, &lost_kid, &lost))
        .await
        .expect("login with the key to be revoked");
    let by_kept = Client::connect_key(key_options(&matrix, &owner, &kept_kid, &kept))
        .await
        .expect("login with the other key");
    let held = hold(&by_lost, "lost-key-open").await;
    assert_eq!(state_of(&admin, MEMBER).await, [3, 1, 1]);

    owner
        .revoke_auth_key(None, &lost_kid)
        .await
        .expect("revoke");

    assert_eq!(state_of(&admin, MEMBER).await, [2, 0, 0]);
    assert_closed(&by_lost).await;
    let reconnected = by_lost.reconnect(reconnect_options(matrix.tcp)).await;
    assert!(reconnected.is_err(), "an ended session must not reconnect");
    let again = Client::connect_key(key_options(&matrix, &owner, &lost_kid, &lost)).await;
    assert!(again.is_err(), "the revoked key is refused");
    owner.ping().await.expect("the password session stays");
    by_kept.ping().await.expect("the other key stays");

    drop(held);
    by_lost.close().await;
    by_kept.close().await;
    owner.close().await;
    admin.close().await;
    matrix.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn superuser_and_replicator_changes_end_the_targets_sessions() {
    let matrix = boot().await;
    let (admin, _) = setup(&matrix).await;
    let bystander = login(&matrix, BYSTANDER).await;
    let bystander_held = hold(&bystander, "bystander-open").await;

    let member = login(&matrix, MEMBER).await;
    let held = hold(&member, "member-open").await;
    admin.set_superuser(MEMBER, true).await.expect("grant");
    assert_eq!(state_of(&admin, MEMBER).await, [0, 0, 0]);
    assert_cut(&matrix, &member).await;
    drop(held);
    member.close().await;

    // The caller's own session ends with its change, after the answer.
    let member = login(&matrix, MEMBER).await;
    member
        .set_superuser(MEMBER, false)
        .await
        .expect("the caller gets its answer");
    assert_eq!(state_of(&admin, MEMBER).await, [0, 0, 0]);
    assert_cut(&matrix, &member).await;
    member.close().await;

    // Nothing changes, nothing ends.
    let member = login(&matrix, MEMBER).await;
    admin.set_superuser(MEMBER, false).await.expect("no-op");
    member.ping().await.expect("an unchanged account stays");

    let held = hold(&member, "member-open").await;
    admin.set_replicator(MEMBER, true).await.expect("grant");
    assert_eq!(state_of(&admin, MEMBER).await, [0, 0, 0]);
    assert_cut(&matrix, &member).await;
    assert_eq!(state_of(&admin, BYSTANDER).await, [1, 1, 1]);
    assert_eq!(committed_rows(&admin).await, SEEDED);

    drop(held);
    drop(bystander_held);
    member.close().await;
    bystander.close().await;
    admin.close().await;
    matrix.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn role_changes_and_dropping_the_user_end_its_sessions() {
    let matrix = boot().await;
    let (admin, _) = setup(&matrix).await;
    let bystander = login(&matrix, BYSTANDER).await;
    apply(&admin, ddl::grant_role("reader", MEMBER)).await;

    let member = login(&matrix, MEMBER).await;
    let held = hold(&member, "member-open").await;
    apply(&admin, ddl::revoke_role("reader", MEMBER)).await;
    assert_eq!(state_of(&admin, MEMBER).await, [0, 0, 0]);
    assert_cut(&matrix, &member).await;
    drop(held);
    member.close().await;

    let member = login(&matrix, MEMBER).await;
    apply(&admin, ddl::revoke_role("reader", MEMBER)).await;
    member
        .ping()
        .await
        .expect("revoking an absent role changes nothing");

    let held = hold(&member, "member-open").await;
    apply(&admin, ddl::drop_user(MEMBER)).await;
    assert_eq!(state_of(&admin, MEMBER).await, [0, 0, 0]);
    assert_cut(&matrix, &member).await;
    let again = Client::connect_plain(account_options(&matrix, MEMBER, PASSWORD)).await;
    assert!(again.is_err(), "a dropped user cannot log in");
    bystander.ping().await.expect("another user is unaffected");
    assert_eq!(committed_rows(&admin).await, SEEDED);

    drop(held);
    member.close().await;
    bystander.close().await;
    admin.close().await;
    matrix.shutdown().await;
}

fn crew() -> GroupRef {
    GroupRef::Name {
        name: "crew".into(),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn losing_a_group_membership_ends_the_members_sessions() {
    let matrix = boot().await;
    let (admin, [member_id, colleague_id, bystander_id]) = setup(&matrix).await;
    let member = login(&matrix, MEMBER).await;
    let colleague = login(&matrix, COLLEAGUE).await;
    let bystander = login(&matrix, BYSTANDER).await;
    apply(&admin, ddl::create_group("crew")).await;
    apply(&admin, ddl::add_group_member(crew(), member_id)).await;
    apply(&admin, ddl::add_group_member(crew(), colleague_id)).await;
    member.ping().await.expect("gaining rights ends nothing");

    apply(&admin, ddl::remove_group_member(crew(), bystander_id)).await;
    bystander
        .ping()
        .await
        .expect("removing a non-member ends nothing");

    let held = hold(&member, "member-open").await;
    apply(&admin, ddl::remove_group_member(crew(), member_id)).await;
    assert_eq!(state_of(&admin, MEMBER).await, [0, 0, 0]);
    assert_cut(&matrix, &member).await;
    colleague.ping().await.expect("the other member stays");

    let colleague_held = hold(&colleague, "colleague-open").await;
    apply(&admin, ddl::drop_group(crew())).await;
    assert_eq!(state_of(&admin, COLLEAGUE).await, [0, 0, 0]);
    assert_cut(&matrix, &colleague).await;
    bystander.ping().await.expect("a non-member is unaffected");
    assert_eq!(committed_rows(&admin).await, SEEDED);

    drop(held);
    drop(colleague_held);
    member.close().await;
    colleague.close().await;
    bystander.close().await;
    admin.close().await;
    matrix.shutdown().await;
}
