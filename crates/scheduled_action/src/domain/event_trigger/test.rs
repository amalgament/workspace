use super::*;
use serde_json::{Value, json};

const ENTITY_ID: &str = "01900000-0000-7000-8000-000000000001";
const OTHER_ID: &str = "01900000-0000-7000-8000-000000000002";
const EVENT_ID: &str = "01900000-0000-7000-8000-000000000003";
const HUMAN: &str = "macro|human@example.com";
const BOT: &str = "bot|01900000-0000-7000-8000-000000000004";

fn metadata() -> Value {
    json!({
        "document_id": ENTITY_ID, "owner": HUMAN, "actor": HUMAN,
        "actor_user_id": HUMAN, "document_name": "Example", "file_type": "md",
        "share_permission_updated": false, "source_document_id": OTHER_ID,
        "reason": "edited", "channel_id": ENTITY_ID, "message_id": OTHER_ID,
        "sender": HUMAN, "channel_type": "public", "participant_user_ids": [HUMAN],
        "content": "Untrusted content must not survive normalization",
        "mentions": [], "attachments": [],
        "mentioned": {"entity_type": "user", "entity_id": HUMAN},
        "created_at": "2024-01-01T00:00:00Z", "updated_at": "2024-01-01T00:00:00Z",
        "added_by": HUMAN, "added_user_ids": [HUMAN],
        "removed_by": HUMAN, "removed_user_ids": [HUMAN]
    })
}

fn incoming(name: &str, mut metadata: Value) -> IncomingEvent {
    // Updates encode a FileTypeUpdate, unlike the other document events.
    if name == "document.updated" {
        metadata["file_type"] = Value::Null;
    }
    let payload = if name.starts_with("document.") {
        let value = json!({"event_type": name, "metadata": metadata});
        EventPayload::Document(serde_json::from_value(value).unwrap())
    } else if let Some(message_name) = message_event_name(name) {
        EventPayload::Message(message_fact(message_name, metadata))
    } else {
        let value = json!({"event_type": name, "metadata": metadata});
        EventPayload::Channel(serde_json::from_value(value).unwrap())
    };
    IncomingEvent {
        event_id: Uuid::parse_str(EVENT_ID).unwrap(),
        schema_version: 1,
        routine_id: None,
        agent_correlation_id: None,
        payload,
    }
}

/// Channel message triggers arrive on `macro.messages` under these names.
fn message_event_name(trigger: &str) -> Option<&'static str> {
    match trigger {
        "channel.message_posted" => Some("message.posted"),
        "channel.mentioned" => Some("message.mentioned"),
        "channel.message_patched" => Some("message.patched"),
        "channel.message_attachment_created" => Some("message.attachment_created"),
        _ => None,
    }
}

fn message_fact(name: &str, mut metadata: Value) -> MessageFact {
    if metadata.get("parent").is_none() {
        metadata["parent"] = json!({"type": "channel", "id": metadata["channel_id"]});
    }
    metadata["root_id"] = metadata["message_id"].clone();
    let value = json!({"event_type": name, "metadata": metadata});
    match serde_json::from_value(value).unwrap() {
        messages::outbound::broker::MessageTopicEvent::Posted(data) => MessageFact::Posted(data),
        messages::outbound::broker::MessageTopicEvent::Mentioned(data) => {
            MessageFact::Mentioned(data)
        }
        messages::outbound::broker::MessageTopicEvent::Patched(data) => MessageFact::Patched(data),
        messages::outbound::broker::MessageTopicEvent::AttachmentCreated(data) => {
            MessageFact::AttachmentCreated(data)
        }
        _ => MessageFact::Other,
    }
}

#[test]
fn message_facts_on_other_parents_never_trigger() {
    for name in [
        "channel.message_posted",
        "channel.mentioned",
        "channel.message_patched",
        "channel.message_attachment_created",
    ] {
        let mut data = metadata();
        data["parent"] = json!({"type": "document", "id": "document-1"});
        assert_eq!(
            incoming(name, data).normalize(),
            Err(EventRejection::UnsupportedEvent)
        );
    }
}

fn filters(value: Value) -> EventFilters {
    serde_json::from_value(value).unwrap()
}

#[test]
fn all_allowlisted_human_events_normalize_to_minimal_context() {
    for name in [
        "document.created",
        "document.updated",
        "channel.created",
        "channel.message_posted",
        "channel.mentioned",
        "channel.message_patched",
        "channel.message_attachment_created",
    ] {
        let event = incoming(name, metadata()).normalize().unwrap();
        assert_eq!(event.event_name().as_str(), name);
        assert_eq!(event.entity_id().unwrap().to_string(), ENTITY_ID);
        assert_eq!(
            event.message_id().is_some(),
            name.starts_with("channel.") && name != "channel.created"
        );
        let encoded = serde_json::to_value(&event).unwrap();
        assert!(encoded.get("content").is_none());
        assert!(encoded.get("actor").is_none());
        assert_eq!(
            serde_json::from_value::<EventReference>(encoded).unwrap(),
            event
        );
    }
}

#[test]
fn explicit_bots_never_fall_back_to_human_owner_actor_or_subject() {
    for (name, field) in [
        ("document.created", "actor"),
        ("document.updated", "actor"),
        ("channel.created", "actor"),
        ("channel.message_posted", "sender"),
        ("channel.mentioned", "sender"),
        ("channel.message_patched", "actor"),
        ("channel.message_attachment_created", "actor"),
    ] {
        for delegated in [false, true] {
            let mut data = metadata();
            data[field] = json!(BOT);
            if delegated {
                data["on_behalf_of"] = json!(HUMAN);
            }
            assert_eq!(
                incoming(name, data).normalize(),
                Err(EventRejection::UnsafeAttribution)
            );
        }
    }
}

#[test]
fn missing_creation_attribution_and_delegation_are_not_human_authorship() {
    let mut data = metadata();
    data.as_object_mut().unwrap().remove("actor");
    assert_eq!(
        incoming("document.created", data.clone()).normalize(),
        Err(EventRejection::UnsafeAttribution)
    );
    assert!(
        incoming("document.updated", data.clone())
            .normalize()
            .is_ok()
    );
    data["on_behalf_of"] = json!(HUMAN);
    assert_eq!(
        incoming("document.updated", data).normalize(),
        Err(EventRejection::UnsafeAttribution)
    );
    for name in ["document.created", "document.updated", "channel.created"] {
        let mut data = metadata();
        data["on_behalf_of"] = json!(HUMAN);
        assert_eq!(
            incoming(name, data).normalize(),
            Err(EventRejection::UnsafeAttribution)
        );
    }
    let mut data = metadata();
    data["triggered_by"] = json!(HUMAN);
    assert_eq!(
        incoming("channel.message_posted", data).normalize(),
        Err(EventRejection::UnsafeAttribution)
    );
}

#[test]
fn a_message_a_routine_posted_as_its_owner_starts_no_routine() {
    // Posted by a person, with no agent attribution: a routine operating as
    // its owner. Only the routine stamp on the event tells it apart.
    let mut posted = incoming("channel.message_posted", metadata());
    assert!(posted.normalize().is_ok());

    posted.routine_id = Some(Uuid::from_u128(5));

    assert_eq!(posted.normalize(), Err(EventRejection::RoutineWrite));
}

#[test]
fn update_prefers_explicit_actor_and_requires_a_fallback_when_absent() {
    let mut data = metadata();
    data["actor_user_id"] = Value::Null;
    assert!(
        incoming("document.updated", data.clone())
            .normalize()
            .is_ok()
    );
    data["actor"] = Value::Null;
    assert_eq!(
        incoming("document.updated", data).normalize(),
        Err(EventRejection::UnsafeAttribution)
    );
    let mut data = metadata();
    data["actor_user_id"] = json!("macro|other@example.com");
    assert!(incoming("document.updated", data).normalize().is_ok());
}

#[test]
fn every_non_allowlisted_variant_is_rejected() {
    for name in [
        "document.content_uploaded",
        "document.sync_content_updated",
        "document.purged",
        "document.copied",
        "document.interaction",
        "channel.updated",
        "channel.deleted",
        "channel.participant_added",
        "channel.participant_removed",
    ] {
        assert_eq!(
            incoming(name, metadata()).normalize(),
            Err(EventRejection::UnsupportedEvent)
        );
        assert!(serde_json::from_value::<EventName>(json!(name)).is_err());
    }
    for name in ["message.deleted", "message.attachment_removed"] {
        let event = IncomingEvent {
            event_id: Uuid::parse_str(EVENT_ID).unwrap(),
            schema_version: 1,
            routine_id: None,
            agent_correlation_id: None,
            payload: EventPayload::Message(message_fact(name, metadata())),
        };
        assert_eq!(event.normalize(), Err(EventRejection::UnsupportedEvent));
    }
    assert!(serde_json::from_value::<EventName>(json!("document.future_event")).is_err());
    assert!(serde_json::from_value::<EventName>(json!("document.*")).is_err());
}

