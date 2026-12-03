//! [`RefusedSendNotifier`] over the notification ingress: an in-app
//! notification to the person whose email was refused before delivery.

use std::sync::Arc;

use email::domain::refused_send::RefusedSendNotifier;
use futures::future::BoxFuture;
use macro_user_id::user_id::MacroUserIdStr;
use model_entity::EntityType;
use model_notifications::ScheduledSendRefusedMetadata;
use notification::domain::{models::SendNotificationRequestBuilder, service::NotificationIngress};

/// Notifies through the host's notification ingress.
pub struct IngressRefusedSendNotifier<N> {
    ingress: Arc<N>,
}

impl<N> IngressRefusedSendNotifier<N> {
    /// Over `ingress`.
    pub fn new(ingress: Arc<N>) -> Self {
        Self { ingress }
    }
}

impl<N: NotificationIngress + 'static> RefusedSendNotifier for IngressRefusedSendNotifier<N> {
    fn notify<'a>(
        &'a self,
        person: &'a MacroUserIdStr<'static>,
        subject: &'a str,
        reason: &'a str,
    ) -> BoxFuture<'a, anyhow::Result<()>> {
        Box::pin(async move {
            let request = SendNotificationRequestBuilder {
                notification_entity: EntityType::User.with_entity_string(person.to_string()),
                secondary_notification_entity: None,
                notification: ScheduledSendRefusedMetadata {
                    subject: subject.to_owned(),
                    reason: reason.to_owned(),
                },
                sender_id: None,
                recipient_ids: [person.clone()].into_iter().collect(),
            }
            .into_request()
            .with_conn_gateway();
            self.ingress
                .send_notification(request)
                .await
                .map_err(|error| {
                    anyhow::anyhow!("sending the refused-send notification: {error}")
                })?;
            Ok(())
        })
    }
}
