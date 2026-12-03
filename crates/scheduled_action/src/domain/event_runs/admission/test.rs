use super::super::test_support::*;
use super::*;
use crate::domain::event_trigger::{DatabaseRows, EventName};
use serde_json::json;
use std::sync::Mutex;

#[tokio::test]
async fn pages_all_candidates_and_redelivery_deduplicates_using_owner_not_actor() {
    let repo = Arc::new(Repo::default());
    repo.0.lock().unwrap().configurations = (0..5).map(|_| configuration()).collect();
    let access = Arc::new(Access::default());
    let service = EventAdmissionService::new(repo.clone(), access.clone(), 2.try_into().unwrap());
    let event = incoming();
    assert_eq!(
        service.ingest(&event).await.unwrap(),
        EventIngestionResult::Admitted { inserted: 5 }
    );
    assert_eq!(repo.0.lock().unwrap().pages.len(), 4);
    assert_eq!(
        service.ingest(&event).await.unwrap(),
        EventIngestionResult::Admitted { inserted: 0 }
    );
    assert_eq!(repo.0.lock().unwrap().pending.len(), 5);
    assert!(
        access
            .calls
            .lock()
            .unwrap()
            .iter()
            .all(|owner| owner == &user())
    );
}

#[tokio::test]
async fn partial_fanout_failure_is_not_acknowledged_and_replay_is_safe() {
    let repo = Arc::new(Repo::default());
    repo.0.lock().unwrap().configurations = vec![configuration(), configuration()];
    repo.0.lock().unwrap().fail_page = Some(2);
    let service = EventAdmissionService::new(
        repo.clone(),
        Arc::new(Access::default()),
        1.try_into().unwrap(),
    );
    let event = incoming();
    assert!(service.ingest(&event).await.is_err());
    assert_eq!(repo.0.lock().unwrap().pending.len(), 1);
    assert_eq!(
        service.ingest(&event).await.unwrap(),
        EventIngestionResult::Admitted { inserted: 1 }
    );
    assert_eq!(repo.0.lock().unwrap().pending.len(), 2);
}

