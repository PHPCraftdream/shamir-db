//! Stored schemas of earlier versions, as the start-up report sees them.

use shamir_types::core::interner::Interner;
use shamir_types::types::common::new_map;
use shamir_types::types::value::QueryValue;

use super::super::stored_literals::null_member_paths;

#[test]
fn only_rules_holding_a_null_member_are_reported_by_path() {
    let interner = Interner::new();
    let id = |name: &str| interner.touch_ind(name).unwrap().into_key().id() as i64;
    let (meta, kind, state) = (id("meta"), id("kind"), id("state"));
    let rule = |path: &[i64], one_of: Vec<QueryValue>| {
        let path = path.iter().map(|id| QueryValue::Int(*id)).collect();
        let mut map = new_map();
        map.insert("path".to_string(), QueryValue::List(path));
        map.insert("one_of".to_string(), QueryValue::List(one_of));
        QueryValue::Map(map)
    };
    let schema = QueryValue::List(vec![
        rule(&[meta, kind], vec![QueryValue::Null]),
        rule(&[state], vec![QueryValue::Str("open".into())]),
        rule(&[meta], vec![QueryValue::List(vec![QueryValue::Null])]),
    ]);

    assert_eq!(
        null_member_paths(&schema, &interner),
        ["meta.kind".to_string(), "meta".to_string()]
    );
}
