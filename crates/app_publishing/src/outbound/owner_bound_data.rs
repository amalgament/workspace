//! A principal's data calls, run through the apps data port and the
//! workspace query service under the owner's current access. The service
//! has already narrowed each call to the publication's policy, so this
//! bound only ever takes access away: a call the owner can no longer make
//! fails.

use std::sync::Arc;

use uuid::Uuid;
use workspace_apps::domain::models::{AppDataError, NamedQuery, RowWrite, TableSample};
use workspace_apps::domain::ports::AppData;
use workspace_query::{QueryError, QueryResult, Viewer, WorkspaceQueryService};

use crate::domain::models::Principal;
use crate::domain::ports::PrincipalData;

/// [`PrincipalData`] over the apps data port and the query service.
pub struct OwnerBoundData<Data, Query> {
    data: Arc<Data>,
    query: Arc<Query>,
}

impl<Data, Query> Clone for OwnerBoundData<Data, Query> {
    fn clone(&self) -> Self {
        Self {
            data: self.data.clone(),
            query: self.query.clone(),
        }
    }
}

impl<Data, Query> OwnerBoundData<Data, Query> {
    /// The adapter over these two.
    pub fn new(data: Arc<Data>, query: Arc<Query>) -> Self {
        Self { data, query }
    }
}

impl<Data: AppData, Query: WorkspaceQueryService> PrincipalData for OwnerBoundData<Data, Query> {
    async fn run_query(
        &self,
        principal: &Principal,
        query: &NamedQuery,
    ) -> Result<QueryResult, AppDataError> {
        let viewer = Viewer {
            user_id: principal.owner_id.clone(),
            team_id: principal.team_id,
        };
        self.query
            .run(&viewer, &query.query)
            .await
            .map_err(|error| match error {
                QueryError::Invalid(_) => {
                    AppDataError::Refused("This list can't be shown right now.".to_owned())
                }
                QueryError::Listing(_) => {
                    AppDataError::Internal(rootcause::Report::new(error).into_dynamic())
                }
            })
    }

    async fn add_row(
        &self,
        principal: &Principal,
        database_id: Uuid,
        table_id: Uuid,
        cells: Vec<models_databases::CellWrite>,
    ) -> Result<Option<Uuid>, AppDataError> {
        self.data
            .write_row(
                &principal.owner_id,
                // A visitor's row is written under the owner's own access; no
                // bot acts for them.
                None,
                database_id,
                RowWrite::Add { table_id, cells },
            )
            .await
    }

    async fn table(
        &self,
        principal: &Principal,
        database_id: Uuid,
        table_id: Uuid,
        labeled: bool,
    ) -> Result<Option<TableSample>, AppDataError> {
        Ok(self
            .data
            .sample_tables(&principal.owner_id, &[(database_id, table_id)], labeled)
            .await?
            .into_iter()
            .next())
    }
}
