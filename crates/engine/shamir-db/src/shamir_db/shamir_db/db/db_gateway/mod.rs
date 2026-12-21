mod facade;
mod guest_insert;
mod invoke_failure;

#[cfg(test)]
pub(crate) use facade::classify_batch_error;
pub(super) use facade::FacadeDbGateway;
pub(super) use invoke_failure::InvokeFailure;