#[test]
fn validates_schema_identity_and_document_uuid() {
    let mut event = incoming("document.updated", metadata());
    for version in [0, 2, 255] {
        event.schema_version = version;
        assert_eq!(event.normalize(), Err(EventRejection::UnsupportedSchema));
    }
    event.schema_version = 1;
    for id in [
        "00000000-0000-0000-0000-000000000000",
        "01900000-0000-4000-8000-000000000003",
        "01900000-0000-7000-0000-000000000003",
    ] {
        event.event_id = Uuid::parse_str(id).unwrap();
        assert_eq!(event.normalize(), Err(EventRejection::InvalidIdentity));
    }
    let mut data = metadata();
    data["document_id"] = json!("not-a-uuid");
    assert_eq!(
        incoming("document.created", data).normalize(),
        Err(EventRejection::InvalidEntityId)
    );
}

#[test]
fn matching_is_same_filter_and_empty_ids_match_nothing() {
    let event = incoming("document.created", metadata())
        .normalize()
        .unwrap();
    let activation = event.published_at();
    let separate = filters(json!([
        {"events": ["document.created"], "ids": [OTHER_ID]},
        {"events": ["document.updated"], "ids": [ENTITY_ID]}
    ]));
    assert!(!separate.matches(&event, activation));
    for ids in [Value::Null, json!([ENTITY_ID])] {
        assert!(
            filters(json!([{"events": ["document.created"], "ids": ids}]))
                .matches(&event, activation)
        );
    }
    assert!(filters(json!([{"events": ["document.created"]}])).matches(&event, activation));
    assert!(
        !filters(json!([{"events": ["document.created"], "ids": []}])).matches(&event, activation)
    );
}

#[test]
fn duplicates_do_not_multiply_matches_and_pre_activation_events_do_not_match() {
    let event = incoming("document.created", metadata())
        .normalize()
        .unwrap();
    let filter =
        json!({"events": ["document.created", "document.created"], "ids": [ENTITY_ID, ENTITY_ID]});
    let filters = filters(json!([filter, filter]));
    assert_eq!(filters.as_slice().len(), 1);
    assert_eq!(filters.as_slice()[0].events().len(), 1);
    assert_eq!(filters.as_slice()[0].ids().unwrap().len(), 1);
    assert!(filters.matches(&event, event.published_at()));
    assert!(filters.matches(
        &event,
        event.published_at() - chrono::Duration::milliseconds(1)
    ));
    assert!(!filters.matches(
        &event,
        event.published_at() + chrono::Duration::milliseconds(1)
    ));
}

#[test]
fn filter_validation_cannot_be_bypassed_by_deserialization() {
    for value in [
        json!([]),
        json!([{"events": []}]),
        json!([{"events": ["document.copied"]}]),
        json!([{"events": ["document.created"], "ids": ["invalid"]}]),
        json!([{"events": ["document.created"], "unexpected": true}]),
        json!(vec![
            json!({"events": ["document.created"]});
            MAX_FILTERS + 1
        ]),
        json!([{"events": vec!["document.created"; MAX_EVENTS_PER_FILTER + 1]}]),
        json!([{"events": ["document.created"], "ids": vec![ENTITY_ID; MAX_IDS_PER_FILTER + 1]}]),
    ] {
        assert!(serde_json::from_value::<EventFilters>(value).is_err());
    }
    assert!(serde_json::from_value::<EventFilters>(json!([
        {"events": vec!["document.created"; MAX_EVENTS_PER_FILTER], "ids": vec![ENTITY_ID; MAX_IDS_PER_FILTER]}
    ])).is_ok());
}

#[test]
fn stored_context_cannot_bypass_identity_or_message_shape_validation() {
    let event = incoming("channel.message_posted", metadata())
        .normalize()
        .unwrap();
    let mut stored = serde_json::to_value(event).unwrap();
    stored["message_id"] = Value::Null;
    assert!(serde_json::from_value::<EventReference>(stored.clone()).is_err());
    stored["event_name"] = json!("document.created");
    assert!(serde_json::from_value::<EventReference>(stored.clone()).is_ok());
    stored["event_id"] = json!("01900000-0000-4000-8000-000000000003");
    assert!(serde_json::from_value::<EventReference>(stored).is_err());
}

#[test]
fn run_revisions_claim_tokens_and_page_sizes_are_validated() {
    use crate::domain::event_runs::{ClaimToken, ConfigurationRevision, EventRunState, PageSize};

    assert_eq!(ConfigurationRevision::INITIAL.next().unwrap().get(), 2);
    for value in [0, -1] {
        assert!(serde_json::from_value::<ConfigurationRevision>(json!(value)).is_err());
    }
    assert!(
        ConfigurationRevision::try_from(i64::MAX)
            .unwrap()
            .next()
            .is_err()
    );
    let first = ClaimToken::generate();
    let second = ClaimToken::generate();
    assert_ne!(first, second);
    assert_eq!(
        serde_json::from_value::<ClaimToken>(serde_json::to_value(first).unwrap()).unwrap(),
        first
    );
    assert!(ClaimToken::try_from(Uuid::nil()).is_err());
    assert!(PageSize::try_from(0).is_err());
    assert!(PageSize::try_from(PageSize::MAX + 1).is_err());
    assert_eq!(
        PageSize::try_from(PageSize::MAX).unwrap().get(),
        PageSize::MAX
    );
    assert!(serde_json::from_value::<EventRunState>(json!({"state": "retry_scheduled"})).is_err());
}

#[test]
fn tagged_trigger_round_trips_and_rejects_conflicting_fields() {
    for value in [
        json!({"type": "cron", "schedule": "0 0 9 * * *", "timezone": "UTC"}),
        json!({"type": "events", "filters": [{"events": ["document.created"]}]}),
    ] {
        let trigger: ActionTrigger = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(serde_json::to_value(trigger).unwrap(), value);
    }
    assert!(serde_json::from_value::<ActionTrigger>(json!({"type": "events", "filters": [{"events": ["document.created"]}], "schedule": "0 0 9 * * *"})).is_err());
}

#[test]
fn multiple_triggers_preserve_event_filters_and_choose_the_next_schedule() {
    let trigger: ActionTrigger = serde_json::from_value(serde_json::json!({
        "type": "multiple",
        "triggers": [
            {"type":"cron", "schedule":"0 0 9 * * *", "timezone":"UTC"},
            {"type":"cron", "schedule":"0 0 17 * * *", "timezone":"UTC"},
            {"type":"events", "filters":[{"events":["channel.message_posted"]}]}
        ]
    }))
    .unwrap();
    let after = chrono::DateTime::parse_from_rfc3339("2040-01-01T10:00:00Z")
        .unwrap()
        .with_timezone(&chrono::Utc);
    assert_eq!(
        trigger.next_run_after(after).unwrap().to_rfc3339(),
        "2040-01-01T17:00:00+00:00"
    );
    assert_eq!(
        trigger.event_filters().unwrap().as_slice()[0].events(),
        &[EventName::ChannelMessagePosted]
    );
    assert!(trigger.has_schedule());
}

#[test]
fn schedules_use_the_zones_2026_rules() {
    // These zones stopped changing clocks in 2026 (IANA tzdata 2026b–2026e).
    for (timezone, next) in [
        ("America/Edmonton", "2026-11-02T15:00:00+00:00"),
        ("America/Inuvik", "2026-11-02T15:00:00+00:00"),
        ("America/Vancouver", "2026-11-02T16:00:00+00:00"),
        ("America/Winnipeg", "2026-11-02T14:00:00+00:00"),
    ] {
        let trigger: ActionTrigger = serde_json::from_value(
            json!({"type": "cron", "schedule": "0 0 9 * * *", "timezone": timezone}),
        )
        .unwrap();
        let after = chrono::DateTime::parse_from_rfc3339("2026-11-01T20:00:00Z")
            .unwrap()
            .with_timezone(&chrono::Utc);
        assert_eq!(
            trigger.next_run_after(after).unwrap().to_rfc3339(),
            next,
            "{timezone}"
        );
    }
}

#[test]
fn event_groups_must_be_combined_and_external_webhooks_are_rejected() {
    let events = serde_json::json!({"type":"events", "filters":[{"events":["document.created"]}]});
    assert!(
        serde_json::from_value::<ActionTrigger>(
            serde_json::json!({"type":"multiple", "triggers":[events.clone(),events]})
        )
        .is_err()
    );
    assert!(
        serde_json::from_value::<ActionTrigger>(serde_json::json!({"type":"webhook"})).is_err()
    );
}

