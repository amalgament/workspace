use std::sync::{Arc, Mutex};

use macro_user_id::user_id::MacroUserIdStr;
use notification::domain::models::{Notification, NotificationResult, SendNotificationRequest};
use notification::domain::service::{NotificationIngress, SendNotificationError};
use rootcause::Report;
use serde::Serialize;
use uuid::Uuid;

use super::NotifyDatabaseOwners;
use crate::domain::models::{DataShareLevel, DataShareRequest, data_share_request_id};
use crate::domain::ports::DataShareRequests;

/// Records every request as JSON, the way the queued ingress serializes it.
#[derive(Default)]
struct RecordingIngress(Mutex<Vec<serde_json::Value>>);

impl NotificationIngress for RecordingIngress {
    async fn send_notification<
        'a,
        T: Notification + Clone + 'static,
        U: Serialize + Send + Sync + 'static,
    >(
        &'a self,
        req: SendNotificationRequest<'a, T, U>,
    ) -> Result<Option<NotificationResult<'a>>, Report<SendNotificationError>> {
        self.0.lock().unwrap().push(serde_json::to_value(&req).unwrap());
        Ok(None)
    }
}

#[tokio::test]
async fn a_data_share_request_is_filed_under_the_apps_team_where_the_inbox_lists_it() {
    let ingress = Arc::new(RecordingIngress::default());
    let app = Uuid::from_u128(1);
    let team = Uuid::from_u128(2);
    let database = Uuid::from_u128(3);
    let request_id = data_share_request_id(app, database, DataShareLevel::Edit);

    let asked = NotifyDatabaseOwners(ingress.clone())
        .ask_owner(DataShareRequest {
            request_id,
            owner: MacroUserIdStr::try_from_email("owner@test.com").unwrap(),
            saver: MacroUserIdStr::try_from_email("editor@test.com").unwrap(),
            app_id: app,
            app_name: "Loans board".to_owned(),
            team_id: team,
            database_id: database,
            database_name: "Loans".to_owned(),
            level: DataShareLevel::Edit,
        })
        .await
        .unwrap();

    assert!(asked);
    let sent = ingress.0.lock().unwrap();
    assert_eq!(sent.len(), 1);
    // The inbox and Home list team groups but never database ones, so a
    // request filed under the database would never show.
    let entity = &sent[0]["req"]["notification_entity"];
    assert_eq!(entity["entity_type"], "team", "{:#}", sent[0]);
    assert_eq!(entity["entity_id"], team.to_string());
    assert_eq!(sent[0]["uuid_to_write"], request_id.to_string());
    assert_eq!(
        sent[0]["req"]["notification"]["tag"],
        "app_data_share_requested"
    );
}
