//! Team memory storage: one document per team, its change log and the
//! proposals waiting for an admin.
use super::pg_memory_repo::PgMemoryRepo;
use crate::domain::{models::*, ports::*};
use macro_user_id::user_id::MacroUserIdStr;
use macro_uuid::Uuid;

#[cfg(test)]
mod test;

impl TeamMemoryRepo for PgMemoryRepo {
    #[tracing::instrument(skip_all, fields(team_id = %team), err)]
    async fn team_memory(&self, team: Uuid) -> Result<TeamMemoryDocument> {
        Ok(sqlx::query_as!(
            TeamMemoryDocument,
            "SELECT content, revision FROM team_memory WHERE team_id = $1",
            team
        )
        .fetch_optional(&self.inner)
        .await?
        .unwrap_or_default())
    }

    #[tracing::instrument(skip_all, fields(team_id = %team, action = %action), err)]
    async fn save_team_memory(
        &self,
        team: Uuid,
        user: &MacroUserIdStr<'_>,
        expected: i64,
        content: &str,
        action: TeamMemoryAction,
        line: Option<&str>,
    ) -> Result<TeamMemoryDocument> {
        let mut tx = self.inner.begin().await?;
        let saved = save(&mut tx, team, expected, content).await?;
        record(&mut tx, team, user, action, line).await?;
        tx.commit().await?;
        Ok(saved)
    }

    #[tracing::instrument(skip_all, fields(team_id = %team), err)]
    async fn propose_team_memory(
        &self,
        team: Uuid,
        user: &MacroUserIdStr<'_>,
        content: &str,
    ) -> Result<TeamMemoryProposal> {
        // A pending duplicate keeps the first proposal, so a retried or
        // repeated proposal never queues twice.
        sqlx::query!(
            r#"
            INSERT INTO team_memory_proposal (id, team_id, user_id, content)
            VALUES ($1, $2, $3, $4)
            ON CONFLICT (team_id, content) WHERE decided_at IS NULL DO NOTHING
            "#,
            macro_uuid::generate_uuid_v7(),
            team,
            user.as_ref(),
            content
        )
        .execute(&self.inner)
        .await?;
        sqlx::query_as!(
            TeamMemoryProposal,
            r#"
            SELECT id, team_id, content, user_id AS proposed_by, created_at
            FROM team_memory_proposal
            WHERE team_id = $1 AND content = $2 AND decided_at IS NULL
            "#,
            team,
            content
        )
        .fetch_optional(&self.inner)
        .await?
        // Decided between the insert and this read: propose again.
        .ok_or(MemoryError::Conflict)
    }

    #[tracing::instrument(skip_all, fields(team_id = %team), err)]
    async fn pending_proposals(&self, team: Uuid) -> Result<Vec<TeamMemoryProposal>> {
        Ok(sqlx::query_as!(
            TeamMemoryProposal,
            r#"
            SELECT id, team_id, content, user_id AS proposed_by, created_at
            FROM team_memory_proposal
            WHERE team_id = $1 AND decided_at IS NULL
            ORDER BY created_at, id
            LIMIT 100
            "#,
            team
        )
        .fetch_all(&self.inner)
        .await?)
    }

    #[tracing::instrument(skip_all, fields(proposal_id = %id), err)]
    async fn pending_proposal(&self, id: Uuid) -> Result<Option<TeamMemoryProposal>> {
        Ok(sqlx::query_as!(
            TeamMemoryProposal,
            r#"
            SELECT id, team_id, content, user_id AS proposed_by, created_at
            FROM team_memory_proposal
            WHERE id = $1 AND decided_at IS NULL
            "#,
            id
        )
        .fetch_optional(&self.inner)
        .await?)
    }

    #[tracing::instrument(skip_all, fields(proposal_id = %id), err)]
    async fn accept_proposal(
        &self,
        id: Uuid,
        admin: &MacroUserIdStr<'_>,
        expected: i64,
        content: &str,
    ) -> Result<TeamMemoryDocument> {
        let mut tx = self.inner.begin().await?;
        let proposal = decide(&mut tx, id, admin, true).await?;
        let saved = save(&mut tx, proposal.team_id, expected, content).await?;
        record(
            &mut tx,
            proposal.team_id,
            admin,
            TeamMemoryAction::Accept,
            Some(&proposal.content),
        )
        .await?;
        tx.commit().await?;
        Ok(saved)
    }

    #[tracing::instrument(skip_all, fields(proposal_id = %id), err)]
    async fn dismiss_proposal(&self, id: Uuid, admin: &MacroUserIdStr<'_>) -> Result<()> {
        let mut tx = self.inner.begin().await?;
        decide(&mut tx, id, admin, false).await?;
        tx.commit().await?;
        Ok(())
    }
}

/// Write `content` at `expected`, creating the team's row on first write.
async fn save(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    team: Uuid,
    expected: i64,
    content: &str,
) -> Result<TeamMemoryDocument> {
    sqlx::query!(
        "INSERT INTO team_memory (team_id) VALUES ($1) ON CONFLICT DO NOTHING",
        team
    )
    .execute(&mut **tx)
    .await?;
    sqlx::query_as!(
        TeamMemoryDocument,
        r#"
        UPDATE team_memory SET content = $2, revision = revision + 1, updated_at = NOW()
        WHERE team_id = $1 AND revision = $3 RETURNING content, revision
        "#,
        team,
        content,
        expected
    )
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(MemoryError::Conflict)
}

/// Log who changed the team's memory and how.
async fn record(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    team: Uuid,
    user: &MacroUserIdStr<'_>,
    action: TeamMemoryAction,
    line: Option<&str>,
) -> Result<()> {
    sqlx::query!(
        "INSERT INTO team_memory_event (id, team_id, user_id, action, content) VALUES ($1, $2, $3, $4, $5)",
        macro_uuid::generate_uuid_v7(),
        team,
        user.as_ref(),
        action.as_ref(),
        line
    )
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Close a pending proposal; `ProposalNotFound` when it was already decided.
async fn decide(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    id: Uuid,
    admin: &MacroUserIdStr<'_>,
    accepted: bool,
) -> Result<TeamMemoryProposal> {
    sqlx::query_as!(
        TeamMemoryProposal,
        r#"
        UPDATE team_memory_proposal
        SET decided_by = $2, decided_at = NOW(), accepted = $3
        WHERE id = $1 AND decided_at IS NULL
        RETURNING id, team_id, content, user_id AS proposed_by, created_at
        "#,
        id,
        admin.as_ref(),
        accepted
    )
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(MemoryError::ProposalNotFound)
}
