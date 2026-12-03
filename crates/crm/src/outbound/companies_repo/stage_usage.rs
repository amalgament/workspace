//! [`StageUsage`] over MacroDB: how many of a team's companies sit on each
//! stage.

use std::collections::HashMap;

use uuid::Uuid;

use super::CompaniesRepositoryImpl;
use crate::domain::{model::CrmError, stages::labels::StageUsage};

impl StageUsage for CompaniesRepositoryImpl {
    #[tracing::instrument(skip(self, stage_ids), fields(stages = stage_ids.len()), err)]
    async fn records_at_stages(
        &self,
        team_id: &Uuid,
        definition_id: &Uuid,
        stage_ids: &[Uuid],
    ) -> Result<HashMap<Uuid, u64>, CrmError> {
        let stage_ids: Vec<String> = stage_ids.iter().map(Uuid::to_string).collect();
        let rows = sqlx::query!(
            r#"SELECT stage.id AS "stage_id!", count(*) AS "records!"
               FROM entity_properties ep
               JOIN crm_companies c ON c.id::text = ep.entity_id AND c.team_id = $1
               CROSS JOIN LATERAL jsonb_array_elements_text(ep.values -> 'value') AS stage(id)
               WHERE ep.entity_type = 'COMPANY'
                 AND ep.property_definition_id = $2
                 AND ep.values ->> 'type' = 'SelectOption'
                 AND stage.id = ANY($3)
               GROUP BY stage.id"#,
            team_id,
            definition_id,
            &stage_ids,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(anyhow::Error::from)?;

        rows.into_iter()
            .map(|row| {
                let stage_id = Uuid::parse_str(&row.stage_id).map_err(anyhow::Error::from)?;
                let records = u64::try_from(row.records).map_err(anyhow::Error::from)?;
                Ok((stage_id, records))
            })
            .collect()
    }
}
