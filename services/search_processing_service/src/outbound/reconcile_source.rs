//! Postgres adapter for the reconcile task's change reads.
//!
//! Documents, projects, chats, calendar events, calls and email threads reuse
//! the backfill source's own change-ordered queries (the same rows and
//! messages a `POST /internal/backfill/*` with a time filter produces).
//! Channel messages and agent sessions have no time-filtered backfill query,
//! so their change reads live here.

use chrono::{DateTime, Utc};
use sqlx::PgPool;
use sqs_client::search::{SearchQueueMessage, channel::ChannelMessageUpdate};
use uuid::Uuid;

use crate::{
    config::BackfillPageSizes,
    domain::{
        models::{
            BackfillError, CalendarEventBackfillCursor, CalendarEventBackfillRequest,
            CallBackfillCursor, CallBackfillRequest, ChatBackfillCursor, ChatBackfillRequest,
            DeletionFilter, DocumentBackfillCursor, DocumentBackfillRequest, EmailBackfillRequest,
            ProjectBackfillCursor, ProjectBackfillRequest, SourcePage,
        },
        ports::BackfillSource,
        reconcile::{
            ReconcileCursor, ReconcileKind, ReconcilePage, ReconcileSource, ReconcileWork,
        },
    },
    outbound::source::PgBackfillSource,
};

#[cfg(test)]
mod test;

/// Reads changes from the primary database: a replica's lag would hide the
/// rows a reconcile exists to find.
pub struct PgReconcileSource {
    backfill: PgBackfillSource,
    db: PgPool,
    page_size: usize,
}

impl PgReconcileSource {
    pub fn new(primary_db: PgPool, page_size: usize) -> Self {
        let page_sizes = BackfillPageSizes {
            calls: page_size,
            chats: page_size,
            channels: page_size,
            documents: page_size,
            emails: page_size,
            projects: page_size,
            calendar_events: page_size,
        };
        Self {
            backfill: PgBackfillSource::new(primary_db.clone(), primary_db.clone(), page_sizes),
            db: primary_db,
            page_size,
        }
    }
}

fn queue_page(page: SourcePage, next: Option<ReconcileCursor>) -> ReconcilePage {
    ReconcilePage {
        rows: page.rows_consumed,
        work: page
            .messages
            .into_iter()
            .map(ReconcileWork::Queue)
            .collect(),
        next,
    }
}

fn uuid_cursor(cursor: &ReconcileCursor) -> Result<Uuid, BackfillError> {
    cursor
        .id
        .parse::<Uuid>()
        .map_err(|error| BackfillError::Source(anyhow::Error::new(error)))
}

/// A channel message that changed, with the time it last did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ChangedChannelMessage {
    pub channel_id: Uuid,
    pub message_id: Uuid,
    pub changed_at: DateTime<Utc>,
}

/// Channel messages created, edited or deleted at or after `since`, oldest
/// change first. `edited_at` and `deleted_at` are stored without a zone, in
/// UTC.
pub(crate) async fn changed_channel_messages(
    db: &PgPool,
    since: DateTime<Utc>,
    cursor: Option<(DateTime<Utc>, Uuid)>,
    limit: i64,
) -> Result<Vec<ChangedChannelMessage>, sqlx::Error> {
    let (cursor_changed_at, cursor_id) = cursor.unzip();
    sqlx::query_as!(
        ChangedChannelMessage,
        r#"
        SELECT
            changed.channel_id AS "channel_id!",
            changed.message_id AS "message_id!",
            changed.changed_at AS "changed_at!"
        FROM (
            SELECT
                parent_entity_id::uuid AS channel_id,
                id AS message_id,
                GREATEST(
                    created_at,
                    updated_at,
                    edited_at AT TIME ZONE 'UTC',
                    deleted_at AT TIME ZONE 'UTC'
                ) AS changed_at
            FROM comms_messages
            WHERE parent_entity_type = 'channel'
        ) changed
        WHERE changed.changed_at >= $1
          AND (
              $2::timestamptz IS NULL
              OR (changed.changed_at, changed.message_id) > ($2, $3::uuid)
          )
        ORDER BY changed.changed_at ASC, changed.message_id ASC
        LIMIT $4
        "#,
        since,
        cursor_changed_at,
        cursor_id,
        limit,
    )
    .fetch_all(db)
    .await
}

