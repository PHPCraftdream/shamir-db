//! String and byte-string operations of the language: `+`, `s[i]` and `slice`.

use crate::api::Span;
use crate::front::ExprId;
use crate::sem::types::{TypeData, TypeId};

use super::super::pass::entry::{error_type, expr_span, primitive_type, report, Checker};
use super::super::pass::expression::{assignable, check_expression, report_mismatch};
use super::super::pass::statement::FunctionFrame;

/// True iff `+` joins values of this type.
pub(in crate::sem::check) fn concatenates(c: &Checker, ty: TypeId) -> bool {
    matches!(c.types.data(ty), Some(TypeData::String | TypeData::Bytes))
}

/// `left + right` for a concatenating `left`: both of one family, else `T003`.
pub(in crate::sem::check) fn check_concat(
    c: &mut Checker,
    left: TypeId,
    right: TypeId,
    right_span: Span,
) -> TypeId {
    if left == right {
        return left;
    }
    report(
        c,
        "T003",
        "operator + joins two strings or two byte strings".to_string(),
        right_span,
    );
    error_type(c)
}

/// The type of `value[i]`: a list element, or a one-code-point string.
pub(in crate::sem::check) fn element_type(c: &Checker, ty: TypeId) -> Option<TypeId> {
    match c.types.data(ty) {
        Some(TypeData::List(element)) => Some(element),
        Some(TypeData::String) => Some(ty),
        _ => None,
    }
}

/// `slice(s: string, start: i32, len: i32) -> string`.
pub(in crate::sem::check::builtins) fn check_slice(
    c: &mut Checker,
    frame: &mut FunctionFrame,
    call_span: Span,
    args: &[ExprId],
    depth: u32,
) -> TypeId {
    let string = primitive_type(c, "string");
    let index = primitive_type(c, "i32");
    let params = [string, index, index];
    if args.len() != params.len() {
        report(
            c,
            "T004",
            "builtin slice expects 3 arguments".to_string(),
            call_span,
        );
        for &argument in args {
            check_expression(c, frame, None, argument, depth);
        }
        return error_type(c);
    }
    for (&argument, expected) in args.iter().zip(params) {
        let actual = check_expression(c, frame, Some(expected), argument, depth);
        if !assignable(c, expected, actual) {
            let span = expr_span(c, argument);
            report_mismatch(c, expected, actual, argument, span, "argument");
        }
    }
    string
}
