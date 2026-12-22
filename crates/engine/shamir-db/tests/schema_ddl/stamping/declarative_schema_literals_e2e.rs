//! What a rule was sent with is what the server stores and enforces; what it
//! cannot store is refused.

use shamir_db::ShamirDb;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl;
use shamir_query_builder::dict::FieldResolver;
use shamir_query_builder::write::insert;
use shamir_query_types::filter::{FilterValue, FnCall};
use shamir_query_types::read::{FieldTarget, IdPath, OpSlot};
use shamir_query_types::write::DVal;
use shamir_types::mpack;
use shamir_types::types::common::TMap;
use shamir_types::types::value::QueryValue;

use crate::record_names::{record_field_names, schema_get_receipt, SchemaGetReceipt};
use crate::record_util::record_doc;
use crate::scope_util::{field_scope, RepoScope};

const DB: &str = "testdb";
const TABLE: &str = "items";
const FIELDS: [&str; 4] = ["meta", "kind", "score", "big"];

async fn setup() -> (ShamirDb, RepoScope) {
    let db = ShamirDb::init_memory().await.unwrap();
    db.create_db(DB).await.expect("create_db");
    let mut b = Batch::new();
    b.id(1);
    b.create_repo("cr", ddl::create_repo("main").tables([TABLE]));
    db.execute(DB, &b.try_build().expect("batch request encoding"))
        .await
        .expect("create_repo");
    let scope = field_scope(&db, DB, "main", &FIELDS).await;
    (db, scope)
}

async fn set_rules(
    db: &ShamirDb,
    scope: &RepoScope,
    rules: Vec<ddl::FieldBuilder>,
) -> Result<(), String> {
    let rules: Vec<_> = rules
        .into_iter()
        .map(|rule| rule.build(scope.resolver.as_ref()).expect("build rule"))
        .collect();
    let mut b = Batch::new();
    b.id(2);
    b.scopes([scope.scope.clone()]);
    b.set_table_schema("ss", ddl::set_table_schema(TABLE).rules(rules));
    db.execute(DB, &b.try_build().expect("batch request encoding"))
        .await
        .map(drop)
        .map_err(|e| format!("{}: {e}", e.code().unwrap_or("uncoded")))
}

async fn stored(db: &ShamirDb) -> SchemaGetReceipt {
    let mut b = Batch::new();
    b.id(3);
    b.get_table_schema("gs", ddl::get_table_schema(TABLE));
    let response = db
        .execute(DB, &b.try_build().expect("batch request encoding"))
        .await
        .expect("get_table_schema");
    schema_get_receipt(&response.results[&OpSlot(0)].records[0])
}

async fn try_insert(db: &ShamirDb, record: QueryValue) -> Result<(), String> {
    let scope = field_scope(db, DB, "main", &record_field_names(&record)).await;
    let mut b = Batch::new();
    b.id(4);
    b.scopes([scope.scope.clone()]);
    b.try_insert(
        "ins",
        insert(TABLE).row(record_doc(&record, scope.resolver.as_ref())),
        scope.resolver.as_ref(),
    )
    .expect("insert builds");
    db.execute(DB, &b.try_build().expect("batch request encoding"))
        .await
        .map(drop)
        .map_err(|e| e.to_string())
}

#[tokio::test]
async fn a_map_in_one_of_is_stored_and_enforced() {
    let (db, scope) = setup().await;
    let kind = scope.resolver.field("kind").expect("field id");
    let mut member = TMap::default();
    member.insert(kind, DVal::String("a".into()));
    let members = vec![DVal::Map(member)];
    let rule = ddl::field(["meta"]).map().one_of(members.clone());
    set_rules(&db, &scope, vec![rule]).await.expect("set rules");

    assert_eq!(
        stored(&db).await.schema[0].constraints.one_of,
        Some(members)
    );
    try_insert(&db, mpack!({ "meta": { "kind": "a" } }))
        .await
        .expect("the listed map");
    for refused in [mpack!({ "meta": { "kind": "b" } }), mpack!({ "meta": {} })] {
        let error = try_insert(&db, refused).await.expect_err("not listed");
        assert!(error.contains("Validator rejected"), "{error}");
    }
}

#[tokio::test]
async fn a_u64_member_survives_a_later_rule_change() {
    let (db, scope) = setup().await;
    let members = vec![DVal::Uint(u64::MAX), DVal::Int(1)];
    let rule = ddl::field(["big"]).any().one_of(members.clone());
    set_rules(&db, &scope, vec![rule]).await.expect("set rules");

    let mut b = Batch::new();
    b.id(5);
    b.scopes([scope.scope.clone()]);
    b.try_add_schema_rule(
        "add",
        ddl::add_schema_rule(TABLE).rule(ddl::field(["score"]).int()),
        scope.resolver.as_ref(),
    )
    .expect("rule builds");
    db.execute(DB, &b.try_build().expect("batch request encoding"))
        .await
        .expect("add_schema_rule");

    assert_eq!(
        stored(&db).await.schema[0].constraints.one_of,
        Some(members)
    );
}

#[tokio::test]
async fn a_rule_without_a_stored_form_is_refused_and_changes_nothing() {
    let (db, scope) = setup().await;
    let meta = scope.resolver.field("meta").expect("field id");
    let reference = FilterValue::FieldRef {
        path: FieldTarget::Source(IdPath::new(vec![meta]).expect("path")),
    };
    let computed = FilterValue::FnCall {
        call: FnCall::Complex {
            name: "COALESCE".into(),
            args: vec![reference],
        },
    };
    let refused = [
        ddl::field(["score"]).int().default(computed),
        ddl::field(["score"]).int().min_f64(f64::NAN),
    ];
    for rule in refused {
        let error = set_rules(&db, &scope, vec![rule])
            .await
            .expect_err("no stored form");
        assert!(error.starts_with("bad_schema"), "{error}");
    }
    assert_eq!(stored(&db).await.schema_version, 0);
}
