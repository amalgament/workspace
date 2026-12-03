//! [`FeedRepo`] over `crm_identities` and `crm_review_items`. Every
//! statement names the team and reaches contacts by their own `team_id`, so
//! one team never reads, matches or writes another's. A contact's company is
//! optional; it is joined only for its `hidden` flag.

use sqlx::PgPool;
use uuid::Uuid;

use crate::domain::{
    dnd::AddressKind,
    feed::{
        models::{Identity, IdentityKind, MAX_LISTED_REVIEWS, MAX_OPEN_REVIEWS, ReviewItem},
        ports::{Added, FeedRepo, MatchedIdentity, NewContact, NewReview, Resolved, ReviewAnswer},
    },
    model::CrmError,
};

/// Why feed storage failed.
#[derive(Debug, thiserror::Error)]
pub enum FeedRepoError {
    /// The database failed.
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    /// The CRM's own storage failed.
    #[error(transparent)]
    Crm(#[from] CrmError),
    /// A stored identity has a kind this code does not know.
    #[error("unknown identity kind {0}")]
    UnknownKind(String),
}

/// The Postgres feed store.
#[derive(Clone)]
pub struct PgFeedRepo {
    pool: PgPool,
}

impl PgFeedRepo {
    /// Over `pool`.
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

/// `identities` as the three parallel arrays the statements unnest.
fn columns(identities: &[Identity]) -> (Vec<String>, Vec<String>, Vec<String>) {
    (
        identities
            .iter()
            .map(|identity| identity.kind.as_ref().to_owned())
            .collect(),
        identities
            .iter()
            .map(|identity| identity.source.clone())
            .collect(),
        identities
            .iter()
            .map(|identity| identity.value.clone())
            .collect(),
    )
}

/// Attach `identities` to the team's `contact`, inside `executor`.
async fn attach<'e>(
    executor: impl sqlx::PgExecutor<'e>,
    team: Uuid,
    contact: Uuid,
    identities: &[Identity],
    confirmed_by: &str,
) -> Result<(), sqlx::Error> {
    let (kinds, sources, values) = columns(identities);
    let ids: Vec<Uuid> = identities.iter().map(|_| Uuid::now_v7()).collect();
    // The join is the team check: a contact of another team attaches nothing.
    sqlx::query!(
        "INSERT INTO crm_identities (id, team_id, contact_id, kind, source, value, confirmed_by)
         SELECT wanted.id, $1, ct.id, wanted.kind, wanted.source, wanted.value, $7
         FROM UNNEST($3::uuid[], $4::text[], $5::text[], $6::text[])
              AS wanted (id, kind, source, value)
         JOIN crm_contacts ct ON ct.id = $2 AND ct.team_id = $1
         ON CONFLICT DO NOTHING",
        team,
        contact,
        &ids,
        &kinds,
        &sources,
        &values,
        confirmed_by,
    )
    .execute(executor)
    .await?;
    Ok(())
}

/// `identities` without an email that is another contact's own address
/// (`crm_contact_emails`, which email sync writes with no identity row): an
/// email names one contact, so it stays with the contact that has it.
async fn own_identities<'e>(
    executor: impl sqlx::PgExecutor<'e>,
    team: Uuid,
    contact: Uuid,
    identities: &[Identity],
) -> Result<Vec<Identity>, sqlx::Error> {
    let emails: Vec<String> = identities
        .iter()
        .filter(|identity| identity.kind == IdentityKind::Email)
        .map(|identity| identity.value.clone())
        .collect();
    let taken = sqlx::query_scalar!(
        "SELECT ce.email FROM crm_contact_emails ce
         JOIN crm_contacts ct ON ct.id = ce.contact_id
         WHERE ce.email = ANY($3) AND ct.team_id = $1 AND ct.id <> $2",
        team,
        contact,
        &emails,
    )
    .fetch_all(executor)
    .await?;
    Ok(identities
        .iter()
        .filter(|identity| identity.kind != IdentityKind::Email || !taken.contains(&identity.value))
        .cloned()
        .collect())
}

