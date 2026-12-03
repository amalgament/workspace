//! The durable `macro.databases` events other domains consume; open grids'
//! liveness pings are the separate `TableEventPublisher`.

use activity::Actor;
use bot_id::BotId;
use chrono::{DateTime, Utc};
use macro_event_broker::{Event, MacroEvent, TopicEvent};
use macro_event_topics::MacroDatabasesTopic;
use macro_user_id::user_id::MacroUserIdStr;
use serde::{Deserialize, Serialize};

use crate::domain::journal::RowChangeKind;
use crate::domain::models::{DatabaseId, RowId, TableId, TableVersion};
use uuid::Uuid;

#[cfg(test)]
mod test;

/// Who performed a write: the principal that mechanically acted and, when a
/// bot acted for a user, the user whose feed the action belongs on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attribution {
    /// Who mechanically acted.
    pub actor: Actor<'static>,
    /// The user the actor acted for, when different from the actor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_behalf_of: Option<MacroUserIdStr<'static>>,
}

impl Attribution {
    /// A user acting for themselves.
    pub fn user(user: MacroUserIdStr<'static>) -> Self {
        Self {
            actor: Actor::new_from_user(user),
            on_behalf_of: None,
        }
    }

    /// `user` acting, or `bot` acting for them.
    pub fn acting(user: MacroUserIdStr<'static>, bot: Option<BotId>) -> Self {
        match bot {
            Some(bot) => Self {
                actor: Actor::new_from_bot(bot),
                on_behalf_of: Some(user),
            },
            None => Self::user(user),
        }
    }
}

/// Metadata for [`DatabaseTopicEvent::Created`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DatabaseCreatedMetadata {
    /// The id of the created database.
    pub database_id: DatabaseId,
    /// The owner (creator) of the database.
    pub owner: MacroUserIdStr<'static>,
    /// The display name it was created with.
    pub name: String,
    /// Creation timestamp reported by the repository.
    pub created_at: DateTime<Utc>,
    /// Who created it.
    pub attribution: Attribution,
}

/// Metadata for [`DatabaseTopicEvent::Renamed`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DatabaseRenamedMetadata {
    /// The id of the renamed database.
    pub database_id: DatabaseId,
    /// Who renamed it; `None` for internal callers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attribution: Option<Attribution>,
    /// The new display name.
    pub name: String,
}

/// Metadata for [`DatabaseTopicEvent::Trashed`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DatabaseTrashedMetadata {
    /// The id of the trashed database.
    pub database_id: DatabaseId,
    /// Who trashed it; `None` for internal callers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attribution: Option<Attribution>,
}

/// Metadata for [`DatabaseTopicEvent::Restored`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DatabaseRestoredMetadata {
    /// The id of the restored database.
    pub database_id: DatabaseId,
    /// Who restored it; `None` for internal callers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attribution: Option<Attribution>,
}

/// Metadata for [`DatabaseTopicEvent::Purged`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DatabasePurgedMetadata {
    /// The id of the permanently deleted database.
    pub database_id: DatabaseId,
}

/// Metadata for [`DatabaseTopicEvent::SharingChanged`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DatabaseSharingChangedMetadata {
    /// The database whose sharing changed.
    pub database_id: DatabaseId,
    /// Who changed it; `None` for internal callers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attribution: Option<Attribution>,
}

/// Most rows one table's change lists in a tables-changed event; the rest
/// are counted in [`TableVersionChange::more_rows`].
pub const MAX_CHANGED_ROWS_PER_TABLE: usize = 100;

/// How a write changed a row, as consumers of the event read it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangedRowKind {
    /// The row was added.
    Added,
    /// Some of its cells were written.
    Changed,
    /// The row was removed.
    Removed,
}

impl From<RowChangeKind> for ChangedRowKind {
    fn from(kind: RowChangeKind) -> Self {
        match kind {
            RowChangeKind::Insert => Self::Added,
            RowChangeKind::Update => Self::Changed,
            RowChangeKind::Delete => Self::Removed,
        }
    }
}

