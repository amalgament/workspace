//! Postgres custom connections: `custom_connections` rows, the login only
//! as its sealed bytes.

#[cfg(test)]
mod test;

use std::str::FromStr;

use chrono::{DateTime, Utc};
use sqlx::PgPool;
use uuid::Uuid;

use crate::domain::models::{
    AuthKind, AuthSettings, CustomConnection, ReadPath, StoredConnection, WriteOperation,
};
use crate::domain::ports::{CallSlot, ConnectionRepo, InsertOutcome};

/// Why the Postgres connections adapter failed.
#[derive(Debug, thiserror::Error)]
pub enum PgConnectionError {
    /// The database failed.
    #[error("custom connection storage failed")]
    Database(#[from] sqlx::Error),
    /// A stored row holds a value this code does not know.
    #[error("stored custom connection is malformed: {0}")]
    Malformed(String),
}

/// The Postgres connections repository.
#[derive(Debug, Clone)]
pub struct PgConnectionRepo {
    pool: PgPool,
}

impl PgConnectionRepo {
    /// The repository over `pool`.
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

struct Row {
    id: Uuid,
    team_id: Uuid,
    name: String,
    hosts: Vec<String>,
    auth_kind: String,
    header_name: Option<String>,
    token_url: Option<String>,
    token_host: Option<String>,
    scope: Option<String>,
    secrets: Option<Vec<u8>>,
    secret_version: i32,
    read_paths: serde_json::Value,
    operations: serde_json::Value,
    access_confirmed: bool,
    field_guides: serde_json::Value,
    test_path: Option<String>,
    created_by: Option<String>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

impl Row {
    fn into_stored(self) -> Result<StoredConnection, PgConnectionError> {
        let kind = AuthKind::from_str(&self.auth_kind)
            .map_err(|_| PgConnectionError::Malformed(self.auth_kind.clone()))?;
        Ok(StoredConnection {
            connection: CustomConnection {
                id: self.id,
                team_id: self.team_id,
                name: self.name,
                hosts: self.hosts,
                auth: AuthSettings {
                    kind,
                    header_name: self.header_name,
                    token_url: self.token_url,
                    scope: self.scope,
                },
                token_host: self.token_host,
                read_paths: serde_json::from_value(self.read_paths)
                    .map_err(|error| PgConnectionError::Malformed(error.to_string()))?,
                operations: serde_json::from_value(self.operations)
                    .map_err(|error| PgConnectionError::Malformed(error.to_string()))?,
                access_confirmed: self.access_confirmed,
                field_guides: serde_json::from_value(self.field_guides)
                    .map_err(|error| PgConnectionError::Malformed(error.to_string()))?,
                test_path: self.test_path,
                secret_version: self.secret_version,
                created_by: self.created_by,
                created_at: self.created_at,
                updated_at: self.updated_at,
            },
            sealed: self.secrets,
        })
    }
}

impl ConnectionRepo for PgConnectionRepo {
    type Err = PgConnectionError;

    async fn insert(&self, stored: &StoredConnection) -> Result<bool, Self::Err> {
        insert_row(&self.pool, stored).await
    }

    async fn insert_within(
        &self,
        stored: &StoredConnection,
        max_per_team: usize,
        by_member: bool,
    ) -> Result<InsertOutcome, Self::Err> {
        let team = stored.connection.team_id;
        let mut tx = self.pool.begin().await?;
        // One maker of a team's connections at a time, and the same lock the
        // team's member setting is changed under: the count and the setting
        // read here hold until the insert commits.
        lock_team(&mut tx, team).await?;
        let count = sqlx::query_scalar!(
            r#"SELECT count(*) AS "count!" FROM custom_connections WHERE team_id = $1"#,
            team
        )
        .fetch_one(&mut *tx)
        .await?;
        if usize::try_from(count).unwrap_or(usize::MAX) >= max_per_team {
            return Ok(InsertOutcome::TeamFull);
        }
        if by_member {
            let allowed = sqlx::query_scalar!(
                "SELECT members_may_create FROM custom_connection_team_settings WHERE team_id = $1",
                team
            )
            .fetch_optional(&mut *tx)
            .await?
            .unwrap_or(true);
            if !allowed {
                return Ok(InsertOutcome::MembersMayNot);
            }
        }
        if !insert_row(&mut *tx, stored).await? {
            return Ok(InsertOutcome::NameTaken);
        }
        tx.commit().await?;
        Ok(InsertOutcome::Inserted)
    }

