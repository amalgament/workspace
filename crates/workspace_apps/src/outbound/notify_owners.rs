//! Asks a database's owner to share it with the team, as an inbox
//! notification with a one-click share, through the notification ingress.
//! The request is filed under the app's team, the way team-scoped requests
//! are: the notifications inbox lists team groups, never database ones.
//! Home's work feed lists neither.

use std::collections::HashSet;
use std::sync::Arc;

use model_entity::EntityType;
use model_notifications::{AppDataShareRequestedMetadata, RequestedAccessLevel};
use notification::domain::models::SendNotificationRequestBuilder;
use notification::domain::service::NotificationIngress;

use crate::domain::models::{DataShareLevel, DataShareRequest};
use crate::domain::ports::DataShareRequests;

#[cfg(test)]
mod test;

/// [`DataShareRequests`] over the notification ingress.
pub struct NotifyDatabaseOwners<Ingress>(pub Arc<Ingress>);

impl<Ingress> Clone for NotifyDatabaseOwners<Ingress> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<Ingress: NotificationIngress> DataShareRequests for NotifyDatabaseOwners<Ingress> {
    #[tracing::instrument(name = "apps.ask_database_owner", skip_all, fields(app_id = %request.app_id, database_id = %request.database_id), err)]
    async fn ask_owner(&self, request: DataShareRequest) -> Result<bool, rootcause::Report> {
        let access_level = match request.level {
            DataShareLevel::View => RequestedAccessLevel::View,
            DataShareLevel::Edit => RequestedAccessLevel::Edit,
        };
        self.0
            .send_notification(
                SendNotificationRequestBuilder {
                    notification_entity: EntityType::Team
                        .with_entity_string(request.team_id.to_string()),
                    secondary_notification_entity: None,
                    sender_id: Some(request.saver),
                    recipient_ids: HashSet::from([request.owner]),
                    notification: AppDataShareRequestedMetadata {
                        request_id: request.request_id,
                        app_id: request.app_id,
                        app_name: request.app_name,
                        database_id: request.database_id,
                        database_name: request.database_name,
                        access_level,
                    },
                }
                // One id per (app, database, level): creating a notification
                // is idempotent on its id, so the owner is asked once.
                .into_request_with_id(request.request_id)
                .with_apns()
                .with_conn_gateway(),
            )
            .await?;
        Ok(true)
    }
}