fn property_event(name: &str, metadata: Value) -> IncomingEvent {
    IncomingEvent {
        event_id: Uuid::parse_str(EVENT_ID).unwrap(),
        schema_version: 1,
        routine_id: None,
        agent_correlation_id: None,
        payload: EventPayload::Property(
            serde_json::from_value(json!({
                "event_type": name, "metadata": metadata
            }))
            .unwrap(),
        ),
    }
}

fn property_metadata() -> Value {
    json!({
        "entity_property_id": OTHER_ID, "entity_id": ENTITY_ID,
        "entity_type": "TASK", "property_definition_id": SystemPropertyKey::STATUS_UUID,
        "actor": HUMAN, "actor_user_id": HUMAN,
        "value": {"type": "SelectOption", "value": [OTHER_ID]},
        "previous_value": null, "updated_at": "2024-01-01T00:00:00Z"
    })
}

#[test]
fn document_lifecycle_distinguishes_tasks() {
    let mut data = metadata();
    assert_eq!(
        incoming("document.created", data.clone())
            .normalize()
            .unwrap()
            .event_name(),
        EventName::DocumentCreated
    );
    assert_eq!(
        incoming("document.deleted", data.clone())
            .normalize()
            .unwrap()
            .event_name(),
        EventName::DocumentDeleted
    );
    data["sub_type"] = json!("task");
    assert_eq!(
        incoming("document.created", data.clone())
            .normalize()
            .unwrap()
            .event_name(),
        EventName::TaskCreated
    );
    assert_eq!(
        incoming("document.deleted", data.clone()).normalize(),
        Err(EventRejection::UnsupportedEvent)
    );
    data["actor"] = json!(BOT);
    assert_eq!(
        incoming("document.created", data).normalize(),
        Err(EventRejection::UnsafeAttribution)
    );
}

#[test]
fn task_changes_match_specific_and_any_property_selectors() {
    for (property, name) in [
        (SystemPropertyKey::STATUS_UUID, EventName::TaskStatusChanged),
        (
            SystemPropertyKey::PRIORITY_UUID,
            EventName::TaskPriorityChanged,
        ),
        (
            SystemPropertyKey::DUE_DATE_UUID,
            EventName::TaskPropertyChanged,
        ),
    ] {
        let mut data = property_metadata();
        data["property_definition_id"] = json!(property);
        for source in ["entity_property.updated", "entity_property.deleted"] {
            let event = property_event(source, data.clone()).normalize().unwrap();
            assert_eq!(event.event_name(), name);
            let any = EventFilter::new(vec![EventName::TaskPropertyChanged], None).unwrap();
            assert!(any.accepts(&event));
            let other_task =
                EventFilter::new(vec![name], Some(vec![Uuid::parse_str(OTHER_ID).unwrap()]))
                    .unwrap();
            assert!(!other_task.accepts(&event));
            let stored = serde_json::to_value(&event).unwrap();
            assert_eq!(stored.as_object().unwrap().len(), 5);
            assert_eq!(
                serde_json::from_value::<EventReference>(stored).unwrap(),
                event
            );
        }
    }
    let event = property_event("entity_properties.cleared", property_metadata())
        .normalize()
        .unwrap();
    assert_eq!(event.event_name(), EventName::TaskPropertyChanged);
}

#[test]
fn property_changes_ignore_other_entities_noops_and_bot_writes() {
    let original = property_metadata();
    for kind in ["DOCUMENT", "PROJECT", "INITIATIVE", "THREAD"] {
        let mut data = original.clone();
        data["entity_type"] = json!(kind);
        assert_eq!(
            property_event("entity_property.updated", data).normalize(),
            Err(EventRejection::UnsupportedEvent)
        );
    }
    let mut data = original.clone();
    data["previous_value"] = data["value"].clone();
    assert_eq!(
        property_event("entity_property.updated", data).normalize(),
        Err(EventRejection::UnsupportedEvent)
    );
    for field in ["actor", "on_behalf_of"] {
        let mut data = original.clone();
        data[field] = json!(if field == "actor" { BOT } else { HUMAN });
        assert_eq!(
            property_event("entity_property.updated", data).normalize(),
            Err(EventRejection::UnsafeAttribution)
        );
    }
}

fn unattributed_status_change() -> Value {
    let mut data = property_metadata();
    data["actor"] = json!(null);
    data["actor_user_id"] = json!(null);
    data
}

fn github_source() -> Value {
    json!({
        "type": "github_pull_request",
        "url": "https://github.com/my-org/my-repo/pull/42",
        "account": {"id": "444", "login": "someone-else"}
    })
}

#[test]
fn a_status_change_from_github_needs_no_macro_actor() {
    let mut data = unattributed_status_change();
    data["source"] = github_source();

    let event = property_event("entity_property.updated", data)
        .normalize()
        .unwrap();

    assert_eq!(event.event_name(), EventName::TaskStatusChanged);
    assert_eq!(
        event.change_source(),
        Some(&serde_json::from_value(github_source()).unwrap())
    );
    let stored = serde_json::to_value(&event).unwrap();
    assert_eq!(
        serde_json::from_value::<EventReference>(stored).unwrap(),
        event
    );
}

#[test]
fn an_unattributed_status_change_with_no_source_stays_ignored() {
    assert_eq!(
        property_event("entity_property.updated", unattributed_status_change()).normalize(),
        Err(EventRejection::UnsafeAttribution)
    );
}

#[test]
fn a_github_source_only_opens_status_changes() {
    let mut data = unattributed_status_change();
    data["source"] = github_source();
    data["property_definition_id"] = json!(SystemPropertyKey::PRIORITY_UUID);

    assert_eq!(
        property_event("entity_property.updated", data).normalize(),
        Err(EventRejection::UnsafeAttribution)
    );
}

#[test]
fn a_source_does_not_admit_a_change_made_by_a_bot_or_for_someone_else() {
    for (field, value) in [("actor", BOT), ("on_behalf_of", HUMAN)] {
        let mut data = unattributed_status_change();
        data["source"] = github_source();
        data[field] = json!(value);

        assert_eq!(
            property_event("entity_property.updated", data).normalize(),
            Err(EventRejection::UnsafeAttribution)
        );
    }
}

#[test]
fn mention_trigger_is_only_for_the_mentioned_user() {
    let owner = MacroUserIdStr::parse_from_str(HUMAN).unwrap();
    let other = MacroUserIdStr::parse_from_str("macro|other@example.com").unwrap();
    let event = incoming("channel.mentioned", metadata());
    assert!(event.is_for_owner(&owner));
    assert!(!event.is_for_owner(&other));
    let mut data = metadata();
    data["mentioned"]["entity_type"] = json!("document");
    assert_eq!(
        incoming("channel.mentioned", data).normalize(),
        Err(EventRejection::UnsupportedEvent)
    );
}

fn call_event(event_type: &str, participants: &[&str]) -> IncomingEvent {
    IncomingEvent {
        event_id: Uuid::parse_str(EVENT_ID).unwrap(),
        schema_version: 1,
        routine_id: None,
        agent_correlation_id: None,
        payload: EventPayload::Call(
            serde_json::from_value(json!({
                "event_type": event_type, "metadata": {
                    "call_id": ENTITY_ID, "channel_id": OTHER_ID, "created_by": HUMAN,
                    "created_at": "2024-01-01T00:00:00Z", "recording_enabled": true,
                    "started_at": "2024-01-01T00:00:00Z", "ended_at": "2024-01-01T00:30:00Z",
                    "duration_ms": 1_800_000, "participant_count": participants.len(),
                    "participants": participants, "has_recording": true,
                    "archive_reason": "last_participant_left", "ai_name_generated": false
                }
            }))
            .unwrap(),
        ),
    }
}

#[test]
fn started_calls_keep_only_ids_and_belong_to_who_created_them() {
    let event = call_event("call.started", &[]);
    let normalized = event.normalize().unwrap();
    assert_eq!(normalized.event_name(), EventName::CallStarted);
    assert_eq!(normalized.entity_type(), EventEntityType::Call);
    assert_eq!(normalized.entity_id().unwrap().to_string(), ENTITY_ID);
    assert_eq!(normalized.message_id(), None);
    let stored = serde_json::to_string(&normalized).unwrap();
    assert!(!stored.contains("example.com"));
    assert!(!stored.contains(OTHER_ID));

    assert!(event.is_for_owner(&MacroUserIdStr::parse_from_str(HUMAN).unwrap()));
    assert!(
        !event.is_for_owner(&MacroUserIdStr::parse_from_str("macro|other@example.com").unwrap())
    );
}