/// Give the team's `contact` a name, only when it has none.
async fn fill_name<'e>(
    executor: impl sqlx::PgExecutor<'e>,
    team: Uuid,
    contact: Uuid,
    name: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE crm_contacts SET name = $3
         WHERE id = $2 AND team_id = $1 AND name IS NULL",
        team,
        contact,
        name,
    )
    .execute(executor)
    .await?;
    Ok(())
}

/// Give the team's `contact` its email when it has none and stays where it
/// is: only a contact with no company, and only an address on a personal
/// provider (`personal`) or at a domain no company of the team has, that no
/// contact of the team holds. The primary-email trigger records it in
/// `crm_contact_emails`.
async fn fill_email<'e>(
    executor: impl sqlx::PgExecutor<'e>,
    team: Uuid,
    contact: Uuid,
    email: &str,
    personal: bool,
) -> Result<(), sqlx::Error> {
    let domain = email.rsplit('@').next().unwrap_or_default();
    sqlx::query!(
        "UPDATE crm_contacts ct SET email = $3
         WHERE ct.id = $2 AND ct.team_id = $1
           AND ct.company_id IS NULL
           AND ct.email IS NULL
           AND ($4 OR NOT EXISTS (
                SELECT 1 FROM crm_domains d
                WHERE d.team_id = $1 AND LOWER(d.domain) = $5))
           AND NOT EXISTS (
                SELECT 1 FROM crm_contact_emails ce
                JOIN crm_contacts other ON other.id = ce.contact_id
                WHERE ce.email = $3 AND other.team_id = $1)",
        team,
        contact,
        email,
        personal,
        domain,
    )
    .execute(executor)
    .await?;
    Ok(())
}

/// Add `contact` with its identities inside `tx`, under the team's one
/// creation lock, so two feeds bringing the same new person (by email, phone
/// or outside id) never both add them.
async fn insert_contact(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    team: Uuid,
    contact: &NewContact,
) -> Result<Added, sqlx::Error> {
    sqlx::query!(
        "SELECT pg_advisory_xact_lock(hashtextextended('crm-feed:' || $1::text, 0))",
        team.to_string(),
    )
    .execute(&mut **tx)
    .await?;
    let taken = match &contact.email {
        Some(email) => {
            sqlx::query_scalar!(
                r#"SELECT EXISTS (
                       SELECT 1 FROM crm_contact_emails ce
                       JOIN crm_contacts ct ON ct.id = ce.contact_id
                       WHERE ce.email = $2 AND ct.team_id = $1
                   ) AS "taken!""#,
                team,
                email,
            )
            .fetch_one(&mut **tx)
            .await?
        }
        None => false,
    };
    if !contact.shared {
        let (kinds, sources, values) = columns(&contact.identities);
        let held = sqlx::query_scalar!(
            r#"SELECT EXISTS (
                   SELECT 1 FROM crm_identities i
                   JOIN UNNEST($2::text[], $3::text[], $4::text[]) AS wanted (kind, source, value)
                     ON wanted.kind = i.kind AND wanted.source = i.source
                    AND wanted.value = i.value
                   WHERE i.team_id = $1
               ) AS "held!""#,
            team,
            &kinds,
            &sources,
            &values,
        )
        .fetch_one(&mut **tx)
        .await?;
        if held || taken {
            return Ok(Added::Raced);
        }
    }
    // A person's answer may add someone beside the holder of an email: the
    // email stays with its holder.
    let email = contact.email.as_deref().filter(|_| !taken);
    // The CRM's own placement: the team's company for a business domain it
    // has, else no company; never a new company.
    let domain = email
        .filter(|_| !contact.personal)
        .and_then(|email| email.rsplit('@').next());
    let company = match domain {
        Some(domain) => {
            sqlx::query!(
                "SELECT c.id, c.hidden FROM crm_domains d
                 JOIN crm_companies c ON c.id = d.company_id AND c.team_id = $1
                 WHERE d.team_id = $1 AND LOWER(d.domain) = $2
                 ORDER BY d.created_at, d.company_id
                 LIMIT 1
                 FOR UPDATE OF c",
                team,
                domain,
            )
            .fetch_optional(&mut **tx)
            .await?
        }
        None => None,
    };
    let (company_id, hidden) = match company {
        Some(company) if company.hidden && !contact.include_hidden => {
            return Ok(Added::Hidden);
        }
        Some(company) => (Some(company.id), company.hidden),
        None => (None, false),
    };
    // Like a contact a person adds: kept when email links are removed, and
    // hidden when its company is. A contact with no email stores none.
    let Some(id) = sqlx::query_scalar!(
        "INSERT INTO crm_contacts
             (team_id, company_id, email, name, first_interaction, last_interaction, hidden,
              manually_created)
         VALUES ($1, $2, $3, $4, now(), now(), $5, TRUE)
         ON CONFLICT DO NOTHING
         RETURNING id",
        team,
        company_id,
        email,
        contact.name,
        hidden,
    )
    .fetch_optional(&mut **tx)
    .await?
    else {
        return Ok(Added::Raced);
    };
    let theirs = own_identities(&mut **tx, team, id, &contact.identities).await?;
    attach(&mut **tx, team, id, &theirs, &contact.confirmed_by).await?;
    Ok(Added::Created(id))
}

