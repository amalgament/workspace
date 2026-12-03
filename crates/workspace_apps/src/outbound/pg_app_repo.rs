//! Postgres apps: `app_entities` and `app_versions` rows, with grants
//! written through `entity_access_db_utils` in the same transaction.

#[cfg(test)]
mod test;

use chrono::{DateTime, Utc};
use entity_access::domain::models::AccessLevel;
use entity_access_db_utils::EntityAccessSourceType;
use macro_user_id::user_id::MacroUserIdStr;
use model_entity::EntityType;
use sqlx::PgPool;
use uuid::Uuid;

use crate::domain::models::{
    App, AppManifest, AppSharing, AppSource, AppVersion, ChannelShare, DataNeed, DataShareLevel,
    DataShareOutcome, DataShareSkip, DatabaseOwner, SOURCE_VERSION, SharedDatabase,
};
use crate::domain::ports::{AppRepo, ChannelShareWrite, StoredApp};

/// The team grant `sharing` gives: `Team` lets the team use the app,
/// `TeamEdit` also lets it change it. `None` for a private app.
fn team_level(sharing: AppSharing) -> Option<AccessLevel> {
    match sharing {
        AppSharing::Private => None,
        AppSharing::Team => Some(AccessLevel::View),
        AppSharing::TeamEdit => Some(AccessLevel::Edit),
    }
}

/// The sharing a stored team grant means. A grant of edit or more lets the
/// team change the app; any lesser grant lets it use the app.
fn sharing_of(level: Option<AccessLevel>) -> AppSharing {
    match level {
        None => AppSharing::Private,
        Some(AccessLevel::Edit | AccessLevel::Owner) => AppSharing::TeamEdit,
        Some(_) => AppSharing::Team,
    }
}

