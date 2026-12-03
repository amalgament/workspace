use super::*;
use ai_toolset::schema::generate_validated_input_schema;
use macro_db_migrator::MACRO_DB_MIGRATIONS;

#[test]
fn test_list_notifications_schema_validation() {
    let result = generate_validated_input_schema::<ListNotifications>();
    assert!(result.is_ok(), "{:?}", result);

    let validated = result.unwrap();
    assert_eq!(
        validated.name, "ListNotifications",
        "Tool name should match the schemars title"
    );
    assert!(
        validated.description.contains("List the current user"),
        "Description should contain expected text"
    );
}

#[test]
fn test_list_notifications_deserialization() {
    // No parameters required
    let json = r#"{}"#;
    let tool: ListNotifications = serde_json::from_str(json).unwrap();
    assert_eq!(tool.limit, None);
    assert_eq!(tool.states, None);
    assert_eq!(tool.include_types, None);
    assert_eq!(tool.entities, None);

    // With explicit filters
    let json = r#"{"limit": 10, "states": ["done"], "includeTypes": ["email", "message", "github"], "entities": [{"entityType": "email", "id": "thread-1"}, {"entityType": "github", "id": "foreign-entity-1"}]}"#;
    let tool: ListNotifications = serde_json::from_str(json).unwrap();
    assert_eq!(tool.limit, Some(10));
    assert_eq!(
        tool.states,
        Some(vec![crate::domain::models::NotificationState::Done])
    );
    assert_eq!(
        tool.include_types,
        Some(vec![
            ToolNotificationCategory::Email,
            ToolNotificationCategory::Message,
            ToolNotificationCategory::Github
        ])
    );
    assert_eq!(
        tool.entities,
        Some(vec![
            NotificationEntityFilter {
                entity_type: NotificationEntityType::EmailThread,
                id: "thread-1".to_string()
            },
            NotificationEntityFilter {
                entity_type: NotificationEntityType::ForeignEntity,
                id: "foreign-entity-1".to_string()
            }
        ])
    );
}

// run `cargo test -p notification --features ai_tool inbound::ai_tool::test::print_list_notifications_input_schema -- --nocapture --include-ignored`
#[test]
#[ignore = "prints the input schema"]
fn print_list_notifications_input_schema() {
    let schema = generate_validated_input_schema::<ListNotifications>()
        .unwrap()
        .schema;
    println!("{}", serde_json::to_string_pretty(&schema).unwrap());
}

// run `cargo test -p notification --features ai_tool inbound::ai_tool::test::print_list_notifications_output_schema -- --nocapture --include-ignored`
#[test]
#[ignore = "prints the output schema"]
fn print_list_notifications_output_schema() {
    let schema = schemars::schema_for!(ListNotificationsResponse);
    println!("{}", serde_json::to_string_pretty(&schema).unwrap());
}

#[test]
fn test_mark_notifications_seen_schema_validation() {
    let result = generate_validated_input_schema::<MarkNotificationsSeen>();
    assert!(result.is_ok(), "{:?}", result);

    let validated = result.unwrap();
    assert_eq!(
        validated.name, "MarkNotificationsSeen",
        "Tool name should match the schemars title"
    );
    assert!(
        validated
            .description
            .contains("Mark one or more notifications as seen"),
        "Description should contain expected text"
    );
}

#[test]
fn test_mark_notifications_done_schema_validation() {
    let result = generate_validated_input_schema::<MarkNotificationsDone>();
    assert!(result.is_ok(), "{:?}", result);

    let validated = result.unwrap();
    assert_eq!(
        validated.name, "MarkNotificationsDone",
        "Tool name should match the schemars title"
    );
    assert!(
        validated
            .description
            .contains("Mark one or more notifications as done"),
        "Description should contain expected text"
    );
}

#[test]
fn test_mark_notifications_seen_deserialization() {
    let json = r#"{"notificationIds": ["550e8400-e29b-41d4-a716-446655440000", "550e8400-e29b-41d4-a716-446655440001"]}"#;
    let tool: MarkNotificationsSeen = serde_json::from_str(json).unwrap();
    assert_eq!(tool.notification_ids.len(), 2);
}

// run `cargo test -p notification --features ai_tool inbound::ai_tool::test::print_mark_seen_input_schema -- --nocapture --include-ignored`
#[test]
#[ignore = "prints the input schema"]
fn print_mark_seen_input_schema() {
    let schema = generate_validated_input_schema::<MarkNotificationsSeen>()
        .unwrap()
        .schema;
    println!("{}", serde_json::to_string_pretty(&schema).unwrap());
}

// run `cargo test -p notification --features ai_tool inbound::ai_tool::test::print_mark_done_input_schema -- --nocapture --include-ignored`
#[test]
#[ignore = "prints the input schema"]
fn print_mark_done_input_schema() {
    let schema = generate_validated_input_schema::<MarkNotificationsDone>()
        .unwrap()
        .schema;
    println!("{}", serde_json::to_string_pretty(&schema).unwrap());
}

