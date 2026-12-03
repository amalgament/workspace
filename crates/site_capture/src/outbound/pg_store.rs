//! [`CaptureStore`] over MacroDB: `site_captures`, `site_capture_pages`,
//! `site_browser_use`, `site_ownership_tokens`, `site_ownership_checks`.

#[cfg(test)]
mod test;

use sqlx::PgPool;
use uuid::Uuid;

use crate::domain::limits::RESERVATION_EXPIRY;
use crate::domain::models::{CaptureId, SiteCapture, StoredShot, Width};
use crate::domain::ports::{
    BrowserUse, CaptureStore, OwnershipLog, Reservation, StoreError, StoredCapture,
};

/// The Postgres capture store.
#[derive(Debug, Clone)]
pub struct PgCaptureStore {
    pool: PgPool,
}

impl PgCaptureStore {
    /// The store over `pool`.
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

/// Milliseconds as Postgres stores them; a value past `i64` (never real) is
/// held at the largest one.
fn signed(ms: u64) -> i64 {
    i64::try_from(ms).unwrap_or(i64::MAX)
}

fn failed(error: impl std::error::Error + Send + Sync + 'static) -> StoreError {
    StoreError(rootcause::Report::new(error).into_dynamic())
}

#[async_trait::async_trait]
impl CaptureStore for PgCaptureStore {
    async fn ownership_token(&self, team: Uuid, site: &str) -> Result<String, StoreError> {
        // Two first asks at once both insert; the second keeps the first's
        // token.
        let token = Uuid::now_v7().simple().to_string();
        sqlx::query_scalar!(
            r#"INSERT INTO site_ownership_tokens (team_id, site, token)
               VALUES ($1, $2, $3)
               ON CONFLICT (team_id, site) DO UPDATE SET token = site_ownership_tokens.token
               RETURNING token"#,
            team,
            site,
            token,
        )
        .fetch_one(&self.pool)
        .await
        .map_err(failed)
    }

    async fn log_ownership(&self, entry: &OwnershipLog) -> Result<(), StoreError> {
        sqlx::query!(
            r#"INSERT INTO site_ownership_checks (id, team_id, user_id, host, outcome, detail)
               VALUES ($1, $2, $3, $4, $5, $6)"#,
            Uuid::now_v7(),
            entry.team_id,
            entry.user_id,
            entry.host,
            entry.outcome,
            entry.detail,
        )
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        Ok(())
    }

    async fn reserve_browser_time(
        &self,
        team: Uuid,
        ms: u64,
        cap: u64,
    ) -> Result<Option<Reservation>, StoreError> {
        let (ms_signed, cap_signed) = (signed(ms), signed(cap));
        if ms_signed > cap_signed {
            return Ok(None);
        }
        let expiry = signed(u64::try_from(RESERVATION_EXPIRY.as_millis()).unwrap_or(u64::MAX));
        let mut transaction = self.pool.begin().await.map_err(failed)?;

        // A crashed render's reservation is closed at its full amount; the
        // day's total already counts it in full, so it does not change.
        sqlx::query!(
            r#"UPDATE site_browser_reservations
               SET used_ms = reserved_ms, settled_at = now()
               WHERE team_id = $1 AND settled_at IS NULL
                 AND created_at < now() - make_interval(secs => $2::bigint / 1000.0)"#,
            team,
            expiry,
        )
        .execute(&mut *transaction)
        .await
        .map_err(failed)?;

        // One statement: the day's row is made at `ms`, or raised by `ms`
        // only while it stays within the cap. A row it may not raise comes
        // back empty, and the row lock serializes the business's renders.
        let day = sqlx::query_scalar!(
            r#"INSERT INTO site_browser_days (team_id, day, used_ms)
               VALUES ($1, (now() AT TIME ZONE 'UTC')::date, $2)
               ON CONFLICT (team_id, day) DO UPDATE
                   SET used_ms = site_browser_days.used_ms + EXCLUDED.used_ms
                   WHERE site_browser_days.used_ms + EXCLUDED.used_ms <= $3
               RETURNING day AS "day!" "#,
            team,
            ms_signed,
            cap_signed,
        )
        .fetch_optional(&mut *transaction)
        .await
        .map_err(failed)?;
        let Some(day) = day else {
            transaction.commit().await.map_err(failed)?;
            return Ok(None);
        };
        let id = Uuid::now_v7();
        sqlx::query!(
            r#"INSERT INTO site_browser_reservations (id, team_id, day, reserved_ms)
               VALUES ($1, $2, $3, $4)"#,
            id,
            team,
            day,
            ms_signed,
        )
        .execute(&mut *transaction)
        .await
        .map_err(failed)?;
        transaction.commit().await.map_err(failed)?;
        Ok(Some(Reservation { id, day, ms }))
    }

