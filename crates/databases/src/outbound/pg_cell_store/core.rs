//! Storage entry points for consumers with their own entity and authorization.

use super::*;
use crate::domain::models::DatabaseId;
use crate::domain::ports::DatabaseStorage;

impl<Properties> DatabaseStorage for PgCellStore<Properties>
where
    Properties: PropertiesRepo<Err = anyhow::Error>
        + DatabaseCellWriter<Transaction = Transaction<'static, Postgres>>
        + DatabaseOptionWriter
        + DatabaseDefinitionWriter<Transaction = Transaction<'static, Postgres>>
        + Send
        + Sync
        + 'static,
{
    type Error = PgCellStoreError;

    #[tracing::instrument(err, skip(self))]
    async fn create_storage(&self) -> Result<DatabaseId, Self::Error> {
        let id = DatabaseId::new();
        sqlx::query!("INSERT INTO databases (id) VALUES ($1)", id.into_uuid())
            .execute(&self.pool)
            .await?;
        Ok(id)
    }

    async fn storage_row_page(
        &self,
        table: TableId,
        after: Option<RowId>,
        limit: i64,
    ) -> Result<Vec<crate::domain::models::RowRef>, Self::Error> {
        let rows = sqlx::query!(
            "SELECT id, position FROM database_rows WHERE table_id = $1 AND ($2::uuid IS NULL OR id > $2) ORDER BY id LIMIT $3",
            table.into_uuid(), after.map(RowId::into_uuid), limit,
        ).fetch_all(&self.pool).await?;
        rows.into_iter()
            .map(|row| {
                Ok(crate::domain::models::RowRef {
                    id: RowId::from_uuid(row.id),
                    position: row.position.parse().map_err(PgDatabasesRepoError::from)?,
                })
            })
            .collect()
    }

    #[tracing::instrument(err, skip(self, rows), fields(rows = rows.len()))]
    async fn row_times(
        &self,
        table: TableId,
        rows: &[RowId],
        column: Option<crate::domain::models::ColumnId>,
    ) -> Result<
        std::collections::HashMap<RowId, crate::domain::models::RowTimes>,
        Self::Error,
    > {
        use sqlx::Row as _;
        let ids: Vec<uuid::Uuid> = rows.iter().map(|row| row.into_uuid()).collect();
        // Runtime-checked: one read over the journal's row index.
        let found = sqlx::query(
            "SELECT r.id, r.created_at, \
                (SELECT max(c.at) FROM database_change_rows cr \
                   JOIN database_changes c ON c.id = cr.change_id \
                  WHERE cr.row_id = r.id) AS updated_at, \
                (SELECT max(c.at) FROM database_change_rows cr \
                   JOIN database_changes c ON c.id = cr.change_id \
                  WHERE cr.row_id = r.id \
                    AND (cr.kind = 'insert' OR $3::uuid = ANY(cr.columns))) AS column_at \
             FROM database_rows r WHERE r.table_id = $1 AND r.id = ANY($2)",
        )
        .bind(table.into_uuid())
        .bind(&ids)
        .bind(column.map(|column| column.into_uuid()))
        .fetch_all(&self.pool)
        .await?;
        found
            .into_iter()
            .map(|row| -> Result<_, PgCellStoreError> {
                let created_at: chrono::DateTime<chrono::Utc> = row.try_get("created_at")?;
                let updated_at: Option<chrono::DateTime<chrono::Utc>> =
                    row.try_get("updated_at")?;
                let column_at: Option<chrono::DateTime<chrono::Utc>> = row.try_get("column_at")?;
                Ok((
                    RowId::from_uuid(row.try_get("id")?),
                    crate::domain::models::RowTimes {
                        created_at,
                        updated_at: updated_at.map_or(created_at, |at| at.max(created_at)),
                        column_changed_at: column_at.map_or(created_at, |at| at.max(created_at)),
                    },
                ))
            })
            .collect()
    }

    #[tracing::instrument(err, skip(self))]
    async fn delete_storage(&self, id: DatabaseId) -> Result<(), Self::Error> {
        let mut transaction = self.pool.begin().await?;
        schema::lock_database(&mut transaction, id, true).await?;
        journal::purge(&mut *transaction, id).await?;
        sqlx::query!("DELETE FROM databases WHERE id = $1", id.into_uuid())
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await?;
        Ok(())
    }

    #[tracing::instrument(err, skip(self, writes), fields(writes = writes.writes.len()))]
    async fn apply_storage_writes(&self, writes: &Writes) -> Result<WritesOutcome, Self::Error> {
        self.apply_in(self.pool.begin().await?, writes).await
    }
}