/// A row one write touched, and how.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangedRow {
    /// The row.
    pub row_id: RowId,
    /// How the write changed it.
    pub kind: ChangedRowKind,
}

/// One table whose contents or shape moved, and the version it moved to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TableVersionChange {
    /// The table written.
    pub table_id: TableId,
    /// Its version after the write.
    pub version: TableVersion,
    /// The rows this version touched, as its journal records them, at most
    /// [`MAX_CHANGED_ROWS_PER_TABLE`]. Empty for a write that touched no
    /// rows, a version the journal could not be read for, and events from
    /// producers that predate it.
    #[serde(default)]
    pub rows: Vec<ChangedRow>,
    /// Rows the version touched beyond those listed.
    #[serde(default)]
    pub more_rows: u32,
}

impl TableVersionChange {
    /// A table's change with the rows its journal recorded for this
    /// version, listing at most [`MAX_CHANGED_ROWS_PER_TABLE`] and
    /// counting the rest.
    pub fn with_rows(
        table_id: TableId,
        version: TableVersion,
        touched: &[(RowId, RowChangeKind)],
    ) -> Self {
        let rows: Vec<ChangedRow> = touched
            .iter()
            .take(MAX_CHANGED_ROWS_PER_TABLE)
            .map(|(row_id, kind)| ChangedRow {
                row_id: *row_id,
                kind: ChangedRowKind::from(*kind),
            })
            .collect();
        let unlisted = touched.len().saturating_sub(rows.len());
        let more_rows = u32::try_from(unlisted).unwrap_or(u32::MAX);
        Self {
            table_id,
            version,
            rows,
            more_rows,
        }
    }
}

/// Metadata for [`DatabaseTopicEvent::TablesChanged`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DatabaseTablesChangedMetadata {
    /// The database the tables belong to.
    pub database_id: DatabaseId,
    /// Who wrote; `None` for internal callers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attribution: Option<Attribution>,
    /// Every table of this database the write touched.
    pub tables: Vec<TableVersionChange>,
    /// Written through a storage consumer (a pipeline, say) rather than as
    /// a database: the consumer records its own activity.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub storage: bool,
}

/// Metadata for [`DatabaseTopicEvent::RowsAdded`]. Ids only: whoever
/// consumes it reads the rows again under their own access.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DatabaseRowsAddedMetadata {
    /// The database the rows were added to.
    pub database_id: DatabaseId,
    /// The table the rows were added to.
    pub table_id: TableId,
    /// The webhook whose delivery added them.
    pub webhook_id: Uuid,
    /// The new rows, in the order the delivery sent them.
    pub rows: Vec<RowId>,
}

/// Events that can be published to [`MacroDatabasesTopic`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event_type", content = "metadata")]
pub enum DatabaseTopicEvent {
    /// A database was created.
    #[serde(rename = "database.created")]
    Created(DatabaseCreatedMetadata),
    /// A database's display name changed.
    #[serde(rename = "database.renamed")]
    Renamed(DatabaseRenamedMetadata),
    /// A database was soft-deleted.
    #[serde(rename = "database.trashed")]
    Trashed(DatabaseTrashedMetadata),
    /// A trashed database was brought back.
    #[serde(rename = "database.restored")]
    Restored(DatabaseRestoredMetadata),
    /// A database and everything in it was permanently deleted.
    #[serde(rename = "database.purged")]
    Purged(DatabasePurgedMetadata),
    /// Rows or schema changed in one or more tables of a database. One
    /// event per database per write, however many tables the write touched.
    #[serde(rename = "database.tables_changed")]
    TablesChanged(DatabaseTablesChangedMetadata),
    /// Who the database is shared with changed.
    #[serde(rename = "database.sharing_changed")]
    SharingChanged(DatabaseSharingChangedMetadata),
    /// Icon or color metadata changed without touching content recency.
    #[serde(rename = "database.appearance_changed")]
    AppearanceChanged {
        /// The database entity.
        database_id: DatabaseId,
        /// The editor, when authenticated.
        attribution: Option<Attribution>,
        /// Previous and saved appearance.
        change: activity::AppearanceChange,
    },
    /// A webhook delivery added rows to a table. One event per delivery,
    /// however many rows it carried. The insert itself also publishes
    /// [`Self::TablesChanged`].
    #[serde(rename = "database.rows_added")]
    RowsAdded(DatabaseRowsAddedMetadata),
}

