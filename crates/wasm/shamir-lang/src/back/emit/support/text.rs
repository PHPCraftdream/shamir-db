//! The string helpers one module needs, in the order of their planned indices.

use wasm_encoder::Function;

use crate::back::emit::core::module::EmissionPlan;
use crate::back::emit::scalar::RAISE_MESSAGES;
use crate::back::runtime::{emit_char_at, emit_char_len, emit_concat, emit_slice};

/// Kind-2 message of a concatenation above the string cap.
pub(crate) const STRING_CAP_MESSAGE: &[u8] = b"size";

/// Static message addresses and the cap the helpers raise and check.
pub(crate) struct TextLimits {
    pub cap_message: u32,
    pub range_message: u32,
    pub bound_message: u32,
    pub cap: u64,
}

/// `(type index, body)` per planned helper: types 1 `(i32,i32) -> i32`,
/// 7 `(i32) -> i32` and 0 `(i32,i32,i32) -> i32`.
pub(crate) fn emit_text_helpers(plan: &EmissionPlan, limits: &TextLimits) -> Vec<(u32, Function)> {
    let mut helpers = Vec::new();
    if plan.concat_index.is_some() {
        let function = emit_concat(
            plan.alloc_index,
            plan.raise_index,
            limits.cap_message,
            STRING_CAP_MESSAGE.len() as u32,
            limits.cap,
        );
        helpers.push((1, function));
    }
    if plan.char_len_index.is_some() {
        helpers.push((7, emit_char_len()));
    }
    if let Some(slice) = plan.slice_index {
        let function = emit_slice(
            plan.alloc_index,
            plan.raise_index,
            limits.range_message,
            RAISE_MESSAGES[2].len() as u32,
        );
        helpers.push((0, function));
        if plan.char_at_index.is_some() {
            let function = emit_char_at(
                slice,
                plan.raise_index,
                limits.bound_message,
                RAISE_MESSAGES[3].len() as u32,
            );
            helpers.push((1, function));
        }
    }
    helpers
}
