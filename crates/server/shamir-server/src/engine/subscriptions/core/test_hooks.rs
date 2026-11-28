use std::sync::Arc;

use tokio::sync::Notify;

tokio::task_local! {
    pub(crate) static ACTIVATION_HOOK: Arc<ActivationHook>;
}

pub(crate) struct ActivationHook {
    pub(crate) entered: Notify,
    pub(crate) release: Notify,
    pub(crate) failing_entered: Notify,
    pub(crate) failing_release: Notify,
    pub(crate) waiting_on_request_gate: Notify,
}

impl ActivationHook {
    pub(crate) fn new() -> Self {
        Self {
            entered: Notify::new(),
            release: Notify::new(),
            failing_entered: Notify::new(),
            failing_release: Notify::new(),
            waiting_on_request_gate: Notify::new(),
        }
    }
}

pub(crate) async fn pause_failing_alias(hook: Option<Arc<ActivationHook>>) {
    if let Some(hook) = hook {
        hook.failing_entered.notify_one();
        hook.failing_release.notified().await;
    }
}

pub(crate) fn current_activation_hook() -> Option<Arc<ActivationHook>> {
    ACTIVATION_HOOK.try_with(Arc::clone).ok()
}

pub(crate) async fn pause_activation_gate(hook: Option<Arc<ActivationHook>>) {
    if let Some(hook) = hook {
        hook.entered.notify_one();
        hook.release.notified().await;
    }
}