    async fn settle_browser_time(
        &self,
        team: Uuid,
        user: &str,
        kind: BrowserUse,
        reservation: &Reservation,
        used_ms: u64,
    ) -> Result<(), StoreError> {
        let mut transaction = self.pool.begin().await.map_err(failed)?;
        // Only an open reservation settles; a repeat, or one already closed
        // in full, changes nothing.
        let settled = sqlx::query!(
            r#"UPDATE site_browser_reservations
               SET used_ms = LEAST($3, reserved_ms), settled_at = now()
               WHERE id = $1 AND team_id = $2 AND settled_at IS NULL
               RETURNING reserved_ms AS "reserved_ms!", used_ms AS "used_ms!", day AS "day!" "#,
            reservation.id,
            team,
            signed(used_ms),
        )
        .fetch_optional(&mut *transaction)
        .await
        .map_err(failed)?;
        let Some(settled) = settled else {
            transaction.commit().await.map_err(failed)?;
            return Ok(());
        };
        sqlx::query!(
            r#"UPDATE site_browser_days
               SET used_ms = GREATEST(used_ms - $3 + $4, 0)
               WHERE team_id = $1 AND day = $2"#,
            team,
            settled.day,
            settled.reserved_ms,
            settled.used_ms,
        )
        .execute(&mut *transaction)
        .await
        .map_err(failed)?;
        sqlx::query!(
            r#"INSERT INTO site_browser_use (id, team_id, user_id, kind, browser_ms)
               VALUES ($1, $2, $3, $4, $5)"#,
            Uuid::now_v7(),
            team,
            user,
            kind.as_str(),
            settled.used_ms,
        )
        .execute(&mut *transaction)
        .await
        .map_err(failed)?;
        transaction.commit().await.map_err(failed)
    }

    async fn save(&self, capture: &StoredCapture) -> Result<(), StoreError> {
        let report = serde_json::to_value(&capture.capture).map_err(failed)?;
        let stylesheets = serde_json::to_value(&capture.stylesheets).map_err(failed)?;
        let mut transaction = self.pool.begin().await.map_err(failed)?;
        sqlx::query!(
            r#"INSERT INTO site_captures (id, team_id, user_id, report, stylesheets, created_at)
               VALUES ($1, $2, $3, $4, $5, $6)"#,
            capture.capture.id,
            capture.team_id,
            capture.user_id,
            report,
            stylesheets,
            capture.created_at,
        )
        .execute(&mut *transaction)
        .await
        .map_err(failed)?;
        for (page, document) in capture.documents.iter().enumerate() {
            let shot = |width: Width| {
                capture
                    .shots
                    .iter()
                    .find(|shot| shot.page == page && shot.width == width)
                    .map(|shot| shot.jpeg.clone())
                    .unwrap_or_default()
            };
            sqlx::query!(
                r#"INSERT INTO site_capture_pages (capture_id, page, document, desktop_shot, phone_shot)
                   VALUES ($1, $2, $3, $4, $5)"#,
                capture.capture.id,
                i32::try_from(page).unwrap_or(i32::MAX),
                document,
                shot(Width::Desktop),
                shot(Width::Phone),
            )
            .execute(&mut *transaction)
            .await
            .map_err(failed)?;
        }
        transaction.commit().await.map_err(failed)
    }

    async fn report(&self, team: Uuid, id: CaptureId) -> Result<Option<SiteCapture>, StoreError> {
        let report = sqlx::query_scalar!(
            r#"SELECT report FROM site_captures WHERE id = $1 AND team_id = $2"#,
            id,
            team,
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)?;
        report
            .map(serde_json::from_value)
            .transpose()
            .map_err(failed)
    }

    async fn shot(
        &self,
        team: Uuid,
        id: CaptureId,
        page: usize,
        width: Width,
    ) -> Result<Option<StoredShot>, StoreError> {
        let row = sqlx::query!(
            r#"SELECT p.desktop_shot, p.phone_shot
               FROM site_capture_pages p
               JOIN site_captures c ON c.id = p.capture_id
               WHERE p.capture_id = $1 AND p.page = $2 AND c.team_id = $3"#,
            id,
            i32::try_from(page).unwrap_or(i32::MAX),
            team,
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)?;
        Ok(row.map(|row| StoredShot {
            page,
            width,
            jpeg: match width {
                Width::Desktop => row.desktop_shot,
                Width::Phone => row.phone_shot,
            },
        }))
    }

    async fn full(&self, team: Uuid, id: CaptureId) -> Result<Option<StoredCapture>, StoreError> {
        let Some(head) = sqlx::query!(
            r#"SELECT user_id, report, stylesheets, created_at
               FROM site_captures WHERE id = $1 AND team_id = $2"#,
            id,
            team,
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)?
        else {
            return Ok(None);
        };
        let pages = sqlx::query!(
            r#"SELECT page, document, desktop_shot, phone_shot
               FROM site_capture_pages WHERE capture_id = $1 ORDER BY page"#,
            id,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        let mut documents = Vec::with_capacity(pages.len());
        let mut shots = Vec::with_capacity(pages.len() * 2);
        for row in pages {
            let page = usize::try_from(row.page).unwrap_or_default();
            documents.push(row.document);
            shots.push(StoredShot {
                page,
                width: Width::Desktop,
                jpeg: row.desktop_shot,
            });
            shots.push(StoredShot {
                page,
                width: Width::Phone,
                jpeg: row.phone_shot,
            });
        }
        Ok(Some(StoredCapture {
            team_id: team,
            user_id: head.user_id,
            created_at: head.created_at,
            capture: serde_json::from_value(head.report).map_err(failed)?,
            documents,
            shots,
            stylesheets: serde_json::from_value(head.stylesheets).map_err(failed)?,
        }))
    }
}
