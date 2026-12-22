//! Shell output: the envelope and its rendering, and the typed errors.

mod emit;
mod shell_error;

#[cfg(test)]
pub(in crate::shell) use emit::deadline_check;
pub(in crate::shell) use emit::{dval_value, emit, emit_human, finish_command, sanitize, value};
pub(crate) use shell_error::{ObsoleteProfileField, ShellError};
