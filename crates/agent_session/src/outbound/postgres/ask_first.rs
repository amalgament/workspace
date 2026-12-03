//! Each person's Ask first choice, beside their other agent defaults.

use super::*;
use crate::domain::ask_first::{ASK_FIRST_DEFAULT, AskFirstSettings};

impl<B: BotFacts + 'static> AskFirstSettings for PgAgentSessionRepo<B> {
    async fn asks_first(&self, user: &MacroUserIdStr<'static>) -> Result<bool> {
        let row = sqlx::query_scalar!(
            r#"
            SELECT ask_first
            FROM user_agent_coding_preferences
            WHERE user_id = $1
            "#,
            user.as_ref(),
        )
        .fetch_optional(&self.pool)
        .await
        .context("read the user's Ask first choice")?;
        Ok(row.unwrap_or(ASK_FIRST_DEFAULT))
    }

    async fn set_asks_first(&self, user: &MacroUserIdStr<'static>, ask_first: bool) -> Result<()> {
        sqlx::query!(
            r#"
            INSERT INTO user_agent_coding_preferences (user_id, ask_first, modified_at)
            VALUES ($1, $2, NOW())
            ON CONFLICT (user_id) DO UPDATE
            SET ask_first = EXCLUDED.ask_first,
                modified_at = NOW()
            "#,
            user.as_ref(),
            ask_first,
        )
        .execute(&self.pool)
        .await
        .context("persist the user's Ask first choice")?;
        Ok(())
    }
}
