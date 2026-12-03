//! Postgres hostnames: `team_domains`.

#[cfg(test)]
mod test;

use chrono::{DateTime, Utc};
use sqlx::PgPool;
use uuid::Uuid;

use crate::domain::models::{Challenge, DomainRecord, DomainState, Hostname};
use crate::domain::ports::DomainRepo;

/// Why the Postgres hostnames adapter failed.
#[derive(Debug, thiserror::Error)]
pub enum PgDomainError {
    /// The database failed.
    #[error("domain storage failed")]
    Database(#[from] sqlx::Error),
    /// A stored row does not read back.
    #[error("stored domain row is malformed: {0}")]
    Malformed(&'static str),
}

/// The Postgres hostnames repository.
#[derive(Debug, Clone)]
pub struct PgDomainRepo {
    pool: PgPool,
}

impl PgDomainRepo {
    /// The repository over `pool`.
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

struct DomainRow {
    hostname: String,
    team_id: Uuid,
    state: String,
    is_primary: bool,
    custom_hostname_id: Option<String>,
    challenge_name: Option<String>,
    challenge_value: Option<String>,
    added_at: DateTime<Utc>,
    added_by: String,
}

fn state_text(state: DomainState) -> &'static str {
    match state {
        DomainState::Pending => "pending",
        DomainState::Active => "active",
    }
}

impl DomainRow {
    fn into_record(self) -> Result<DomainRecord, PgDomainError> {
        Ok(DomainRecord {
            hostname: Hostname::parse(&self.hostname)
                .ok_or(PgDomainError::Malformed("hostname"))?,
            team_id: self.team_id,
            state: match self.state.as_str() {
                "pending" => DomainState::Pending,
                "active" => DomainState::Active,
                _ => return Err(PgDomainError::Malformed("state")),
            },
            primary: self.is_primary,
            custom_hostname_id: self.custom_hostname_id,
            challenge: match (self.challenge_name, self.challenge_value) {
                (Some(name), Some(value)) => Some(Challenge { name, value }),
                _ => None,
            },
            added_at: self.added_at,
            added_by: self.added_by,
        })
    }
}

fn records(rows: Vec<DomainRow>) -> Result<Vec<DomainRecord>, PgDomainError> {
    rows.into_iter().map(DomainRow::into_record).collect()
}

impl DomainRepo for PgDomainRepo {
    type Err = PgDomainError;

    async fn claim(&self, record: &DomainRecord) -> Result<DomainRecord, Self::Err> {
        let (challenge_name, challenge_value) = match &record.challenge {
            Some(challenge) => (
                Some(challenge.name.as_str()),
                Some(challenge.value.as_str()),
            ),
            None => (None, None),
        };
        let mut transaction = self.pool.begin().await?;
        sqlx::query!(
            "INSERT INTO team_domains
                 (hostname, team_id, state, is_primary, custom_hostname_id,
                  challenge_name, challenge_value, added_at, added_by)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
             ON CONFLICT (hostname) DO NOTHING",
            record.hostname.as_str(),
            record.team_id,
            state_text(record.state),
            record.primary,
            record.custom_hostname_id.as_deref(),
            challenge_name,
            challenge_value,
            record.added_at,
            &record.added_by,
        )
        .execute(&mut *transaction)
        .await?;
        let held = sqlx::query_as!(
            DomainRow,
            "SELECT hostname, team_id, state, is_primary, custom_hostname_id,
                    challenge_name, challenge_value, added_at, added_by
             FROM team_domains WHERE hostname = $1",
            record.hostname.as_str(),
        )
        .fetch_one(&mut *transaction)
        .await?;
        transaction.commit().await?;
        held.into_record()
    }

    async fn get(&self, hostname: &Hostname) -> Result<Option<DomainRecord>, Self::Err> {
        sqlx::query_as!(
            DomainRow,
            "SELECT hostname, team_id, state, is_primary, custom_hostname_id,
                    challenge_name, challenge_value, added_at, added_by
             FROM team_domains WHERE hostname = $1",
            hostname.as_str(),
        )
        .fetch_optional(&self.pool)
        .await?
        .map(DomainRow::into_record)
        .transpose()
    }

    async fn for_team(&self, team_id: Uuid) -> Result<Vec<DomainRecord>, Self::Err> {
        records(
            sqlx::query_as!(
                DomainRow,
                "SELECT hostname, team_id, state, is_primary, custom_hostname_id,
                        challenge_name, challenge_value, added_at, added_by
                 FROM team_domains WHERE team_id = $1
                 ORDER BY added_at, hostname",
                team_id,
            )
            .fetch_all(&self.pool)
            .await?,
        )
    }

    async fn pending(&self, limit: i64) -> Result<Vec<DomainRecord>, Self::Err> {
        records(
            sqlx::query_as!(
                DomainRow,
                "SELECT hostname, team_id, state, is_primary, custom_hostname_id,
                        challenge_name, challenge_value, added_at, added_by
                 FROM team_domains WHERE state = 'pending'
                 ORDER BY added_at LIMIT $1",
                limit,
            )
            .fetch_all(&self.pool)
            .await?,
        )
    }

    async fn set_custom_hostname_id(&self, hostname: &Hostname, id: &str) -> Result<(), Self::Err> {
        sqlx::query!(
            "UPDATE team_domains SET custom_hostname_id = $2 WHERE hostname = $1",
            hostname.as_str(),
            id,
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn set_state(&self, hostname: &Hostname, state: DomainState) -> Result<(), Self::Err> {
        sqlx::query!(
            "UPDATE team_domains SET state = $2 WHERE hostname = $1",
            hostname.as_str(),
            state_text(state),
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn set_primary(&self, team_id: Uuid, hostname: &Hostname) -> Result<(), Self::Err> {
        let mut transaction = self.pool.begin().await?;
        sqlx::query!(
            "UPDATE team_domains SET is_primary = false
             WHERE team_id = $1 AND is_primary AND hostname <> $2",
            team_id,
            hostname.as_str(),
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query!(
            "UPDATE team_domains SET is_primary = true WHERE team_id = $1 AND hostname = $2",
            team_id,
            hostname.as_str(),
        )
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(())
    }

    async fn remove(&self, hostname: &Hostname) -> Result<(), Self::Err> {
        sqlx::query!(
            "DELETE FROM team_domains WHERE hostname = $1",
            hostname.as_str()
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}
