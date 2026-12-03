//! [`BounceStore`] over the synced mail and crm's do-not-contact store.

use crm::domain::dnd::{AddressKind, ContactChannel, DndRepo, DndState};
use crm::outbound::dnd::PgDndRepo;
use macro_user_id::user_id::MacroUserIdStr;
use sqlx::PgPool;
use uuid::Uuid;

use crate::domain::bounce::{AnsweredSend, BounceStore, StoredReport};

#[cfg(test)]
mod test;

/// The source and audit name a bounce's hold is recorded under.
pub const BOUNCE_SOURCE: &str = "bounce";

/// The Postgres bounce store.
#[derive(Clone)]
pub struct PgBounceStore {
    pool: PgPool,
    dnd: PgDndRepo,
}

impl PgBounceStore {
    /// Over `pool`.
    pub fn new(pool: PgPool) -> Self {
        Self {
            dnd: PgDndRepo::new(pool.clone()),
            pool,
        }
    }
}

impl BounceStore for PgBounceStore {
    async fn report(&self, link: Uuid, message: Uuid) -> anyhow::Result<Option<StoredReport>> {
        let row = sqlx::query!(
            r#"SELECT m.thread_id, m.subject, m.headers_jsonb, m.body_text,
                      m.body_html_sanitized, c.email_address AS "from?"
               FROM email_messages m
               LEFT JOIN email_contacts c ON c.id = m.from_contact_id
               WHERE m.id = $1 AND m.link_id = $2 AND NOT m.is_sent AND NOT m.is_draft"#,
            message,
            link,
        )
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(|row| StoredReport {
            thread_id: row.thread_id,
            from: row.from.map(|from| from.to_string()),
            subject: row.subject,
            headers: row.headers_jsonb,
            body_text: row.body_text,
            body_html: row.body_html_sanitized,
        }))
    }

    async fn answered_send(
        &self,
        link: Uuid,
        thread: Uuid,
        report: Uuid,
        answers: &[String],
    ) -> anyhow::Result<Option<AnsweredSend>> {
        // Message-IDs are stored with or without their brackets.
        let ids: Vec<String> = answers
            .iter()
            .flat_map(|id| [id.clone(), format!("<{id}>")])
            .collect();
        let by_id = if ids.is_empty() {
            None
        } else {
            sqlx::query_scalar!(
                "SELECT id FROM email_messages
                 WHERE link_id = $1 AND global_id = ANY($2) AND is_sent AND NOT is_draft
                 ORDER BY sent_at DESC NULLS LAST LIMIT 1",
                link,
                &ids,
            )
            .fetch_optional(&self.pool)
            .await?
        };
        let sent = match by_id {
            Some(id) => Some(id),
            // It names a message this inbox never sent: not ours.
            None if !answers.is_empty() => None,
            None => {
                sqlx::query_scalar!(
                    "SELECT id FROM email_messages
                     WHERE thread_id = $1 AND link_id = $2 AND id <> $3
                       AND is_sent AND NOT is_draft
                     ORDER BY sent_at DESC NULLS LAST LIMIT 1",
                    thread,
                    link,
                    report,
                )
                .fetch_optional(&self.pool)
                .await?
            }
        };
        let Some(message_id) = sent else {
            return Ok(None);
        };
        let recipients = sqlx::query_scalar!(
            "SELECT c.email_address FROM email_message_recipients r
             JOIN email_contacts c ON c.id = r.contact_id
             WHERE r.message_id = $1",
            message_id,
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .map(|address| address.to_string())
        .collect();
        Ok(Some(AnsweredSend {
            message_id,
            recipients,
        }))
    }

    async fn record(
        &self,
        link: Uuid,
        owner: &MacroUserIdStr<'_>,
        report: Uuid,
        sent: Uuid,
        status: Option<&str>,
        addresses: &[String],
    ) -> anyhow::Result<Vec<Uuid>> {
        let teams = self.dnd.teams_of(owner).await?;
        let states: Vec<_> = addresses
            .iter()
            .map(|address| {
                (
                    AddressKind::Email,
                    address.clone(),
                    ContactChannel::Email,
                    DndState::Blocked,
                )
            })
            .collect();
        // The holds first: a failure leaves nothing recorded, so the
        // event's retry does it all again.
        for team in &teams {
            self.dnd
                .record_import(*team, None, BOUNCE_SOURCE, &states, BOUNCE_SOURCE)
                .await?;
        }
        sqlx::query!(
            "INSERT INTO email_bounces
                 (report_message_id, address, link_id, sent_message_id, status, team_ids)
             SELECT $1, address, $3, $4, $5, $6 FROM UNNEST($2::text[]) AS address
             ON CONFLICT (report_message_id, address) DO NOTHING",
            report,
            addresses,
            link,
            sent,
            status,
            &teams,
        )
        .execute(&self.pool)
        .await?;
        Ok(teams)
    }
}
