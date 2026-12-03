//! Deliveries announced on `macro.databases`, beside the databases service's
//! own events, so the scheduler can run routines when rows arrive.

use databases::domain::events::{DatabaseMacroEvent, DatabaseRowsAddedMetadata};
use macro_event_broker::MacroEventBroker;

use crate::domain::models::{Delivery, WebhookId};
use crate::domain::ports::DeliveryEvents;

/// [`DeliveryEvents`] over the host's event broker.
#[derive(Debug, Clone)]
pub struct BrokerDeliveryEvents<Broker> {
    broker: Broker,
}

impl<Broker> BrokerDeliveryEvents<Broker> {
    /// Announce deliveries through `broker`.
    pub fn new(broker: Broker) -> Self {
        Self { broker }
    }
}

impl<Broker: MacroEventBroker> DeliveryEvents for BrokerDeliveryEvents<Broker> {
    fn rows_added(&self, webhook: WebhookId, delivery: &Delivery) {
        let event = DatabaseMacroEvent::rows_added(DatabaseRowsAddedMetadata {
            database_id: delivery.database_id,
            table_id: delivery.table_id,
            webhook_id: webhook,
            rows: delivery.rows.clone(),
        });
        if let Err(error) = self.broker.send_event(&event) {
            tracing::warn!(error = ?error, %webhook, "failed to announce a webhook delivery");
        }
    }
}