#[test]
fn ended_calls_keep_only_ids_and_belong_to_the_people_who_joined() {
    let event = call_event("call.record_archived", &[HUMAN, "macro|guest@example.com"]);
    let normalized = event.normalize().unwrap();
    assert_eq!(normalized.event_name(), EventName::CallEnded);
    assert_eq!(normalized.entity_type(), EventEntityType::Call);
    assert_eq!(normalized.entity_id().unwrap().to_string(), ENTITY_ID);
    assert_eq!(normalized.message_id(), None);
    let stored = serde_json::to_string(&normalized).unwrap();
    assert!(!stored.contains("example.com"));
    assert!(!stored.contains(OTHER_ID));

    assert!(event.is_for_owner(&MacroUserIdStr::parse_from_str(HUMAN).unwrap()));
    assert!(
        !event.is_for_owner(&MacroUserIdStr::parse_from_str("macro|other@example.com").unwrap())
    );
    assert_eq!(
        call_event("call.record_archived", &[]).normalize(),
        Err(EventRejection::UnsafeAttribution)
    );
    for name in ["call.record_summarized", "call.recording_ready"] {
        assert_eq!(
            call_event(name, &[HUMAN]).normalize(),
            Err(EventRejection::UnsupportedEvent)
        );
    }
}

#[test]
fn email_receipts_keep_only_ids_and_exclude_spam_and_backfills() {
    use email::domain::events::ThreadBackfilledMetadata;
    let owner = MacroUserIdStr::parse_from_str(HUMAN).unwrap();
    let mut event = IncomingEvent {
        event_id: Uuid::parse_str(EVENT_ID).unwrap(),
        schema_version: 1,
        routine_id: None,
        agent_correlation_id: None,
        payload: EventPayload::Email(
            serde_json::from_value(json!({
                "event_type":"email.message_received", "metadata": {
                    "link_id": OTHER_ID, "owner": HUMAN, "message_id": OTHER_ID,
                    "provider_message_id": "provider-msg", "thread_id": ENTITY_ID,
                    "provider_thread_id": "provider-thread", "is_new_thread": false,
                    "subject": "private subject", "from_email": "private@example.com",
                    "to_emails": [], "attachment_count": 0, "is_spam_or_trash": false
                }
            }))
            .unwrap(),
        ),
    };
    let normalized = event.normalize().unwrap();
    assert_eq!(normalized.event_name(), EventName::EmailMessageReceived);
    assert_eq!(normalized.entity_type(), EventEntityType::EmailThread);
    let stored = serde_json::to_string(&normalized).unwrap();
    assert!(!stored.contains("private"));
    assert!(!stored.contains("provider"));
    assert!(event.is_for_owner(&owner));
    assert!(
        !event.is_for_owner(&MacroUserIdStr::parse_from_str("macro|other@example.com").unwrap())
    );
    if let EventPayload::Email(EmailTopicEvent::MessageReceived(ref mut data)) = event.payload {
        data.is_spam_or_trash = true;
    }
    assert_eq!(event.normalize(), Err(EventRejection::UnsupportedEvent));
    event.payload = EventPayload::Email(EmailTopicEvent::ThreadBackfilled(
        ThreadBackfilledMetadata {
            link_id: Uuid::parse_str(OTHER_ID).unwrap(),
            owner,
            thread_id: Uuid::parse_str(ENTITY_ID).unwrap(),
        },
    ));
    assert_eq!(event.normalize(), Err(EventRejection::UnsupportedEvent));
}

#[test]
fn github_stands_alone_and_only_it_takes_a_payload_match() {
    let parse = |filter: serde_json::Value| serde_json::from_value::<EventFilter>(filter);

    assert!(parse(json!({ "events": ["github"], "github": {} })).is_ok());
    assert!(
        parse(json!({
            "events": ["github"],
            "github": {},
            "match": [{ "path": ["status"], "equals": "failed" }],
        }))
        .is_ok()
    );
    // Generic webhooks are not a trigger.
    assert!(parse(json!({ "events": ["webhook.received"] })).is_err());
    // A github filter names which deliveries; nothing else takes a selector.
    assert!(parse(json!({ "events": ["github"] })).is_err());
    // GitHub does not combine with Macro events or entity ids.
    assert!(parse(json!({ "events": ["github", "document.created"], "github": {} })).is_err());
    assert!(parse(json!({ "events": ["github"], "github": {}, "ids": [] })).is_err());
    // Macro events are read again at dispatch; they have no payload to match.
    assert!(
        parse(json!({
            "events": ["document.created"],
            "match": [{ "path": ["name"], "equals": "x" }],
        }))
        .is_err()
    );
}

#[test]
fn github_deliveries_normalize_with_their_payload_and_reject_odd_names() {
    let incoming = |event: &str| IncomingEvent {
        event_id: macro_uuid::generate_uuid_v7(),
        schema_version: 1,
        routine_id: None,
        agent_correlation_id: None,
        payload: EventPayload::Github(github::broker::GithubWebhookTopicEvent::Received(
            serde_json::from_value(json!({
                "event": event,
                "installation_id": 5,
                "payload": { "ref": "refs/heads/main" },
            }))
            .unwrap(),
        )),
    };

    let event = incoming("push").normalize().unwrap();
    assert_eq!(event.event_name(), EventName::Github);
    assert_eq!(event.entity_id(), None);
    let stored = serde_json::to_value(&event).unwrap();
    assert_eq!(
        serde_json::from_value::<EventReference>(stored).unwrap(),
        event
    );
    assert_eq!(
        incoming("Not-An-Event").normalize(),
        Err(EventRejection::UnsupportedEvent)
    );
}

#[test]
fn once_fires_at_its_time_and_never_after() {
    let trigger: ActionTrigger =
        serde_json::from_value(json!({"type": "once", "at": "2040-01-01T10:00:02Z"})).unwrap();
    assert_eq!(
        serde_json::to_value(&trigger).unwrap(),
        json!({"type": "once", "at": "2040-01-01T10:00:02Z"})
    );
    let at = "2040-01-01T10:00:02Z".parse::<DateTime<Utc>>().unwrap();
    let before = "2040-01-01T10:00:00Z".parse::<DateTime<Utc>>().unwrap();
    let after = "2040-01-01T10:00:03Z".parse::<DateTime<Utc>>().unwrap();
    assert!(trigger.has_schedule());
    assert_eq!(trigger.next_run_after(before), Some(at));
    assert_eq!(trigger.next_run_after(at), None);
    assert_eq!(trigger.next_run_after(after), None);
    assert_eq!(trigger.first_run_at(before, |_| false), Some(at));
    // A time that has already passed when saved is due now, unless it ran.
    assert_eq!(trigger.first_run_at(after, |_| false), Some(at));
    assert_eq!(trigger.first_run_at(after, |_| true), None);
    assert!(
        serde_json::from_value::<ActionTrigger>(json!({"type": "once", "at": "tomorrow"})).is_err()
    );
    assert!(serde_json::from_value::<ActionTrigger>(json!({"type": "once"})).is_err());
}

#[test]
fn once_inside_multiple_runs_before_later_schedules_and_then_yields_to_them() {
    let trigger: ActionTrigger = serde_json::from_value(json!({
        "type": "multiple",
        "triggers": [
            {"type": "cron", "schedule": "0 0 17 * * *", "timezone": "UTC"},
            {"type": "once", "at": "2040-01-01T10:00:02Z"},
            {"type": "events", "filters": [{"events": ["document.created"]}]}
        ]
    }))
    .unwrap();
    let before = "2040-01-01T10:00:00Z".parse::<DateTime<Utc>>().unwrap();
    let after = "2040-01-01T10:00:03Z".parse::<DateTime<Utc>>().unwrap();
    assert_eq!(
        trigger.next_run_after(before).unwrap().to_rfc3339(),
        "2040-01-01T10:00:02+00:00"
    );
    assert_eq!(
        trigger.next_run_after(after).unwrap().to_rfc3339(),
        "2040-01-01T17:00:00+00:00"
    );
    assert_eq!(
        trigger.first_run_at(after, |_| false).unwrap().to_rfc3339(),
        "2040-01-01T10:00:02+00:00"
    );
    assert!(trigger.event_filters().is_some());
}

const COMPLETED: &str = "00000001-0000-0000-0002-000000000004";
const IN_PROGRESS: &str = "00000001-0000-0000-0002-000000000002";

fn status_changed(value: &str, previous: &str) -> EventReference {
    let mut data = property_metadata();
    data["value"] = json!({"type": "SelectOption", "value": [value]});
    data["previous_value"] = json!({"type": "SelectOption", "value": [previous]});
    property_event("entity_property.updated", data)
        .normalize()
        .unwrap()
}

fn property_filter(events: Value, definition: Uuid, values: Value) -> EventFilter {
    serde_json::from_value(json!({
        "events": events,
        "property": {"definitionId": definition, "values": values}
    }))
    .unwrap()
}

