//! Bounded, advisory activity derived from the generated SDK operation catalog.
use super::{ExecutionActivity, ExecutionStatus, RecordedCallStatus};
use code_execution::domain::operations;
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Activity {
    id: u64,
    service: String,
    operation: String,
    status: String,
    /// The SDK's bounded reason for a failure.
    #[serde(default)]
    error: Option<String>,
}

/// The longest failure reason kept, whatever the SDK sent.
const ERROR_CHARS: usize = 200;

pub(super) fn observe(
    activity: &mut Vec<ExecutionActivity>,
    truncated: &mut bool,
    value: serde_json::Value,
) {
    if value == serde_json::json!({"truncated": true}) {
        *truncated = true;
        return;
    }
    let Ok(event) = serde_json::from_value::<Activity>(value) else {
        return;
    };
    let Some(label) = operations()
        .get(&format!("{}.{}", event.service, event.operation))
        .map(|operation| &operation.label)
    else {
        return;
    };
    let status = match event.status.as_str() {
        "started" => RecordedCallStatus::Running,
        "completed" => RecordedCallStatus::Completed,
        "failed" => RecordedCallStatus::Failed,
        _ => return,
    };
    if let Some(existing) = activity.iter_mut().find(|item| item.id == event.id) {
        if existing.label == *label && existing.status == RecordedCallStatus::Running {
            existing.status = status;
            if status == RecordedCallStatus::Failed {
                existing.error = event
                    .error
                    .map(|error| error.chars().take(ERROR_CHARS).collect());
            }
        }
    } else if status == RecordedCallStatus::Running {
        if activity.len() < 128 {
            activity.push(ExecutionActivity {
                id: event.id,
                label: label.clone(),
                status,
                error: None,
            });
        } else {
            *truncated = true;
        }
    }
}

pub(super) fn finish(activity: &mut [ExecutionActivity]) {
    for activity in activity {
        if activity.status == RecordedCallStatus::Running {
            activity.status = RecordedCallStatus::Unknown;
        }
    }
}

/// Most failed call labels a caught-failures note names.
const NAMED_FAILURES: usize = 5;

/// Most distinct failure reasons a caught-failures note quotes.
const QUOTED_REASONS: usize = 3;

/// For a program that succeeded although SDK calls inside it failed, the note
/// the model reads with its result: how many failed, which, and that the
/// result may count or omit what they never read. `None` for any other run.
pub(super) fn caught_failures(
    status: ExecutionStatus,
    activity: &[ExecutionActivity],
) -> Option<String> {
    if status != ExecutionStatus::Succeeded {
        return None;
    }
    let failed: Vec<&ExecutionActivity> = activity
        .iter()
        .filter(|item| item.status == RecordedCallStatus::Failed)
        .collect();
    if failed.is_empty() {
        return None;
    }
    let mut labels: Vec<&str> = Vec::new();
    let mut reasons: Vec<&str> = Vec::new();
    for item in &failed {
        if !labels.contains(&item.label.as_str()) && labels.len() < NAMED_FAILURES {
            labels.push(&item.label);
        }
        if let Some(reason) = item.error.as_deref()
            && !reasons.contains(&reason)
            && reasons.len() < QUOTED_REASONS
        {
            reasons.push(reason);
        }
    }
    let calls = if failed.len() == 1 { "call" } else { "calls" };
    let why = match reasons.as_slice() {
        [] => " To see why, run it again without catching the error.".to_owned(),
        reasons => format!(
            " The server said: {}. Fix the program and run it again.",
            reasons
                .iter()
                .map(|reason| format!("\"{reason}\""))
                .collect::<Vec<_>>()
                .join("; ")
        ),
    };
    Some(format!(
        "NOT A COMPLETE ANSWER: {} SDK {calls} failed inside this program ({}), and it \
         went on and succeeded, so any count, total or empty list in its result may stand \
         for a call that failed. Never report those as 0 or empty.{why}",
        failed.len(),
        labels.join(", ")
    ))
}

#[cfg(test)]
mod test;
