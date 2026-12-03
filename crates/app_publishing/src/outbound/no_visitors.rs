//! For hosts that only publish and never serve visitors, such as the AI
//! tools: every visitor-side call is refused, so a host that forgets to
//! wire the real adapters fails closed.

use uuid::Uuid;
use workspace_apps::domain::models::{AppDataError, NamedQuery, TableSample};
use workspace_query::QueryResult;

use crate::domain::models::{Limit, Principal};
use crate::domain::ports::{CodeMailer, PrincipalData, VisitorLimits};

/// Refuses every visitor-side call.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoVisitors;

const REFUSED: &str = "published apps are not served here";

impl PrincipalData for NoVisitors {
    async fn run_query(
        &self,
        _principal: &Principal,
        _query: &NamedQuery,
    ) -> Result<QueryResult, AppDataError> {
        Err(AppDataError::Refused(REFUSED.to_owned()))
    }

    async fn add_row(
        &self,
        _principal: &Principal,
        _database_id: Uuid,
        _table_id: Uuid,
        _cells: Vec<models_databases::CellWrite>,
    ) -> Result<Option<Uuid>, AppDataError> {
        Err(AppDataError::Refused(REFUSED.to_owned()))
    }

    async fn table(
        &self,
        _principal: &Principal,
        _database_id: Uuid,
        _table_id: Uuid,
        _labeled: bool,
    ) -> Result<Option<TableSample>, AppDataError> {
        Err(AppDataError::Refused(REFUSED.to_owned()))
    }
}

impl VisitorLimits for NoVisitors {
    async fn admit(&self, _limit: Limit, _key: &str) -> Result<bool, rootcause::Report> {
        Ok(false)
    }
}

impl CodeMailer for NoVisitors {
    async fn send_code(
        &self,
        _to: &str,
        _app_name: &str,
        _code: &str,
    ) -> Result<(), rootcause::Report> {
        Err(rootcause::Report::new(std::io::Error::other(REFUSED)).into_dynamic())
    }
}