#[test]
fn property_selector_matches_the_value_a_change_adds() {
    let completed = property_filter(
        json!(["task.status_changed"]),
        SystemPropertyKey::STATUS_UUID,
        json!([COMPLETED]),
    );
    assert!(completed.accepts(&status_changed(COMPLETED, IN_PROGRESS)));
    assert!(!completed.accepts(&status_changed(IN_PROGRESS, COMPLETED)));

    let any_status = property_filter(
        json!(["task.status_changed"]),
        SystemPropertyKey::STATUS_UUID,
        json!([]),
    );
    assert!(any_status.accepts(&status_changed(IN_PROGRESS, COMPLETED)));

    let priority = property_filter(
        json!(["task.property_changed"]),
        SystemPropertyKey::PRIORITY_UUID,
        json!([]),
    );
    assert!(!priority.accepts(&status_changed(COMPLETED, IN_PROGRESS)));
}

#[test]
fn property_selector_matches_only_people_newly_assigned() {
    let alice = "macro|alice@example.com";
    let bob = "macro|bob@example.com";
    let assignees = |ids: &[&str]| {
        let references: Vec<Value> = ids
            .iter()
            .map(|id| json!({"entity_id": id, "entity_type": "USER"}))
            .collect();
        json!({"type": "EntityReference", "value": references})
    };
    let mut data = property_metadata();
    data["property_definition_id"] = json!(SystemPropertyKey::ASSIGNEES_UUID);
    data["value"] = assignees(&[alice, bob]);
    data["previous_value"] = assignees(&[alice]);
    let event = property_event("entity_property.updated", data)
        .normalize()
        .unwrap();

    let watching = |person: &str| {
        property_filter(
            json!(["task.property_changed"]),
            SystemPropertyKey::ASSIGNEES_UUID,
            json!([person]),
        )
    };
    assert!(watching(bob).accepts(&event));
    assert!(!watching(alice).accepts(&event));
}

#[test]
fn property_selector_rejects_events_that_cannot_report_its_property() {
    let parse = |events: Value, definition: Uuid| {
        serde_json::from_value::<EventFilter>(json!({
            "events": events,
            "property": {"definitionId": definition}
        }))
    };
    assert!(
        parse(
            json!(["task.status_changed"]),
            SystemPropertyKey::STATUS_UUID
        )
        .is_ok()
    );
    assert!(
        parse(
            json!(["task.property_changed"]),
            SystemPropertyKey::STATUS_UUID
        )
        .is_ok()
    );
    assert!(
        parse(
            json!(["task.priority_changed"]),
            SystemPropertyKey::STATUS_UUID
        )
        .is_err()
    );
    assert!(parse(json!(["task.created"]), SystemPropertyKey::STATUS_UUID).is_err());
    assert!(parse(json!(["document.created"]), SystemPropertyKey::STATUS_UUID).is_err());
}

#[test]
fn property_change_survives_storage_only_for_routines_that_test_it() {
    let event = status_changed(COMPLETED, IN_PROGRESS);
    let stored: EventReference =
        serde_json::from_value(serde_json::to_value(&event).unwrap()).unwrap();
    assert_eq!(stored, event);

    let testing = EventFilters::try_from(vec![property_filter(
        json!(["task.status_changed"]),
        SystemPropertyKey::STATUS_UUID,
        json!([COMPLETED]),
    )])
    .unwrap();
    assert_eq!(testing.run_event(&event), event);

    let plain = EventFilters::try_from(vec![
        EventFilter::new(vec![EventName::TaskStatusChanged], None).unwrap(),
    ])
    .unwrap();
    let kept = serde_json::to_value(plain.run_event(&event)).unwrap();
    assert!(kept.get("property_change").is_none());
}

#[test]
fn a_condition_applies_only_to_the_filter_whose_property_value_matched() {
    let filter = |value: &str, condition: Option<&str>| {
        serde_json::from_value::<EventFilter>(json!({
            "events": ["task.status_changed"],
            "property": {"definitionId": SystemPropertyKey::STATUS_UUID, "values": [value]},
            "condition": condition
        }))
        .unwrap()
    };
    let filters = EventFilters::try_from(vec![
        filter(COMPLETED, None),
        filter(IN_PROGRESS, Some("Is this a bug report?")),
    ])
    .unwrap();
    assert_eq!(
        filters.condition_requirement(&status_changed(COMPLETED, IN_PROGRESS)),
        ConditionRequirement::Unconditional
    );
    assert!(matches!(
        filters.condition_requirement(&status_changed(IN_PROGRESS, COMPLETED)),
        ConditionRequirement::AnyOf(_)
    ));
}

const DATABASE_ID: &str = "01900000-0000-7000-8000-0000000000d1";
const TABLE_ID: &str = "01900000-0000-7000-8000-0000000000d2";
const OTHER_TABLE_ID: &str = "01900000-0000-7000-8000-0000000000d3";
const WEBHOOK_ID: &str = "01900000-0000-7000-8000-0000000000d4";

fn rows_added(table: &str) -> IncomingEvent {
    IncomingEvent {
        event_id: macro_uuid::generate_uuid_v7(),
        schema_version: 1,
        routine_id: None,
        agent_correlation_id: None,
        payload: EventPayload::Database(
            serde_json::from_value(json!({
                "event_type": "database.rows_added",
                "metadata": {
                    "database_id": DATABASE_ID,
                    "table_id": table,
                    "webhook_id": WEBHOOK_ID,
                    "rows": [ENTITY_ID, OTHER_ID],
                },
            }))
            .unwrap(),
        ),
    }
}

#[test]
fn rows_added_normalizes_to_ids_only_and_round_trips() {
    let event = rows_added(TABLE_ID).normalize().unwrap();

    assert_eq!(event.event_name(), EventName::DatabaseRowsAdded);
    assert_eq!(event.entity_type(), EventEntityType::Database);
    assert_eq!(
        event.entity_id(),
        Some(Uuid::parse_str(DATABASE_ID).unwrap())
    );
    assert_eq!(event.message_id(), None);
    let stored = serde_json::to_value(&event).unwrap();
    assert_eq!(
        stored["database_rows"],
        json!({
            "table_id": TABLE_ID,
            "webhook_id": WEBHOOK_ID,
            "row_ids": [ENTITY_ID, OTHER_ID],
        })
    );
    assert_eq!(
        serde_json::from_value::<EventReference>(stored).unwrap(),
        event
    );
}

#[test]
fn other_database_events_never_trigger() {
    let event = IncomingEvent {
        event_id: macro_uuid::generate_uuid_v7(),
        schema_version: 1,
        routine_id: None,
        agent_correlation_id: None,
        payload: EventPayload::Database(
            serde_json::from_value(json!({
                "event_type": "database.tables_changed",
                "metadata": { "database_id": DATABASE_ID, "tables": [] },
            }))
            .unwrap(),
        ),
    };

    assert_eq!(event.normalize(), Err(EventRejection::UnsupportedEvent));
}

#[test]
fn a_stored_rows_event_needs_its_rows_and_only_it_has_them() {
    let event = serde_json::to_value(rows_added(TABLE_ID).normalize().unwrap()).unwrap();
    let mut without_rows = event.clone();
    without_rows
        .as_object_mut()
        .unwrap()
        .remove("database_rows");
    let mut document = event.clone();
    document["event_name"] = json!("document.created");

    assert!(serde_json::from_value::<EventReference>(without_rows).is_err());
    assert!(serde_json::from_value::<EventReference>(document).is_err());
}

#[test]
fn a_rows_filter_names_its_databases_and_stands_alone() {
    let parse = |filter: serde_json::Value| serde_json::from_value::<EventFilter>(filter);

    assert!(parse(json!({ "events": ["database.rows_added"], "ids": [DATABASE_ID] })).is_ok());
    assert!(
        parse(json!({
            "events": ["database.rows_added"],
            "ids": [DATABASE_ID],
            "tables": [TABLE_ID],
        }))
        .is_ok()
    );
    // Every database the owner can see is too wide for outside senders.
    assert!(parse(json!({ "events": ["database.rows_added"] })).is_err());
    assert!(parse(json!({ "events": ["database.rows_added"], "ids": [] })).is_err());
    assert!(
        parse(json!({
            "events": ["database.rows_added", "document.created"],
            "ids": [DATABASE_ID],
        }))
        .is_err()
    );
    // Only rows filters take tables.
    assert!(
        parse(json!({
            "events": ["document.created"],
            "ids": [DATABASE_ID],
            "tables": [TABLE_ID],
        }))
        .is_err()
    );
    assert!(
        parse(json!({
            "events": ["database.rows_added"],
            "ids": [DATABASE_ID],
            "tables": [],
        }))
        .is_err()
    );
}

