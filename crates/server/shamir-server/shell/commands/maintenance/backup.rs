//! Projections for the online-copy trio (`backup start|status|cancel`).

use serde_json::json;
use shamir_collections::new_map;
use shamir_query_types::read::receipts::{BackupProgress, BackupReceiptDto, StatusBackupReceipt};
use shamir_types::types::value::QueryValue;

use crate::shell::output::{self, ShellError};

/// Alias of the one batch op every online-copy command sends.
pub(in crate::shell) const RESULT_ALIAS: &str = "result";

/// Fixed note: cancel is run-scoped, not id-scoped.
pub(in crate::shell) const CURRENT_RUN_NOTE: &str =
    "cancel targets the current run on this node; the operation carries no id";

/// Fixed note: the destination is echoed exactly as given.
pub(in crate::shell) const DESTINATION_NOTE: &str = "the destination is the server-side absolute path exactly as given; the shell did not resolve, create or check it";

/// Fixed note: a server failure's text is never reproduced.
pub(in crate::shell) const FAILURE_NOTE: &str =
    "the server reported a failure; its message text is never reproduced";

/// Convert a typed backup receipt to the plain map shape the projection
/// functions consume (`project_start` / `project_status` / `project_cancel`).
pub(super) fn receipt_value(receipt: &BackupReceiptDto) -> QueryValue {
    match receipt {
        BackupReceiptDto::Start(receipt) => {
            let mut fields = new_map();
            fields.insert(
                String::from("backup_id"),
                QueryValue::Str(receipt.backup_id.clone()),
            );
            fields.insert(
                String::from("destination"),
                QueryValue::Str(receipt.destination.clone()),
            );
            QueryValue::Map(fields)
        }
        BackupReceiptDto::Cancel(receipt) => {
            let mut fields = new_map();
            fields.insert(
                String::from("cancelled"),
                QueryValue::Bool(receipt.cancelled),
            );
            QueryValue::Map(fields)
        }
        BackupReceiptDto::Status(status) => status_value(status),
    }
}

/// Convert a typed `BackupStatus` receipt to the plain status map shape.
fn status_value(status: &StatusBackupReceipt) -> QueryValue {
    let mut fields = new_map();
    fields.insert(
        String::from("backup_id"),
        QueryValue::Str(status.backup_id.clone()),
    );
    fields.insert(
        String::from("destination"),
        QueryValue::Str(status.destination.clone()),
    );
    if let Some(dest_dir) = &status.dest_dir {
        let value = match dest_dir {
            Some(dest_dir) => QueryValue::Str(dest_dir.clone()),
            None => QueryValue::Null,
        };
        fields.insert(String::from("dest_dir"), value);
    }
    fields.insert(
        String::from("started_at_unix_ns"),
        QueryValue::Str(status.started_at_unix_ns.clone()),
    );
    fields.insert(String::from("running"), QueryValue::Bool(status.running));
    fields.insert(
        String::from("cancel_requested"),
        QueryValue::Bool(status.cancel_requested),
    );
    fields.insert(String::from("stage"), QueryValue::Str(status.stage.clone()));
    fields.insert(String::from("progress"), progress_value(&status.progress));
    fields.insert(
        String::from("excluded_repos"),
        QueryValue::List(
            status
                .excluded_repos
                .iter()
                .map(|repo| QueryValue::Str(repo.clone()))
                .collect::<Vec<_>>(),
        ),
    );
    fields.insert(
        String::from("repos_in_snapshot"),
        QueryValue::Int(status.repos_in_snapshot as i64),
    );
    fields.insert(
        String::from("repos_created_during"),
        QueryValue::Int(status.repos_created_during as i64),
    );
    if let Some(last_error) = &status.last_error {
        let value = match last_error {
            Some(last_error) => QueryValue::Str(last_error.clone()),
            None => QueryValue::Null,
        };
        fields.insert(String::from("last_error"), value);
    }
    if let Some(schedule) = &status.schedule {
        let value = match schedule {
            Some(_) => QueryValue::Map(new_map()),
            None => QueryValue::Null,
        };
        fields.insert(String::from("schedule"), value);
    }
    QueryValue::Map(fields)
}

