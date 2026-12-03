use super::*;

#[tokio::test]
async fn queued_requests_delivered_out_of_order_skip_all_withdrawn_revisions() {
    let first = Uuid::now_v7();
    let second = Uuid::now_v7();
    let latest = Uuid::now_v7();
    let mut service = create_egress_service(allowing_rate_limiter());
    service
        .repository
        .withdrawn_notifications
        .extend([first, second]);

    for id in [latest, second, first] {
        let recipient = test_user_id("reviewer@example.com");
        let mut notification = create_mock_notif(TestNotification {
            message: "Requested access".to_owned(),
        });
        notification.notification_id = id;
        let websocket = QueueMessage::new_test(
            "entity_access_requested".to_owned(),
            NotificationChannel::ConnGateway(
                ConnGatewayNotification {
                    notif: notification,
                    recipients: vec![recipient.clone()],
                }
                .testing_to_value(),
            ),
        );
        let results = service.deliver_notification(websocket).await;
        if id == latest {
            assert!(!results.is_empty());
            assert!(results.iter().all(Result::is_ok));
        } else {
            assert!(
                results.is_empty(),
                "withdrawn requests must never alert a reviewer"
            );
        }
    }
}
