//! [`DndRepo`] over `crm_contact_dnd` and its append-only audit.

use std::str::FromStr;

use chrono::Utc;
use macro_user_id::user_id::MacroUserIdStr;
use sqlx::PgPool;
use uuid::Uuid;

use crate::domain::dnd::unsubscribe::{
    ContactLinks, UNSUBSCRIBE_CHANGED_BY, UNSUBSCRIBE_SOURCE, UnsubscribeLink, UnsubscribeStore,
    issue,
};
use crate::domain::dnd::{
    AddressKind, ContactChannel, DndError, DndRepo, DndState, StoredDnd, normalize,
};

#[cfg(test)]
mod test;

/// The source a person's own choice is recorded under.
pub const PERSON_SOURCE: &str = "person";

/// The Postgres do-not-contact store.
#[derive(Clone)]
pub struct PgDndRepo {
    pool: PgPool,
}

impl PgDndRepo {
    /// Over `pool`.
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

fn storage(error: sqlx::Error) -> DndError {
    DndError::Storage(error.into())
}

/// Write `state` for one address and channel, and audit the change, inside
/// `transaction`. `next` decides the new state from the current one.
#[expect(
    clippy::too_many_arguments,
    reason = "one row's full identity and change"
)]
async fn change(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    team: Uuid,
    kind: AddressKind,
    address: &str,
    channel: ContactChannel,
    source: &str,
    contact_id: Option<Uuid>,
    changed_by: &str,
    next: impl FnOnce(Option<DndState>) -> DndState,
) -> Result<bool, DndError> {
    let current = sqlx::query_scalar!(
        "SELECT state FROM crm_contact_dnd
         WHERE team_id = $1 AND address_kind = $2 AND address = $3 AND channel = $4
         FOR UPDATE",
        team,
        kind.as_ref(),
        address,
        channel.as_ref(),
    )
    .fetch_optional(&mut **transaction)
    .await
    .map_err(storage)?
    .map(|state| DndState::from_str(&state))
    .transpose()
    .map_err(|error| DndError::Storage(anyhow::anyhow!("unknown do-not-contact state: {error}")))?;
    let state = next(current);
    if current == Some(state) {
        return Ok(false);
    }
    let now = Utc::now();
    sqlx::query!(
        "INSERT INTO crm_contact_dnd
             (team_id, address_kind, address, channel, state, source, contact_id, updated_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
         ON CONFLICT (team_id, address_kind, address, channel) DO UPDATE
         SET state = EXCLUDED.state, source = EXCLUDED.source,
             contact_id = COALESCE(EXCLUDED.contact_id, crm_contact_dnd.contact_id),
             updated_at = EXCLUDED.updated_at",
        team,
        kind.as_ref(),
        address,
        channel.as_ref(),
        state.as_ref(),
        source,
        contact_id,
        now,
    )
    .execute(&mut **transaction)
    .await
    .map_err(storage)?;
    sqlx::query!(
        "INSERT INTO crm_contact_dnd_audit
             (id, team_id, address_kind, address, channel, from_state, to_state,
              changed_by, contact_id, changed_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
        Uuid::now_v7(),
        team,
        kind.as_ref(),
        address,
        channel.as_ref(),
        current.map(|state| state.as_ref().to_owned()),
        state.as_ref(),
        changed_by,
        contact_id,
        now,
    )
    .execute(&mut **transaction)
    .await
    .map_err(storage)?;
    Ok(true)
}

impl DndRepo for PgDndRepo {
    #[tracing::instrument(skip(self), err)]
    async fn teams_of(&self, user: &MacroUserIdStr<'_>) -> Result<Vec<Uuid>, DndError> {
        sqlx::query_scalar!(
            "SELECT team_id FROM team_user WHERE user_id = $1",
            user.as_ref(),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(storage)
    }

    #[tracing::instrument(skip(self, addresses), fields(addresses = addresses.len()), err)]
    async fn held(
        &self,
        teams: &[Uuid],
        channel: ContactChannel,
        addresses: &[String],
    ) -> Result<Vec<String>, DndError> {
        if addresses.is_empty() {
            return Ok(Vec::new());
        }
        sqlx::query_scalar!(
            "SELECT DISTINCT address FROM crm_contact_dnd
             WHERE team_id = ANY($1) AND channel = $2 AND address = ANY($3)
               AND state IN ('blocked', 'unknown')",
            teams,
            channel.as_ref(),
            addresses,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(storage)
    }

    #[tracing::instrument(skip(self), err)]
    async fn holds_any(&self, teams: &[Uuid]) -> Result<bool, DndError> {
        sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM crm_contact_dnd WHERE team_id = ANY($1)) AS "any!""#,
            teams,
        )
        .fetch_one(&self.pool)
        .await
        .map_err(storage)
    }

    #[tracing::instrument(skip(self, states), fields(states = states.len()), err)]
    async fn record_import(
        &self,
        team: Uuid,
        contact_id: Option<Uuid>,
        source: &str,
        states: &[(AddressKind, String, ContactChannel, DndState)],
        changed_by: &str,
    ) -> Result<u64, DndError> {
        let mut transaction = self.pool.begin().await.map_err(storage)?;
        let mut changed = 0;
        for (kind, raw, channel, read) in states {
            if channel.address_kind() != *kind {
                continue;
            }
            let Some(address) = normalize(*kind, raw) else {
                continue;
            };
            let read = *read;
            if change(
                &mut transaction,
                team,
                *kind,
                &address,
                *channel,
                source,
                contact_id,
                changed_by,
                // An import only makes a state stricter or known.
                |current| current.map_or(read, |current| current.after_import(read)),
            )
            .await?
            {
                changed += 1;
            }
        }
        transaction.commit().await.map_err(storage)?;
        Ok(changed)
    }

    #[tracing::instrument(skip(self, address), err)]
    async fn set_by_person(
        &self,
        team: Uuid,
        person: &MacroUserIdStr<'_>,
        kind: AddressKind,
        address: &str,
        channel: ContactChannel,
        state: DndState,
    ) -> Result<(), DndError> {
        if channel.address_kind() != kind {
            return Err(DndError::BadAddress(kind));
        }
        let address = normalize(kind, address).ok_or(DndError::BadAddress(kind))?;
        let mut transaction = self.pool.begin().await.map_err(storage)?;
        let role = sqlx::query_scalar!(
            r#"SELECT team_role::text AS "role!" FROM team_user
               WHERE team_id = $1 AND user_id = $2 FOR SHARE"#,
            team,
            person.as_ref(),
        )
        .fetch_optional(&mut *transaction)
        .await
        .map_err(storage)?
        .ok_or(DndError::NotAMember)?;
        // A member may mark anyone blocked, and unknown OK; lifting a block
        // (the direction the law cares about) takes the owner or an admin.
        let current = sqlx::query_scalar!(
            "SELECT state FROM crm_contact_dnd
             WHERE team_id = $1 AND address_kind = $2 AND address = $3 AND channel = $4
             FOR UPDATE",
            team,
            kind.as_ref(),
            address,
            channel.as_ref(),
        )
        .fetch_optional(&mut *transaction)
        .await
        .map_err(storage)?;
        if current.as_deref() == Some(DndState::Blocked.as_ref())
            && state == DndState::Allowed
            && !matches!(role.as_str(), "owner" | "admin")
        {
            return Err(DndError::NeedsAdmin);
        }
        change(
            &mut transaction,
            team,
            kind,
            &address,
            channel,
            PERSON_SOURCE,
            None,
            person.as_ref(),
            |_| state,
        )
        .await?;
        transaction.commit().await.map_err(storage)?;
        Ok(())
    }

    #[tracing::instrument(skip(self, addresses), fields(addresses = addresses.len()), err)]
    async fn states(
        &self,
        team: Uuid,
        addresses: &[(AddressKind, String)],
    ) -> Result<Vec<StoredDnd>, DndError> {
        let kinds: Vec<String> = addresses
            .iter()
            .map(|(kind, _)| kind.as_ref().to_owned())
            .collect();
        let values: Vec<String> = addresses
            .iter()
            .map(|(_, address)| address.clone())
            .collect();
        let rows = sqlx::query!(
            "SELECT dnd.address_kind, dnd.address, dnd.channel, dnd.state, dnd.source,
                    dnd.contact_id, dnd.updated_at
             FROM crm_contact_dnd dnd
             JOIN UNNEST($2::text[], $3::text[]) AS wanted (kind, address)
               ON wanted.kind = dnd.address_kind AND wanted.address = dnd.address
             WHERE dnd.team_id = $1
             ORDER BY dnd.address, dnd.channel",
            team,
            &kinds,
            &values,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(storage)?;
        rows.into_iter()
            .map(|row| {
                let parse = |what: &str, value: &str| {
                    DndError::Storage(anyhow::anyhow!("unknown do-not-contact {what}: {value}"))
                };
                Ok(StoredDnd {
                    kind: AddressKind::from_str(&row.address_kind)
                        .map_err(|_| parse("address kind", &row.address_kind))?,
                    channel: ContactChannel::from_str(&row.channel)
                        .map_err(|_| parse("channel", &row.channel))?,
                    state: DndState::from_str(&row.state)
                        .map_err(|_| parse("state", &row.state))?,
                    address: row.address,
                    source: row.source,
                    contact_id: row.contact_id,
                    updated_at: row.updated_at,
                })
            })
            .collect()
    }
}

impl UnsubscribeStore for PgDndRepo {
    #[tracing::instrument(skip_all, err)]
    async fn save(
        &self,
        token_sha256: [u8; 32],
        teams: &[Uuid],
        address: &str,
    ) -> Result<(), DndError> {
        sqlx::query!(
            "INSERT INTO crm_unsubscribe_links (token_sha256, team_id, address)
             SELECT $1, team, $3 FROM UNNEST($2::uuid[]) AS team",
            &token_sha256[..],
            teams,
            address,
        )
        .execute(&self.pool)
        .await
        .map_err(storage)?;
        Ok(())
    }

    #[tracing::instrument(skip_all, err)]
    async fn apply(&self, token_sha256: [u8; 32]) -> Result<bool, DndError> {
        let mut transaction = self.pool.begin().await.map_err(storage)?;
        let links = sqlx::query!(
            "UPDATE crm_unsubscribe_links SET used_at = COALESCE(used_at, now())
             WHERE token_sha256 = $1
             RETURNING team_id, address",
            &token_sha256[..],
        )
        .fetch_all(&mut *transaction)
        .await
        .map_err(storage)?;
        for link in &links {
            change(
                &mut transaction,
                link.team_id,
                AddressKind::Email,
                &link.address,
                ContactChannel::Email,
                UNSUBSCRIBE_SOURCE,
                None,
                UNSUBSCRIBE_CHANGED_BY,
                // Only ever stricter, as an import: a person's own allowed
                // gives way to the recipient's own request.
                |current| {
                    current.map_or(DndState::Blocked, |current| {
                        current.after_import(DndState::Blocked)
                    })
                },
            )
            .await?;
        }
        transaction.commit().await.map_err(storage)?;
        Ok(!links.is_empty())
    }
}

/// [`ContactLinks`] over the do-not-contact store: a link only for a
/// recipient one of the sender's teams holds as a CRM contact.
#[derive(Clone)]
pub struct PgContactLinks {
    repo: PgDndRepo,
    public_base: Option<String>,
}

impl PgContactLinks {
    /// Links kept through `repo`, served below `public_base` (the public
    /// https URL `/unsubscribe/{token}` is mounted under, already checked
    /// with [`public_base`](crate::domain::dnd::unsubscribe::public_base)).
    /// Without one, a send to a contact is refused
    /// ([`DndError::NoPublicUrl`]); sends to anyone else go on.
    pub fn new(repo: PgDndRepo, public_base: Option<String>) -> Self {
        Self { repo, public_base }
    }

    /// Of `teams`, those holding `address` (normalized) as a contact's.
    async fn teams_holding(&self, teams: &[Uuid], address: &str) -> Result<Vec<Uuid>, DndError> {
        sqlx::query_scalar!(
            r#"SELECT DISTINCT c.team_id AS "team_id!" FROM crm_contact_emails e
               JOIN crm_contacts c ON c.id = e.contact_id
               WHERE e.email = $2 AND c.team_id = ANY($1)"#,
            teams,
            address,
        )
        .fetch_all(&self.repo.pool)
        .await
        .map_err(storage)
    }
}

impl ContactLinks for PgContactLinks {
    fn link<'a>(
        &'a self,
        sender: &'a MacroUserIdStr<'_>,
        recipient: &'a str,
    ) -> futures::future::BoxFuture<'a, Result<Option<UnsubscribeLink>, DndError>> {
        Box::pin(async move {
            let Some(address) = normalize(AddressKind::Email, recipient) else {
                return Ok(None);
            };
            let teams = self.repo.teams_of(sender).await?;
            if teams.is_empty() {
                return Ok(None);
            }
            let teams = self.teams_holding(&teams, &address).await?;
            if teams.is_empty() {
                return Ok(None);
            }
            let base = self.public_base.as_deref().ok_or(DndError::NoPublicUrl)?;
            issue(&self.repo, base, &teams, &address)
                .await?
                .map(Some)
                .ok_or(DndError::NoPublicUrl)
        })
    }
}