#[test]
fn a_rows_filter_matches_its_databases_and_tables() {
    let parse = |filter: serde_json::Value| serde_json::from_value::<EventFilter>(filter).unwrap();
    let any_table = parse(json!({ "events": ["database.rows_added"], "ids": [DATABASE_ID] }));
    let one_table = parse(json!({
        "events": ["database.rows_added"],
        "ids": [DATABASE_ID],
        "tables": [TABLE_ID],
    }));
    let other_database = parse(json!({ "events": ["database.rows_added"], "ids": [OTHER_ID] }));
    let in_table = rows_added(TABLE_ID).normalize().unwrap();
    let in_other_table = rows_added(OTHER_TABLE_ID).normalize().unwrap();

    assert!(any_table.accepts(&in_table));
    assert!(any_table.accepts(&in_other_table));
    assert!(one_table.accepts(&in_table));
    assert!(!one_table.accepts(&in_other_table));
    assert!(!other_database.accepts(&in_table));
}

fn rows(table: Uuid, count: u128, more_rows: u64) -> DatabaseRows {
    DatabaseRows {
        table_id: table,
        webhook_id: Some(Uuid::from_u128(1)),
        row_ids: (0..count).map(Uuid::from_u128).collect(),
        more_rows,
        pipeline_id: None,
        stage_changes: Vec::new(),
    }
}

#[test]
fn folding_rows_lists_up_to_the_cap_and_counts_the_rest() {
    let table = Uuid::from_u128(7);
    let mut run = rows(table, 60, 0);

    assert!(run.absorb(&rows(table, 60, 5)));

    assert_eq!(MAX_ROW_IDS_PER_RUN, 100);
    assert_eq!(run.row_ids.len(), 100);
    assert_eq!(run.more_rows, 25);
    assert_eq!(run.row_count(), 125);
}

#[test]
fn rows_of_another_table_do_not_fold() {
    let mut run = rows(Uuid::from_u128(7), 3, 0);

    assert!(!run.absorb(&rows(Uuid::from_u128(8), 3, 0)));
    assert_eq!(run.row_count(), 3);
}

#[test]
fn a_folded_count_is_stored_only_when_set() {
    let mut event = serde_json::to_value(rows_added(TABLE_ID).normalize().unwrap()).unwrap();
    assert!(event["database_rows"].get("more_rows").is_none());

    event["database_rows"]["more_rows"] = json!(4);
    let event: EventReference = serde_json::from_value(event).unwrap();
    let EventSource::DatabaseRows { rows, .. } = event.source() else {
        panic!("not a rows event");
    };
    assert_eq!(rows.row_count(), 6);
}

fn utc(time: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(time)
        .unwrap()
        .with_timezone(&Utc)
}

/// Each firing from `after` until `until`, by asking for the next one after
/// the last, as the scheduler does. Checks that UTC times strictly increase
/// and no local time fires twice.
fn firings(schedule: &str, timezone: Tz, after: &str, until: &str) -> Vec<String> {
    let trigger: ActionTrigger = serde_json::from_value(
        json!({"type": "cron", "schedule": schedule, "timezone": timezone.name()}),
    )
    .unwrap();
    let until = utc(until);
    let times: Vec<DateTime<Utc>> =
        std::iter::successors(trigger.next_run_after(utc(after)), |last| {
            trigger.next_run_after(*last)
        })
        .take_while(|time| *time <= until)
        .collect();
    assert!(times.windows(2).all(|pair| pair[0] < pair[1]), "{times:?}");
    let mut local: Vec<_> = times
        .iter()
        .map(|time| time.with_timezone(&timezone).naive_local())
        .collect();
    local.sort_unstable();
    local.dedup();
    assert_eq!(
        local.len(),
        times.len(),
        "a local time fired twice: {times:?}"
    );
    times
        .iter()
        .map(|time| time.format("%H:%M").to_string())
        .collect()
}

// Clocks go back on 7 November 2027: 01:00-01:59 runs twice, first in summer
// time, then in winter time (Denver 07:00Z-07:59Z then 08:00Z-08:59Z; New
// York 05:00Z-05:59Z then 06:00Z-06:59Z). Only the first pass fires.

#[test]
fn every_fifteen_minutes_fires_the_repeated_hour_once() {
    let denver = chrono_tz::America::Denver;
    // Before the hour, in its first pass, and in its second pass.
    for (after, expected) in [
        (
            "2027-11-07T06:50:00Z",
            &[
                "07:00", "07:15", "07:30", "07:45", "09:00", "09:15", "09:30",
            ][..],
        ),
        (
            "2027-11-07T07:05:00Z",
            &["07:15", "07:30", "07:45", "09:00", "09:15", "09:30"][..],
        ),
        ("2027-11-07T07:45:00Z", &["09:00", "09:15", "09:30"][..]),
        ("2027-11-07T08:05:00Z", &["09:00", "09:15", "09:30"][..]),
    ] {
        assert_eq!(
            firings("0 */15 * * * *", denver, after, "2027-11-07T09:30:00Z"),
            expected,
            "after {after}"
        );
    }
    assert_eq!(
        firings(
            "0 */15 * * * *",
            chrono_tz::America::New_York,
            "2027-11-07T04:50:00Z",
            "2027-11-07T07:15:00Z"
        ),
        ["05:00", "05:15", "05:30", "05:45", "07:00", "07:15"]
    );
}

#[test]
fn hourly_fires_the_repeated_hour_once() {
    let denver = chrono_tz::America::Denver;
    for (after, expected) in [
        ("2027-11-07T06:30:00Z", &["07:00", "09:00", "10:00"][..]),
        ("2027-11-07T07:30:00Z", &["09:00", "10:00"][..]),
        ("2027-11-07T08:30:00Z", &["09:00", "10:00"][..]),
    ] {
        assert_eq!(
            firings("0 0 * * * *", denver, after, "2027-11-07T10:00:00Z"),
            expected,
            "after {after}"
        );
    }
}

#[test]
fn a_daily_time_in_the_repeated_hour_fires_once() {
    for (timezone, expected) in [
        (chrono_tz::America::Denver, ["07:30", "07:30", "08:30"]),
        (chrono_tz::America::New_York, ["05:30", "05:30", "06:30"]),
    ] {
        assert_eq!(
            firings(
                "0 30 1 * * *",
                timezone,
                "2027-11-06T00:00:00Z",
                "2027-11-08T23:00:00Z"
            ),
            expected,
            "{timezone}"
        );
    }
}

#[test]
fn the_skipped_hour_is_skipped_when_clocks_go_forward() {
    // 14 March 2027: 02:00 MST is 03:00 MDT, so 02:00-02:59 never happens.
    assert_eq!(
        firings(
            "0 0 * * * *",
            chrono_tz::America::Denver,
            "2027-03-14T08:30:00Z",
            "2027-03-14T10:00:00Z"
        ),
        ["09:00", "10:00"]
    );
}

const ADDED_ROW: &str = "01900000-0000-7000-8000-0000000000e1";
const CHANGED_ROW: &str = "01900000-0000-7000-8000-0000000000e2";
const REMOVED_ROW: &str = "01900000-0000-7000-8000-0000000000e3";
const CODE_MODE_CALL: &str = "01900000-0000-7000-8000-0000000000e4";

/// One write to `tables` of the database, attributed as `attribution`.
fn tables_changed(attribution: Value, tables: Value) -> IncomingEvent {
    let mut metadata = json!({ "database_id": DATABASE_ID, "tables": tables });
    if !attribution.is_null() {
        metadata["attribution"] = attribution;
    }
    IncomingEvent {
        event_id: Uuid::parse_str(EVENT_ID).unwrap(),
        schema_version: 1,
        routine_id: None,
        agent_correlation_id: None,
        payload: EventPayload::Database(
            serde_json::from_value(json!({
                "event_type": "database.tables_changed",
                "metadata": metadata,
            }))
            .unwrap(),
        ),
    }
}

fn by_person() -> Value {
    json!({ "actor": HUMAN })
}

/// A write to the table that added, changed and removed a row.
fn every_kind_of_row() -> Value {
    json!([{
        "table_id": TABLE_ID,
        "version": 5,
        "rows": [
            { "row_id": ADDED_ROW, "kind": "added" },
            { "row_id": CHANGED_ROW, "kind": "changed" },
            { "row_id": REMOVED_ROW, "kind": "removed" },
        ],
    }])
}

fn row_ids(reference: &EventReference) -> Vec<Uuid> {
    match reference.source() {
        EventSource::DatabaseRows { rows, .. } => rows.row_ids.clone(),
        other => panic!("not a rows event: {other:?}"),
    }
}

