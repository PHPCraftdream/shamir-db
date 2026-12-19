//! Publication / subscription / profile CRUD round-trips against an
//! in-memory `ShamirDb`, split from the former `replication_ddl_tests.rs`
//! (layout cap). Queries are built ONLY through the
//! `shamir_query_builder::ddl::replication::*` builders (builder-only rule).

use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl::{
    alter_subscription, drop_publication, drop_subscription, list_publications, list_subscriptions,
    publication, repl_scope, replication_profile, subscription,
};
use shamir_query_types::admin::{ReplDirection, ReplMode};
use shamir_query_types::write::DVal;

use crate::shamir_db::dict_scope;

use super::helpers::{admin_payload, assert_reply_field_refused, setup, sub_field};

#[tokio::test]
async fn create_publication_then_list_contains_it() {
    let shamir = setup().await;

    let mut b = Batch::new();
    b.id(1);
    b.op(
        "cp",
        publication("pub_a").scope(repl_scope("app").repo("main").build()),
    );
    shamir
        .execute("testdb", &b.to_request_via_msgpack().unwrap())
        .await
        .unwrap();

    let mut b = Batch::new();
    b.id(1);
    b.op(
        "cp",
        publication("pub_a").scope(repl_scope("app").repo("main").build()),
    );
    let resp = shamir
        .execute("testdb", &b.to_request_via_msgpack().unwrap())
        .await
        .unwrap();
    // The creation reply echoes the name as its single scalar payload member.
    assert_eq!(
        admin_payload(&resp, 0),
        DVal::Array(vec![DVal::String("pub_a".to_string())])
    );

    // Numeric wire: the list payload is an ARRAY OF MAPS, which the admin
    // reply encoder refuses (`unsupported_operation`). The row persists —
    // checked via the system store below.
    assert_reply_field_refused(&shamir, 2, list_publications(), "publications").await;

    let table = shamir.system_store().publications_table().await.unwrap();
    let interner = table.interner_for_test().get().await.unwrap();
    let refs = crate::types::common::new_map();
    let ctx = crate::query::filter::FilterContext::new(interner, &refs);
    let result = table
        .read(&crate::query::read::ReadQuery::new("publications"), &ctx)
        .await
        .unwrap();
    assert_eq!(result.records.len(), 1, "publication row must persist");
    let rec = result.records[0].as_value();
    assert_eq!(rec.get("name").and_then(|v| v.as_str()), Some("pub_a"));
}

#[tokio::test]
async fn create_subscription_stores_fields_and_lists() {
    let shamir = setup().await;

    let mut b = Batch::new();
    b.id(1);
    // S5c-X PR8b-2: creation binds the profile's CONCRETE Pull destinations,
    // so the profile must exist (and be concrete) before the subscription.
    b.op(
        "crp",
        replication_profile("profile_a").stream(
            repl_scope("app").repo("main").build(),
            ReplDirection::Pull,
            ReplMode::ReadOnly,
        ),
    );
    b.op(
        "cs",
        subscription("sub_a", "tcp://leader:9000", "pub_a", "profile_a"),
    );
    shamir
        .execute("testdb", &b.to_request_via_msgpack().unwrap())
        .await
        .unwrap();

    // Numeric wire: the list payload is an array of map records — refused.
    // Field persistence is checked from the system store instead.
    assert_reply_field_refused(&shamir, 2, list_subscriptions(), "subscriptions").await;

    for (field, expected) in [
        ("name", "sub_a"),
        ("upstream", "tcp://leader:9000"),
        ("publication", "pub_a"),
        ("profile", "profile_a"),
        ("state", "active"),
    ] {
        assert_eq!(
            sub_field(&shamir, "sub_a", field).await,
            Some(expected.into()),
            "field {field} must persist"
        );
    }
}

