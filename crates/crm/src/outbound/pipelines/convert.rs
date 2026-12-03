//! Converting a company pipeline to one that tracks contacts.

use crate::domain::pipelines::{ContactConversionOutcome, Pipeline};
use models_databases::{RowId, TableVersion};
use models_properties::EntityType as PropertyEntityType;
use models_properties::service::property_value::PropertyValue;
use models_properties::shared::EntityReference;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use super::PipelineRepoError;

/// The primary column's name a company pipeline is created with.
const COMPANY_COLUMN: &str = "Company";
/// The name a converted pipeline's primary column takes, when it still had
/// the default name.
const CONTACT_COLUMN: &str = "Contact";

/// Run the conversion in `tx`, which holds the pipeline's write guard, and
/// commit it. Returns `Moved`, rolling back, when the pipeline no longer
/// tracks companies, its table moved past `read_version`, or an entry is not
/// one of its rows.
pub(super) async fn convert_to_contacts(
    mut tx: Transaction<'static, Postgres>,
    pipeline: &Pipeline,
    read_version: TableVersion,
    entries: &[(RowId, Uuid)],
) -> Result<ContactConversionOutcome, PipelineRepoError> {
    let Some(current) = sqlx::query!(
        r#"SELECT record_type, table_id, database_id, primary_column_id
           FROM crm_pipeline_entities WHERE id = $1"#,
        pipeline.id
    )
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Ok(ContactConversionOutcome::Moved);
    };
    if current.record_type.as_deref() != Some("company") {
        return Ok(ContactConversionOutcome::Moved);
    }
    // Parent before table, as the cell store locks them.
    let live = sqlx::query_scalar!(
        "SELECT id FROM databases WHERE id = $1 FOR SHARE",
        current.database_id
    )
    .fetch_optional(&mut *tx)
    .await?;
    let version = sqlx::query_scalar!(
        "SELECT version FROM database_tables WHERE id = $1 FOR UPDATE",
        current.table_id
    )
    .fetch_optional(&mut *tx)
    .await?;
    if live.is_none() || version != Some(read_version.0) {
        return Ok(ContactConversionOutcome::Moved);
    }
    // The primary column's definition is the pipeline database's own, so
    // retyping it changes no other column.
    let Some(definition) = sqlx::query_scalar!(
        r#"SELECT p.id FROM database_columns c
           JOIN property_definitions p ON p.id = c.property_definition_id
           WHERE c.id = $1 AND c.table_id = $2 AND p.database_id = $3
             AND p.data_type = 'ENTITY' AND p.specific_entity_type = 'COMPANY'"#,
        current.primary_column_id,
        current.table_id,
        current.database_id
    )
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Ok(ContactConversionOutcome::Moved);
    };

    // The change_type protection refuses the retype; lift it for this one
    // statement and put it back in the same transaction.
    let protected = sqlx::query_scalar!(
        r#"DELETE FROM database_column_protections
           WHERE column_id = $1 AND capability = 'change_type'
           RETURNING column_id"#,
        current.primary_column_id
    )
    .fetch_optional(&mut *tx)
    .await?
    .is_some();
    sqlx::query!(
        "UPDATE property_definitions SET specific_entity_type = 'CONTACT', updated_at = now() WHERE id = $1",
        definition
    )
    .execute(&mut *tx)
    .await?;
    if protected {
        sqlx::query!(
            "INSERT INTO database_column_protections (column_id, capability) VALUES ($1, 'change_type')",
            current.primary_column_id
        )
        .execute(&mut *tx)
        .await?;
    }
    sqlx::query!(
        "UPDATE property_definitions SET display_name = $2, updated_at = now() WHERE id = $1 AND display_name = $3",
        definition,
        CONTACT_COLUMN,
        COMPANY_COLUMN
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!(
        "UPDATE database_columns SET display_name = $2 WHERE id = $1 AND display_name = $3",
        current.primary_column_id,
        CONTACT_COLUMN,
        COMPANY_COLUMN
    )
    .execute(&mut *tx)
    .await?;

    let rows: Vec<Uuid> = entries.iter().map(|(row, _)| row.into_uuid()).collect();
    let values = entries
        .iter()
        .map(|(_, contact)| {
            serde_json::to_value(PropertyValue::EntityRef(vec![EntityReference::new(
                contact.to_string(),
                PropertyEntityType::Contact,
            )]))
        })
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| PipelineRepoError::Sqlx(sqlx::Error::Encode(error.into())))?;
    // Only this table's rows' primary cells: an entry of another table, or a
    // cell of another column, is never rewritten.
    let rewritten = sqlx::query_scalar!(
        r#"WITH entry AS (
               SELECT r.id::text AS row_id, entry.value
               FROM UNNEST($1::uuid[], $2::jsonb[]) AS entry(row_id, value)
               JOIN database_rows r ON r.id = entry.row_id AND r.table_id = $3
           )
           UPDATE entity_properties ep
           SET values = entry.value, updated_at = now()
           FROM entry
           WHERE ep.entity_type = 'DATABASE_ROW'
             AND ep.entity_id = entry.row_id
             AND ep.property_definition_id = $4
           RETURNING ep.entity_id"#,
        &rows,
        &values,
        current.table_id,
        definition
    )
    .fetch_all(&mut *tx)
    .await?;
    if rewritten.len() != entries.len() {
        return Ok(ContactConversionOutcome::Moved);
    }
    sqlx::query!(
        "UPDATE crm_pipeline_entities SET record_type = 'contact', updated_at = now() WHERE id = $1",
        pipeline.id
    )
    .execute(&mut *tx)
    .await?;
    // No journal entry: a reader that saw an earlier version finds a gap in
    // the journal and reads the table whole, which it must, since the
    // column's type changed under it.
    let version = sqlx::query_scalar!(
        "UPDATE database_tables SET version = version + 1 WHERE id = $1 RETURNING version",
        current.table_id
    )
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(ContactConversionOutcome::Converted(TableVersion(version)))
}