impl TopicEvent for DatabaseTopicEvent {
    type Topic = MacroDatabasesTopic;

    const SCHEMA_VERSION: u8 = 1;
}

/// Publishable event for [`MacroDatabasesTopic`], keyed by database id.
pub struct DatabaseMacroEvent {
    key: String,
    event: Event<DatabaseTopicEvent>,
}

impl DatabaseMacroEvent {
    /// Build a created event keyed by the new database id.
    pub fn created(metadata: DatabaseCreatedMetadata) -> Self {
        Self::new(
            metadata.database_id.to_string(),
            DatabaseTopicEvent::Created(metadata),
        )
    }

    /// Build a renamed event keyed by the database id.
    pub fn renamed(metadata: DatabaseRenamedMetadata) -> Self {
        Self::new(
            metadata.database_id.to_string(),
            DatabaseTopicEvent::Renamed(metadata),
        )
    }

    /// Build a trashed event keyed by the database id.
    pub fn trashed(metadata: DatabaseTrashedMetadata) -> Self {
        Self::new(
            metadata.database_id.to_string(),
            DatabaseTopicEvent::Trashed(metadata),
        )
    }

    /// Build a restored event keyed by the database id.
    pub fn restored(metadata: DatabaseRestoredMetadata) -> Self {
        Self::new(
            metadata.database_id.to_string(),
            DatabaseTopicEvent::Restored(metadata),
        )
    }

    /// Build a purged event keyed by the database id.
    pub fn purged(metadata: DatabasePurgedMetadata) -> Self {
        Self::new(
            metadata.database_id.to_string(),
            DatabaseTopicEvent::Purged(metadata),
        )
    }

    /// Build a tables-changed event keyed by the database id.
    pub fn tables_changed(metadata: DatabaseTablesChangedMetadata) -> Self {
        Self::new(
            metadata.database_id.to_string(),
            DatabaseTopicEvent::TablesChanged(metadata),
        )
    }

    /// Build a sharing-changed event keyed by the database id.
    pub fn sharing_changed(metadata: DatabaseSharingChangedMetadata) -> Self {
        Self::new(
            metadata.database_id.to_string(),
            DatabaseTopicEvent::SharingChanged(metadata),
        )
    }

    /// Build a rows-added event keyed by the database id.
    pub fn rows_added(metadata: DatabaseRowsAddedMetadata) -> Self {
        Self::new(
            metadata.database_id.to_string(),
            DatabaseTopicEvent::RowsAdded(metadata),
        )
    }

    /// Build an event from a topic-specific event variant.
    pub fn new(key: impl Into<String>, event: DatabaseTopicEvent) -> Self {
        Self::with_event(key, Event::new(event))
    }

    /// Build an event from a pre-built envelope.
    pub fn with_event(key: impl Into<String>, event: Event<DatabaseTopicEvent>) -> Self {
        Self {
            key: key.into(),
            event,
        }
    }
}

impl MacroEvent for DatabaseMacroEvent {
    type EventPayload = DatabaseTopicEvent;

    fn key(&self) -> &str {
        &self.key
    }

    fn event(&self) -> &Event<Self::EventPayload> {
        &self.event
    }

    fn from_event(key: String, event: Event<Self::EventPayload>) -> Self {
        Self::with_event(key, event)
    }
}