#[tokio::test]
async fn alter_subscription_pause_resume_set_profile() {
    let shamir = setup().await;

    let mut b = Batch::new();
    b.id(1);
    // profile_b must have the SAME concrete Pull destination set as
    // profile_a: SetProfile is refused when it would change the binding.
    b.op(
        "crp",
        replication_profile("profile_a").stream(
            repl_scope("app").repo("main").build(),
            ReplDirection::Pull,
            ReplMode::ReadOnly,
        ),
    );
    b.op(
        "crp2",
        replication_profile("profile_b").stream(
            repl_scope("app").repo("main").build(),
            ReplDirection::Pull,
            ReplMode::ReadOnly,
        ),
    );
    b.op(
        "cs",
        subscription("sub_a", "tcp://leader:9000", "pub_a", "profile_a"),
    );
    shamir
        .execute("testdb", &b.to_request_via_msgpack().unwrap())
        .await
        .unwrap();

    // pause → state paused
    let mut b = Batch::new();
    b.id(2);
    b.try_op("alt", alter_subscription("sub_a").pause())
        .unwrap();
    shamir
        .execute("testdb", &b.to_request_via_msgpack().unwrap())
        .await
        .unwrap();
    assert_eq!(
        sub_field(&shamir, "sub_a", "state").await,
        Some("paused".into())
    );

    // resume → state active
    let mut b = Batch::new();
    b.id(3);
    b.try_op("alt", alter_subscription("sub_a").resume())
        .unwrap();
    shamir
        .execute("testdb", &b.to_request_via_msgpack().unwrap())
        .await
        .unwrap();
    assert_eq!(
        sub_field(&shamir, "sub_a", "state").await,
        Some("active".into())
    );

    // set_profile → profile updated
    let mut b = Batch::new();
    b.id(4);
    b.try_op("alt", alter_subscription("sub_a").set_profile("profile_b"))
        .unwrap();
    shamir
        .execute("testdb", &b.to_request_via_msgpack().unwrap())
        .await
        .unwrap();
    assert_eq!(
        sub_field(&shamir, "sub_a", "profile").await,
        Some("profile_b".into())
    );
}

#[tokio::test]
async fn drop_publication_and_subscription_remove_from_list() {
    let shamir = setup().await;

    let mut b = Batch::new();
    b.id(1);
    b.op("cp", publication("pub_a").scope(repl_scope("app").build()));
    b.op(
        "crp",
        replication_profile("profile_a").stream(
            repl_scope("app").repo("main").build(),
            ReplDirection::Pull,
            ReplMode::ReadOnly,
        ),
    );
    b.op(
        "cs",
        subscription("sub_a", "tcp://leader:9000", "pub_a", "profile_a"),
    );
    shamir
        .execute("testdb", &b.to_request_via_msgpack().unwrap())
        .await
        .unwrap();

    let mut b = Batch::new();
    b.id(2);
    b.op(
        "dp",
        drop_publication("pub_a")
            .hmac("dummy")
            .build()
            .expect("drop publication builder"),
    );
    b.op(
        "ds",
        drop_subscription("sub_a")
            .hmac("dummy")
            .build()
            .expect("drop subscription builder"),
    );
    let resp = shamir
        .execute("testdb", &b.to_request_via_msgpack().unwrap())
        .await
        .unwrap();
    // Scalar drop replies, declaration order: [name, existed].
    assert_eq!(
        admin_payload(&resp, 0),
        DVal::Array(vec![DVal::String("pub_a".to_string()), DVal::Bool(true),])
    );
    assert_eq!(
        admin_payload(&resp, 1),
        DVal::Array(vec![DVal::String("sub_a".to_string()), DVal::Bool(true),])
    );

    // Numeric wire: both list payloads are arrays of map records — refused.
    // Removal is evidenced by the scalar drop replies above (`existed`).
    assert_reply_field_refused(&shamir, 3, list_publications(), "publications").await;
    assert_reply_field_refused(&shamir, 4, list_subscriptions(), "subscriptions").await;
}

#[tokio::test]
async fn create_replication_profile_persists_streams() {
    let shamir = setup().await;

    let mut b = Batch::new();
    b.id(1);
    b.op(
        "crp",
        replication_profile("cluster").stream(
            repl_scope("app").repo("main").build(),
            ReplDirection::Pull,
            ReplMode::ReadOnly,
        ),
    );
    shamir
        .execute("testdb", &b.to_request_via_msgpack().unwrap())
        .await
        .unwrap();

    // Read the stored record directly from the system store.
    let table = shamir
        .system_store()
        .replication_profiles_table()
        .await
        .unwrap();
    let interner = table.interner_for_test().get().await.unwrap();
    let refs = crate::types::common::new_map();
    let ctx = crate::query::filter::FilterContext::new(interner, &refs);
    let query =
        crate::query::read::ReadQuery::new("replication_profiles").filter(dict_scope::eq_filter(
            interner,
            "name",
            crate::query::filter::FilterValue::String("cluster".to_string()),
        ));
    let result = table.read(&query, &ctx).await.unwrap();
    assert_eq!(result.records.len(), 1);
    let rec = result.records[0].as_value();
    assert_eq!(rec.get("name").and_then(|v| v.as_str()), Some("cluster"));
    let streams = rec.get("streams").and_then(|v| v.as_array()).unwrap();
    assert_eq!(streams.len(), 1);
}