/// Convert the typed progress section to the plain progress map shape.
fn progress_value(progress: &BackupProgress) -> QueryValue {
    let mut fields = new_map();
    fields.insert(
        String::from("stage"),
        QueryValue::Str(progress.stage.clone()),
    );
    if let Some(failed_stage) = &progress.failed_stage {
        let value = match failed_stage {
            Some(failed_stage) => QueryValue::Str(failed_stage.clone()),
            None => QueryValue::Null,
        };
        fields.insert(String::from("failed_stage"), value);
    }
    fields.insert(
        String::from("started_at_unix_ns"),
        QueryValue::Str(progress.started_at_unix_ns.clone()),
    );
    fields.insert(
        String::from("per_repo"),
        QueryValue::List(
            progress
                .per_repo
                .iter()
                .map(|repo| {
                    let mut repo_fields = new_map();
                    repo_fields.insert(String::from("repo"), QueryValue::Str(repo.repo.clone()));
                    repo_fields.insert(
                        String::from("bytes_hashed"),
                        QueryValue::Int(repo.bytes_hashed as i64),
                    );
                    repo_fields.insert(
                        String::from("files_hashed"),
                        QueryValue::Int(repo.files_hashed as i64),
                    );
                    QueryValue::Map(repo_fields)
                })
                .collect::<Vec<_>>(),
        ),
    );
    if let Some(last_error) = &progress.last_error {
        let value = match last_error {
            Some(last_error) => QueryValue::Str(last_error.clone()),
            None => QueryValue::Null,
        };
        fields.insert(String::from("last_error"), value);
    }
    QueryValue::Map(fields)
}

/// Project `backup start`: a map with exactly `backup_id` and `destination`.
pub(in crate::shell) fn project_start(v: &QueryValue) -> Result<serde_json::Value, ShellError> {
    let QueryValue::Map(fields) = v else {
        return Err(ShellError::Server);
    };
    if fields.len() != 2 {
        return Err(ShellError::Server);
    }
    let backup_id = text(fields.get("backup_id").ok_or(ShellError::Server)?)?;
    let destination = text(fields.get("destination").ok_or(ShellError::Server)?)?;
    Ok(json!({
        "backup_id": output::sanitize(backup_id),
        "destination": output::sanitize(destination),
        "destination_note": DESTINATION_NOTE,
    }))
}

