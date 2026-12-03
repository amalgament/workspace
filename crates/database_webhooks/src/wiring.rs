//! The one assembly of the webhooks service, over the host's databases
//! service and entity access.

#[cfg(test)]
mod test;

use std::sync::Arc;

use databases::domain::ports::DatabasesService;
use databases::outbound::entity_access_creators::EntityAccessCreators;
use entity_access::domain::ports::EntityAccessService;
use macro_event_broker::MacroEventBroker;
use sqlx::PgPool;

use crate::domain::service::DatabaseWebhooksServiceImpl;
use crate::outbound::broker_delivery_events::BrokerDeliveryEvents;
use crate::outbound::databases_tables::DatabasesServiceTables;
use crate::outbound::pg_webhooks_repo::PgWebhooksRepo;

/// The service as every host builds it.
pub type PgDatabaseWebhooksService<Databases, EntityAccess, Broker> = DatabaseWebhooksServiceImpl<
    PgWebhooksRepo,
    DatabasesServiceTables<Databases>,
    EntityAccessCreators<EntityAccess>,
    BrokerDeliveryEvents<Broker>,
>;

/// Build the webhooks service over `pool`, the host's databases service,
/// its entity access, and the broker its deliveries are announced on.
pub fn build_service<Databases, EntityAccess, Broker>(
    pool: PgPool,
    databases: Arc<Databases>,
    entity_access: Arc<EntityAccess>,
    broker: Broker,
) -> PgDatabaseWebhooksService<Databases, EntityAccess, Broker>
where
    Databases: DatabasesService,
    EntityAccess: EntityAccessService,
    Broker: MacroEventBroker,
{
    DatabaseWebhooksServiceImpl::new(
        PgWebhooksRepo::new(pool),
        DatabasesServiceTables::new(databases),
        EntityAccessCreators::new(entity_access),
        BrokerDeliveryEvents::new(broker),
    )
}