impl FeedRepo for PgFeedRepo {
    type Err = FeedRepoError;

    #[tracing::instrument(skip(self), err)]
    async fn crm_enabled(&self, team: Uuid) -> Result<bool, Self::Err> {
        // As the pipelines store answers it: the team-wide switch in
        // team_crm_settings is retired, and every team has a CRM.
        Ok(
            sqlx::query_scalar!(r#"SELECT TRUE AS "enabled!" FROM team WHERE id = $1"#, team)
                .fetch_optional(&self.pool)
                .await?
                .unwrap_or(false),
        )
    }

    #[tracing::instrument(skip(self, user), err)]
    async fn member_has_crm_access(&self, team: Uuid, user: &str) -> Result<bool, Self::Err> {
        Ok(super::member_access::member_has_crm_access(&self.pool, team, user).await?)
    }

    #[tracing::instrument(skip(self, identities), fields(identities = identities.len()), err)]
    async fn matches(
        &self,
        team: Uuid,
        identities: &[Identity],
    ) -> Result<Vec<MatchedIdentity>, Self::Err> {
        let (kinds, sources, values) = columns(identities);
        let emails: Vec<String> = identities
            .iter()
            .filter(|identity| identity.kind == IdentityKind::Email)
            .map(|identity| identity.value.clone())
            .collect();
        let rows = sqlx::query!(
            r#"SELECT i.kind AS "kind!", i.source AS "source!", i.value AS "value!",
                      ct.id AS "contact_id!",
                      (ct.hidden OR COALESCE(c.hidden, FALSE)) AS "hidden!"
               FROM crm_identities i
               JOIN UNNEST($2::text[], $3::text[], $4::text[]) AS wanted (kind, source, value)
                 ON wanted.kind = i.kind AND wanted.source = i.source AND wanted.value = i.value
               JOIN crm_contacts ct ON ct.id = i.contact_id AND ct.team_id = $1
               LEFT JOIN crm_companies c ON c.id = ct.company_id
               WHERE i.team_id = $1
               UNION
               SELECT 'email', '', ce.email, ct.id, (ct.hidden OR COALESCE(c.hidden, FALSE))
               FROM crm_contact_emails ce
               JOIN crm_contacts ct ON ct.id = ce.contact_id AND ct.team_id = $1
               LEFT JOIN crm_companies c ON c.id = ct.company_id
               WHERE ce.email = ANY($5::text[])"#,
            team,
            &kinds,
            &sources,
            &values,
            &emails,
        )
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|row| {
                Ok(MatchedIdentity {
                    identity: Identity {
                        kind: row
                            .kind
                            .parse()
                            .map_err(|_| FeedRepoError::UnknownKind(row.kind.clone()))?,
                        source: row.source,
                        value: row.value,
                    },
                    contact_id: row.contact_id,
                    hidden: row.hidden,
                })
            })
            .collect()
    }

