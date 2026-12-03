//! The decision model: what to do with each object in scope, decided in
//! batches so a large workspace costs a handful of calls.

use std::collections::HashMap;

use agent::Message;
use agent::structured_output::{DynamicSchema, dynamic_structured_completion};
use futures::future::BoxFuture;
use futures::{FutureExt, Stream, StreamExt, stream};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::domain::models::{
    ImportKind, ImportSource, NotionDecision, NotionSharing, NotionTaskFields,
};

#[cfg(test)]
mod test;

/// Objects per decision-model call.
pub(in crate::domain::service) const TRIAGE_BATCH: usize = 40;
/// Decision-model calls in flight at once.
pub(in crate::domain::service) const TRIAGE_CONCURRENCY: usize = 4;

/// One object, as the decision model sees it.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::domain::service) struct TriageItem {
    /// The object's Notion id; the model answers by it.
    pub key: String,
    /// `page` or `data_source`.
    pub kind: ImportKind,
    /// The title.
    pub title: String,
    /// Titles of the pages above it, outermost first.
    pub path: Vec<String>,
    /// How many planned objects sit directly under it.
    pub children: usize,
    /// For a data source: its columns and rows.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub table: Option<TriageTable>,
}

/// What the decision model sees of a data source.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::domain::service) struct TriageTable {
    /// Column names with their Notion types, such as `Status (status)`.
    pub columns: Vec<String>,
    /// Rows counted.
    pub rows: usize,
    /// The first few row titles.
    pub sample_titles: Vec<String>,
}

/// The decision model's answer for one object.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::domain::service) struct Verdict {
    /// The object's key, echoed back.
    pub key: String,
    /// What to do with it.
    pub decision: NotionDecision,
    /// Why, in a short sentence.
    #[serde(default)]
    pub reason: Option<String>,
    /// For a task list: which columns hold the task fields.
    #[serde(default)]
    pub task_fields: Option<NotionTaskFields>,
    /// Whether to share it with the user's team; asked only when the user
    /// left sharing to the model.
    #[serde(default)]
    pub shared: Option<bool>,
    /// Why, in a short sentence.
    #[serde(default)]
    pub shared_reason: Option<String>,
}

#[derive(Debug, Deserialize)]
struct TriageOutput {
    verdicts: Vec<Verdict>,
}

pub(in crate::domain::service) const TRIAGE_SYSTEM: &str = include_str!("triage_system.md");
/// Added to [`TRIAGE_SYSTEM`] when the model also decides sharing.
pub(in crate::domain::service) const TRIAGE_SHARING: &str = include_str!("triage_sharing.md");

/// The system prompt: sharing is the model's to decide only when the user
/// left it to the model.
pub(in crate::domain::service) fn triage_system(sharing: NotionSharing) -> String {
    match sharing {
        NotionSharing::Ai => format!("{TRIAGE_SYSTEM}\n{TRIAGE_SHARING}"),
        NotionSharing::Team | NotionSharing::Personal => TRIAGE_SYSTEM.to_string(),
    }
}

/// The schema every decision-model answer is validated against; with
/// sharing left to the model, every verdict also says whether to share.
pub(in crate::domain::service) fn triage_schema(sharing: NotionSharing) -> DynamicSchema {
    let mut schema = verdicts_schema();
    if sharing == NotionSharing::Ai {
        let verdict = &mut schema["properties"]["verdicts"]["items"];
        verdict["required"] = json!(["key", "decision", "shared", "sharedReason"]);
        verdict["properties"]["shared"] = json!({ "type": "boolean" });
        verdict["properties"]["sharedReason"] = json!({ "type": "string", "maxLength": 200 });
    }
    DynamicSchema {
        name: "NotionImportVerdicts".to_string(),
        description: Some("What to do with each Notion object in an import.".to_string()),
        schema,
    }
}

fn verdicts_schema() -> serde_json::Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["verdicts"],
        "properties": {
            "verdicts": {
                "type": "array",
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["key", "decision"],
                    "properties": {
                        "key": { "type": "string" },
                        "decision": { "type": "string", "enum": ["copy", "tasks", "skip", "hand"] },
                        "reason": { "type": "string", "maxLength": 200 },
                        "taskFields": {
                            "type": "object",
                            "additionalProperties": false,
                            "properties": {
                                "status": { "type": "string" },
                                "priority": { "type": "string" },
                                "due": { "type": "string" },
                                "assignee": { "type": "string" }
                            }
                        }
                    }
                }
            }
        }
    })
}

