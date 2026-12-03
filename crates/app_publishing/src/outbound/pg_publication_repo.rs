//! Postgres publications: `app_publications`, with their sign-in codes and
//! visitor sessions.

#[cfg(test)]
mod test;

use std::collections::{BTreeSet, HashMap};

use chrono::{DateTime, Utc};
use macro_user_id::user_id::MacroUserIdStr;
use sqlx::PgPool;
use uuid::Uuid;

use crate::domain::models::{Publication, StoredCode, StoredVisitor};
use crate::domain::policy::{Audience, PublicationPolicy};
use crate::domain::ports::PublicationRepo;

/// Why the Postgres publications adapter failed.
#[derive(Debug, thiserror::Error)]
pub enum PgPublicationError {
    /// The database failed.
    #[error("publication storage failed")]
    Database(#[from] sqlx::Error),
    /// A stored policy could not be read or written.
    #[error("stored publication policy is malformed")]
    Policy(#[from] serde_json::Error),
    /// A stored owner id is not a user id.
    #[error("stored publication owner is not a user id")]
    Owner,
}

/// The Postgres publications repository.
#[derive(Debug, Clone)]
pub struct PgPublicationRepo {
    pool: PgPool,
}

impl PgPublicationRepo {
    /// The repository over `pool`.
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

struct PublicationRow {
    id: Uuid,
    app_id: Uuid,
    slug: String,
    version: i32,
    user_id: String,
    team_id: Option<Uuid>,
    policy: serde_json::Value,
    invites: Vec<String>,
    published_at: DateTime<Utc>,
    home: bool,
    indexed: bool,
}

impl PublicationRow {
    fn into_publication(self) -> Result<Publication, PgPublicationError> {
        Ok(Publication {
            id: self.id,
            app_id: self.app_id,
            slug: self.slug,
            version: self.version,
            owner_id: MacroUserIdStr::try_from(self.user_id)
                .map_err(|_| PgPublicationError::Owner)?,
            team_id: self.team_id,
            policy: serde_json::from_value::<PublicationPolicy>(self.policy)?,
            invites: self.invites.into_iter().collect::<BTreeSet<_>>(),
            published_at: self.published_at,
            home: self.home,
            indexed: self.indexed,
        })
    }
}

fn audience_text(audience: Audience) -> &'static str {
    match audience {
        Audience::Public => "public",
        Audience::Invite => "invite",
    }
}

impl PublicationRepo for PgPublicationRepo {
    type Err = PgPublicationError;

    async fn save(&self, publication: &Publication) -> Result<Publication, Self::Err> {
        let mut transaction = self.pool.begin().await?;
        // A business has one site: making this one its site ends any other.
        if publication.home {
            sqlx::query(
                "UPDATE app_publications SET home = false
                 WHERE team_id = $1 AND app_id <> $2 AND home",
            )
            .bind(publication.team_id)
            .bind(publication.app_id)
            .execute(&mut *transaction)
            .await?;
        }
        let invites: Vec<String> = publication.invites.iter().cloned().collect();
        // The app's one publication: a new one, or the old one in place with
        // its link and id kept.
        let row = sqlx::query_as!(
            PublicationRow,
            r#"INSERT INTO app_publications
                   (id, app_id, slug, version, user_id, team_id, audience, policy, invites, published_at, home, indexed)
               VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)
               ON CONFLICT (app_id) DO UPDATE SET
                   version = EXCLUDED.version,
                   user_id = EXCLUDED.user_id,
                   team_id = EXCLUDED.team_id,
                   audience = EXCLUDED.audience,
                   policy = EXCLUDED.policy,
                   invites = EXCLUDED.invites,
                   published_at = EXCLUDED.published_at,
                   home = EXCLUDED.home,
                   indexed = EXCLUDED.indexed
               RETURNING id, app_id, slug, version, user_id, team_id, policy, invites, published_at, home, indexed"#,
            publication.id,
            publication.app_id,
            &publication.slug,
            publication.version,
            publication.owner_id.as_ref(),
            publication.team_id,
            audience_text(publication.policy.audience),
            serde_json::to_value(&publication.policy)?,
            &invites,
            publication.published_at,
            publication.home,
            publication.indexed,
        )
        .fetch_one(&mut *transaction)
        .await?;
        // The app keeps this link name for every later publish.
        sqlx::query(
            "INSERT INTO app_publication_slugs (app_id, slug) VALUES ($1, $2)
             ON CONFLICT (app_id) DO NOTHING",
        )
        .bind(row.app_id)
        .bind(&row.slug)
        .execute(&mut *transaction)
        .await?;
        // New choices end every earlier sign-in.
        sqlx::query!(
            "DELETE FROM app_publication_codes WHERE publication_id = $1",
            row.id
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query!(
            "DELETE FROM app_publication_visitors WHERE publication_id = $1",
            row.id
        )
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        row.into_publication()
    }

    async fn by_app(&self, app_id: Uuid) -> Result<Option<Publication>, Self::Err> {
        sqlx::query_as!(
            PublicationRow,
            "SELECT id, app_id, slug, version, user_id, team_id, policy, invites, published_at, home, indexed
             FROM app_publications WHERE app_id = $1",
            app_id
        )
        .fetch_optional(&self.pool)
        .await?
        .map(PublicationRow::into_publication)
        .transpose()
    }

    async fn by_slug(&self, slug: &str) -> Result<Option<Publication>, Self::Err> {
        sqlx::query_as!(
            PublicationRow,
            "SELECT id, app_id, slug, version, user_id, team_id, policy, invites, published_at, home, indexed
             FROM app_publications WHERE slug = $1",
            slug
        )
        .fetch_optional(&self.pool)
        .await?
        .map(PublicationRow::into_publication)
        .transpose()
    }

    async fn home_of(&self, team_id: Uuid) -> Result<Option<Publication>, Self::Err> {
        sqlx::query_as!(
            PublicationRow,
            "SELECT id, app_id, slug, version, user_id, team_id, policy, invites, published_at, home, indexed
             FROM app_publications WHERE team_id = $1 AND home",
            team_id
        )
        .fetch_optional(&self.pool)
        .await?
        .map(PublicationRow::into_publication)
        .transpose()
    }

    async fn kept_slug(&self, app_id: Uuid) -> Result<Option<String>, Self::Err> {
        Ok(
            sqlx::query_scalar::<_, String>("SELECT slug FROM app_publication_slugs WHERE app_id = $1")
                .bind(app_id)
                .fetch_optional(&self.pool)
                .await?,
        )
    }

    async fn delete(&self, app_id: Uuid) -> Result<bool, Self::Err> {
        let deleted = sqlx::query!("DELETE FROM app_publications WHERE app_id = $1", app_id)
            .execute(&self.pool)
            .await?;
        Ok(deleted.rows_affected() > 0)
    }

    async fn put_code(
        &self,
        publication_id: Uuid,
        email: &str,
        code_hash: &[u8],
        expires_at: DateTime<Utc>,
    ) -> Result<(), Self::Err> {
        sqlx::query!(
            "INSERT INTO app_publication_codes (publication_id, email, code_hash, expires_at, tries)
             VALUES ($1, $2, $3, $4, 0)
             ON CONFLICT (publication_id, email) DO UPDATE SET
                 code_hash = EXCLUDED.code_hash,
                 expires_at = EXCLUDED.expires_at,
                 tries = 0",
            publication_id,
            email,
            code_hash,
            expires_at,
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn try_code(
        &self,
        publication_id: Uuid,
        email: &str,
    ) -> Result<Option<StoredCode>, Self::Err> {
        let row = sqlx::query!(
            "UPDATE app_publication_codes SET tries = tries + 1
             WHERE publication_id = $1 AND email = $2
             RETURNING code_hash, expires_at, tries",
            publication_id,
            email,
        )
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(|row| StoredCode {
            code_hash: row.code_hash,
            expires_at: row.expires_at,
            tries: row.tries,
        }))
    }

    async fn delete_code(&self, publication_id: Uuid, email: &str) -> Result<(), Self::Err> {
        sqlx::query!(
            "DELETE FROM app_publication_codes WHERE publication_id = $1 AND email = $2",
            publication_id,
            email,
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn put_visitor(
        &self,
        token_hash: &[u8],
        visitor: &StoredVisitor,
    ) -> Result<(), Self::Err> {
        let mut transaction = self.pool.begin().await?;
        // Ended sessions of this publication go when a new one starts.
        sqlx::query!(
            "DELETE FROM app_publication_visitors WHERE publication_id = $1 AND expires_at <= now()",
            visitor.publication_id,
        )
        .execute(&mut *transaction)
        .await?;
        sqlx::query!(
            "INSERT INTO app_publication_visitors (token_hash, publication_id, email, expires_at)
             VALUES ($1, $2, $3, $4)",
            token_hash,
            visitor.publication_id,
            &visitor.email,
            visitor.expires_at,
        )
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(())
    }

    async fn visitor(&self, token_hash: &[u8]) -> Result<Option<StoredVisitor>, Self::Err> {
        let row = sqlx::query!(
            "SELECT publication_id, email, expires_at FROM app_publication_visitors
             WHERE token_hash = $1",
            token_hash,
        )
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(|row| StoredVisitor {
            publication_id: row.publication_id,
            email: row.email,
            expires_at: row.expires_at,
        }))
    }

    async fn names(&self, user_ids: &[String]) -> Result<HashMap<String, String>, Self::Err> {
        if user_ids.is_empty() {
            return Ok(HashMap::new());
        }

        let rows = sqlx::query!(
            r#"SELECT u.id, mui.first_name AS "first_name?", mui.last_name AS "last_name?"
               FROM "User" u
               JOIN macro_user_info mui ON mui.macro_user_id = u.macro_user_id
               WHERE u.id = ANY($1)"#,
            user_ids,
        )
        .fetch_all(&self.pool)
        .await?;

        // "N/A" is what sign-up stores for a part the person left out.
        Ok(rows
            .into_iter()
            .filter_map(|row| {
                let name = [row.first_name, row.last_name]
                    .into_iter()
                    .flatten()
                    .map(|part| part.trim().to_owned())
                    .filter(|part| !part.is_empty() && part != "N/A")
                    .collect::<Vec<_>>()
                    .join(" ");
                (!name.is_empty()).then_some((row.id, name))
            })
            .collect())
    }
}
