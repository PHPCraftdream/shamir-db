//! Lowering of the string operations of the language.

use crate::api::Span;
use crate::back::ir::{InstId, InstKind, IrError, ValueKind};
use crate::front::ExprId;

use super::super::ctx::LowerCtx;
use super::super::expr::lower_expr;
use super::super::stmt::{opens_blocks, reload, spill};

/// `left + right` over two already lowered operands of the current block.
pub(in crate::back::lower) fn lower_concat(
    ctx: &mut LowerCtx,
    left: InstId,
    right: InstId,
    span: Span,
) -> Result<InstId, IrError> {
    ctx.builder.append(InstKind::Concat { left, right }, span)
}

/// `value[index]` of a string.
pub(in crate::back::lower) fn lower_char_at(
    ctx: &mut LowerCtx,
    target: ExprId,
    index: ExprId,
    span: Span,
) -> Result<InstId, IrError> {
    let value = lower_expr(ctx, target)?;
    // The index may open new blocks; both operands must share one block.
    let value_slot = if opens_blocks(ctx, index) {
        Some(spill(ctx, value, ValueKind::I32, span)?)
    } else {
        None
    };
    let index = lower_expr(ctx, index)?;
    let value = match value_slot {
        Some(slot) => reload(ctx, slot, span)?,
        None => value,
    };
    ctx.builder.append(InstKind::CharAt { value, index }, span)
}

/// `slice(value, start, len)`: each argument is spilled, so all operands are
/// reloaded in the block the last argument ended in.
pub(in crate::back::lower) fn lower_slice(
    ctx: &mut LowerCtx,
    arguments: &[ExprId],
    span: Span,
) -> Result<InstId, IrError> {
    let [value, start, len] = *arguments else {
        return Err(IrError::Internal("lower: slice arity mismatch"));
    };
    let mut slots = [0; 3];
    for (slot, argument) in slots.iter_mut().zip([value, start, len]) {
        let lowered = lower_expr(ctx, argument)?;
        *slot = spill(ctx, lowered, ValueKind::I32, ctx.expr_span(argument))?;
    }
    let [value, start, len] = slots;
    let value = reload(ctx, value, span)?;
    let start = reload(ctx, start, span)?;
    let len = reload(ctx, len, span)?;
    ctx.builder
        .append(InstKind::Slice { value, start, len }, span)
}