/// The verdict an object gets when the decision model gave none: bring it
/// over as it is, which loses nothing.
pub(in crate::domain::service) fn default_verdict(item: &TriageItem, reason: &str) -> Verdict {
    Verdict {
        key: item.key.clone(),
        decision: NotionDecision::Copy,
        reason: Some(reason.to_string()),
        task_fields: None,
        shared: None,
        shared_reason: None,
    }
}

/// The model that decides what to do with each object of a reviewed plan.
/// A port, so tests can prove a path never asks a model anything. Object
/// safe (boxed future) because the service holds it as `Arc<dyn _>`.
pub(in crate::domain::service) trait DecisionModel: Send + Sync {
    /// Decide one batch of objects.
    fn decide_batch<'a>(
        &'a self,
        batch: &'a [TriageItem],
        source: ImportSource,
        sharing: NotionSharing,
        usage: ai_usage::UsageContext,
    ) -> BoxFuture<'a, anyhow::Result<Vec<Verdict>>>;
}

/// The production decision model: a structured completion, metered.
pub(in crate::domain::service) struct ModelTriage {
    /// Where the completion's usage is recorded.
    pub recorder: std::sync::Arc<dyn ai_usage::UsageRecorder>,
    /// The model asked.
    pub model: agent::PredefinedModel,
    /// Prepaid funding: each batch is one funded run charged to the person
    /// importing (`AiFeature::Import`). Without it a prepaid transport
    /// refuses the call.
    pub funding: Option<std::sync::Arc<dyn agent::FundedRuns>>,
}

/// Triage stopped because the person's credit refused the decision model.
/// The import stops with this plain reason rather than copying everything
/// as it is: the person asked for a reviewed import, and a retry would be
/// refused the same.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub(in crate::domain::service) enum TriageRefused {
    /// Not enough prepaid credit (or allowance) for the decisions.
    #[error("There isn't enough credit left to plan this import. Add credits, then start it again.")]
    NoCredit,
    /// The workspace's monthly spending limit has no room for them.
    #[error(
        "This workspace has reached its monthly spending limit, so this import couldn't be planned. An owner can raise it at https://account.amalgament.com/billing."
    )]
    SpendLimitReached,
}

impl TriageRefused {
    /// The refusal `error` (a failed admission or model call) is, if it is
    /// one for want of credit.
    fn of(error: &anyhow::Error) -> Option<Self> {
        if let Some(admission) = error.downcast_ref::<ai_billing::AiAdmissionError>() {
            return admission.wants_payment().then_some(Self::NoCredit);
        }
        match agent::turn_failure_hint(&format!("{error:#}")) {
            Some(agent::TurnFailureHint::NoCredit) => Some(Self::NoCredit),
            Some(agent::TurnFailureHint::LimitReached) => Some(Self::SpendLimitReached),
            _ => None,
        }
    }
}

impl DecisionModel for ModelTriage {
    fn decide_batch<'a>(
        &'a self,
        batch: &'a [TriageItem],
        source: ImportSource,
        sharing: NotionSharing,
        usage: ai_usage::UsageContext,
    ) -> BoxFuture<'a, anyhow::Result<Vec<Verdict>>> {
        let decided = decide_batch(
            batch,
            source,
            sharing,
            self.recorder.as_ref(),
            usage.clone(),
            self.model,
        );
        agent::run_funded(self.funding.as_ref(), usage, decided).boxed()
    }
}

