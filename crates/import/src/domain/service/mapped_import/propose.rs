//! The one model step of a mapped import: given a sample of each listing's
//! records and the native types, propose a mapping. It runs once per
//! proposal, inside a funded run, after admission; without credits or
//! prepaid funding it is refused before any model is called.

use std::collections::BTreeMap;
use std::sync::Arc;

use agent::structured_output::{DynamicSchema, dynamic_structured_completion};
use agent::{Message, PredefinedModel};
use macro_user_id::user_id::MacroUserIdStr;
use serde_json::{Value, json};
use uuid::Uuid;

use super::schema::describe_native_types;
use crate::domain::ports::mapped::{MappingModel, MappingModelError};

#[cfg(test)]
mod test;

/// The model asked for mappings.
pub const MAPPING_MODEL: PredefinedModel = PredefinedModel::Fast;

/// The longest text kept from one sampled value in the prompt.
const MAX_SAMPLE_TEXT: usize = 200;

/// The most sampled records per listing shown to the model.
const PROMPT_RECORDS: usize = 5;

/// The most keys of one object shown to the model.
const MAX_SAMPLE_KEYS: usize = 50;

/// How deep sampled values are shown; deeper ones are elided.
const MAX_SAMPLE_DEPTH: usize = 4;

/// What stands in for a value cut from the prompt.
const ELIDED: &str = "…";

/// The job name funded mapping runs are keyed by.
const JOB: &str = "import-mapping";

/// What the model is told it does.
pub fn system_prompt() -> String {
    format!(
        "You map records from a connected app into a workspace's native types, once, before a deterministic copier copies every record. You see a few sampled records from each of the app's listings. For each listing worth importing, choose the native type its records become, the field that identifies each record (`key`, a path such as `id`), and which source fields fill which native fields, with their types. Paths are dot separated (`properties.email`, `owners.0.name`). Use only paths that appear in the samples. Link a record to its parent in another listing with `parent` (the path holding the parent's key, and the parent listing's tool) only for a contact or deal under a company, or a task under a project. Leave out listings that are duplicates, metadata or empty. Prefer CRM types for customers, task and project for work items, document for long text, calendar_event for meetings, file for files, and table for anything else.\n\nNative types:\n{}",
        describe_native_types()
    )
}

/// A sampled value cut down for the prompt: long text shortened, lists to
/// five items, objects to [`MAX_SAMPLE_KEYS`] keys, and anything deeper than
/// [`MAX_SAMPLE_DEPTH`] elided, so one wide or deep record cannot blow up the
/// model call's size (and its hold).
pub(super) fn shorten(value: &Value) -> Value {
    shorten_at(value, 0)
}

fn shorten_at(value: &Value, depth: usize) -> Value {
    match value {
        Value::String(text) if text.chars().count() > MAX_SAMPLE_TEXT => {
            Value::String(text.chars().take(MAX_SAMPLE_TEXT).collect::<String>() + ELIDED)
        }
        Value::Array(_) | Value::Object(_) if depth >= MAX_SAMPLE_DEPTH => {
            Value::String(ELIDED.to_owned())
        }
        Value::Array(items) => Value::Array(
            items
                .iter()
                .take(5)
                .map(|item| shorten_at(item, depth + 1))
                .collect(),
        ),
        Value::Object(object) => Value::Object(
            object
                .iter()
                .take(MAX_SAMPLE_KEYS)
                .map(|(key, value)| (key.clone(), shorten_at(value, depth + 1)))
                .collect(),
        ),
        other => other.clone(),
    }
}

/// The prompt: each listing's tool, description and a few shortened records.
pub fn prompt(app: &str, samples: &BTreeMap<String, (String, Vec<Value>)>) -> String {
    let listings: Vec<Value> = samples
        .iter()
        .map(|(tool, (description, records))| {
            json!({
                "tool": tool,
                "description": description.chars().take(300).collect::<String>(),
                "sampledRecords": records.len(),
                "records": records.iter().take(PROMPT_RECORDS).map(shorten).collect::<Vec<_>>(),
            })
        })
        .collect();
    format!(
        "Map these {} listings from {app}.\n\n```json\n{}\n```",
        listings.len(),
        serde_json::to_string_pretty(&listings).unwrap_or_default()
    )
}

