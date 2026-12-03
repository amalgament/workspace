//! Replacing a team's deal stages by name, for agents, without leaving any
//! record on a stage that goes away.

use std::collections::HashMap;

use entity_access::domain::models::MemberTeamRole;
use system_properties::{StageOption, SystemPropertyKey};
use uuid::Uuid;

use super::{CrmStageService, StageDefinitionStore, StageInput, TeamStageSet};
use crate::domain::{auth::CrmTeamReceipt, model::CrmError};

/// The system stages a team starts on, before it customizes its own.
const DEFAULT_STAGES: [StageOption; 7] = [
    StageOption::Lead,
    StageOption::Qualified,
    StageOption::Demo,
    StageOption::Trial,
    StageOption::Negotiation,
    StageOption::Customer,
    StageOption::Churned,
];

/// How many of a team's records sit on each stage.
pub trait StageUsage: Send + Sync + 'static {
    /// For each of `stage_ids` (options of `definition_id`) with any of the
    /// team's records on it, that stage and its record count.
    fn records_at_stages(
        &self,
        team_id: &Uuid,
        definition_id: &Uuid,
        stage_ids: &[Uuid],
    ) -> impl Future<Output = Result<HashMap<Uuid, u64>, CrmError>> + Send;
}

/// Replace a team's stage set by name.
pub trait CrmStageLabelService: Send + Sync + 'static {
    /// Replace the team's stages with `labels`, first to last. A label
    /// matching a current stage (case and surrounding space aside) keeps that
    /// stage, so records at it stay there; the rest are added. A current
    /// stage left out is removed, but only when no record sits on it: if any
    /// does, nothing changes and the error names those stages and counts.
    /// Gated like [`CrmStageService::replace_stages`].
    fn replace_stage_labels(
        &self,
        access: &CrmTeamReceipt<MemberTeamRole>,
        labels: Vec<String>,
    ) -> impl Future<Output = Result<TeamStageSet, CrmError>> + Send;
}

/// [`CrmStageLabelService`] over the stage service, the team's stage
/// definition, and stage usage.
pub struct CrmStageLabelServiceImpl<St, SD, U> {
    stages: St,
    definitions: SD,
    usage: U,
}

impl<St, SD, U> CrmStageLabelServiceImpl<St, SD, U> {
    /// Create the service.
    pub fn new(stages: St, definitions: SD, usage: U) -> Self {
        Self {
            stages,
            definitions,
            usage,
        }
    }
}

fn label_key(label: &str) -> String {
    label.trim().to_lowercase()
}

fn records_word(count: u64) -> &'static str {
    if count == 1 { "record" } else { "records" }
}

impl<St, SD, U> CrmStageLabelService for CrmStageLabelServiceImpl<St, SD, U>
where
    St: CrmStageService,
    SD: StageDefinitionStore,
    U: StageUsage,
{
    #[tracing::instrument(skip(self, access, labels), err)]
    async fn replace_stage_labels(
        &self,
        access: &CrmTeamReceipt<MemberTeamRole>,
        labels: Vec<String>,
    ) -> Result<TeamStageSet, CrmError> {
        let kept: std::collections::HashSet<String> =
            labels.iter().map(|label| label_key(label)).collect();

        // The stages in use now: the team's own set, or the system stages it
        // has not customized yet. Each is (id, label).
        let current = self.definitions.get_team_stage_set(access).await?;
        let (definition_id, in_use): (Uuid, Vec<(Uuid, String)>) = match &current {
            Some(set) => (
                set.definition_id,
                set.stages
                    .iter()
                    .map(|stage| (stage.id, stage.label.clone()))
                    .collect(),
            ),
            None => (
                SystemPropertyKey::STAGE_UUID,
                DEFAULT_STAGES
                    .iter()
                    .map(|stage| (stage.uuid(), stage.display_value().to_string()))
                    .collect(),
            ),
        };

        let removed: Vec<&(Uuid, String)> = in_use
            .iter()
            .filter(|(_, label)| !kept.contains(&label_key(label)))
            .collect();
        if !removed.is_empty() {
            let ids: Vec<Uuid> = removed.iter().map(|(id, _)| *id).collect();
            let counts = self
                .usage
                .records_at_stages(&access.team_id(), &definition_id, &ids)
                .await?;
            let occupied: Vec<String> = removed
                .iter()
                .filter_map(|(id, label)| {
                    counts
                        .get(id)
                        .filter(|count| **count > 0)
                        .map(|count| format!("{label} ({count} {})", records_word(*count)))
                })
                .collect();
            if !occupied.is_empty() {
                return Err(CrmError::InvalidRequest(format!(
                    "Nothing was changed: records still sit on stages this would remove: {}. Move those records to another stage first, or keep these stages in the list.",
                    occupied.join(", ")
                )));
            }
        }

        let current_ids: HashMap<String, Uuid> = current
            .map(|set| {
                set.stages
                    .into_iter()
                    .map(|stage| (label_key(&stage.label), stage.id))
                    .collect()
            })
            .unwrap_or_default();
        let stages = labels
            .into_iter()
            .map(|label| StageInput {
                id: current_ids.get(&label_key(&label)).copied(),
                label,
            })
            .collect();
        self.stages.replace_stages(access, stages).await
    }
}