/// Why the Postgres apps adapter failed.
#[derive(Debug, thiserror::Error)]
pub enum PgAppError {
    /// The database failed.
    #[error("app storage failed")]
    Database(#[from] sqlx::Error),
    /// A stored query list or manifest could not be read or written.
    #[error("stored app queries or manifest are malformed")]
    Queries(#[from] serde_json::Error),
    /// A stored version has a source format this code does not know.
    #[error("stored app source has unknown version {0}")]
    UnknownVersion(i16),
    /// A stored owner id is not a user id.
    #[error("stored owner is not a user id")]
    Owner,
}

/// The Postgres apps repository.
#[derive(Debug, Clone)]
pub struct PgAppRepo {
    pool: PgPool,
}

impl PgAppRepo {
    /// The repository over `pool`.
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

#[derive(sqlx::FromRow)]
struct AppRow {
    id: Uuid,
    team_id: Option<Uuid>,
    name: String,
    user_id: String,
    current_version: i32,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

impl AppRow {
    fn into_app(self) -> Result<App, PgAppError> {
        Ok(App {
            id: self.id,
            name: self.name,
            user_id: MacroUserIdStr::try_from(self.user_id).map_err(|_| PgAppError::Owner)?,
            team_id: self.team_id,
            current_version: self.current_version,
            created_at: self.created_at,
            updated_at: self.updated_at,
        })
    }
}

#[derive(sqlx::FromRow)]
struct VersionRow {
    version: i32,
    source_version: i16,
    html: String,
    css: String,
    js: String,
    queries: serde_json::Value,
    manifest: serde_json::Value,
    note: String,
    created_by: String,
    created_at: DateTime<Utc>,
}

impl VersionRow {
    fn into_version(self) -> Result<AppVersion, PgAppError> {
        if self.source_version != SOURCE_VERSION {
            return Err(PgAppError::UnknownVersion(self.source_version));
        }
        Ok(AppVersion {
            version: self.version,
            source: AppSource {
                html: self.html,
                css: self.css,
                js: self.js,
            },
            queries: serde_json::from_value(self.queries)?,
            manifest: serde_json::from_value(self.manifest)?,
            note: self.note,
            created_by: self.created_by,
            created_at: self.created_at,
        })
    }
}

const APP_COLUMNS: &str = "id, team_id, name, user_id, current_version, created_at, updated_at";
/// Versions are served only while their app is out of the trash, so every
/// path that runs a version (the app's own calls, a published page,
/// RunAppAction) stops the moment the app is trashed, whatever it loaded.
const LIVE_APP: &str =
    "AND EXISTS (SELECT 1 FROM app_entities a WHERE a.id = $1 AND a.trashed_at IS NULL)";
const VERSION_COLUMNS: &str =
    "version, source_version, html, css, js, queries, manifest, note, created_by, created_at";

async fn insert_version(
    connection: &mut sqlx::PgConnection,
    id: Uuid,
    version: &AppVersion,
) -> Result<(), PgAppError> {
    sqlx::query(
        "INSERT INTO app_versions
             (app_id, version, source_version, html, css, js, queries, manifest, note, created_by, created_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)",
    )
    .bind(id)
    .bind(version.version)
    .bind(SOURCE_VERSION)
    .bind(&version.source.html)
    .bind(&version.source.css)
    .bind(&version.source.js)
    .bind(serde_json::to_value(&version.queries)?)
    .bind(serde_json::to_value(&version.manifest)?)
    .bind(&version.note)
    .bind(&version.created_by)
    .bind(version.created_at)
    .execute(connection)
    .await?;
    Ok(())
}

/// The first of `channels` (sorted and unique) that is not one `member` is
/// in with only members of team `team_id`, or `None` when every one is.
///
/// It holds, until the transaction ends, the locks that keep the answer true,
/// each kind taken in one statement in id order so two shares can never lock
/// in opposite orders: the channel rows (`FOR UPDATE`, which a new
/// participant's foreign key waits on), then every participant row (`FOR
/// SHARE`, against a leave, rejoin or removal), then the members' team rows
/// (`FOR SHARE`, against leaving the team).
async fn first_channel_off_team(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    channels: &[Uuid],
    member: &MacroUserIdStr<'_>,
    team_id: Uuid,
) -> Result<Option<Uuid>, PgAppError> {
    if channels.is_empty() {
        return Ok(None);
    }
    let found: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM comms_channels WHERE id = ANY($1) ORDER BY id FOR UPDATE",
    )
    .bind(channels)
    .fetch_all(&mut **transaction)
    .await?;
    let participants: Vec<(Uuid, String, bool)> = sqlx::query_as(
        "SELECT channel_id, user_id, left_at IS NULL FROM comms_channel_participants
         WHERE channel_id = ANY($1) ORDER BY channel_id, user_id FOR SHARE",
    )
    .bind(channels)
    .fetch_all(&mut **transaction)
    .await?;
    let mut members: Vec<String> = participants
        .iter()
        .filter(|(_, _, active)| *active)
        .map(|(_, user, _)| user.clone())
        .collect();
    members.sort();
    members.dedup();
    let on_team: Vec<String> = sqlx::query_scalar(
        "SELECT user_id FROM team_user WHERE team_id = $1 AND user_id = ANY($2)
         ORDER BY user_id FOR SHARE",
    )
    .bind(team_id)
    .bind(&members)
    .fetch_all(&mut **transaction)
    .await?;
    for channel in channels {
        let active: Vec<&str> = participants
            .iter()
            .filter(|(id, _, active)| id == channel && *active)
            .map(|(_, user, _)| user.as_str())
            .collect();
        let fits = found.contains(channel)
            && active.contains(&member.as_ref())
            && active
                .iter()
                .all(|user| on_team.iter().any(|teammate| teammate == user));
        if !fits {
            return Ok(Some(*channel));
        }
    }
    Ok(None)
}

/// Raise each of `channels`' grants on each database `needs` names to the
/// level it needs, where `owner` owns the database, never lowering one. The
/// database rows are locked first, in one statement in id order, as the
/// databases service locks a database for its own sharing writes. `channels`
/// and `needs` come sorted by id, so the grants are written in that order.
async fn raise_databases_for_channels(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    needs: &[DataNeed],
    channels: &[Uuid],
    owner: &MacroUserIdStr<'_>,
) -> Result<Vec<(Uuid, SharedDatabase)>, PgAppError> {
    let ids: Vec<Uuid> = needs.iter().map(|need| need.database_id).collect();
    let owners: Vec<(Uuid, String)> = sqlx::query_as(
        "SELECT database_id, user_id FROM database_entities
         WHERE database_id = ANY($1) AND trashed_at IS NULL ORDER BY database_id FOR UPDATE",
    )
    .bind(&ids)
    .fetch_all(&mut **transaction)
    .await?;
    let mut shared = Vec::new();
    for channel in channels {
        for need in needs {
            let database_owner = owners
                .iter()
                .find(|(id, _)| *id == need.database_id)
                .map(|(_, user)| user.as_str());
            let outcome = match database_owner {
                None => DataShareOutcome::Skipped {
                    reason: DataShareSkip::Unavailable,
                },
                Some(user) if user != owner.as_ref() => DataShareOutcome::Skipped {
                    reason: DataShareSkip::NotOwner,
                },
                Some(_) => raise_one(transaction, need, *channel).await?,
            };
            shared.push((
                *channel,
                SharedDatabase {
                    database_id: need.database_id,
                    name: need.name.clone(),
                    level: need.level,
                    outcome,
                },
            ));
        }
    }
    Ok(shared)
}

/// Raise `channel`'s grant on `need`'s database, whose row the caller holds.
async fn raise_one(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    need: &DataNeed,
    channel: Uuid,
) -> Result<DataShareOutcome, PgAppError> {
    let current: Option<AccessLevel> = sqlx::query_scalar(
        "SELECT access_level FROM entity_access
         WHERE entity_id = $1 AND entity_type = 'database' AND source_type = 'channel'
           AND source_id = $2 AND granted_from_project_id IS NULL",
    )
    .bind(need.database_id)
    .bind(channel.to_string())
    .fetch_optional(&mut **transaction)
    .await?;
    if need.level.covered_by(current) {
        return Ok(DataShareOutcome::AlreadyShared);
    }
    entity_access_db_utils::channel_share::raise(
        transaction,
        &need.database_id,
        EntityType::Database,
        &channel,
        need.level.access_level(),
    )
    .await?;
    Ok(DataShareOutcome::Shared)
}

impl AppRepo for PgAppRepo {
    type Err = PgAppError;

    async fn create(
        &self,
        app: &App,
        first: &AppVersion,
        sharing: AppSharing,
    ) -> Result<(), Self::Err> {
        let mut transaction = self.pool.begin().await?;
        sqlx::query(
            "INSERT INTO app_entities (id, team_id, name, user_id, current_version, created_at, updated_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7)",
        )
        .bind(app.id)
        .bind(app.team_id)
        .bind(&app.name)
        .bind(app.user_id.as_ref())
        .bind(first.version)
        .bind(app.created_at)
        .bind(app.updated_at)
        .execute(&mut *transaction)
        .await?;
        insert_version(&mut transaction, app.id, first).await?;
        entity_access_db_utils::insert_entity_access_row(
            &mut transaction,
            &app.id,
            EntityType::App,
            app.user_id.as_ref(),
            EntityAccessSourceType::User,
            AccessLevel::Owner,
        )
        .await?;
        if let (Some(level), Some(team_id)) = (team_level(sharing), app.team_id) {
            entity_access_db_utils::team_share::upsert_direct(
                &mut transaction,
                &app.id,
                EntityType::App,
                team_id,
                level,
            )
            .await?;
        }
        transaction.commit().await?;
        Ok(())
    }

    async fn get(&self, id: Uuid) -> Result<Option<StoredApp>, Self::Err> {
        let Some(row) = sqlx::query_as::<_, AppRow>(&format!(
            "SELECT {APP_COLUMNS} FROM app_entities WHERE id = $1 AND trashed_at IS NULL"
        ))
        .bind(id)
        .fetch_optional(&self.pool)
        .await?
        else {
            return Ok(None);
        };
        let level = match row.team_id {
            Some(team_id) => {
                let mut connection = self.pool.acquire().await?;
                entity_access_db_utils::team_share::direct_level(
                    &mut connection,
                    &id,
                    EntityType::App,
                    team_id,
                )
                .await?
            }
            None => None,
        };
        Ok(Some(StoredApp {
            app: row.into_app()?,
            sharing: sharing_of(level),
        }))
    }

    async fn get_version(&self, id: Uuid, version: i32) -> Result<Option<AppVersion>, Self::Err> {
        sqlx::query_as::<_, VersionRow>(&format!(
            "SELECT {VERSION_COLUMNS} FROM app_versions WHERE app_id = $1 AND version = $2 {LIVE_APP}"
        ))
        .bind(id)
        .bind(version)
        .fetch_optional(&self.pool)
        .await?
        .map(VersionRow::into_version)
        .transpose()
    }

    async fn list(&self, ids: &[Uuid]) -> Result<Vec<App>, Self::Err> {
        sqlx::query_as::<_, AppRow>(&format!(
            "SELECT {APP_COLUMNS} FROM app_entities WHERE id = ANY($1) AND trashed_at IS NULL"
        ))
        .bind(ids)
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(AppRow::into_app)
        .collect()
    }

    async fn list_versions(&self, id: Uuid) -> Result<Vec<AppVersion>, Self::Err> {
        sqlx::query_as::<_, VersionRow>(&format!(
            "SELECT {VERSION_COLUMNS} FROM app_versions WHERE app_id = $1 {LIVE_APP} ORDER BY version DESC"
        ))
        .bind(id)
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(VersionRow::into_version)
        .collect()
    }

    async fn add_version(&self, id: Uuid, version: &AppVersion) -> Result<bool, Self::Err> {
        let mut transaction = self.pool.begin().await?;
        // Moving the pointer first locks the app row, so two edits from the
        // same base cannot both land.
        let moved = sqlx::query(
            "UPDATE app_entities SET current_version = $2, updated_at = now()
             WHERE id = $1 AND current_version = $2 - 1",
        )
        .bind(id)
        .bind(version.version)
        .execute(&mut *transaction)
        .await?;
        if moved.rows_affected() != 1 {
            return Ok(false);
        }
        insert_version(&mut transaction, id, version).await?;
        transaction.commit().await?;
        Ok(true)
    }

    async fn channel_share_count(&self, id: Uuid) -> Result<u32, Self::Err> {
        let grants =
            entity_access_db_utils::get_direct_channel_grants(&self.pool, &id, EntityType::App)
                .await?;
        Ok(u32::try_from(grants.len()).unwrap_or(u32::MAX))
    }

    async fn share_with_channels(
        &self,
        id: Uuid,
        owner: &MacroUserIdStr<'_>,
        shares: &[ChannelShare],
    ) -> Result<ChannelShareWrite, Self::Err> {
        use models_permissions::share_permission::channel_share_permission::{
            UpdateChannelSharePermission, UpdateOperation,
        };
        let mut transaction = self.pool.begin().await?;
        // The app's row lock: an edit or restore moves current_version under
        // the same lock (add_version), so the manifest read below is the one
        // in force when these grants commit.
        let app: Option<(Option<Uuid>, i32)> = sqlx::query_as(
            "SELECT team_id, current_version FROM app_entities
             WHERE id = $1 AND trashed_at IS NULL FOR UPDATE",
        )
        .bind(id)
        .fetch_optional(&mut *transaction)
        .await?;
        let Some((team_id, current_version)) = app else {
            return Ok(ChannelShareWrite::Gone);
        };
        let Some(team_id) = team_id else {
            return Ok(ChannelShareWrite::NoTeam);
        };
        // One entry per channel, the last one asked winning, in id order: every
        // lock below is taken in id order, so two shares never deadlock.
        let by_channel: std::collections::BTreeMap<Uuid, Option<DataShareLevel>> = shares
            .iter()
            .map(|share| (share.channel_id, share.level))
            .collect();
        let granted: Vec<Uuid> = by_channel
            .iter()
            .filter(|(_, level)| level.is_some())
            .map(|(channel, _)| *channel)
            .collect();
        if let Some(refused) =
            first_channel_off_team(&mut transaction, &granted, owner, team_id).await?
        {
            return Ok(ChannelShareWrite::ChannelRefused(refused));
        }
        let changes: Vec<UpdateChannelSharePermission> = by_channel
            .iter()
            .map(|(channel, level)| UpdateChannelSharePermission {
                operation: match level {
                    Some(_) => UpdateOperation::Replace,
                    None => UpdateOperation::Remove,
                },
                channel_id: channel.to_string(),
                access_level: level.map(DataShareLevel::access_level),
            })
            .collect();
        entity_access_db_utils::update_entity_access_channel_share_permissions(
            &mut transaction,
            &id,
            EntityType::App,
            &changes,
        )
        .await?;
        let manifest: serde_json::Value = sqlx::query_scalar(
            "SELECT manifest FROM app_versions WHERE app_id = $1 AND version = $2",
        )
        .bind(id)
        .bind(current_version)
        .fetch_one(&mut *transaction)
        .await?;
        let manifest: AppManifest = serde_json::from_value(manifest)?;
        let mut needs = manifest.data_needs();
        needs.sort_by_key(|need| need.database_id);
        needs.dedup_by_key(|need| need.database_id);
        let shared = if granted.is_empty() {
            Vec::new()
        } else {
            raise_databases_for_channels(&mut transaction, &needs, &granted, owner).await?
        };
        transaction.commit().await?;
        Ok(ChannelShareWrite::Shared(shared))
    }

    async fn set_trashed(&self, id: Uuid, trashed: bool) -> Result<bool, Self::Err> {
        // Only a change counts: trashing a trashed app, or restoring one that
        // is not in the trash, finds no row.
        let result = sqlx::query(
            "UPDATE app_entities
             SET trashed_at = CASE WHEN $2 THEN now() ELSE NULL END
             WHERE id = $1 AND (trashed_at IS NULL) = $2",
        )
        .bind(id)
        .bind(trashed)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() == 1)
    }

    async fn rename(&self, id: Uuid, name: &str) -> Result<bool, Self::Err> {
        let result =
            sqlx::query("UPDATE app_entities SET name = $2, updated_at = now() WHERE id = $1")
                .bind(id)
                .bind(name)
                .execute(&self.pool)
                .await?;
        Ok(result.rows_affected() == 1)
    }

    async fn set_sharing(
        &self,
        id: Uuid,
        team_id: Uuid,
        sharing: AppSharing,
    ) -> Result<(), Self::Err> {
        let mut connection = self.pool.acquire().await?;
        match team_level(sharing) {
            Some(level) => {
                entity_access_db_utils::team_share::upsert_direct(
                    &mut connection,
                    &id,
                    EntityType::App,
                    team_id,
                    level,
                )
                .await?;
            }
            None => {
                entity_access_db_utils::team_share::delete_direct(
                    &mut connection,
                    &id,
                    EntityType::App,
                    team_id,
                )
                .await?;
            }
        }
        Ok(())
    }

    async fn user_name(&self, user: &MacroUserIdStr<'_>) -> Result<Option<String>, Self::Err> {
        let row: Option<(Option<String>, Option<String>)> = sqlx::query_as(
            "SELECT mui.first_name, mui.last_name
             FROM \"User\" u
             JOIN macro_user_info mui ON mui.macro_user_id = u.macro_user_id
             WHERE u.id = $1",
        )
        .bind(user.as_ref())
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.and_then(|(first, last)| {
            let name = [first, last]
                .into_iter()
                .flatten()
                .map(|part| part.trim().to_owned())
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join(" ");
            (!name.is_empty()).then_some(name)
        }))
    }

    async fn database_owner(
        &self,
        database: Uuid,
        team_id: Uuid,
    ) -> Result<Option<DatabaseOwner>, Self::Err> {
        let row: Option<(String, Option<String>, Option<String>, bool)> = sqlx::query_as(
            "SELECT d.user_id, mui.first_name, mui.last_name,
                    EXISTS (SELECT 1 FROM team_user t WHERE t.team_id = $2 AND t.user_id = d.user_id)
             FROM database_entities d
             LEFT JOIN \"User\" u ON u.id = d.user_id
             LEFT JOIN macro_user_info mui ON mui.macro_user_id = u.macro_user_id
             WHERE d.database_id = $1",
        )
        .bind(database)
        .bind(team_id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(|(user_id, first, last, on_team)| {
            let name = [first, last]
                .into_iter()
                .flatten()
                .map(|part| part.trim().to_owned())
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join(" ");
            DatabaseOwner {
                user_id,
                name: (!name.is_empty()).then_some(name),
                on_team,
            }
        }))
    }

    async fn database_team_level(
        &self,
        database: Uuid,
        team_id: Uuid,
    ) -> Result<Option<AccessLevel>, Self::Err> {
        let mut connection = self.pool.acquire().await?;
        Ok(entity_access_db_utils::team_share::direct_level(
            &mut connection,
            &database,
            EntityType::Database,
            team_id,
        )
        .await?)
    }

    async fn delete(&self, id: Uuid) -> Result<bool, Self::Err> {
        // Versions and consents cascade; the cleanup trigger deletes the grants.
        let result = sqlx::query("DELETE FROM app_entities WHERE id = $1")
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(result.rows_affected() == 1)
    }

    async fn get_consent(
        &self,
        id: Uuid,
        user: &MacroUserIdStr<'_>,
    ) -> Result<Option<AppManifest>, Self::Err> {
        let row: Option<(serde_json::Value,)> =
            sqlx::query_as("SELECT manifest FROM app_consents WHERE app_id = $1 AND user_id = $2")
                .bind(id)
                .bind(user.as_ref())
                .fetch_optional(&self.pool)
                .await?;
        Ok(row
            .map(|(manifest,)| serde_json::from_value(manifest))
            .transpose()?)
    }

    async fn set_consent(
        &self,
        id: Uuid,
        user: &MacroUserIdStr<'_>,
        rights: &AppManifest,
    ) -> Result<(), Self::Err> {
        sqlx::query(
            "INSERT INTO app_consents (app_id, user_id, manifest) VALUES ($1, $2, $3)
             ON CONFLICT (app_id, user_id)
             DO UPDATE SET manifest = EXCLUDED.manifest, granted_at = now()",
        )
        .bind(id)
        .bind(user.as_ref())
        .bind(serde_json::to_value(rights)?)
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}