/// An agent session that changed, with the time it last did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ChangedAgentSession {
    pub id: Uuid,
    pub changed_at: DateTime<Utc>,
}

/// Agent sessions created or modified, or whose log grew, at or after
/// `since`, oldest change first. A turn appends log rows without touching
/// `agent_session.modified_at`, so the newest log row counts as a change.
pub(crate) async fn changed_agent_sessions(
    db: &PgPool,
    since: DateTime<Utc>,
    cursor: Option<(DateTime<Utc>, Uuid)>,
    limit: i64,
) -> Result<Vec<ChangedAgentSession>, sqlx::Error> {
    let (cursor_changed_at, cursor_id) = cursor.unzip();
    sqlx::query_as!(
        ChangedAgentSession,
        r#"
        SELECT changed.id AS "id!", changed.changed_at AS "changed_at!"
        FROM (
            SELECT
                s.id,
                GREATEST(
                    s.created_at,
                    s.modified_at,
                    (
                        SELECT MAX(l.created_at)
                        FROM agent_session_log l
                        WHERE l.agent_session_id = s.id
                    )
                ) AS changed_at
            FROM agent_session s
        ) changed
        WHERE changed.changed_at >= $1
          AND (
              $2::timestamptz IS NULL
              OR (changed.changed_at, changed.id) > ($2, $3::uuid)
          )
        ORDER BY changed.changed_at ASC, changed.id ASC
        LIMIT $4
        "#,
        since,
        cursor_changed_at,
        cursor_id,
        limit,
    )
    .fetch_all(db)
    .await
}