#[test]
fn a_write_becomes_a_row_added_and_a_row_changed_event_with_their_ids() {
    let references = tables_changed(by_person(), every_kind_of_row())
        .references()
        .unwrap();

    assert_eq!(references.len(), 2);
    assert_eq!(references[0].event_name(), EventName::DatabaseRowAdded);
    assert_eq!(
        row_ids(&references[0]),
        vec![Uuid::parse_str(ADDED_ROW).unwrap()]
    );
    assert_eq!(references[1].event_name(), EventName::DatabaseRowChanged);
    assert_eq!(
        row_ids(&references[1]),
        vec![Uuid::parse_str(CHANGED_ROW).unwrap()]
    );
    for reference in &references {
        assert_eq!(reference.entity_type(), EventEntityType::Database);
        assert_eq!(
            reference.entity_id(),
            Some(Uuid::parse_str(DATABASE_ID).unwrap())
        );
        let EventSource::DatabaseRows { rows, .. } = reference.source() else {
            panic!("not a rows event");
        };
        assert_eq!(rows.table_id, Uuid::parse_str(TABLE_ID).unwrap());
        assert_eq!(rows.webhook_id, None);
        // Stored without a webhook, and read back the same.
        let stored = serde_json::to_value(reference).unwrap();
        assert!(stored["database_rows"].get("webhook_id").is_none());
        assert_eq!(
            serde_json::from_value::<EventReference>(stored).unwrap(),
            *reference
        );
    }
}

#[test]
fn each_reference_of_a_write_has_its_own_stable_id_published_at_the_same_time() {
    let event = tables_changed(
        by_person(),
        json!([
            { "table_id": TABLE_ID, "version": 5, "rows": [
                { "row_id": ADDED_ROW, "kind": "added" },
                { "row_id": CHANGED_ROW, "kind": "changed" },
            ] },
            { "table_id": OTHER_TABLE_ID, "version": 2, "rows": [
                { "row_id": ADDED_ROW, "kind": "added" },
            ] },
        ]),
    );
    let first = event.references().unwrap();
    let again = event.references().unwrap();
    let original = EventId::try_from(Uuid::parse_str(EVENT_ID).unwrap()).unwrap();

    assert_eq!(first.len(), 3);
    assert_eq!(first, again);
    let mut ids: Vec<Uuid> = first
        .iter()
        .map(|reference| reference.event_id().as_uuid())
        .collect();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), 3);
    for reference in &first {
        assert_ne!(reference.event_id(), original);
        assert_eq!(reference.published_at(), original.published_at());
        // Still a UUIDv7 that any replica accepts.
        assert!(EventId::try_from(reference.event_id().as_uuid()).is_ok());
    }
}

#[test]
fn a_write_naming_no_rows_starts_nothing() {
    let no_rows = json!([{ "table_id": TABLE_ID, "version": 5 }]);
    let only_removed = json!([{
        "table_id": TABLE_ID,
        "version": 5,
        "rows": [{ "row_id": REMOVED_ROW, "kind": "removed" }],
    }]);

    assert_eq!(
        tables_changed(by_person(), no_rows).references(),
        Ok(vec![])
    );
    assert_eq!(
        tables_changed(by_person(), only_removed).references(),
        Ok(vec![])
    );
}

#[test]
fn a_person_or_their_worker_or_api_key_may_start_a_row_routine() {
    // A workspace worker's run and an API key write as their person, with
    // no agent and no code-mode call: the event names the person alone.
    for (writer, attribution) in [
        ("person", by_person()),
        ("workspace worker", json!({ "actor": HUMAN })),
        ("api key", json!({ "actor": HUMAN })),
    ] {
        assert_eq!(
            tables_changed(attribution, every_kind_of_row())
                .references()
                .map(|references| references.len()),
            Ok(2),
            "{writer}"
        );
    }
}

#[test]
fn an_agents_write_never_starts_a_row_routine() {
    // The agent's own tools write as its bot, for its person.
    let by_agent_tool = tables_changed(
        json!({ "actor": BOT, "on_behalf_of": HUMAN }),
        every_kind_of_row(),
    );
    // The agent's SDK code writes as its person, inside a code-mode call.
    let mut by_agent_code = tables_changed(by_person(), every_kind_of_row());
    by_agent_code.agent_correlation_id = Some(Uuid::parse_str(CODE_MODE_CALL).unwrap());
    // A workspace worker an agent ran (the RunWorker tool, or its SDK code)
    // writes as that agent acting for the person
    // (`workspace_workers::RunProgram::agent`).
    let by_agents_worker_run = tables_changed(
        json!({ "actor": BOT, "on_behalf_of": HUMAN }),
        every_kind_of_row(),
    );
    let by_bot_alone = tables_changed(json!({ "actor": BOT }), every_kind_of_row());
    let unattributed = tables_changed(Value::Null, every_kind_of_row());

    for event in [
        by_agent_tool,
        by_agent_code,
        by_agents_worker_run,
        by_bot_alone,
        unattributed,
    ] {
        assert_eq!(event.references(), Err(EventRejection::UnsafeAttribution));
    }
}

#[test]
fn a_routines_write_never_starts_a_row_routine() {
    let mut event = tables_changed(by_person(), every_kind_of_row());
    event.routine_id = Some(Uuid::parse_str(OTHER_ID).unwrap());

    assert_eq!(event.references(), Err(EventRejection::RoutineWrite));
}

#[test]
fn other_events_are_their_one_reference() {
    let delivery = rows_added(TABLE_ID);

    assert_eq!(
        delivery.references(),
        Ok(vec![delivery.normalize().unwrap()])
    );
}

#[test]
fn a_row_added_or_changed_filter_names_its_databases_and_may_narrow_by_table() {
    let parse = |filter: Value| serde_json::from_value::<EventFilter>(filter);
    for name in ["database.row_added", "database.row_changed"] {
        assert!(parse(json!({ "events": [name], "ids": [DATABASE_ID] })).is_ok());
        assert!(
            parse(json!({ "events": [name], "ids": [DATABASE_ID], "tables": [TABLE_ID] })).is_ok()
        );
        assert!(parse(json!({ "events": [name] })).is_err());
        assert!(
            parse(json!({ "events": [name, "database.rows_added"], "ids": [DATABASE_ID] }))
                .is_err()
        );
    }

    let references = tables_changed(by_person(), every_kind_of_row())
        .references()
        .unwrap();
    let added_here = parse(json!({
        "events": ["database.row_added"],
        "ids": [DATABASE_ID],
        "tables": [TABLE_ID],
    }))
    .unwrap();
    let added_elsewhere = parse(json!({
        "events": ["database.row_added"],
        "ids": [DATABASE_ID],
        "tables": [OTHER_TABLE_ID],
    }))
    .unwrap();
    let changed_in_other_database = parse(json!({
        "events": ["database.row_changed"],
        "ids": [OTHER_ID],
    }))
    .unwrap();
    let changed_anywhere = parse(json!({
        "events": ["database.row_changed"],
        "ids": [DATABASE_ID],
    }))
    .unwrap();

    assert!(added_here.accepts(&references[0]));
    assert!(!added_here.accepts(&references[1]));
    assert!(!added_elsewhere.accepts(&references[0]));
    assert!(changed_anywhere.accepts(&references[1]));
    assert!(!changed_anywhere.accepts(&references[0]));
    assert!(!changed_in_other_database.accepts(&references[1]));
}

#[test]
fn a_stored_row_event_needs_rows_and_a_webhook_only_for_rows_added() {
    let reference = tables_changed(by_person(), every_kind_of_row())
        .references()
        .unwrap()
        .remove(0);
    let stored = serde_json::to_value(&reference).unwrap();
    let mut with_webhook = stored.clone();
    with_webhook["database_rows"]["webhook_id"] = json!(WEBHOOK_ID);
    let mut delivery_without_webhook = stored.clone();
    delivery_without_webhook["event_name"] = json!("database.rows_added");

    assert!(serde_json::from_value::<EventReference>(with_webhook).is_err());
    assert!(serde_json::from_value::<EventReference>(delivery_without_webhook).is_err());
}

#[test]
fn a_filter_cannot_name_the_date_column_event() {
    assert!(
        serde_json::from_value::<EventFilter>(json!({
            "events": ["database.row_due"],
            "ids": [DATABASE_ID],
        }))
        .is_err()
    );
}

#[test]
fn a_date_column_trigger_stands_alone_and_is_due_at_once() {
    let trigger: ActionTrigger = serde_json::from_value(json!({
        "type": "date_column",
        "database_id": DATABASE_ID,
        "table_id": TABLE_ID,
        "column": OTHER_TABLE_ID,
    }))
    .unwrap();
    let now = Utc::now();

    assert_eq!(
        trigger.date_column().map(|watched| watched.table_id),
        Some(Uuid::parse_str(TABLE_ID).unwrap())
    );
    assert!(trigger.has_schedule());
    assert_eq!(trigger.first_run_at(now, |_| false), Some(now));
    assert_eq!(trigger.next_run_after(now), None);
    // It never joins other triggers.
    assert!(
        serde_json::from_value::<ActionTrigger>(json!({
            "type": "multiple",
            "triggers": [{
                "type": "date_column",
                "database_id": DATABASE_ID,
                "table_id": TABLE_ID,
                "column": OTHER_TABLE_ID,
            }],
        }))
        .is_err()
    );
}