#[tokio::test]
async fn coarse_candidates_are_rechecked_before_access_or_admission() {
    let repo = Arc::new(Repo::default());
    let mut configs: Vec<_> = (0..5).map(|_| configuration()).collect();
    configs[0].enabled = false;
    configs[1].activated_at = Utc::now() + chrono::Duration::days(1);
    configs[2].filters =
        serde_json::from_value(json!([{"events":["document.updated"],"ids":[]}])).unwrap();
    configs[3].owner = Owner::Team(generate_uuid_v7());
    configs[4].owner =
        Owner::from_principal_str("bot|01900000-0000-7000-8000-000000000004").unwrap();
    repo.0.lock().unwrap().configurations = configs;
    let access = Arc::new(Access::default());
    let service = EventAdmissionService::new(repo, access.clone(), 100.try_into().unwrap());
    assert_eq!(
        service.ingest(&incoming()).await.unwrap(),
        EventIngestionResult::Admitted { inserted: 0 }
    );
    assert!(access.calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn permanent_rejections_do_not_query_candidates() {
    let repo = Arc::new(Repo::default());
    let service = EventAdmissionService::new(
        repo.clone(),
        Arc::new(Access::default()),
        10.try_into().unwrap(),
    );
    let mut event = incoming();
    event.schema_version = 2;
    assert_eq!(
        service.ingest(&event).await.unwrap(),
        EventIngestionResult::Rejected(EventRejection::UnsupportedSchema)
    );
    event.schema_version = 1;
    let super::super::super::event_trigger::EventPayload::Document(ref mut payload) = event.payload
    else {
        unreachable!()
    };
    *payload = serde_json::from_value(json!({"event_type":"document.updated", "metadata": {
        "document_id":generate_uuid_v7(),"share_permission_updated":false,
        "actor":"bot|01900000-0000-7000-8000-000000000004",
        "actor_user_id":"macro|event-actor@macro.com", "owner":"macro|event-actor@macro.com"
    }}))
    .unwrap();
    assert_eq!(
        service.ingest(&event).await.unwrap(),
        EventIngestionResult::Rejected(EventRejection::UnsafeAttribution)
    );
    assert!(repo.0.lock().unwrap().pages.is_empty());
}

#[tokio::test]
async fn denied_and_mismatched_receipts_skip_but_unavailable_access_defers_intake() {
    let repo = Arc::new(Repo::default());
    repo.0.lock().unwrap().configurations.push(configuration());
    let access = Arc::new(Access::default());
    let service = EventAdmissionService::new(repo.clone(), access.clone(), 10.try_into().unwrap());
    *access.denied.lock().unwrap() = true;
    assert_eq!(
        service.ingest(&incoming()).await.unwrap(),
        EventIngestionResult::Admitted { inserted: 0 }
    );
    *access.denied.lock().unwrap() = false;
    *access.override_receipt.lock().unwrap() =
        Some(capability(user(), &incoming().normalize().unwrap()));
    assert_eq!(
        service.ingest(&incoming()).await.unwrap(),
        EventIngestionResult::Admitted { inserted: 0 }
    );
    *access.unavailable.lock().unwrap() = true;
    assert!(service.ingest(&incoming()).await.is_err());
    assert!(repo.0.lock().unwrap().pending.is_empty());
}

#[tokio::test]
async fn mentions_mail_and_calls_only_admit_their_recipient_even_when_others_have_access() {
    use crate::domain::event_trigger::{EventPayload, MessageFact};
    for name in [
        "channel.mentioned",
        "email.message_received",
        "call.started",
        "call.ended",
    ] {
        let owner = user();
        let mut subscribed = configuration();
        subscribed.filters = serde_json::from_value(json!([{"events":[name]}])).unwrap();
        let mut other = subscribed.clone();
        other.action_id = generate_uuid_v7();
        other.owner = Owner::User(MacroUserIdStr::parse_from_str("macro|other@macro.com").unwrap());
        let action_id = subscribed.action_id;
        let repo = Arc::new(Repo::default());
        repo.0.lock().unwrap().configurations = vec![subscribed, other];
        repo.0
            .lock()
            .unwrap()
            .configurations
            .sort_by_key(|c| c.action_id);
        let access = Arc::new(Access::default());
        let service =
            EventAdmissionService::new(repo.clone(), access.clone(), 10.try_into().unwrap());
        let id = generate_uuid_v7();
        let payload = match name {
            "email.message_received" => EventPayload::Email(serde_json::from_value(json!({
                "event_type":"email.message_received", "metadata": {
                    "link_id": id, "owner": owner, "message_id": id, "thread_id": id,
                    "provider_message_id": "message", "provider_thread_id": "thread",
                    "is_new_thread": true, "to_emails": [], "attachment_count": 0, "is_spam_or_trash": false
                }
            })).unwrap()),
            "call.started" => EventPayload::Call(serde_json::from_value(json!({
                "event_type":"call.started", "metadata": {
                    "call_id": id, "channel_id": null, "created_by": owner,
                    "created_at": Utc::now(), "recording_enabled": false
                }
            })).unwrap()),
            "call.ended" => EventPayload::Call(serde_json::from_value(json!({
                "event_type":"call.record_archived", "metadata": {
                    "call_id": id, "channel_id": null, "created_by": "macro|host@macro.com",
                    "started_at": Utc::now(), "ended_at": Utc::now(), "duration_ms": 1_000,
                    "participant_count": 2, "participants": ["macro|host@macro.com", owner],
                    "has_recording": false, "archive_reason": "last_participant_left"
                }
            })).unwrap()),
            _ => EventPayload::Message(MessageFact::Mentioned(
                serde_json::from_value(json!({
                    "parent": {"type":"channel", "id": id}, "message_id": id, "root_id": id,
                    "sender": "macro|sender@macro.com", "content":"", "created_at": Utc::now(),
                    "mentioned": {"entity_type":"user", "entity_id": owner}
                }))
                .unwrap(),
            )),
        };
        let event = IncomingEvent {
            event_id: generate_uuid_v7(),
            schema_version: 1,
            routine_id: None,
            agent_correlation_id: None,
            payload,
        };
        assert_eq!(
            service.ingest(&event).await.unwrap(),
            EventIngestionResult::Admitted { inserted: 1 }
        );
        assert_eq!(repo.0.lock().unwrap().pending[0].action_id, action_id);
        assert_eq!(*access.calls.lock().unwrap(), vec![owner]);
        assert_eq!(
            service.ingest(&event).await.unwrap(),
            EventIngestionResult::Admitted { inserted: 0 }
        );
    }
}

fn github_delivery(conclusion: &str, sender_type: &str) -> IncomingEvent {
    let body = json!({
        "action": "completed",
        "installation": { "id": 77 },
        "repository": { "id": 42, "full_name": "macro-inc/macro", "url": "https://api.github.com/x" },
        "sender": { "login": "octocat", "type": sender_type },
        "workflow_run": { "name": "CI", "conclusion": conclusion },
    });
    let delivery = github::domain::models::GithubWebhookReceived::from_delivery(
        Some("delivery".to_owned()),
        "workflow_run".to_owned(),
        &body,
    )
    .unwrap();
    IncomingEvent {
        event_id: generate_uuid_v7(),
        schema_version: 1,
        routine_id: None,
        agent_correlation_id: None,
        payload: crate::domain::event_trigger::EventPayload::Github(
            github::broker::GithubWebhookTopicEvent::Received(delivery),
        ),
    }
}

fn failed_ci_routine() -> EventActionConfiguration {
    EventActionConfiguration {
        filters: serde_json::from_value(json!([{
            "events": ["github"],
            "github": {
                "events": ["workflow_run"],
                "actions": ["completed"],
                "repositories": ["Macro-Inc/macro"],
            },
            "match": [
                { "path": ["workflow_run", "name"], "equals": "CI" },
                { "path": ["workflow_run", "conclusion"], "equals": "failure" },
            ],
        }]))
        .unwrap(),
        ..configuration()
    }
}

#[tokio::test]
async fn github_deliveries_run_routines_whose_selector_and_payload_match() {
    let repo = Arc::new(Repo::default());
    repo.0.lock().unwrap().configurations = vec![failed_ci_routine()];
    let service = EventAdmissionService::new(
        repo.clone(),
        Arc::new(Access::default()),
        10.try_into().unwrap(),
    );

    for (event, inserted) in [
        (github_delivery("success", "User"), 0),
        (github_delivery("failure", "Bot"), 0),
        (github_delivery("failure", "User"), 1),
    ] {
        assert_eq!(
            service.ingest(&event).await.unwrap(),
            EventIngestionResult::Admitted { inserted }
        );
    }
    let pending = &repo.0.lock().unwrap().pending;
    assert!(matches!(
        pending[0].event.source(),
        EventSource::Github(delivery) if delivery.installation_id == 77
    ));
}

#[tokio::test]
async fn github_deliveries_need_a_claim_to_the_installation() {
    let repo = Arc::new(Repo::default());
    repo.0.lock().unwrap().configurations = vec![failed_ci_routine()];
    let access = Arc::new(Access::default());
    *access.denied.lock().unwrap() = true;
    let service = EventAdmissionService::new(repo.clone(), access, 10.try_into().unwrap());

    assert_eq!(
        service
            .ingest(&github_delivery("failure", "User"))
            .await
            .unwrap(),
        EventIngestionResult::Admitted { inserted: 0 }
    );
}

#[tokio::test]
async fn subscribed_github_events_admit_once_and_keep_the_payload_for_the_agent() {
    let registration: serde_json::Value =
        serde_json::from_str(include_str!("../../../../../github/app-webhooks.json")).unwrap();
    for name in registration["default_events"].as_array().unwrap() {
        let name = name.as_str().unwrap();
        let repo = Arc::new(Repo::default());
        repo.0.lock().unwrap().configurations = vec![EventActionConfiguration {
            filters: serde_json::from_value(json!([{
                "events": ["github"],
                "github": { "events": [name], "repositories": ["example/repository"] },
                "match": [{ "path": ["ref"], "equals": "refs/heads/main" }],
            }]))
            .unwrap(),
            ..configuration()
        }];
        let access = Arc::new(Access::default());
        let service =
            EventAdmissionService::new(repo.clone(), access.clone(), 10.try_into().unwrap());
        let delivery = github::domain::models::GithubWebhookReceived::from_delivery(
            Some(format!("delivery-{name}")),
            name.to_owned(),
            &json!({
                "installation": { "id": 77 },
                "repository": { "id": 42, "full_name": "example/repository" },
                "ref": "refs/heads/main",
            }),
        )
        .unwrap();
        let event = IncomingEvent {
            event_id: generate_uuid_v7(),
            schema_version: 1,
            routine_id: None,
            agent_correlation_id: None,
            payload: crate::domain::event_trigger::EventPayload::Github(
                github::broker::GithubWebhookTopicEvent::Received(delivery),
            ),
        };

        *access.denied.lock().unwrap() = true;
        assert_eq!(
            service.ingest(&event).await.unwrap(),
            EventIngestionResult::Admitted { inserted: 0 },
            "{name} must require an installation claim",
        );
        *access.denied.lock().unwrap() = false;
        assert_eq!(
            service.ingest(&event).await.unwrap(),
            EventIngestionResult::Admitted { inserted: 1 },
            "{name} must reach its matching routine",
        );
        // Replaying the same Kafka record must not run the routine twice.
        assert_eq!(
            service.ingest(&event).await.unwrap(),
            EventIngestionResult::Admitted { inserted: 0 },
        );
        let pending = &repo.0.lock().unwrap().pending;
        assert_eq!(pending.len(), 1);
        assert!(matches!(
            pending[0].event.source(),
            EventSource::Github(delivery)
                if delivery.installation_id == 77
                    && delivery.event == name
                    && delivery.payload.as_ref().unwrap()["ref"] == "refs/heads/main"
        ));
    }
}

const LEADS_DATABASE: &str = "01900000-0000-7000-8000-0000000000d1";
const LEADS_TABLE: &str = "01900000-0000-7000-8000-0000000000d2";

fn webhook_delivery(rows: usize) -> IncomingEvent {
    let rows: Vec<Uuid> = (0..rows).map(|_| generate_uuid_v7()).collect();
    IncomingEvent {
        event_id: generate_uuid_v7(),
        schema_version: 1,
        routine_id: None,
        agent_correlation_id: None,
        payload: crate::domain::event_trigger::EventPayload::Database(
            serde_json::from_value(json!({
                "event_type": "database.rows_added",
                "metadata": {
                    "database_id": LEADS_DATABASE,
                    "table_id": LEADS_TABLE,
                    "webhook_id": generate_uuid_v7(),
                    "rows": rows,
                },
            }))
            .unwrap(),
        ),
    }
}

fn new_leads_routine() -> EventActionConfiguration {
    EventActionConfiguration {
        filters: serde_json::from_value(json!([{
            "events": ["database.rows_added"],
            "ids": [LEADS_DATABASE],
            "tables": [LEADS_TABLE],
        }]))
        .unwrap(),
        ..configuration()
    }
}

#[tokio::test]
async fn a_webhook_delivery_admits_one_run_however_many_rows_it_carried() {
    let repo = Arc::new(Repo::default());
    repo.0.lock().unwrap().configurations = vec![new_leads_routine()];
    let access = Arc::new(Access::default());
    let service = EventAdmissionService::new(repo.clone(), access.clone(), 10.try_into().unwrap());
    let delivery = webhook_delivery(100);

    assert_eq!(
        service.ingest(&delivery).await.unwrap(),
        EventIngestionResult::Admitted { inserted: 1 }
    );
    // Redelivery of the same event is deduplicated.
    assert_eq!(
        service.ingest(&delivery).await.unwrap(),
        EventIngestionResult::Admitted { inserted: 0 }
    );
    let pending = &repo.0.lock().unwrap().pending;
    assert_eq!(pending.len(), 1);
    assert!(matches!(
        pending[0].event.source(),
        EventSource::DatabaseRows { rows, .. } if rows.row_ids.len() == 100
    ));
    // Access is the routine owner's, checked on each delivery attempt.
    assert!(
        access
            .calls
            .lock()
            .unwrap()
            .iter()
            .all(|owner| owner == &user())
    );
}

#[tokio::test]
async fn a_webhook_delivery_needs_the_owner_to_see_the_database() {
    let repo = Arc::new(Repo::default());
    repo.0.lock().unwrap().configurations = vec![new_leads_routine()];
    let access = Arc::new(Access::default());
    *access.denied.lock().unwrap() = true;
    let service = EventAdmissionService::new(repo.clone(), access, 10.try_into().unwrap());

    assert_eq!(
        service.ingest(&webhook_delivery(1)).await.unwrap(),
        EventIngestionResult::Admitted { inserted: 0 }
    );
    assert!(repo.0.lock().unwrap().pending.is_empty());
}

#[tokio::test]
async fn a_database_receipt_for_another_database_does_not_admit() {
    let repo = Arc::new(Repo::default());
    repo.0.lock().unwrap().configurations = vec![new_leads_routine()];
    let access = Arc::new(Access::default());
    let mut elsewhere = webhook_delivery(1);
    let crate::domain::event_trigger::EventPayload::Database(
        databases::domain::events::DatabaseTopicEvent::RowsAdded(ref mut data),
    ) = elsewhere.payload
    else {
        unreachable!()
    };
    data.database_id = models_databases_id(generate_uuid_v7());
    *access.override_receipt.lock().unwrap() =
        Some(capability(user(), &elsewhere.normalize().unwrap()));
    let service = EventAdmissionService::new(repo.clone(), access, 10.try_into().unwrap());

    assert_eq!(
        service.ingest(&webhook_delivery(1)).await.unwrap(),
        EventIngestionResult::Admitted { inserted: 0 }
    );
}

fn models_databases_id(id: Uuid) -> databases::domain::models::DatabaseId {
    databases::domain::models::DatabaseId::from_uuid(id)
}

#[tokio::test]
async fn a_burst_folds_rows_past_the_waiting_limit_into_the_newest_run() {
    let repo = Arc::new(Repo::default());
    let routine = new_leads_routine();
    let action_id = routine.action_id;
    repo.0.lock().unwrap().configurations = vec![routine];
    let service = EventAdmissionService::new(
        repo.clone(),
        Arc::new(Access::default()),
        10.try_into().unwrap(),
    );
    let deliveries: Vec<IncomingEvent> = (0..12).map(|_| webhook_delivery(3)).collect();
    let sent_rows: Vec<Uuid> = deliveries
        .iter()
        .flat_map(|delivery| match delivery.normalize().unwrap().source() {
            EventSource::DatabaseRows { rows, .. } => rows.row_ids.clone(),
            other => panic!("not a rows event: {other:?}"),
        })
        .collect();

    let mut inserted = 0;
    for delivery in &deliveries {
        let EventIngestionResult::Admitted { inserted: count } =
            service.ingest(delivery).await.unwrap()
        else {
            panic!("a delivery was rejected");
        };
        inserted += count;
    }

    assert_eq!(MAX_WAITING_EVENT_RUNS, 10);
    assert_eq!(inserted, 10);
    let state = repo.0.lock().unwrap();
    assert_eq!(state.pending.len(), 10);
    // Nothing is dropped: every row sent is carried by some waiting run, and
    // the last run carries the two extra deliveries' rows.
    let carried: Vec<Uuid> = state
        .pending
        .iter()
        .flat_map(|run| match run.event.source() {
            EventSource::DatabaseRows { rows, .. } => rows.row_ids.clone(),
            other => panic!("not a rows event: {other:?}"),
        })
        .collect();
    assert_eq!(carried, sent_rows);
    let EventSource::DatabaseRows { rows: last, .. } = state.pending[9].event.source() else {
        panic!("not a rows event");
    };
    assert_eq!(last.row_ids, sent_rows[27..]);
    assert_eq!(last.more_rows, 0);
    assert_eq!(state.history.len(), 2);
    assert!(state.history.iter().all(|record| {
        record.action_id == action_id
            && record.result["error"] == "Added to a waiting run: 10 runs were already waiting."
    }));
    assert_eq!(state.finished.len(), 2);
    assert!(state.finished.iter().all(|(_, outcome)| *outcome
        == EventRunOutcome::Cancelled {
            reason: CancellationReason::Coalesced
        }));
}

#[tokio::test]
async fn once_runs_drain_new_deliveries_are_admitted_again() {
    let repo = Arc::new(Repo::default());
    repo.0.lock().unwrap().configurations = vec![new_leads_routine()];
    let service = EventAdmissionService::new(
        repo.clone(),
        Arc::new(Access::default()),
        10.try_into().unwrap(),
    );
    for _ in 0..11 {
        service.ingest(&webhook_delivery(1)).await.unwrap();
    }
    repo.0.lock().unwrap().pending.clear();

    assert_eq!(
        service.ingest(&webhook_delivery(1)).await.unwrap(),
        EventIngestionResult::Admitted { inserted: 1 }
    );
}

#[tokio::test]
async fn a_redelivered_folded_event_is_not_folded_twice() {
    let repo = Arc::new(Repo::default());
    repo.0.lock().unwrap().configurations = vec![new_leads_routine()];
    let service = EventAdmissionService::new(
        repo.clone(),
        Arc::new(Access::default()),
        10.try_into().unwrap(),
    );
    for _ in 0..10 {
        service.ingest(&webhook_delivery(1)).await.unwrap();
    }
    let folded = webhook_delivery(2);

    service.ingest(&folded).await.unwrap();
    service.ingest(&folded).await.unwrap();

    let state = repo.0.lock().unwrap();
    assert_eq!(state.history.len(), 1);
    let EventSource::DatabaseRows { rows, .. } = state.pending[9].event.source() else {
        panic!("not a rows event");
    };
    assert_eq!(rows.row_count(), 3);
}

#[tokio::test]
async fn other_events_past_the_waiting_limit_are_skipped_and_recorded() {
    let repo = Arc::new(Repo::default());
    repo.0.lock().unwrap().configurations = vec![configuration()];
    let service = EventAdmissionService::new(
        repo.clone(),
        Arc::new(Access::default()),
        10.try_into().unwrap(),
    );

    for _ in 0..11 {
        let mut event = incoming();
        event.event_id = generate_uuid_v7();
        service.ingest(&event).await.unwrap();
    }

    let state = repo.0.lock().unwrap();
    assert_eq!(state.pending.len(), 10);
    assert_eq!(state.history.len(), 1);
    assert_eq!(
        state.history[0].result["error"],
        "Skipped: 10 runs were already waiting."
    );
    assert_eq!(
        state.finished,
        vec![(
            state.finished[0].0,
            EventRunOutcome::Cancelled {
                reason: CancellationReason::Backlogged
            }
        )]
    );
}

/// A person's write to the leads table: `added` new rows and `changed`
/// rows written, each with a fresh id.
fn person_writes(added: usize, changed: usize) -> IncomingEvent {
    let mut rows = Vec::new();
    for _ in 0..added {
        rows.push(json!({ "row_id": generate_uuid_v7(), "kind": "added" }));
    }
    for _ in 0..changed {
        rows.push(json!({ "row_id": generate_uuid_v7(), "kind": "changed" }));
    }
    IncomingEvent {
        event_id: generate_uuid_v7(),
        schema_version: 1,
        routine_id: None,
        agent_correlation_id: None,
        payload: crate::domain::event_trigger::EventPayload::Database(
            serde_json::from_value(json!({
                "event_type": "database.tables_changed",
                "metadata": {
                    "database_id": LEADS_DATABASE,
                    "attribution": { "actor": "macro|lead-desk@example.com" },
                    "tables": [{ "table_id": LEADS_TABLE, "version": 7, "rows": rows }],
                },
            }))
            .unwrap(),
        ),
    }
}

/// A person's write to the leads table through a storage consumer, as a
/// pipeline's entry writes arrive (`storage`).
fn storage_writes(added: usize, changed: usize) -> IncomingEvent {
    let mut write = person_writes(added, changed);
    if let crate::domain::event_trigger::EventPayload::Database(
        databases::domain::events::DatabaseTopicEvent::TablesChanged(data),
    ) = &mut write.payload
    {
        data.storage = true;
    }
    write
}

fn leads_routine(events: &[&str]) -> EventActionConfiguration {
    let filters: Vec<_> = events
        .iter()
        .map(|name| json!({ "events": [name], "ids": [LEADS_DATABASE], "tables": [LEADS_TABLE] }))
        .collect();
    EventActionConfiguration {
        filters: serde_json::from_value(json!(filters)).unwrap(),
        ..configuration()
    }
}

#[tokio::test]
async fn one_write_admits_a_run_per_row_event_it_carries() {
    let repo = Arc::new(Repo::default());
    repo.0.lock().unwrap().configurations = vec![leads_routine(&[
        "database.row_added",
        "database.row_changed",
    ])];
    let service = EventAdmissionService::new(
        repo.clone(),
        Arc::new(Access::default()),
        10.try_into().unwrap(),
    );
    let write = person_writes(2, 1);

    assert_eq!(
        service.ingest(&write).await.unwrap(),
        EventIngestionResult::Admitted { inserted: 2 }
    );
    // Each reference keeps its own derived id, so redelivery admits nothing.
    assert_eq!(
        service.ingest(&write).await.unwrap(),
        EventIngestionResult::Admitted { inserted: 0 }
    );
    let state = repo.0.lock().unwrap();
    let mut admitted: Vec<(EventName, usize)> = state
        .pending
        .iter()
        .map(|run| match run.event.source() {
            EventSource::DatabaseRows { rows, .. } => (run.event.event_name(), rows.row_ids.len()),
            other => panic!("not a rows event: {other:?}"),
        })
        .collect();
    admitted.sort();
    assert_eq!(
        admitted,
        vec![
            (EventName::DatabaseRowAdded, 2),
            (EventName::DatabaseRowChanged, 1),
        ]
    );
    assert_ne!(
        state.pending[0].event.event_id(),
        state.pending[1].event.event_id()
    );
}

#[tokio::test]
async fn a_row_added_routine_ignores_changed_rows() {
    let repo = Arc::new(Repo::default());
    repo.0.lock().unwrap().configurations = vec![leads_routine(&["database.row_added"])];
    let service = EventAdmissionService::new(
        repo.clone(),
        Arc::new(Access::default()),
        10.try_into().unwrap(),
    );

    assert_eq!(
        service.ingest(&person_writes(0, 3)).await.unwrap(),
        EventIngestionResult::Admitted { inserted: 0 }
    );
    assert!(repo.0.lock().unwrap().pending.is_empty());
}

#[tokio::test]
async fn added_rows_past_the_waiting_limit_fold_only_into_added_rows() {
    let repo = Arc::new(Repo::default());
    repo.0.lock().unwrap().configurations = vec![leads_routine(&[
        "database.row_added",
        "database.row_changed",
    ])];
    let service = EventAdmissionService::new(
        repo.clone(),
        Arc::new(Access::default()),
        10.try_into().unwrap(),
    );
    // Nine runs about changed rows and one about added rows wait.
    for _ in 0..9 {
        service.ingest(&person_writes(0, 1)).await.unwrap();
    }
    service.ingest(&person_writes(1, 0)).await.unwrap();

    let late = person_writes(1, 1);
    service.ingest(&late).await.unwrap();

    let state = repo.0.lock().unwrap();
    assert_eq!(state.pending.len(), 10);
    let added: Vec<&DatabaseRows> = state
        .pending
        .iter()
        .filter(|run| run.event.event_name() == EventName::DatabaseRowAdded)
        .map(|run| match run.event.source() {
            EventSource::DatabaseRows { rows, .. } => rows,
            other => panic!("not a rows event: {other:?}"),
        })
        .collect();
    assert_eq!(added.len(), 1);
    assert_eq!(added[0].row_ids.len(), 2);
    let changed_rows: usize = state
        .pending
        .iter()
        .filter(|run| run.event.event_name() == EventName::DatabaseRowChanged)
        .map(|run| match run.event.source() {
            EventSource::DatabaseRows { rows, .. } => rows.row_ids.len(),
            other => panic!("not a rows event: {other:?}"),
        })
        .sum();
    assert_eq!(changed_rows, 10);
}

#[tokio::test]
async fn any_write_to_a_table_wakes_the_routines_watching_its_dates() {
    let repo = Arc::new(Repo::default());
    let service = EventAdmissionService::new(
        repo.clone(),
        Arc::new(Access::default()),
        10.try_into().unwrap(),
    );
    // Even a routine's own write wakes them: their check finds nothing new.
    let mut routine_write = person_writes(1, 0);
    routine_write.routine_id = Some(generate_uuid_v7());

    service.ingest(&person_writes(0, 1)).await.unwrap();
    service.ingest(&routine_write).await.unwrap();
    service.ingest(&webhook_delivery(1)).await.unwrap();

    let table = Uuid::parse_str(LEADS_TABLE).unwrap();
    assert_eq!(repo.0.lock().unwrap().woken, vec![table, table]);
}

const LOANS_PIPELINE: &str = "01900000-0000-7000-8000-0000000000f1";

/// The leads database backs the loans pipeline: each changed row moved
/// from Application to Funded, or, with `stage_touched` false, was edited
/// without its Stage.
struct LoansPipeline {
    stage_touched: bool,
    reads: Mutex<usize>,
}

impl PipelineChanges for LoansPipeline {
    async fn pipeline_changes(
        &self,
        write: &databases::domain::events::DatabaseTablesChangedMetadata,
    ) -> Result<Vec<crate::domain::event_trigger::PipelineTableChange>, Report> {
        *self.reads.lock().unwrap() += 1;
        let table = &write.tables[0];
        Ok(vec![crate::domain::event_trigger::PipelineTableChange {
            pipeline_id: Uuid::parse_str(LOANS_PIPELINE).unwrap(),
            table_id: table.table_id.into_uuid(),
            rows: table
                .rows
                .iter()
                .map(|row| crate::domain::event_trigger::PipelineRowChange {
                    row_id: row.row_id.into_uuid(),
                    kind: row.kind,
                    stage: self
                        .stage_touched
                        .then(|| (Some("Application".to_owned()), Some("Funded".to_owned()))),
                })
                .collect(),
            more_rows: 0,
        }])
    }
}

fn loans_routine(event: &str) -> EventActionConfiguration {
    EventActionConfiguration {
        filters: serde_json::from_value(json!([{ "events": [event], "ids": [LOANS_PIPELINE] }]))
            .unwrap(),
        ..configuration()
    }
}

fn loans_service(
    repo: &Arc<Repo>,
    stage_touched: bool,
) -> EventAdmissionService<Repo, Access, LoansPipeline> {
    EventAdmissionService::new(
        repo.clone(),
        Arc::new(Access::default()),
        10.try_into().unwrap(),
    )
    .with_pipelines(Arc::new(LoansPipeline {
        stage_touched,
        reads: Mutex::new(0),
    }))
}

#[tokio::test]
async fn a_persons_write_to_a_pipeline_admits_its_entry_and_stage_routines() {
    let repo = Arc::new(Repo::default());
    repo.0.lock().unwrap().configurations = vec![
        loans_routine("pipeline.entry_added"),
        loans_routine("pipeline.stage_changed"),
    ];
    let service = loans_service(&repo, true);

    assert_eq!(
        service.ingest(&storage_writes(1, 2)).await.unwrap(),
        EventIngestionResult::Admitted { inserted: 2 }
    );
    let state = repo.0.lock().unwrap();
    let mut admitted: Vec<(EventName, usize, usize)> = state
        .pending
        .iter()
        .map(|run| match run.event.source() {
            EventSource::DatabaseRows { rows, .. } => {
                assert_eq!(
                    rows.pipeline_id,
                    Some(Uuid::parse_str(LOANS_PIPELINE).unwrap())
                );
                (
                    run.event.event_name(),
                    rows.row_ids.len(),
                    rows.stage_changes.len(),
                )
            }
            other => panic!("not a rows event: {other:?}"),
        })
        .collect();
    admitted.sort();
    assert_eq!(
        admitted,
        vec![
            (EventName::PipelineEntryAdded, 1, 0),
            (EventName::PipelineStageChanged, 2, 2),
        ]
    );
    for run in &state.pending {
        assert_eq!(run.event.entity_type(), EventEntityType::Pipeline);
        assert_eq!(
            run.event.entity_id(),
            Some(Uuid::parse_str(LOANS_PIPELINE).unwrap())
        );
    }
}

#[tokio::test]
async fn an_entry_edit_that_leaves_the_stage_alone_starts_no_stage_routine() {
    let repo = Arc::new(Repo::default());
    repo.0.lock().unwrap().configurations = vec![loans_routine("pipeline.stage_changed")];
    let service = loans_service(&repo, false);

    assert_eq!(
        service.ingest(&storage_writes(0, 3)).await.unwrap(),
        EventIngestionResult::Admitted { inserted: 0 }
    );
    assert!(repo.0.lock().unwrap().pending.is_empty());
}

#[tokio::test]
async fn an_agents_or_routines_pipeline_write_is_not_read_as_entries() {
    let repo = Arc::new(Repo::default());
    repo.0.lock().unwrap().configurations = vec![loans_routine("pipeline.entry_added")];
    let service = loans_service(&repo, true);
    let mut routine_write = storage_writes(1, 0);
    routine_write.routine_id = Some(generate_uuid_v7());
    let mut agent_write = storage_writes(1, 0);
    agent_write.agent_correlation_id = Some(generate_uuid_v7());

    service.ingest(&routine_write).await.unwrap();
    service.ingest(&agent_write).await.unwrap();

    assert!(repo.0.lock().unwrap().pending.is_empty());
    assert_eq!(*service.pipelines.reads.lock().unwrap(), 0);
}

/// Routines that already watch the database behind a pipeline, and the
/// date-column routines on its table, see a pipeline's entry writes exactly
/// as before: not at all. Only pipeline routines run on them.
#[tokio::test]
async fn a_pipeline_write_starts_no_database_row_routine_and_wakes_no_date_routine() {
    let repo = Arc::new(Repo::default());
    repo.0.lock().unwrap().configurations = vec![
        leads_routine(&["database.row_added", "database.row_changed"]),
        loans_routine("pipeline.entry_added"),
    ];
    let service = loans_service(&repo, true);

    assert_eq!(
        service.ingest(&storage_writes(1, 1)).await.unwrap(),
        EventIngestionResult::Admitted { inserted: 1 }
    );
    let state = repo.0.lock().unwrap();
    let names: Vec<EventName> = state
        .pending
        .iter()
        .map(|run| run.event.event_name())
        .collect();
    assert_eq!(names, vec![EventName::PipelineEntryAdded]);
    assert!(state.woken.is_empty(), "{:?}", state.woken);
}

/// The same write made as a database (not through a pipeline) still starts
/// the database row routines, once each.
#[tokio::test]
async fn a_database_write_still_starts_its_row_routines_once() {
    let repo = Arc::new(Repo::default());
    repo.0.lock().unwrap().configurations = vec![leads_routine(&[
        "database.row_added",
        "database.row_changed",
    ])];
    let service = loans_service(&repo, true);

    assert_eq!(
        service.ingest(&person_writes(1, 1)).await.unwrap(),
        EventIngestionResult::Admitted { inserted: 2 }
    );
}