/// The answer's schema, with `tool` limited to the listings that were read.
pub fn answer_schema(tools: &[String]) -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["resources"],
        "properties": {
            "resources": {
                "type": "array",
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["tool", "label", "target", "key", "fields"],
                    "properties": {
                        "tool": { "type": "string", "enum": tools },
                        "label": { "type": "string", "maxLength": 100 },
                        "target": {
                            "type": "string",
                            "enum": ["company", "contact", "deal", "task", "project", "document", "calendar_event", "file", "table"]
                        },
                        "key": { "type": "string" },
                        "tableName": { "type": "string", "maxLength": 100 },
                        "parent": {
                            "type": "object",
                            "additionalProperties": false,
                            "required": ["field", "tool"],
                            "properties": {
                                "field": { "type": "string" },
                                "tool": { "type": "string", "enum": tools }
                            }
                        },
                        "fields": {
                            "type": "array",
                            "items": {
                                "type": "object",
                                "additionalProperties": false,
                                "required": ["source", "target", "type"],
                                "properties": {
                                    "source": { "type": "string" },
                                    "target": { "type": "string" },
                                    "type": {
                                        "type": "string",
                                        "enum": ["text", "markdown", "number", "date", "boolean", "url", "email"]
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    })
}

/// The structured completion a mapping is asked of, so tests can see
/// whether a model was called.
#[async_trait::async_trait]
pub trait Completion: Send + Sync + 'static {
    /// Ask the model, returning its validated JSON.
    async fn complete(
        &self,
        user: &MacroUserIdStr<'static>,
        system: &str,
        prompt: &str,
        schema: Value,
        usage: ai_usage::UsageContext,
    ) -> anyhow::Result<Value>;
}

/// The production completion: one metered structured completion.
pub struct AgentCompletion {
    /// Where the completion's usage is recorded.
    pub recorder: Arc<dyn ai_usage::UsageRecorder>,
}

#[async_trait::async_trait]
impl Completion for AgentCompletion {
    async fn complete(
        &self,
        _user: &MacroUserIdStr<'static>,
        system: &str,
        prompt: &str,
        schema: Value,
        usage: ai_usage::UsageContext,
    ) -> anyhow::Result<Value> {
        dynamic_structured_completion(
            MAPPING_MODEL,
            system,
            vec![Message::user(prompt)],
            DynamicSchema {
                name: "ImportMapping".to_owned(),
                description: Some(
                    "How a connected app's records map into native types.".to_owned(),
                ),
                schema,
            },
            self.recorder.as_ref(),
            usage,
        )
        .await
    }
}

/// Asks for a mapping only after admission, and only inside a funded run.
pub struct FundedMappingModel {
    /// Admission, which refuses an organization without credits.
    pub admission: Arc<dyn ai_billing::AiAdmissionService>,
    /// Where funded runs are opened; without it every proposal is refused.
    pub funding: Option<Arc<dyn agent::FundedRuns>>,
    /// The completion.
    pub completion: Arc<dyn Completion>,
}

#[async_trait::async_trait]
impl MappingModel for FundedMappingModel {
    async fn propose(
        &self,
        user: &MacroUserIdStr<'static>,
        run_id: Uuid,
        system: &str,
        prompt: &str,
        schema: Value,
    ) -> Result<Value, MappingModelError> {
        self.admission
            .admit(user, ai_usage::AiFeature::Import)
            .await
            .map_err(|error| MappingModelError::Refused(error.to_string()))?;
        let Some(funding) = self.funding.as_ref() else {
            return Err(MappingModelError::Refused(
                "prepaid AI funding is not configured here".to_owned(),
            ));
        };
        let usage = ai_usage::UsageContext::new(ai_usage::AiFeature::Import, user.clone());
        let completion = self
            .completion
            .complete(user, system, prompt, schema, usage.clone());
        agent::run_funded_job(Some(funding), usage, JOB, run_id.as_bytes(), completion)
            .await
            .map_err(MappingModelError::Failed)
    }
}
