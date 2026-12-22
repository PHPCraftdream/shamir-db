//! The numeric rules of the `math` builtins: the arguments the decimal
//! arithmetic cannot answer exactly, and the language form of its results.

use shamir_funclib::registry::{arg_dec, arg_i64, v_f64};
use shamir_types::types::value::QueryValue;

use super::allowlist::ScalarKind;

/// Below this a square root has fewer digits in decimal form than `f64` needs.
const SQRT_MIN: f64 = 1e-20;

/// `floor` and `ceil` would answer for zero when the decimal form of a nonzero
/// argument is zero, so such an argument is refused.
pub(crate) fn kept_by_decimal(args: &[QueryValue]) -> Option<u64> {
    match args.first() {
        Some(QueryValue::F64(value))
            if *value != 0.0 && arg_dec(args, 0).is_ok_and(|decimal| decimal.is_zero()) =>
        {
            None
        }
        _ => Some(9),
    }
}

/// A negative argument is left to the function to refuse.
pub(crate) fn sqrt_bound(args: &[QueryValue]) -> Option<u64> {
    match args.first() {
        Some(QueryValue::F64(value)) if *value > 0.0 && *value < SQRT_MIN => None,
        _ => Some(9),
    }
}

/// Turns a decimal result into the declared integer or float; anything that
/// would change the value is `out_of_range`.
pub(crate) fn narrow(kind: ScalarKind, value: QueryValue) -> Result<QueryValue, &'static str> {
    match (kind, &value) {
        (ScalarKind::Int, QueryValue::Dec(_)) => arg_i64(std::slice::from_ref(&value), 0)
            .map(QueryValue::Int)
            .map_err(|_| "out_of_range"),
        (ScalarKind::Float, QueryValue::Dec(decimal)) => {
            let float: f64 = decimal.to_string().parse().map_err(|_| "out_of_range")?;
            match v_f64(float) {
                Ok(back) if back == value => Ok(QueryValue::F64(float)),
                _ => Err("out_of_range"),
            }
        }
        _ => Ok(value),
    }
}