    #[tracing::instrument(skip(self, contact), err)]
    async fn add_contact(&self, team: Uuid, contact: &NewContact) -> Result<Added, Self::Err> {
        if !self.crm_enabled(team).await? {
            return Ok(Added::CrmOff);
        }
        let mut tx = self.pool.begin().await?;
        let added = insert_contact(&mut tx, team, contact).await?;
        if matches!(added, Added::Created(_)) {
            tx.commit().await?;
        }
        Ok(added)
    }

    #[tracing::instrument(skip(self, identities, confirmed_by), err)]
    async fn attach(
        &self,
        team: Uuid,
        contact: Uuid,
        identities: &[Identity],
        confirmed_by: &str,
    ) -> Result<(), Self::Err> {
        Ok(attach(&self.pool, team, contact, identities, confirmed_by).await?)
    }

    #[tracing::instrument(skip(self, name), err)]
    async fn fill_name(&self, team: Uuid, contact: Uuid, name: &str) -> Result<(), Self::Err> {
        Ok(fill_name(&self.pool, team, contact, name).await?)
    }

    #[tracing::instrument(skip(self), err)]
    async fn contact_addresses(
        &self,
        team: Uuid,
        contact: Uuid,
    ) -> Result<Vec<(AddressKind, String)>, Self::Err> {
        let rows = sqlx::query!(
            r#"SELECT i.kind AS "kind!", i.value AS "value!"
               FROM crm_identities i
               WHERE i.team_id = $1 AND i.contact_id = $2 AND i.kind IN ('email', 'phone')
               UNION
               SELECT 'email', ce.email
               FROM crm_contact_emails ce
               JOIN crm_contacts ct ON ct.id = ce.contact_id
               WHERE ce.contact_id = $2 AND ct.team_id = $1"#,
            team,
            contact,
        )
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|row| {
                let kind = if row.kind == "phone" {
                    AddressKind::Phone
                } else {
                    AddressKind::Email
                };
                (kind, row.value)
            })
            .collect())
    }

    #[tracing::instrument(skip(self, contacts), err)]
    async fn contact_labels(
        &self,
        team: Uuid,
        contacts: &[Uuid],
    ) -> Result<Vec<(Uuid, Option<String>)>, Self::Err> {
        let rows = sqlx::query!(
            r#"SELECT ct.id AS "id!",
                      COALESCE(
                          NULLIF(ct.name, ''),
                          ct.email,
                          (SELECT i.value FROM crm_identities i
                           WHERE i.team_id = $1 AND i.contact_id = ct.id AND i.kind = 'phone'
                           ORDER BY i.created_at LIMIT 1)
                      ) AS label
               FROM crm_contacts ct
               WHERE ct.team_id = $1 AND ct.id = ANY($2)"#,
            team,
            contacts,
        )
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.into_iter().map(|row| (row.id, row.label)).collect())
    }

    #[tracing::instrument(skip(self, contacts), err)]
    async fn any_hidden(&self, team: Uuid, contacts: &[Uuid]) -> Result<bool, Self::Err> {
        Ok(sqlx::query_scalar!(
            r#"SELECT EXISTS (
                   SELECT 1 FROM crm_contacts ct
                   LEFT JOIN crm_companies c ON c.id = ct.company_id
                   WHERE ct.team_id = $1 AND ct.id = ANY($2)
                     AND (ct.hidden OR COALESCE(c.hidden, FALSE))
               ) AS "hidden!""#,
            team,
            contacts,
        )
        .fetch_one(&self.pool)
        .await?)
    }

    #[tracing::instrument(skip(self, key), err)]
    async fn remembered(
        &self,
        team: Uuid,
        pipeline: Uuid,
        key: &str,
    ) -> Result<Option<serde_json::Value>, Self::Err> {
        Ok(sqlx::query_scalar!(
            "SELECT response FROM crm_feed_requests
             WHERE team_id = $1 AND pipeline_id = $2 AND idempotency_key = $3
               AND created_at > now() - INTERVAL '7 days'",
            team,
            pipeline,
            key,
        )
        .fetch_optional(&self.pool)
        .await?)
    }

    #[tracing::instrument(skip(self, key, answer), err)]
    async fn remember(
        &self,
        team: Uuid,
        pipeline: Uuid,
        key: &str,
        answer: &serde_json::Value,
    ) -> Result<(), Self::Err> {
        let mut tx = self.pool.begin().await?;
        sqlx::query!(
            "DELETE FROM crm_feed_requests
             WHERE team_id = $1 AND created_at < now() - INTERVAL '7 days'",
            team,
        )
        .execute(&mut *tx)
        .await?;
        sqlx::query!(
            "INSERT INTO crm_feed_requests (team_id, pipeline_id, idempotency_key, response)
             VALUES ($1, $2, $3, $4)
             ON CONFLICT (team_id, pipeline_id, idempotency_key)
             DO UPDATE SET response = EXCLUDED.response, created_at = now()",
            team,
            pipeline,
            key,
            answer,
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    #[tracing::instrument(skip(self, review), fields(team_id = %review.team, kind = review.kind.as_ref()), err)]
    async fn open_review(&self, review: &NewReview) -> Result<Option<Uuid>, Self::Err> {
        let mut tx = self.pool.begin().await?;
        // One at a time per team, so the count below holds.
        sqlx::query!(
            "SELECT pg_advisory_xact_lock(hashtextextended('crm-review:' || $1::text, 0))",
            review.team.to_string(),
        )
        .execute(&mut *tx)
        .await?;
        // The same question asked again finds the open item.
        if let Some(open) = sqlx::query_scalar!(
            "UPDATE crm_review_items SET candidates = $4
             WHERE team_id = $1 AND status = 'open'
               AND dedupe_key = encode(sha256(convert_to($2 || chr(31) || $3, 'UTF8')), 'hex')
             RETURNING id",
            review.team,
            review.kind.as_ref(),
            review.question,
            &review.candidates,
        )
        .fetch_optional(&mut *tx)
        .await?
        {
            tx.commit().await?;
            return Ok(Some(open));
        }
        let open = sqlx::query_scalar!(
            r#"SELECT COUNT(*) AS "open!" FROM crm_review_items
               WHERE team_id = $1 AND status = 'open'"#,
            review.team,
        )
        .fetch_one(&mut *tx)
        .await?;
        if open >= MAX_OPEN_REVIEWS {
            return Ok(None);
        }
        let id = sqlx::query_scalar!(
            "INSERT INTO crm_review_items
                 (id, team_id, kind, reason, pipeline_id, incoming, candidates, dedupe_key,
                  created_by, worker_id, run_id, source_name)
             VALUES ($1, $2, $3, $4, $5, $6, $7,
                     encode(sha256(convert_to($3 || chr(31) || $8, 'UTF8')), 'hex'),
                     $9, $10, $11, $12)
             RETURNING id",
            Uuid::now_v7(),
            review.team,
            review.kind.as_ref(),
            review.reason,
            review.pipeline_id,
            review.incoming,
            &review.candidates,
            review.question,
            review.origin.user.as_ref(),
            review.origin.worker_id,
            review.origin.run_id,
            review.origin.source,
        )
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(Some(id))
    }

    #[tracing::instrument(skip(self), err)]
    async fn open_reviews(
        &self,
        team: Uuid,
        include_hidden: bool,
    ) -> Result<Vec<ReviewItem>, Self::Err> {
        // An item about a contact hidden from the person is not theirs to see.
        Ok(sqlx::query_as!(
            ReviewItem,
            "SELECT r.id, r.kind, r.reason, r.pipeline_id, r.incoming, r.candidates, r.status,
                    r.created_at, r.source_name
             FROM crm_review_items r
             WHERE r.team_id = $1 AND r.status = 'open'
               AND ($3 OR NOT EXISTS (
                    SELECT 1 FROM crm_contacts ct
                    LEFT JOIN crm_companies c ON c.id = ct.company_id
                    WHERE ct.team_id = $1 AND ct.id = ANY(r.candidates)
                      AND (ct.hidden OR COALESCE(c.hidden, FALSE))))
             ORDER BY r.created_at, r.id
             LIMIT $2",
            team,
            MAX_LISTED_REVIEWS,
            include_hidden,
        )
        .fetch_all(&self.pool)
        .await?)
    }

    #[tracing::instrument(skip(self), err)]
    async fn review(&self, team: Uuid, id: Uuid) -> Result<Option<ReviewItem>, Self::Err> {
        Ok(sqlx::query_as!(
            ReviewItem,
            "SELECT id, kind, reason, pipeline_id, incoming, candidates, status, created_at,
                    source_name
             FROM crm_review_items
             WHERE team_id = $1 AND id = $2",
            team,
            id,
        )
        .fetch_optional(&self.pool)
        .await?)
    }

    #[tracing::instrument(skip(self, by, answer), err)]
    async fn resolve_review(
        &self,
        team: Uuid,
        id: Uuid,
        by: &str,
        answer: &ReviewAnswer,
    ) -> Result<Resolved, Self::Err> {
        if matches!(answer, ReviewAnswer::New(_)) && !self.crm_enabled(team).await? {
            return Ok(Resolved::CrmOff);
        }
        let mut tx = self.pool.begin().await?;
        // The claim and the writes are one transaction: two answers to one
        // item never both write, and a refused answer leaves it open.
        let claimed = sqlx::query_scalar!(
            "UPDATE crm_review_items
             SET status = CASE WHEN $3 THEN 'dismissed' ELSE 'resolved' END,
                 resolved_by = $4, resolved_at = now()
             WHERE team_id = $1 AND id = $2 AND status = 'open'
             RETURNING id",
            team,
            id,
            matches!(answer, ReviewAnswer::Dismiss),
            by,
        )
        .fetch_optional(&mut *tx)
        .await?;
        if claimed.is_none() {
            return Ok(Resolved::NotOpen);
        }
        let written = async {
            Ok::<_, sqlx::Error>(match answer {
                ReviewAnswer::Dismiss => Resolved::Done(None),
                ReviewAnswer::Contact {
                    contact,
                    identities,
                    name,
                    email,
                    personal,
                    include_hidden,
                } => {
                    let theirs = sqlx::query_scalar!(
                        r#"SELECT EXISTS (
                               SELECT 1 FROM crm_contacts ct
                               LEFT JOIN crm_companies c ON c.id = ct.company_id
                               WHERE ct.id = $2 AND ct.team_id = $1
                                 AND ($3 OR (ct.hidden = FALSE
                                             AND COALESCE(c.hidden, FALSE) = FALSE))
                           ) AS "found!""#,
                        team,
                        contact,
                        include_hidden,
                    )
                    .fetch_one(&mut *tx)
                    .await?;
                    if !theirs {
                        return Ok(Resolved::NotTheirs);
                    }
                    let theirs = own_identities(&mut *tx, team, *contact, identities).await?;
                    attach(&mut *tx, team, *contact, &theirs, by).await?;
                    if let Some(name) = name {
                        fill_name(&mut *tx, team, *contact, name).await?;
                    }
                    if let Some(email) = email {
                        fill_email(&mut *tx, team, *contact, email, *personal).await?;
                    }
                    Resolved::Done(Some(*contact))
                }
                ReviewAnswer::New(contact) => match insert_contact(&mut tx, team, contact).await? {
                    Added::Created(id) => Resolved::Done(Some(id)),
                    Added::Raced => Resolved::Raced,
                    Added::Hidden => Resolved::Hidden,
                    Added::CrmOff => Resolved::CrmOff,
                },
            })
        }
        .await;
        let resolved = match written {
            Ok(resolved) => resolved,
            // Someone took the same email meanwhile: nothing is written and
            // the item stays open.
            Err(sqlx::Error::Database(error)) if error.is_unique_violation() => Resolved::Raced,
            Err(error) => return Err(error.into()),
        };
        if let Resolved::Done(contact) = resolved {
            sqlx::query!(
                "UPDATE crm_review_items SET resolved_contact_id = $3
                 WHERE team_id = $1 AND id = $2",
                team,
                id,
                contact,
            )
            .execute(&mut *tx)
            .await?;
            tx.commit().await?;
        }
        Ok(resolved)
    }
}