// run `cargo test -p notification --features ai_tool inbound::ai_tool::test::print_output_schema -- --nocapture --include-ignored`
#[test]
#[ignore = "prints the output schema"]
fn print_output_schema() {
    let schema = schemars::schema_for!(MarkNotificationsResponse);
    println!("{}", serde_json::to_string_pretty(&schema).unwrap());
}

/// The stored shape of a team app's data share request, filed under the
/// app's team (`model_notifications::AppDataShareRequestedMetadata`, which
/// this crate cannot see).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct DataShareRequest {
    request_id: Uuid,
    app_id: Uuid,
    app_name: String,
    database_id: Uuid,
    database_name: String,
    access_level: String,
}

impl crate::domain::models::Notification for DataShareRequest {
    const TYPE_NAME: &'static str = "app_data_share_requested";
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_data_share_request_filed_under_a_team_is_listed_by_default_and_on_its_team(
    pool: sqlx::PgPool,
) {
    use crate::domain::models::{TaggedContent, request::SendNotificationRequestBuilder};
    use crate::outbound::repository::NotificationDbOps;

    let owner = MacroUserIdStr::try_from_email("owner@example.com").unwrap();
    let saver = MacroUserIdStr::try_from_email("saver@example.com").unwrap();
    let team = EntityType::Team.with_entity_string(Uuid::now_v7().to_string());
    let request_id = Uuid::now_v7();
    pool.create_notification(
        SendNotificationRequestBuilder {
            notification_entity: team.clone(),
            secondary_notification_entity: None,
            notification: TaggedContent::new(DataShareRequest {
                request_id,
                app_id: Uuid::now_v7(),
                app_name: "Loan board".to_string(),
                database_id: Uuid::now_v7(),
                database_name: "Loans".to_string(),
                access_level: "view".to_string(),
            }),
            sender_id: Some(saver.clone()),
            recipient_ids: std::collections::HashSet::from([owner.clone()]),
        },
        request_id,
        "test_service",
        None,
    )
    .await
    .unwrap()
    .unwrap();

    // ListNotifications with no arguments lists it for the owner.
    let tool: ListNotifications = serde_json::from_str("{}").unwrap();
    let listed: Vec<UserNotificationRow<serde_json::Value>> = pool
        .get_user_notifications(
            owner.clone(),
            10,
            models_pagination::Query::Sort(CreatedAt, ()),
            tool.filters(),
        )
        .await
        .unwrap();
    assert_eq!(
        listed
            .iter()
            .map(|row| (row.notification_id, row.notification_event_type.as_str()))
            .collect::<Vec<_>>(),
        vec![(request_id, "app_data_share_requested")]
    );

    // The inbox reads a team group's notifications through the entity edge.
    let on_team = pool
        .get_entity_notifications_batch(owner.clone(), vec![team.clone()], Default::default())
        .await
        .unwrap();
    assert_eq!(
        on_team[&team]
            .iter()
            .map(|row| row.notification_id)
            .collect::<Vec<_>>(),
        vec![request_id]
    );

    // Nobody else is asked.
    let saver_listed: Vec<UserNotificationRow<serde_json::Value>> = pool
        .get_user_notifications(
            saver,
            10,
            models_pagination::Query::Sort(CreatedAt, ()),
            tool.filters(),
        )
        .await
        .unwrap();
    assert!(saver_listed.is_empty());
}

/// The stored shape of a routine's run result, filed under the routine
/// (`model_notifications::RoutineRunFinishedMetadata`, which this crate
/// cannot see).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct RoutineRunFinished {
    routine_id: Uuid,
    routine_name: String,
    outcome: String,
}

impl crate::domain::models::Notification for RoutineRunFinished {
    const TYPE_NAME: &'static str = "routine_run_finished";
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_failed_routine_run_is_listed_by_default(pool: sqlx::PgPool) {
    use crate::domain::models::{TaggedContent, request::SendNotificationRequestBuilder};
    use crate::outbound::repository::NotificationDbOps;

    let owner = MacroUserIdStr::try_from_email("owner@example.com").unwrap();
    let routine_id = Uuid::now_v7();
    let notification_id = Uuid::now_v7();
    pool.create_notification(
        SendNotificationRequestBuilder {
            notification_entity: EntityType::ScheduledAction
                .with_entity_string(routine_id.to_string()),
            secondary_notification_entity: None,
            notification: TaggedContent::new(RoutineRunFinished {
                routine_id,
                routine_name: "Morning digest".to_string(),
                outcome: "failed".to_string(),
            }),
            sender_id: None,
            recipient_ids: std::collections::HashSet::from([owner.clone()]),
        },
        notification_id,
        "test_service",
        None,
    )
    .await
    .unwrap()
    .unwrap();

    let tool: ListNotifications = serde_json::from_str("{}").unwrap();
    let listed: Vec<UserNotificationRow<serde_json::Value>> = pool
        .get_user_notifications(
            owner,
            10,
            models_pagination::Query::Sort(CreatedAt, ()),
            tool.filters(),
        )
        .await
        .unwrap();
    assert_eq!(
        listed
            .iter()
            .map(|row| (row.notification_id, row.notification_event_type.as_str()))
            .collect::<Vec<_>>(),
        vec![(notification_id, "routine_run_finished")]
    );
}