/// Project `backup status` through a strict allowlist; integer counters
/// render as decimal strings and a failure is reported only as a boolean.
pub(in crate::shell) fn project_status(v: &QueryValue) -> Result<serde_json::Value, ShellError> {
    let QueryValue::Map(fields) = v else {
        return Err(ShellError::Server);
    };
    for key in fields.keys() {
        if !matches!(
            key.as_str(),
            "backup_id"
                | "destination"
                | "dest_dir"
                | "started_at_unix_ns"
                | "running"
                | "cancel_requested"
                | "stage"
                | "progress"
                | "excluded_repos"
                | "repos_in_snapshot"
                | "repos_created_during"
                | "last_error"
                | "schedule"
        ) {
            return Err(ShellError::Server);
        }
    }
    let backup_id = text(fields.get("backup_id").ok_or(ShellError::Server)?)?;
    let destination = text(fields.get("destination").ok_or(ShellError::Server)?)?;
    let dest_dir = optional_text(fields.get("dest_dir"))?;
    let started_at = digits(fields.get("started_at_unix_ns").ok_or(ShellError::Server)?)?;
    let running = boolean(fields.get("running").ok_or(ShellError::Server)?)?;
    let cancel_requested = boolean(fields.get("cancel_requested").ok_or(ShellError::Server)?)?;
    let stage = text(fields.get("stage").ok_or(ShellError::Server)?)?;
    let failed_by_last_error = if fields.get("last_error").is_some() {
        text(fields.get("last_error").ok_or(ShellError::Server)?)?;
        true
    } else {
        false
    };

    let QueryValue::Map(progress) = fields.get("progress").ok_or(ShellError::Server)? else {
        return Err(ShellError::Server);
    };
    for key in progress.keys() {
        if !matches!(
            key.as_str(),
            "stage" | "started_at_unix_ns" | "failed_stage" | "per_repo" | "last_error"
        ) {
            return Err(ShellError::Server);
        }
    }
    let progress_stage = text(progress.get("stage").ok_or(ShellError::Server)?)?;
    let progress_started = digits(
        progress
            .get("started_at_unix_ns")
            .ok_or(ShellError::Server)?,
    )?;
    let failed_stage = optional_text(progress.get("failed_stage"))?;
    if progress.get("last_error").is_some() {
        text(progress.get("last_error").ok_or(ShellError::Server)?)?;
    }
    let failed = failed_by_last_error || failed_stage.is_some();

    let QueryValue::List(entries) = progress.get("per_repo").ok_or(ShellError::Server)? else {
        return Err(ShellError::Server);
    };
    let mut repos = Vec::with_capacity(entries.len());
    for entry in entries {
        let QueryValue::Map(entry_fields) = entry else {
            return Err(ShellError::Server);
        };
        if entry_fields.len() != 3 {
            return Err(ShellError::Server);
        }
        for key in entry_fields.keys() {
            if !matches!(key.as_str(), "repo" | "bytes_hashed" | "files_hashed") {
                return Err(ShellError::Server);
            }
        }
        repos.push(json!({
            "repo": output::sanitize(
                text(entry_fields.get("repo").ok_or(ShellError::Server)?)?,
            ),
            "bytes_hashed": decimal(
                entry_fields.get("bytes_hashed").ok_or(ShellError::Server)?,
            )?,
            "files_hashed": decimal(
                entry_fields.get("files_hashed").ok_or(ShellError::Server)?,
            )?,
        }));
    }

    let QueryValue::List(excluded_items) =
        fields.get("excluded_repos").ok_or(ShellError::Server)?
    else {
        return Err(ShellError::Server);
    };
    let mut excluded_repos = Vec::with_capacity(excluded_items.len());
    for item in excluded_items {
        excluded_repos.push(output::sanitize(text(item)?));
    }

    let mut payload = json!({
        "backup_id": if backup_id.is_empty() {
            None
        } else {
            Some(output::sanitize(backup_id))
        },
        "destination": output::sanitize(destination),
        "dest_dir": dest_dir,
        "started_at_unix_ns": started_at,
        "running": running,
        "cancel_requested": cancel_requested,
        "stage": output::sanitize(stage),
        "failed": failed,
        "failed_stage": failed_stage,
        "excluded_repos": excluded_repos,
        "repos_in_snapshot": decimal(
            fields.get("repos_in_snapshot").ok_or(ShellError::Server)?,
        )?,
        "repos_created_during": decimal(
            fields.get("repos_created_during").ok_or(ShellError::Server)?,
        )?,
        "repos": repos,
        "progress_stage": output::sanitize(progress_stage),
        "progress_started_at_unix_ns": progress_started,
        "current_run_note": CURRENT_RUN_NOTE,
    });
    if failed {
        payload
            .as_object_mut()
            .ok_or(ShellError::Server)?
            .insert(String::from("failure_note"), json!(FAILURE_NOTE));
    }
    Ok(payload)
}

/// Project `backup cancel`: a map with exactly `cancelled`.
pub(in crate::shell) fn project_cancel(v: &QueryValue) -> Result<serde_json::Value, ShellError> {
    let QueryValue::Map(fields) = v else {
        return Err(ShellError::Server);
    };
    if fields.len() != 1 {
        return Err(ShellError::Server);
    }
    let cancelled = boolean(fields.get("cancelled").ok_or(ShellError::Server)?)?;
    Ok(json!({
        "cancelled": cancelled,
        "current_run_note": CURRENT_RUN_NOTE,
    }))
}

fn text(item: &QueryValue) -> Result<&str, ShellError> {
    match item {
        QueryValue::Str(value) => Ok(value),
        _ => Err(ShellError::Server),
    }
}

fn optional_text(item: Option<&QueryValue>) -> Result<Option<String>, ShellError> {
    match item {
        Some(item) => Ok(Some(output::sanitize(text(item)?))),
        None => Ok(None),
    }
}

fn decimal(item: &QueryValue) -> Result<String, ShellError> {
    match item {
        QueryValue::Int(number) if *number >= 0 => Ok(number.to_string()),
        _ => Err(ShellError::Server),
    }
}

fn digits(item: &QueryValue) -> Result<&str, ShellError> {
    let QueryValue::Str(value) = item else {
        return Err(ShellError::Server);
    };
    if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
        return Err(ShellError::Server);
    }
    Ok(value)
}

fn boolean(item: &QueryValue) -> Result<bool, ShellError> {
    match item {
        QueryValue::Bool(value) => Ok(*value),
        _ => Err(ShellError::Server),
    }
}