impl ReconcileSource for PgReconcileSource {
    async fn changed(
        &self,
        kind: ReconcileKind,
        since: DateTime<Utc>,
        cursor: Option<ReconcileCursor>,
    ) -> Result<ReconcilePage, BackfillError> {
        match kind {
            ReconcileKind::Documents => {
                let req = DocumentBackfillRequest {
                    updated_after: Some(since),
                    deletion_filter: DeletionFilter::Any,
                    ..Default::default()
                };
                let cursor = cursor.map(|c| DocumentBackfillCursor {
                    updated_at: c.changed_at,
                    document_id: c.id,
                });
                let (page, next) = self.backfill.fetch_documents(&req, cursor).await?;
                Ok(queue_page(
                    page,
                    next.map(|c| ReconcileCursor {
                        changed_at: c.updated_at,
                        id: c.document_id,
                    }),
                ))
            }
            ReconcileKind::Projects => {
                let req = ProjectBackfillRequest {
                    updated_after: Some(since),
                    ..Default::default()
                };
                let cursor = cursor.map(|c| ProjectBackfillCursor {
                    updated_at: c.changed_at,
                    project_id: c.id,
                });
                let (page, next) = self.backfill.fetch_projects(&req, cursor).await?;
                Ok(queue_page(
                    page,
                    next.map(|c| ReconcileCursor {
                        changed_at: c.updated_at,
                        id: c.project_id,
                    }),
                ))
            }
            ReconcileKind::Chats => {
                let req = ChatBackfillRequest {
                    updated_after: Some(since),
                    deletion_filter: DeletionFilter::Any,
                    ..Default::default()
                };
                let cursor = cursor.map(|c| ChatBackfillCursor {
                    updated_at: c.changed_at,
                    message_id: c.id,
                });
                let (page, next) = self.backfill.fetch_chats(&req, cursor).await?;
                Ok(queue_page(
                    page,
                    next.map(|c| ReconcileCursor {
                        changed_at: c.updated_at,
                        id: c.message_id,
                    }),
                ))
            }
            ReconcileKind::CalendarEvents => {
                let req = CalendarEventBackfillRequest {
                    updated_after: Some(since),
                    ..Default::default()
                };
                let cursor = cursor
                    .map(|c| {
                        uuid_cursor(&c).map(|event_id| CalendarEventBackfillCursor {
                            updated_at: c.changed_at,
                            event_id,
                        })
                    })
                    .transpose()?;
                let (page, next) = self.backfill.fetch_calendar_events(&req, cursor).await?;
                Ok(queue_page(
                    page,
                    next.map(|c| ReconcileCursor {
                        changed_at: c.updated_at,
                        id: c.event_id.to_string(),
                    }),
                ))
            }
            ReconcileKind::Calls => {
                let req = CallBackfillRequest {
                    started_after: Some(since),
                    ..Default::default()
                };
                let cursor = cursor
                    .map(|c| {
                        uuid_cursor(&c).map(|call_id| CallBackfillCursor {
                            started_at: c.changed_at,
                            call_id,
                        })
                    })
                    .transpose()?;
                let (page, next) = self.backfill.fetch_calls(&req, cursor).await?;
                Ok(queue_page(
                    page,
                    next.map(|c| ReconcileCursor {
                        changed_at: c.started_at,
                        id: c.call_id.to_string(),
                    }),
                ))
            }
            ReconcileKind::Emails => {
                // The thread query pages by offset in inbox order, not by
                // change time, so the cursor carries the offset and its time
                // stays at `since`: the run drains the window in one go.
                let offset = match &cursor {
                    Some(c) => {
                        c.id.parse::<usize>()
                            .map_err(|error| BackfillError::Source(anyhow::Error::new(error)))?
                    }
                    None => 0,
                };
                let req = EmailBackfillRequest {
                    since: Some(since),
                    ..Default::default()
                };
                let page = self.backfill.fetch_emails(&req, offset).await?;
                let next = (page.rows_consumed > 0).then(|| ReconcileCursor {
                    changed_at: since,
                    id: (offset + page.rows_consumed).to_string(),
                });
                Ok(queue_page(page, next))
            }
            ReconcileKind::Channels => {
                let cursor = cursor
                    .map(|c| uuid_cursor(&c).map(|id| (c.changed_at, id)))
                    .transpose()?;
                let rows = changed_channel_messages(&self.db, since, cursor, self.page_size as i64)
                    .await
                    .map_err(|error| BackfillError::Source(anyhow::Error::new(error)))?;
                let next = rows.last().map(|row| ReconcileCursor {
                    changed_at: row.changed_at,
                    id: row.message_id.to_string(),
                });
                Ok(ReconcilePage {
                    rows: rows.len(),
                    work: rows
                        .into_iter()
                        .map(|row| {
                            ReconcileWork::Queue(SearchQueueMessage::ChannelMessageUpdate(
                                ChannelMessageUpdate {
                                    channel_id: row.channel_id.to_string(),
                                    message_id: row.message_id.to_string(),
                                    index_override: None,
                                },
                            ))
                        })
                        .collect(),
                    next,
                })
            }
            ReconcileKind::AgentSessions => {
                let cursor = cursor
                    .map(|c| uuid_cursor(&c).map(|id| (c.changed_at, id)))
                    .transpose()?;
                let rows = changed_agent_sessions(&self.db, since, cursor, self.page_size as i64)
                    .await
                    .map_err(|error| BackfillError::Source(anyhow::Error::new(error)))?;
                let next = rows.last().map(|row| ReconcileCursor {
                    changed_at: row.changed_at,
                    id: row.id.to_string(),
                });
                Ok(ReconcilePage {
                    rows: rows.len(),
                    work: rows
                        .into_iter()
                        .map(|row| ReconcileWork::AgentSession(row.id))
                        .collect(),
                    next,
                })
            }
        }
    }
}