    async fn get(&self, id: Uuid) -> Result<Option<StoredConnection>, Self::Err> {
        sqlx::query_as!(
            Row,
            "SELECT id, team_id, name, hosts, auth_kind, header_name, token_url, scope, secrets,
                    secret_version, read_paths, operations, access_confirmed, created_by,
                    created_at, updated_at, field_guides, test_path, token_host
             FROM custom_connections WHERE id = $1",
            id
        )
        .fetch_optional(&self.pool)
        .await?
        .map(Row::into_stored)
        .transpose()
    }

    async fn list(&self, team: Uuid) -> Result<Vec<StoredConnection>, Self::Err> {
        sqlx::query_as!(
            Row,
            "SELECT id, team_id, name, hosts, auth_kind, header_name, token_url, scope, secrets,
                    secret_version, read_paths, operations, access_confirmed, created_by,
                    created_at, updated_at, field_guides, test_path, token_host
             FROM custom_connections WHERE team_id = $1 ORDER BY lower(name)",
            team
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(Row::into_stored)
        .collect()
    }

    async fn set_secrets(
        &self,
        id: Uuid,
        team: Uuid,
        sealed: &[u8],
        token_host: Option<&str>,
    ) -> Result<bool, Self::Err> {
        let updated = sqlx::query!(
            "UPDATE custom_connections
             SET secrets = $3, secret_version = secret_version + 1, updated_at = now()
             WHERE id = $1 AND team_id = $2 AND token_host IS NOT DISTINCT FROM $4",
            id,
            team,
            sealed,
            token_host
        )
        .execute(&self.pool)
        .await?;
        Ok(updated.rows_affected() == 1)
    }

    async fn set_access(
        &self,
        id: Uuid,
        team: Uuid,
        read_paths: &[ReadPath],
        operations: &[WriteOperation],
        token_host: Option<&str>,
    ) -> Result<bool, Self::Err> {
        let read_paths = serde_json::to_value(read_paths)
            .map_err(|error| PgConnectionError::Malformed(error.to_string()))?;
        let operations = serde_json::to_value(operations)
            .map_err(|error| PgConnectionError::Malformed(error.to_string()))?;
        let updated = sqlx::query!(
            "UPDATE custom_connections
             SET read_paths = $3, operations = $4, access_confirmed = TRUE, updated_at = now()
             WHERE id = $1 AND team_id = $2 AND token_host IS NOT DISTINCT FROM $5",
            id,
            team,
            read_paths,
            operations,
            token_host
        )
        .execute(&self.pool)
        .await?;
        Ok(updated.rows_affected() == 1)
    }

    async fn set_token_url(
        &self,
        id: Uuid,
        team: Uuid,
        token_url: &str,
        token_host: Option<&str>,
    ) -> Result<bool, Self::Err> {
        // The right-hand sides read the row as it was: a new token host
        // un-confirms it and clears its login, bumping the secret version so
        // no cached token outlives it (the schema's trigger does too).
        let updated = sqlx::query!(
            "UPDATE custom_connections
             SET token_url = $3, token_host = $4,
                 access_confirmed = access_confirmed AND token_host IS NOT DISTINCT FROM $4,
                 secrets = CASE WHEN token_host IS NOT DISTINCT FROM $4 THEN secrets END,
                 secret_version = CASE WHEN token_host IS NOT DISTINCT FROM $4
                                       THEN secret_version ELSE secret_version + 1 END,
                 updated_at = now()
             WHERE id = $1 AND team_id = $2",
            id,
            team,
            token_url,
            token_host
        )
        .execute(&self.pool)
        .await?;
        Ok(updated.rows_affected() == 1)
    }

    async fn take_call(
        &self,
        id: Uuid,
        per_minute: i32,
        per_day: i32,
    ) -> Result<CallSlot, Self::Err> {
        // One statement: the minute's upsert adds only under its cap, and
        // the UTC day's only when the minute's did and under its own; a full
        // window's conflict update matches no row. The row locks the upserts
        // take order concurrent calls. A call the day refuses keeps the
        // minute's count (it errs low).
        let taken = sqlx::query!(
            r#"WITH pruned AS (
                   DELETE FROM custom_connection_calls
                   WHERE connection_id = $1
                     AND ((window_kind = 'minute'
                           AND window_start < date_trunc('minute', now()) - interval '1 hour')
                          OR (window_kind = 'day'
                              AND window_start < date_trunc('day', now(), 'UTC') - interval '2 days'))
               ),
               minute AS (
                   INSERT INTO custom_connection_calls (connection_id, window_kind, window_start, calls)
                   VALUES ($1, 'minute', date_trunc('minute', now()), 1)
                   ON CONFLICT (connection_id, window_kind, window_start)
                   DO UPDATE SET calls = custom_connection_calls.calls + 1
                   WHERE custom_connection_calls.calls < $2
                   RETURNING 1 AS counted
               ),
               day AS (
                   INSERT INTO custom_connection_calls (connection_id, window_kind, window_start, calls)
                   SELECT $1, 'day', date_trunc('day', now(), 'UTC'), 1
                   WHERE EXISTS (SELECT 1 FROM minute)
                   ON CONFLICT (connection_id, window_kind, window_start)
                   DO UPDATE SET calls = custom_connection_calls.calls + 1
                   WHERE custom_connection_calls.calls < $3
                   RETURNING 1 AS counted
               )
               SELECT EXISTS (SELECT 1 FROM minute) AS "minute!",
                      EXISTS (SELECT 1 FROM day) AS "day!""#,
            id,
            per_minute,
            per_day
        )
        .fetch_one(&self.pool)
        .await?;
        Ok(match (taken.minute, taken.day) {
            (false, _) => CallSlot::MinuteFull,
            (true, false) => CallSlot::DayFull,
            (true, true) => CallSlot::Taken,
        })
    }