/// Decide every item, `TRIAGE_BATCH` at a time, yielding each batch's
/// verdicts as it is answered so planning can stage them straight away. A
/// batch the model fails on (or answers badly) falls back to
/// [`default_verdict`] for its items, so planning never fails because the
/// model did. A batch refused for want of credit yields [`TriageRefused`]
/// instead, and the caller stops the plan.
pub(in crate::domain::service) fn decide<'a, Admit, AdmitFuture>(
    items: &'a [TriageItem],
    source: ImportSource,
    sharing: NotionSharing,
    admit: Admit,
    model: &'a dyn DecisionModel,
    usage: ai_usage::UsageContext,
) -> impl Stream<Item = Result<HashMap<String, Verdict>, TriageRefused>> + Send + 'a
where
    Admit: Fn() -> AdmitFuture + Send + Sync + 'a,
    AdmitFuture: Future<Output = anyhow::Result<()>> + Send + 'a,
{
    stream::iter(items.chunks(TRIAGE_BATCH))
        .map(move |batch| {
            let admitted = admit();
            let usage = usage.clone();
            async move {
                let outcome = match admitted.await {
                    Ok(()) => model.decide_batch(batch, source, sharing, usage).await,
                    Err(error) => Err(error),
                };
                match outcome {
                    Ok(verdicts) => Ok(fill_missing(batch, verdicts)),
                    Err(error) => {
                        if let Some(refused) = TriageRefused::of(&error) {
                            tracing::info!(?refused, items = batch.len(), "notion triage refused for want of credit; stopping the plan");
                            return Err(refused);
                        }
                        tracing::warn!(error = ?error, items = batch.len(), "notion triage batch failed; copying its objects as they are");
                        Ok(batch
                            .iter()
                            .map(|item| {
                                (item.key.clone(), default_verdict(item, "Planned without the decision model"))
                            })
                            .collect())
                    }
                }
            }
            .boxed()
        })
        .buffer_unordered(TRIAGE_CONCURRENCY)
}

/// Every item's verdict when the owner asked for everything: copy it as it
/// is. No model is asked, so a one-click import costs nothing and maps each
/// object one to one.
pub(in crate::domain::service) fn copy_everything(
    items: &[TriageItem],
) -> HashMap<String, Verdict> {
    items
        .iter()
        .map(|item| {
            (
                item.key.clone(),
                default_verdict(item, "Imported everything"),
            )
        })
        .collect()
}

async fn decide_batch(
    batch: &[TriageItem],
    source: ImportSource,
    sharing: NotionSharing,
    recorder: &dyn ai_usage::UsageRecorder,
    usage: ai_usage::UsageContext,
    model: agent::PredefinedModel,
) -> anyhow::Result<Vec<Verdict>> {
    let prompt = format!(
        "Decide what to do with each of these {} workspace objects.\n\n```json\n{}\n```",
        batch.len(),
        serde_json::to_string_pretty(batch)?
    );
    let value = dynamic_structured_completion(
        model,
        &if source == ImportSource::Notion {
            triage_system(sharing)
        } else {
            format!(
                "{}\n{}",
                include_str!("triage_tracker.md"),
                if sharing == NotionSharing::Ai {
                    TRIAGE_SHARING
                } else {
                    ""
                }
            )
        },
        vec![Message::user(prompt)],
        triage_schema(sharing),
        recorder,
        usage,
    )
    .await?;
    let output: TriageOutput = serde_json::from_value(value)
        .map_err(|error| anyhow::anyhow!("notion triage returned malformed output: {error}"))?;
    Ok(output.verdicts)
}

/// Keep verdicts for keys in the batch, apply rules the model cannot
/// override, and give anything the model skipped the default.
pub(in crate::domain::service) fn fill_missing(
    batch: &[TriageItem],
    verdicts: Vec<Verdict>,
) -> HashMap<String, Verdict> {
    let mut by_key: HashMap<String, Verdict> = verdicts
        .into_iter()
        .filter(|verdict| batch.iter().any(|item| item.key == verdict.key))
        .map(|verdict| (verdict.key.clone(), verdict))
        .collect();
    for item in batch {
        let verdict = by_key
            .entry(item.key.clone())
            .or_insert_with(|| default_verdict(item, "The decision model gave no answer"));
        // Only a data source can become tasks.
        if verdict.decision == NotionDecision::Tasks && item.table.is_none() {
            verdict.decision = NotionDecision::Copy;
            verdict.task_fields = None;
        }
        if verdict.decision != NotionDecision::Tasks {
            verdict.task_fields = None;
        }
    }
    by_key
}
