//! A `$query` result is named by the dictionary of the repository that
//! produced it, per referenced operation.

use crate::query::filter::eval::resolve_filter_query;
use crate::query::filter::eval_context::FilterContext;
use crate::query::filter::FilterValue;
use crate::query::read::{QueryRecord, QueryResult};
use shamir_query_types::read::{NavStep, OpSlot};
use shamir_types::core::interner::Interner;
use shamir_types::mpack;
use shamir_types::types::common::{new_map, TMap};
use shamir_types::types::value::{InnerValue, QueryValue};

use crate::query::filter::tests::eval_tests::shared::helpers::fid;

#[test]
fn each_referenced_result_is_read_with_its_own_dictionary() {
    let consumer = Interner::new();
    let first = Interner::new();
    let second = Interner::new();
    let alpha = fid(&first, "alpha");
    let beta = fid(&second, "beta");
    assert_eq!(alpha, beta, "both dictionaries issue the same first id");

    let mut refs: TMap<OpSlot, QueryResult> = new_map();
    refs.insert(
        OpSlot(0),
        QueryResult::records_only(vec![QueryRecord::Direct(mpack!({"alpha": 1}))]),
    );
    refs.insert(
        OpSlot(1),
        QueryResult::records_only(vec![QueryRecord::Direct(mpack!({"beta": 2}))]),
    );
    let mut producers: TMap<OpSlot, &Interner> = new_map();
    producers.insert(OpSlot(0), &first);
    producers.insert(OpSlot(1), &second);
    let ctx = FilterContext::new(&consumer, &refs).with_producers(Some(&producers));

    for (op, field, expected) in [(0, alpha, 1), (1, beta, 2)] {
        let value = FilterValue::query_ref_with_path(
            OpSlot(op),
            vec![NavStep::Index(0), NavStep::Field(field)],
        );
        assert_eq!(
            resolve_filter_query(&value, &InnerValue::Null, &ctx),
            Some(QueryValue::Int(expected))
        );
    }
}