    async fn delete(&self, id: Uuid, team: Uuid) -> Result<bool, Self::Err> {
        let deleted = sqlx::query!(
            "DELETE FROM custom_connections WHERE id = $1 AND team_id = $2",
            id,
            team
        )
        .execute(&self.pool)
        .await?;
        Ok(deleted.rows_affected() == 1)
    }

    async fn members_may_create(&self, team: Uuid) -> Result<bool, Self::Err> {
        let allowed = sqlx::query_scalar!(
            "SELECT members_may_create FROM custom_connection_team_settings WHERE team_id = $1",
            team
        )
        .fetch_optional(&self.pool)
        .await?;
        // A team that never chose keeps the default: members may.
        Ok(allowed.unwrap_or(true))
    }

    async fn set_members_may_create(
        &self,
        team: Uuid,
        allowed: bool,
        by: &str,
    ) -> Result<(), Self::Err> {
        let mut tx = self.pool.begin().await?;
        lock_team(&mut tx, team).await?;
        sqlx::query!(
            "INSERT INTO custom_connection_team_settings (team_id, members_may_create, updated_by)
             VALUES ($1, $2, $3)
             ON CONFLICT (team_id) DO UPDATE
                 SET members_may_create = EXCLUDED.members_may_create,
                     updated_by = EXCLUDED.updated_by,
                     updated_at = now()",
            team,
            allowed,
            by
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }
}

/// Insert `stored` through `executor`; false when its team already has a
/// connection by that name.
async fn insert_row<'e, E>(
    executor: E,
    stored: &StoredConnection,
) -> Result<bool, PgConnectionError>
where
    E: sqlx::PgExecutor<'e>,
{
    let connection = &stored.connection;
    let guides = serde_json::to_value(&connection.field_guides)
        .map_err(|error| PgConnectionError::Malformed(error.to_string()))?;
    let read_paths = serde_json::to_value(&connection.read_paths)
        .map_err(|error| PgConnectionError::Malformed(error.to_string()))?;
    let operations = serde_json::to_value(&connection.operations)
        .map_err(|error| PgConnectionError::Malformed(error.to_string()))?;
    let inserted = sqlx::query!(
        "INSERT INTO custom_connections
             (id, team_id, name, hosts, auth_kind, header_name, token_url, scope, secrets,
              secret_version, access_confirmed, created_by, created_at, updated_at,
              field_guides, test_path, read_paths, operations, token_host)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16,
                 $17, $18, $19)
         ON CONFLICT (team_id, lower(name)) DO NOTHING",
        connection.id,
        connection.team_id,
        connection.name,
        &connection.hosts,
        connection.auth.kind.as_ref(),
        connection.auth.header_name,
        connection.auth.token_url,
        connection.auth.scope,
        stored.sealed,
        connection.secret_version,
        connection.access_confirmed,
        connection.created_by,
        connection.created_at,
        connection.updated_at,
        guides,
        connection.test_path,
        read_paths,
        operations,
        connection.token_host,
    )
    .execute(executor)
    .await?;
    Ok(inserted.rows_affected() == 1)
}

/// Hold `team`'s connection-making lock until `tx` ends.
async fn lock_team(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    team: Uuid,
) -> Result<(), PgConnectionError> {
    sqlx::query!(
        "SELECT pg_advisory_xact_lock(hashtextextended('custom_connections:' || $1::text, 0))",
        team.to_string()
    )
    .execute(&mut **tx)
    .await?;
    Ok(())
}
