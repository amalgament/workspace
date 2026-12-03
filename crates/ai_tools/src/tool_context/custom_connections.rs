//! Starting a custom connection from the AI: the tool stores the name,
//! hosts and login kind and links to the page where the person types the
//! login. Its host holds no sealing key, so it can never store a login.
use super::*;

/// The connections service the tool calls.
pub type ToolCustomConnectionsService =
    ::custom_connections::domain::service::ConnectionServiceImpl<
        ::custom_connections::outbound::pg_connection_repo::PgConnectionRepo,
        ::custom_connections::outbound::entity_access_roles::EntityAccessTeamRoles<
            ToolEntityAccessService,
        >,
    >;

/// The tool's context.
pub type ToolCustomConnectionsToolContext =
    ::custom_connections::inbound::toolset::CustomConnectionsToolContext<
        ToolCustomConnectionsService,
    >;

/// Build the tool's context over the host's pool and access checks; links
/// point at the web app at `app_origin`.
pub fn build_custom_connections_tool_context(
    pool: sqlx::PgPool,
    databases: &ToolDatabasesToolContext,
    app_origin: Option<String>,
) -> ToolCustomConnectionsToolContext {
    ::custom_connections::inbound::toolset::CustomConnectionsToolContext {
        service: Arc::new(
            ::custom_connections::domain::service::ConnectionServiceImpl::new(
                ::custom_connections::outbound::pg_connection_repo::PgConnectionRepo::new(pool),
                ::custom_connections::outbound::entity_access_roles::EntityAccessTeamRoles(
                    databases.entity_access_service.clone(),
                ),
                Arc::new(::custom_connections::domain::ports::NoSealer),
            ),
        ),
        app_url: app_origin,
    }
}
