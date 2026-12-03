use super::*;

#[test]
fn test_ingress_queue_message_round_trip() {
    use crate::domain::models::SendNotificationRequestBuilder;
    use model_entity::EntityType;
    use std::collections::HashSet;

    #[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
    struct MyNotif {
        msg: String,
    }
    impl crate::domain::models::Notification for MyNotif {
        const TYPE_NAME: &'static str = "my_notif";
    }

    let recipient =
        macro_user_id::user_id::MacroUserIdStr::try_from_email("user@example.com").unwrap();

    let request = SendNotificationRequestBuilder {
        notification_entity: EntityType::Document.with_entity_str("doc_1"),
        secondary_notification_entity: None,
        notification: MyNotif {
            msg: "hello".to_string(),
        },
        sender_id: None,
        recipient_ids: HashSet::from([recipient]),
    }
    .into_request()
    .with_conn_gateway();

    // Type-erase into IngressQueueMessage
    let ingress_msg = IngressQueueMessage::from_request(&request).unwrap();

    // Serialize to JSON and back
    let json = serde_json::to_string(&ingress_msg).unwrap();
    let deserialized: IngressQueueMessage = serde_json::from_str(&json).unwrap();

    // Verify key fields survived the round-trip
    assert_eq!(
        deserialized.request.req.notification.tag.as_ref(),
        "my_notif"
    );
    assert!(deserialized.request.send_conn_gateway);
    assert_eq!(deserialized.request.req.recipient_ids.len(), 1);
    assert_eq!(
        deserialized.request.req.notification.content["msg"],
        "hello"
    );
}
