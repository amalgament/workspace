//! The tasks app actions make, created through the documents crate's
//! backend-owned creation use case, as the viewer (or the AI acting for
//! them), exactly as a task the person makes: assigned to them, not
//! started, numbered and shared in their team.

#[cfg(test)]
mod test;

use documents::domain::create::{
    DocumentCreator, MarkdownSubtype, NewDocumentMetadata, NewMarkdownTextDocument,
};
use documents::domain::models::{
    ASSIGNEES_PROPERTY_ID, NOT_STARTED_STATUS_OPTION_ID, PropertyInput, STATUS_PROPERTY_ID,
};
use documents::domain::ports::create::{DocumentBytesUploadPort, DocumentCreationService};
use documents::domain::ports::markdown::MarkdownInitializationPort;
use documents::domain::ports::mentions::DocumentMentionTrackingPort;
use macro_user_id::user_id::MacroUserIdStr;
use model_owner::CreationPrincipal;
use models_properties::api::requests::SetPropertyValue;
use models_properties::{EntityReference, EntityType};

use crate::domain::models::{AppDataError, NewAppTask};
use crate::domain::ports::AppTasks;

/// The system Due Date property (`system_properties::SystemPropertyKey::DueDate`).
pub const DUE_DATE_PROPERTY_ID: &str = "00000001-0000-0000-0000-000000000004";

/// [`AppTasks`] over a host's document creator. The task is the viewer's,
/// created by the viewer themself or, when [`NewAppTask::acting_bot`] names
/// one, by that agent acting for them.
#[derive(Clone)]
pub struct DocumentAppTasks<Creator> {
    creator: Creator,
}

impl<Creator> DocumentAppTasks<Creator> {
    /// Tasks made through `creator`.
    pub fn new(creator: Creator) -> Self {
        Self { creator }
    }
}

/// The property values a new task starts with: the viewer assigned, not
/// started, and its due day when given.
pub fn task_properties(user: &MacroUserIdStr<'static>, task: &NewAppTask) -> Vec<PropertyInput> {
    let mut properties = vec![
        PropertyInput {
            property_id: ASSIGNEES_PROPERTY_ID.to_owned(),
            value: SetPropertyValue::MultiEntityReference {
                references: vec![EntityReference {
                    entity_id: user.as_ref().to_owned(),
                    entity_type: EntityType::User,
                    specific_message_id: None,
                }],
            },
        },
        PropertyInput {
            property_id: STATUS_PROPERTY_ID.to_owned(),
            value: SetPropertyValue::SelectOption {
                option_id: NOT_STARTED_STATUS_OPTION_ID,
            },
        },
    ];
    if let Some(day) = task.due_date {
        properties.push(PropertyInput {
            property_id: DUE_DATE_PROPERTY_ID.to_owned(),
            value: SetPropertyValue::Date {
                value: day.and_time(chrono::NaiveTime::MIN).and_utc(),
            },
        });
    }
    properties
}

impl<Svc, Init, Upload, Mentions> AppTasks
    for DocumentAppTasks<DocumentCreator<Svc, Init, Upload, Mentions>>
where
    Svc: DocumentCreationService + 'static,
    Init: MarkdownInitializationPort + 'static,
    Upload: DocumentBytesUploadPort + 'static,
    Mentions: DocumentMentionTrackingPort + 'static,
    DocumentCreator<Svc, Init, Upload, Mentions>: Send + Sync,
{
    async fn create_task(
        &self,
        user: &MacroUserIdStr<'static>,
        task: NewAppTask,
    ) -> Result<String, AppDataError> {
        let principal = match task.acting_bot {
            Some(bot) => CreationPrincipal::BotForUser {
                bot,
                user: user.clone(),
            },
            None => CreationPrincipal::User(user.clone()),
        };
        let properties = task_properties(user, &task);
        // Shared with the team, as a task the person makes is, unless the
        // session it runs in may not share.
        let subtype = match MarkdownSubtype::from_task_flag(true, task.team_id) {
            MarkdownSubtype::Task {
                share_with_team,
                team_id,
                ..
            } => MarkdownSubtype::Task {
                property_values: Some(properties),
                share_with_team,
                team_id,
            },
            other => other,
        };
        let created = self
            .creator
            .create_markdown_text(
                &principal,
                NewMarkdownTextDocument {
                    metadata: NewDocumentMetadata::builder(task.title).build(),
                    markdown: task.markdown,
                    subtype,
                },
            )
            .await
            .map_err(|error| AppDataError::Internal(rootcause::Report::new(error).into_dynamic()))?;
        Ok(created.document_id().to_string())
    }
}