const PIPELINE_ID: &str = "01900000-0000-7000-8000-0000000000f1";

fn entry(row: &str, kind: ChangedRowKind, stage: Option<(&str, &str)>) -> PipelineRowChange {
    PipelineRowChange {
        row_id: Uuid::parse_str(row).unwrap(),
        kind,
        stage: stage.map(|(from, to)| (Some(from.to_owned()), Some(to.to_owned()))),
    }
}

fn pipeline_write(rows: Vec<PipelineRowChange>) -> Vec<EventReference> {
    pipeline_references(
        EventId::try_from(Uuid::parse_str(EVENT_ID).unwrap()).unwrap(),
        Uuid::parse_str(DATABASE_ID).unwrap(),
        &[PipelineTableChange {
            pipeline_id: Uuid::parse_str(PIPELINE_ID).unwrap(),
            table_id: Uuid::parse_str(TABLE_ID).unwrap(),
            rows,
            more_rows: 0,
        }],
    )
}

#[test]
fn a_pipeline_write_becomes_an_entry_added_and_a_stage_changed_event() {
    let references = pipeline_write(vec![
        entry(ADDED_ROW, ChangedRowKind::Added, None),
        entry(
            CHANGED_ROW,
            ChangedRowKind::Changed,
            Some(("Application", "Funded")),
        ),
    ]);

    assert_eq!(references.len(), 2);
    assert_eq!(references[0].event_name(), EventName::PipelineEntryAdded);
    assert_eq!(row_ids(&references[0]), vec![Uuid::parse_str(ADDED_ROW).unwrap()]);
    assert_eq!(references[1].event_name(), EventName::PipelineStageChanged);
    let EventSource::DatabaseRows { database_id, rows } = references[1].source() else {
        panic!("not a rows event");
    };
    assert_eq!(*database_id, Uuid::parse_str(DATABASE_ID).unwrap());
    assert_eq!(
        rows.stage_changes,
        vec![StageChange {
            row_id: Uuid::parse_str(CHANGED_ROW).unwrap(),
            from: Some("Application".to_owned()),
            to: Some("Funded".to_owned()),
        }]
    );
    for reference in &references {
        assert_eq!(reference.entity_type(), EventEntityType::Pipeline);
        assert_eq!(
            reference.entity_id(),
            Some(Uuid::parse_str(PIPELINE_ID).unwrap())
        );
        // Stored with its pipeline, and read back the same.
        let stored = serde_json::to_value(reference).unwrap();
        assert_eq!(stored["database_rows"]["pipeline_id"], json!(PIPELINE_ID));
        assert_eq!(
            serde_json::from_value::<EventReference>(stored).unwrap(),
            *reference
        );
    }
    assert_ne!(references[0].event_id(), references[1].event_id());
}

#[test]
fn an_entry_change_that_leaves_the_stage_alone_is_no_stage_change() {
    // Changed without touching Stage, and a Stage written back to itself.
    let references = pipeline_write(vec![
        entry(CHANGED_ROW, ChangedRowKind::Changed, None),
        entry(REMOVED_ROW, ChangedRowKind::Changed, Some(("Funded", "Funded"))),
    ]);

    assert!(references.is_empty());
}

#[test]
fn a_stage_change_carries_an_entry_leaving_or_gaining_no_stage() {
    let references = pipeline_write(vec![PipelineRowChange {
        row_id: Uuid::parse_str(CHANGED_ROW).unwrap(),
        kind: ChangedRowKind::Changed,
        stage: Some((None, Some("Lead".to_owned()))),
    }]);

    let EventSource::DatabaseRows { rows, .. } = references[0].source() else {
        panic!("not a rows event");
    };
    assert_eq!(rows.stage_changes[0].from, None);
    assert_eq!(rows.stage_changes[0].to.as_deref(), Some("Lead"));
}

#[test]
fn a_pipeline_filter_names_its_pipelines_and_takes_no_tables() {
    let parse = |filter: Value| serde_json::from_value::<EventFilter>(filter);
    for name in ["pipeline.entry_added", "pipeline.stage_changed"] {
        assert!(parse(json!({ "events": [name], "ids": [PIPELINE_ID] })).is_ok());
        assert!(parse(json!({ "events": [name] })).is_err());
        assert!(
            parse(json!({ "events": [name], "ids": [PIPELINE_ID], "tables": [TABLE_ID] }))
                .is_err()
        );
        assert!(
            parse(json!({ "events": [name, "database.row_added"], "ids": [PIPELINE_ID] }))
                .is_err()
        );
    }

    let references = pipeline_write(vec![
        entry(ADDED_ROW, ChangedRowKind::Added, None),
        entry(CHANGED_ROW, ChangedRowKind::Changed, Some(("Lead", "Won"))),
    ]);
    let added = parse(json!({ "events": ["pipeline.entry_added"], "ids": [PIPELINE_ID] })).unwrap();
    let moved = parse(json!({ "events": ["pipeline.stage_changed"], "ids": [PIPELINE_ID] })).unwrap();
    let by_database =
        parse(json!({ "events": ["pipeline.entry_added"], "ids": [DATABASE_ID] })).unwrap();
    let database_rows =
        parse(json!({ "events": ["database.row_added"], "ids": [DATABASE_ID] })).unwrap();

    assert!(added.accepts(&references[0]));
    assert!(!added.accepts(&references[1]));
    assert!(moved.accepts(&references[1]));
    // A pipeline event is the pipeline's, not its database's.
    assert!(!by_database.accepts(&references[0]));
    assert!(!database_rows.accepts(&references[0]));
}

#[test]
fn a_stored_pipeline_event_needs_its_pipeline_and_a_row_event_none() {
    let reference = pipeline_write(vec![entry(ADDED_ROW, ChangedRowKind::Added, None)]).remove(0);
    let mut without_pipeline = serde_json::to_value(&reference).unwrap();
    without_pipeline["database_rows"]
        .as_object_mut()
        .unwrap()
        .remove("pipeline_id");
    let mut database_event = serde_json::to_value(&reference).unwrap();
    database_event["event_name"] = json!("database.row_added");
    let mut stages_on_an_addition = serde_json::to_value(&reference).unwrap();
    stages_on_an_addition["database_rows"]["stage_changes"] =
        json!([{ "row_id": ADDED_ROW, "to": "Lead" }]);

    assert!(serde_json::from_value::<EventReference>(without_pipeline).is_err());
    assert!(serde_json::from_value::<EventReference>(database_event).is_err());
    assert!(serde_json::from_value::<EventReference>(stages_on_an_addition).is_err());
}

#[test]
fn folding_stage_changes_keeps_those_of_the_rows_it_lists() {
    let first = pipeline_write(vec![entry(ADDED_ROW, ChangedRowKind::Changed, Some(("A", "B")))]);
    let later = pipeline_write(vec![entry(CHANGED_ROW, ChangedRowKind::Changed, Some(("B", "C")))]);
    let rows = |reference: &EventReference| match reference.source() {
        EventSource::DatabaseRows { rows, .. } => rows.clone(),
        other => panic!("not a rows event: {other:?}"),
    };
    let mut folded = rows(&first[0]);
    assert!(folded.absorb(&rows(&later[0])));
    assert_eq!(folded.row_ids.len(), 2);
    assert_eq!(folded.stage_changes.len(), 2);
    // Rows of a database event never fold into a pipeline's.
    let mut database = rows(&first[0]);
    database.pipeline_id = None;
    assert!(!database.absorb(&rows(&later[0])));
}

#[test]
fn only_a_persons_write_is_read_for_pipeline_entries() {
    assert!(
        tables_changed(by_person(), every_kind_of_row())
            .person_tables_changed()
            .is_some()
    );
    assert!(
        tables_changed(json!({ "actor": BOT }), every_kind_of_row())
            .person_tables_changed()
            .is_none()
    );
    let mut routine = tables_changed(by_person(), every_kind_of_row());
    routine.routine_id = Some(Uuid::parse_str(OTHER_ID).unwrap());
    assert!(routine.person_tables_changed().is_none());
    let mut agent = tables_changed(by_person(), every_kind_of_row());
    agent.agent_correlation_id = Some(Uuid::parse_str(CODE_MODE_CALL).unwrap());
    assert!(agent.person_tables_changed().is_none());
}

#[test]
fn a_storage_write_is_no_database_row_event_but_is_read_for_pipelines() {
    let mut event = tables_changed(by_person(), every_kind_of_row());
    if let EventPayload::Database(DatabaseTopicEvent::TablesChanged(data)) = &mut event.payload {
        data.storage = true;
    }

    assert_eq!(event.references(), Ok(Vec::new()));
    assert_eq!(event.touched_tables(), None);
    assert!(event.person_tables_changed().is_some());
}
