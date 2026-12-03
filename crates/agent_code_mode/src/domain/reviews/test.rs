use super::*;
use crate::domain::{ExecutionRecord, ExecutionStatus};
use macro_user_id::cowlike::CowLike;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

#[derive(Default)]
struct Store(
    Mutex<HashMap<(AgentSessionId, Uuid), ReviewRecord>>,
    tokio::sync::Notify,
    Mutex<Vec<PendingNotification>>,
);
#[async_trait]
impl ReviewStore for Store {
    async fn create(
        &self,
        record: &ReviewRecord,
        max_per_session: u16,
    ) -> Result<(), CodeModeError> {
        let mut rows = self.0.lock().unwrap();
        if rows
            .values()
            .filter(|row| row.session_id == record.session_id)
            .count()
            >= usize::from(max_per_session)
        {
            return Err(invalid());
        }
        rows.insert((record.session_id, record.id.0), record.clone());
        Ok(())
    }
    async fn get(
        &self,
        session: AgentSessionId,
        id: ReviewId,
    ) -> Result<ReviewRecord, CodeModeError> {
        self.0
            .lock()
            .unwrap()
            .get(&(session, id.0))
            .cloned()
            .ok_or(CodeModeError::NotFound)
    }
    async fn list(
        &self,
        session: AgentSessionId,
        execution: ExecutionId,
    ) -> Result<Vec<ReviewRecord>, CodeModeError> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .values()
            .filter(|row| row.session_id == session && row.execution_id == Some(execution))
            .cloned()
            .collect())
    }
    async fn save(
        &self,
        expected: i64,
        record: &ReviewRecord,
        notification: Option<&PendingNotification>,
    ) -> Result<(), CodeModeError> {
        let mut rows = self.0.lock().unwrap();
        let current = rows
            .get_mut(&(record.session_id, record.id.0))
            .ok_or(CodeModeError::NotFound)?;
        if current.revision != expected {
            return Err(CodeModeError::Conflict);
        }
        *current = record.clone();
        if let Some(notification) = notification {
            self.2.lock().unwrap().push(notification.clone());
        }
        self.1.notify_waiters();
        Ok(())
    }
}
struct Executions {
    session: AgentSessionId,
    execution: ExecutionId,
}
#[async_trait]
impl ExecutionStore for Executions {
    async fn create(&self, _: AgentSessionId, _: &ExecutionRecord) -> Result<(), CodeModeError> {
        unreachable!()
    }
    async fn save(&self, _: AgentSessionId, _: &ExecutionRecord) -> Result<(), CodeModeError> {
        unreachable!()
    }
    async fn get(
        &self,
        session: AgentSessionId,
        execution: ExecutionId,
    ) -> Result<ExecutionRecord, CodeModeError> {
        if session != self.session || execution != self.execution {
            return Err(CodeModeError::NotFound);
        }
        Ok(ExecutionRecord {
            acting_as: None,
            turn_id: None,
            execution_id: execution,
            source: String::new(),
            status: ExecutionStatus::Running,
            result: None,
            error: None,
            calls: vec![],
            activity: Vec::new(),
            activity_truncated: false,
            deadline: None,
        })
    }
}
struct Actions {
    owner: MacroUserIdStr<'static>,
    archived: AtomicBool,
    prompter: Mutex<Option<TurnPrompter>>,
    calls: Mutex<Vec<String>>,
    actors: Mutex<Vec<String>>,
    submitters: Mutex<Vec<ReviewSubmitter>>,
    presentations: Mutex<Vec<ReviewId>>,
    announcements: Mutex<Vec<(ReviewId, i64)>>,
    announced: tokio::sync::Notify,
    views: Mutex<Vec<(AgentSessionId, PresentedView)>>,
    fail_presentation: AtomicBool,
    block_actions: AtomicBool,
    action_gate: tokio::sync::Notify,
    action_started: tokio::sync::Notify,
    approvable: AtomicBool,
    fail_import: AtomicBool,
}
impl Actions {
    async fn act(&self, account_holder: &MacroUserIdStr<'static>, call: String) {
        self.actors.lock().unwrap().push(account_holder.to_string());
        self.calls.lock().unwrap().push(call);
        self.action_started.notify_one();
        if self.block_actions.load(Ordering::SeqCst) {
            self.action_gate.notified().await;
        }
    }
}
#[async_trait]
impl ReviewActions for Actions {
    async fn session(&self, _: AgentSessionId) -> Result<ReviewSession, CodeModeError> {
        Ok(ReviewSession {
            owner: self.owner.clone(),
            archived: self.archived.load(Ordering::SeqCst),
            prompter: self.prompter.lock().unwrap().clone(),
        })
    }
    async fn approvable(
        &self,
        account_holder: &MacroUserIdStr<'static>,
        record: &ReviewRecord,
    ) -> Result<bool, CodeModeError> {
        assert_eq!(account_holder, &record.acting_user);
        Ok(self.approvable.load(Ordering::SeqCst))
    }
    async fn send_email(
        &self,
        account_holder: &MacroUserIdStr<'static>,
        submitter: ReviewSubmitter,
        draft: &EmailDraft,
    ) -> Result<EmailResult, CodeModeError> {
        self.submitters.lock().unwrap().push(submitter);
        self.act(account_holder, draft.subject.clone()).await;
        if draft.subject == "fail" {
            return Err(invalid());
        }
        Ok(EmailResult::Sent {
            message_id: macro_uuid::generate_uuid_v7(),
            thread_id: macro_uuid::generate_uuid_v7(),
        })
    }
    async fn create_calendar_event(
        &self,
        _: &MacroUserIdStr<'static>,
        _: ReviewSubmitter,
        _: &CalendarDraft,
    ) -> Result<CalendarResult, CodeModeError> {
        unreachable!("these tests present email and import reviews")
    }
    async fn start_import(
        &self,
        account_holder: &MacroUserIdStr<'static>,
        _: &ReviewRecord,
        _: &ImportDraft,
    ) -> Result<ImportResult, CodeModeError> {
        self.act(account_holder, "import".into()).await;
        if self.fail_import.load(Ordering::SeqCst) {
            return Err(invalid());
        }
        Ok(ImportResult::default())
    }
    async fn start_mapped_import(
        &self,
        account_holder: &MacroUserIdStr<'static>,
        _: &ReviewRecord,
        draft: &MappingDraft,
    ) -> Result<MappingResult, CodeModeError> {
        self.act(account_holder, "mapped import".into()).await;
        Ok(MappingResult {
            plan_id: draft.plan_id,
        })
    }
    async fn present(
        &self,
        owner: &MacroUserIdStr<'static>,
        record: &ReviewRecord,
    ) -> Result<(), CodeModeError> {
        assert_eq!(owner, &self.owner);
        self.presentations.lock().unwrap().push(record.id);
        if self.fail_presentation.load(Ordering::SeqCst) {
            return Err(invalid());
        }
        Ok(())
    }
    async fn announce_update(&self, record: &ReviewRecord) -> Result<(), CodeModeError> {
        self.announcements
            .lock()
            .unwrap()
            .push((record.id, record.revision));
        self.announced.notify_waiters();
        Ok(())
    }
    async fn present_view(
        &self,
        owner: &MacroUserIdStr<'static>,
        session: AgentSessionId,
        view: &PresentedView,
    ) -> Result<(), CodeModeError> {
        assert_eq!(owner, &self.owner);
        self.views.lock().unwrap().push((session, view.clone()));
        Ok(())
    }
}
struct Fixture {
    service: ReviewService,
    store: Arc<Store>,
    actions: Arc<Actions>,
    session: AgentSessionId,
    execution: ExecutionId,
}
impl Fixture {
    fn new() -> Self {
        let session = AgentSessionId::new_from_uuid(macro_uuid::generate_uuid_v7());
        let execution = ExecutionId::mint();
        let owner = MacroUserIdStr::parse_from_str("macro|reviews@macro.local")
            .unwrap()
            .into_owned();
        let store = Arc::new(Store::default());
        let actions = Arc::new(Actions {
            owner,
            archived: AtomicBool::new(false),
            prompter: Mutex::new(None),
            calls: Mutex::default(),
            actors: Mutex::default(),
            submitters: Mutex::default(),
            presentations: Mutex::default(),
            announcements: Mutex::default(),
            announced: tokio::sync::Notify::new(),
            views: Mutex::default(),
            fail_presentation: AtomicBool::new(false),
            block_actions: AtomicBool::new(false),
            action_gate: tokio::sync::Notify::new(),
            action_started: tokio::sync::Notify::new(),
            approvable: AtomicBool::new(true),
            fail_import: AtomicBool::new(false),
        });
        let service = ReviewService::new(
            store.clone(),
            Arc::new(Executions { session, execution }),
            actions.clone(),
        );
        Self {
            service,
            store,
            actions,
            session,
            execution,
        }
    }
    fn edit(&self) -> EntityAccessReceipt<EditAccessLevel> {
        EntityAccessReceipt::dangerously_assert_authenticated_user(
            self.actions.owner.clone(),
            &self.session.to_string(),
            EntityType::AgentSession,
        )
    }
    fn view(&self) -> EntityAccessReceipt<ViewAccessLevel> {
        EntityAccessReceipt::dangerously_assert_authenticated_user(
            self.actions.owner.clone(),
            &self.session.to_string(),
            EntityType::AgentSession,
        )
    }
    fn input(&self, kind: &str, drafts: Vec<Value>) -> CreateReview {
        let input = json!({
            "executionId": self.execution,
            "title": "Drafts",
            "kind": kind,
            "drafts": drafts,
        });
        decode(&serde_json::to_vec(&input).unwrap()).unwrap()
    }
    async fn create(&self, drafts: Vec<Value>) -> ReviewRecord {
        self.service
            .create(
                &self.edit(),
                &self.actions.owner,
                self.input("email", drafts),
            )
            .await
            .unwrap()
    }
    async fn settled(&self, id: ReviewId) -> ReviewRecord {
        tokio::time::timeout(std::time::Duration::from_secs(3), async {
            loop {
                let changed = self.store.1.notified();
                tokio::pin!(changed);
                changed.as_mut().enable();
                let row = self.store.get(self.session, id).await.unwrap();
                if row
                    .items
                    .states()
                    .iter()
                    .all(|item| item.status != ReviewItemStatus::Submitting)
                {
                    return row;
                }
                changed.await;
            }
        })
        .await
        .expect("review task completed")
    }
}
impl ReviewService {
    /// A decision on the card by the person in their own signed-in session:
    /// the only way an email or calendar review is submitted.
    async fn decide_as_person(
        &self,
        access: &EntityAccessReceipt<EditAccessLevel>,
        actor: &MacroUserIdStr<'static>,
        id: ReviewId,
        decision: ReviewDecision,
    ) -> Result<ReviewRecord, CodeModeError> {
        self.decide_on_card(access, actor, CardCredential::PersonSession, id, decision)
            .await
    }
}

#[tokio::test]
async fn owner_receipt_execution_and_archive_are_enforced_before_creation() {
    let f = Fixture::new();
    let stranger = MacroUserIdStr::parse_from_str("macro|other@macro.local")
        .unwrap()
        .into_owned();
    assert!(matches!(
        f.service
            .create(
                &f.edit(),
                &stranger,
                f.input(
                    "email",
                    vec![
                        json!({"subject":"x", "body":"Hello", "to":[{"email":"ada@example.com"}]})
                    ]
                )
            )
            .await,
        Err(CodeModeError::Forbidden)
    ));
    let mut input = f.input(
        "email",
        vec![json!({"subject":"x", "body":"Hello", "to":[{"email":"ada@example.com"}]})],
    );
    input.execution_id = Some(ExecutionId::mint());
    assert!(matches!(
        f.service.create(&f.edit(), &f.actions.owner, input).await,
        Err(CodeModeError::NotFound)
    ));
    let wrong_receipt = EntityAccessReceipt::dangerously_assert_authenticated_user(
        f.actions.owner.clone(),
        &f.session.to_string(),
        EntityType::Document,
    );
    assert!(matches!(
        f.service
            .create(
                &wrong_receipt,
                &f.actions.owner,
                f.input(
                    "email",
                    vec![
                        json!({"subject":"x", "body":"Hello", "to":[{"email":"ada@example.com"}]})
                    ]
                )
            )
            .await,
        Err(CodeModeError::Forbidden)
    ));
    f.actions.archived.store(true, Ordering::SeqCst);
    assert!(matches!(
        f.service
            .create(
                &f.edit(),
                &f.actions.owner,
                f.input(
                    "email",
                    vec![
                        json!({"subject":"x", "body":"Hello", "to":[{"email":"ada@example.com"}]})
                    ]
                )
            )
            .await,
        Err(CodeModeError::Forbidden)
    ));
    assert!(f.store.0.lock().unwrap().is_empty());
}
#[tokio::test]
async fn every_saved_change_is_announced_with_its_revision_and_refused_ones_are_not() {
    let f = Fixture::new();
    let row = f
        .create(vec![
            json!({"subject":"x", "body":"Hello", "to":[{"email":"ada@example.com"}]}),
        ])
        .await;
    let item = row.items.states()[0].id;
    let edited = f
        .service
        .decide_as_person(
            &f.edit(),
            &f.actions.owner,
            row.id,
            ReviewDecision::Edit {
                revision: row.revision,
                item,
                draft: Box::new(
                    serde_json::from_value(json!({"kind":"email", "draft": {"subject":"edited", "body":"Hello", "to":[{"email":"ada@example.com"}]}}))
                        .unwrap(),
                ),
            },
        )
        .await
        .unwrap();
    assert!(matches!(
        f.service
            .decide_as_person(
                &f.edit(),
                &f.actions.owner,
                row.id,
                ReviewDecision::Dismiss {
                    revision: row.revision,
                    items: vec![],
                },
            )
            .await,
        Err(CodeModeError::Conflict)
    ));
    f.service
        .decide_as_person(
            &f.edit(),
            &f.actions.owner,
            row.id,
            ReviewDecision::Submit {
                revision: edited.revision,
                items: vec![],
            },
        )
        .await
        .unwrap();
    // The send's own save is announced after it lands.
    let announcements = tokio::time::timeout(std::time::Duration::from_secs(3), async {
        loop {
            let announced = f.actions.announced.notified();
            tokio::pin!(announced);
            announced.as_mut().enable();
            let announcements = f.actions.announcements.lock().unwrap().clone();
            if announcements.len() == 4 {
                return announcements;
            }
            announced.await;
        }
    })
    .await
    .expect("the send was announced");

    // Presented, edited, claimed for sending, and sent; the stale dismiss
    // saved nothing.
    assert_eq!(
        announcements,
        vec![(row.id, 1), (row.id, 2), (row.id, 3), (row.id, 4)]
    );
}
#[tokio::test]
async fn double_submit_claims_before_work_and_never_repeats_an_action() {
    let f = Fixture::new();
    f.actions.block_actions.store(true, Ordering::SeqCst);
    let row = f
        .create(vec![
            json!({"subject":"x", "body":"Hello", "to":[{"email":"ada@example.com"}]}),
        ])
        .await;
    let decision = ReviewDecision::Submit {
        revision: row.revision,
        items: vec![],
    };
    let access = f.edit();
    let (a, b) = tokio::join!(
        f.service
            .decide_as_person(&access, &f.actions.owner, row.id, decision.clone()),
        f.service
            .decide_as_person(&access, &f.actions.owner, row.id, decision)
    );
    assert_eq!(usize::from(a.is_ok()) + usize::from(b.is_ok()), 1);
    assert!(matches!(a.err().or(b.err()), Some(CodeModeError::Conflict)));
    f.actions.action_started.notified().await;
    assert_eq!(
        f.store.get(f.session, row.id).await.unwrap().items.states()[0].status,
        ReviewItemStatus::Submitting
    );
    f.actions.action_gate.notify_one();
    let final_row = f.settled(row.id).await;
    assert_eq!(
        final_row.items.states()[0].status,
        ReviewItemStatus::Completed
    );
    assert_eq!(f.actions.calls.lock().unwrap().len(), 1);
    assert!(matches!(
        f.service
            .decide_as_person(
                &f.edit(),
                &f.actions.owner,
                row.id,
                ReviewDecision::Submit {
                    revision: final_row.revision,
                    items: vec![row.items.states()[0].id]
                }
            )
            .await,
        Err(CodeModeError::Conflict)
    ));
}
#[tokio::test]
async fn send_all_preserves_successes_and_ambiguous_failure_without_retries() {
    let f = Fixture::new();
    let row = f
        .create(vec![
            json!({"subject":"one", "body":"Hello", "to":[{"email":"ada@example.com"}]}),
            json!({"subject":"fail", "body":"Hello", "to":[{"email":"ada@example.com"}]}),
            json!({"subject":"three", "body":"Hello", "to":[{"email":"ada@example.com"}]}),
        ])
        .await;
    f.service
        .decide_as_person(
            &f.edit(),
            &f.actions.owner,
            row.id,
            ReviewDecision::Submit {
                revision: row.revision,
                items: vec![],
            },
        )
        .await
        .unwrap();
    let completed = f.settled(row.id).await;
    assert_eq!(
        completed
            .items
            .states()
            .iter()
            .map(|i| i.status)
            .collect::<Vec<_>>(),
        vec![
            ReviewItemStatus::Completed,
            ReviewItemStatus::Unknown,
            ReviewItemStatus::Completed
        ]
    );
    assert_eq!(f.actions.calls.lock().unwrap().len(), 3);
    assert_eq!(f.store.2.lock().unwrap().len(), 2);
}
#[tokio::test]
async fn edit_checks_saved_revision_and_draft_bounds_and_dismiss_does_not_execute() {
    let f = Fixture::new();
    let row = f
        .create(vec![
            json!({"subject":"x", "body":"Hello", "to":[{"email":"ada@example.com"}]}),
        ])
        .await;
    let edit = |revision, draft: Value| ReviewDecision::Edit {
        revision,
        item: row.items.states()[0].id,
        draft: Box::new(serde_json::from_value(json!({"kind":"email", "draft": draft})).unwrap()),
    };
    let changed = f
        .service
        .decide_as_person(
            &f.edit(),
            &f.actions.owner,
            row.id,
            edit(
                row.revision,
                json!({"subject":"edited", "body":"Hello", "to":[{"email":"ada@example.com"}]}),
            ),
        )
        .await
        .unwrap();
    assert!(matches!(
        f.service
            .decide_as_person(
                &f.edit(),
                &f.actions.owner,
                row.id,
                edit(
                    row.revision,
                    json!({"subject":"stale", "body":"Hello", "to":[{"email":"ada@example.com"}]})
                )
            )
            .await,
        Err(CodeModeError::Conflict)
    ));
    assert!(
        f.service
            .decide_as_person(
                &f.edit(),
                &f.actions.owner,
                row.id,
                edit(
                    changed.revision,
                    json!({"subject":"x".repeat(MAX_DRAFT_BYTES), "body":"Hello", "to":[{"email":"ada@example.com"}]})
                )
            )
            .await
            .is_err()
    );
    f.service
        .decide_as_person(
            &f.edit(),
            &f.actions.owner,
            row.id,
            ReviewDecision::Dismiss {
                revision: changed.revision,
                items: vec![],
            },
        )
        .await
        .unwrap();
    let final_row = f.settled(row.id).await;
    assert_eq!(
        final_row.items.states()[0].status,
        ReviewItemStatus::Dismissed
    );
    assert!(f.actions.calls.lock().unwrap().is_empty());
}
#[tokio::test]
async fn list_recovers_stale_claim_without_repeating_external_work() {
    let f = Fixture::new();
    let mut row = f
        .create(vec![
            json!({"subject":"x", "body":"Hello", "to":[{"email":"ada@example.com"}]}),
        ])
        .await;
    row.items.states_mut()[0].status = ReviewItemStatus::Submitting;
    row.decision = Some(ReviewDecisionContext {
        by: f.actions.owner.to_string(),
        via: DecisionVia::Card,
        revision: row.revision,
        items: vec![row.items.states()[0].id],
    });
    row.updated_at -= STALE_SUBMISSION_MS + 1;
    f.store
        .0
        .lock()
        .unwrap()
        .insert((f.session, row.id.0), row.clone());
    let listed = f.service.list(&f.view(), f.execution).await.unwrap();
    assert_eq!(
        listed[0].items.states()[0].status,
        ReviewItemStatus::Unknown
    );
    assert!(f.actions.calls.lock().unwrap().is_empty());
    let events = f.store.2.lock().unwrap();
    assert_eq!(events.len(), 1);
    assert!(matches!(
        events[0].notification.event,
        NotificationEvent::ReviewSettled(_)
    ));
}
#[tokio::test]
async fn read_and_list_never_cross_session_scope_and_creation_is_bounded() {
    let f = Fixture::new();
    let row = f
        .create(vec![
            json!({"subject":"x", "body":"Hello", "to":[{"email":"ada@example.com"}]}),
        ])
        .await;
    let other = EntityAccessReceipt::dangerously_assert_authenticated_user(
        f.actions.owner.clone(),
        &macro_uuid::generate_uuid_v7().to_string(),
        EntityType::AgentSession,
    );
    assert!(matches!(
        f.service.read(&other, row.id).await,
        Err(CodeModeError::NotFound)
    ));
    assert!(
        f.service
            .list(&other, f.execution)
            .await
            .unwrap()
            .is_empty()
    );
    let oversized = f.input(
        "email",
        vec![json!({"subject":"x".repeat(MAX_DRAFT_BYTES), "body":"Hello", "to":[{"email":"ada@example.com"}]}); 9],
    );
    assert!(
        f.service
            .create(&f.edit(), &f.actions.owner, oversized)
            .await
            .is_err()
    );
    let one_oversized_draft = f.input(
        "email",
        vec![json!({"subject":"x".repeat(MAX_DRAFT_BYTES), "body":"Hello", "to":[{"email":"ada@example.com"}]})],
    );
    assert!(
        f.service
            .create(&f.edit(), &f.actions.owner, one_oversized_draft)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn an_import_review_keeps_the_source_it_was_presented_with() {
    let f = Fixture::new();
    let row = f
        .service
        .create(
            &f.edit(),
            &f.actions.owner,
            f.input("import", vec![json!({"source":"notion"})]),
        )
        .await
        .unwrap();
    let item = row.items.states()[0].id;
    let edit = |source| ReviewDecision::Edit {
        revision: row.revision,
        item,
        draft: Box::new(ReviewDraft::Import(ImportDraft {
            source,
            excluded: vec![],
            shared: vec![],
            personal: vec![],
        })),
    };

    assert!(matches!(
        f.service
            .decide_as_person(
                &f.edit(),
                &f.actions.owner,
                row.id,
                edit(ImportReviewSource::Jira)
            )
            .await,
        Err(CodeModeError::Invalid(_))
    ));
    f.service
        .decide_as_person(
            &f.edit(),
            &f.actions.owner,
            row.id,
            edit(ImportReviewSource::Notion),
        )
        .await
        .unwrap();
}

#[test]
fn decoding_a_review_is_its_validation_and_errors_name_only_the_location() {
    let email = json!({"subject":"Hi", "body":"Hello", "to":[{"email":"ada@example.com"}]});
    let decoded = decode::<CreateReview>(
        &serde_json::to_vec(&json!({"title":"Emails", "kind":"email", "drafts":[email]})).unwrap(),
    )
    .unwrap();
    assert_eq!(decoded.drafts.kind(), ReviewKind::Email);

    for input in [
        json!({"title":"Emails", "kind":"email", "drafts":[]}),
        json!({"title":"Emails", "kind":"email", "drafts":vec![email.clone(); 101]}),
        json!({"title":"   ", "kind":"email", "drafts":[email]}),
        json!({"title":"Emails", "kind":"email", "drafts":[{"subject":"missing body"}]}),
        json!({"title":"Events", "kind":"calendar", "drafts":[{"title":"missing time"}]}),
        json!({"title":"Import", "kind":"import", "drafts":[{"source":"notion"}, {"source":"jira"}]}),
        json!({"title":"Import", "kind":"import", "drafts":[{"source":"slack"}]}),
        json!({"title":"Import", "kind":"import", "drafts":[{"source":"notion", "write":"everything"}]}),
    ] {
        assert!(
            decode::<CreateReview>(&serde_json::to_vec(&input).unwrap()).is_err(),
            "{input}"
        );
    }

    let secret = "not-an-address-secret";
    let Err(CodeModeError::Invalid(message)) = decode::<CreateReview>(
        &serde_json::to_vec(&json!({
            "title":"Emails",
            "kind":"email",
            "drafts":[{"subject":"Hi", "body":"Hello", "to":[{"email":secret}]}]
        }))
        .unwrap(),
    ) else {
        panic!("an invalid address must not decode");
    };
    assert!(!message.contains(secret), "{message}");
}

#[test]
fn an_import_review_keeps_its_source_and_owner_choices() {
    for source in ["notion", "linear", "jira"] {
        let input = json!({
            "title":"Import",
            "kind":"import",
            "drafts":[{
                "source": source,
                "excluded": ["01a15623-f76d-7ea0-955d-a9ecb91a520e"],
                "shared": ["01a15623-f76d-7ea0-955d-a9ecb91a520f"],
                "personal": ["01a15623-f76d-7ea0-955d-a9ecb91a5210"]
            }]
        });
        let decoded = decode::<CreateReview>(&serde_json::to_vec(&input).unwrap()).unwrap();
        assert_eq!(
            serde_json::to_value(&decoded).unwrap()["drafts"],
            input["drafts"]
        );
    }
}

#[tokio::test]
async fn an_edit_must_match_the_review_kind_and_a_submit_needs_a_complete_draft() {
    let f = Fixture::new();
    let row = f
        .create(vec![json!({"subject":"Hi", "body":"Hello", "to":[]})])
        .await;
    let item = row.items.states()[0].id;
    assert!(matches!(
        f.service
            .decide_as_person(
                &f.edit(),
                &f.actions.owner,
                row.id,
                ReviewDecision::Edit {
                    revision: row.revision,
                    item,
                    draft: Box::new(ReviewDraft::Import(ImportDraft {
                        source: ImportReviewSource::Notion,
                        excluded: vec![],
                        shared: vec![],
                        personal: vec![],
                    })),
                },
            )
            .await,
        Err(CodeModeError::Invalid(_))
    ));

    let Err(CodeModeError::Invalid(message)) = f
        .service
        .decide_as_person(
            &f.edit(),
            &f.actions.owner,
            row.id,
            ReviewDecision::Submit {
                revision: row.revision,
                items: vec![],
            },
        )
        .await
    else {
        panic!("a draft without recipients cannot be sent");
    };
    assert_eq!(message, "Add at least one recipient.");
    let unsaved = f.store.get(f.session, row.id).await.unwrap();
    assert_eq!(unsaved.revision, row.revision);
    assert_eq!(unsaved.items.states()[0].status, ReviewItemStatus::Pending);
    assert!(f.actions.calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn standalone_presentation_completes_without_approval_or_external_dispatch() {
    let f = Fixture::new();
    let mut input = f.input("email", vec![json!({"subject":"Approve this proposal?", "body":"Hello", "to":[{"email":"ada@example.com"}]})]);
    input.execution_id = None;
    f.actions.block_actions.store(true, Ordering::SeqCst);
    let row = tokio::time::timeout(
        std::time::Duration::from_millis(100),
        f.service.create(&f.edit(), &f.actions.owner, input),
    )
    .await
    .expect("presentation must not await user approval")
    .unwrap();
    assert!(row.execution_id.is_none());
    assert!(row.presented_at.is_some());
    assert_eq!(row.items.states()[0].status, ReviewItemStatus::Pending);
    assert!(f.actions.calls.lock().unwrap().is_empty());
    assert!(f.store.2.lock().unwrap().is_empty());
    assert_eq!(*f.actions.presentations.lock().unwrap(), vec![row.id]);
    f.service.read(&f.view(), row.id).await.unwrap();
    assert_eq!(*f.actions.presentations.lock().unwrap(), vec![row.id]);
}

#[tokio::test]
async fn interrupted_presentation_preserves_review_and_retries_same_identity() {
    let f = Fixture::new();
    f.actions.fail_presentation.store(true, Ordering::SeqCst);
    assert!(
        f.service
            .create(
                &f.edit(),
                &f.actions.owner,
                f.input("email", vec![json!({"subject":"Which?", "body":"Hello", "to":[{"email":"ada@example.com"}]})])
            )
            .await
            .is_err()
    );
    let row = f.store.0.lock().unwrap().values().next().unwrap().clone();
    assert!(row.presented_at.is_none());
    assert!(matches!(
        f.service
            .decide_as_person(
                &f.edit(),
                &f.actions.owner,
                row.id,
                ReviewDecision::Submit {
                    revision: row.revision,
                    items: vec![]
                },
            )
            .await,
        Err(CodeModeError::Conflict)
    ));
    assert!(f.actions.calls.lock().unwrap().is_empty());
    f.actions.fail_presentation.store(false, Ordering::SeqCst);
    let recovered = f.service.read(&f.view(), row.id).await.unwrap();
    assert!(recovered.presented_at.is_some());
    assert_eq!(recovered.id, row.id);
    assert_eq!(
        *f.actions.presentations.lock().unwrap(),
        vec![row.id, row.id]
    );
    assert_eq!(f.store.0.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn native_presentation_checks_authenticated_and_current_owner() {
    let f = Fixture::new();
    let mut session = agent_session::testing::test_agent_session(f.session);
    // The test session's owner differs from the authoritative review owner.
    let mut input = f.input(
        "email",
        vec![json!({"subject":"Which?", "body":"Hello", "to":[{"email":"ada@example.com"}]})],
    );
    input.execution_id = None;
    assert!(matches!(
        f.service
            .create_for_session(&session, &f.actions.owner, input.clone())
            .await,
        Err(CodeModeError::Forbidden)
    ));
    session.owner_id = f.actions.owner.clone().into();
    let row = f
        .service
        .create_for_session(&session, &f.actions.owner, input.clone())
        .await
        .unwrap();
    assert!(row.execution_id.is_none());
    f.actions.archived.store(true, Ordering::SeqCst);
    assert!(matches!(
        f.service
            .create_for_session(&session, &f.actions.owner, input)
            .await,
        Err(CodeModeError::Forbidden)
    ));
}

#[test]
fn questions_use_acp_instead_of_the_saved_review_contract() {
    assert!(
        serde_json::from_value::<CreateReview>(json!({
            "kind":"question", "title":"Choose", "drafts":[{"question":"Which?"}]
        }))
        .is_err()
    );
}

#[tokio::test]
async fn a_system_turn_cannot_approve_even_with_owner_credentials() {
    let f = Fixture::new();
    let row = f
        .create(vec![
            json!({"subject":"x", "body":"Hello", "to":[{"email":"ada@example.com"}]}),
        ])
        .await;
    *f.actions.prompter.lock().unwrap() = Some(TurnPrompter {
        action_id: agent_runtime_protocol::domain::action::AgentActionId::mint(),
        user: Some(f.actions.owner.clone()),
        kind: agent_session::domain::model::PrompterKind::System,
        client: None,
    });
    let decision = ReviewDecision::Submit {
        revision: row.revision,
        items: vec![],
    };
    assert!(matches!(
        f.service
            .decide_for_session(f.session, &f.actions.owner, row.id, decision.clone())
            .await,
        Err(CodeModeError::Forbidden)
    ));
    assert!(f.actions.calls.lock().unwrap().is_empty());
    // The person sends it on the card.
    f.service
        .decide_as_person(&f.edit(), &f.actions.owner, row.id, decision)
        .await
        .unwrap();
    let settled = f.settled(row.id).await;
    assert_eq!(
        settled.items.states()[0].status,
        ReviewItemStatus::Completed
    );
    let events = f.store.2.lock().unwrap();
    assert_eq!(events.len(), 2);
    assert!(events.iter().all(|event| event.wake));
    assert!(
        matches!(&events[1].notification.event, NotificationEvent::ReviewSettled(ReviewSettlement::Actions(outcome)) if outcome.by == f.actions.owner.as_ref() && outcome.via == DecisionVia::Card)
    );
}

#[tokio::test]
async fn a_started_import_waits_quietly_for_its_write_to_settle() {
    let f = Fixture::new();
    let input = f.input("import", vec![json!({"source":"notion"})]);
    let row = f
        .service
        .create(&f.edit(), &f.actions.owner, input)
        .await
        .unwrap();

    f.service
        .decide_as_person(
            &f.edit(),
            &f.actions.owner,
            row.id,
            ReviewDecision::Submit {
                revision: row.revision,
                items: vec![],
            },
        )
        .await
        .unwrap();
    let started = f.settled(row.id).await;

    assert_eq!(
        started.items.states()[0].status,
        ReviewItemStatus::Completed
    );
    let events = f.store.2.lock().unwrap();
    assert_eq!(events.len(), 1);
    assert!(matches!(
        events[0].notification.event,
        NotificationEvent::ReviewDecided(_)
    ));
    assert!(!events[0].wake);
}

#[tokio::test]
async fn an_import_that_could_not_start_settles_and_wakes() {
    let f = Fixture::new();
    f.actions.fail_import.store(true, Ordering::SeqCst);
    let input = f.input("import", vec![json!({"source":"notion"})]);
    let row = f
        .service
        .create(&f.edit(), &f.actions.owner, input)
        .await
        .unwrap();

    f.service
        .decide_as_person(
            &f.edit(),
            &f.actions.owner,
            row.id,
            ReviewDecision::Submit {
                revision: row.revision,
                items: vec![],
            },
        )
        .await
        .unwrap();
    let ended = f.settled(row.id).await;

    assert_eq!(ended.items.states()[0].status, ReviewItemStatus::Unknown);
    let events = f.store.2.lock().unwrap();
    assert_eq!(events.len(), 2);
    assert!(!events[0].wake);
    assert!(matches!(
        events[1].notification.event,
        NotificationEvent::ReviewSettled(ReviewSettlement::Actions(_))
    ));
    assert!(events[1].wake);
}

#[tokio::test]
async fn dismissing_an_import_wakes_the_session() {
    let f = Fixture::new();
    let input = f.input("import", vec![json!({"source":"notion"})]);
    let row = f
        .service
        .create(&f.edit(), &f.actions.owner, input)
        .await
        .unwrap();

    f.service
        .decide_as_person(
            &f.edit(),
            &f.actions.owner,
            row.id,
            ReviewDecision::Dismiss {
                revision: row.revision,
                items: vec![],
            },
        )
        .await
        .unwrap();

    let events = f.store.2.lock().unwrap();
    assert_eq!(events.len(), 1);
    assert!(events[0].wake);
    assert!(f.actions.calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn requester_reviews_are_decided_and_executed_only_with_their_account() {
    let f = Fixture::new();
    let requester = MacroUserIdStr::try_from_email("requester@example.com").unwrap();
    let access = EntityAccessReceipt::dangerously_assert_authenticated_user(
        requester.clone(),
        &f.session.to_string(),
        EntityType::AgentSession,
    );
    let row = f
        .service
        .create(
            &access,
            &requester,
            f.input("email", vec![json!({"subject":"requester draft", "body":"Hello", "to":[{"email":"ada@example.com"}]})]),
        )
        .await
        .unwrap();
    assert_eq!(row.acting_user, requester);
    let decision = ReviewDecision::Submit {
        revision: row.revision,
        items: vec![],
    };
    assert!(matches!(
        f.service
            .decide_as_person(&f.edit(), &f.actions.owner, row.id, decision.clone())
            .await,
        Err(CodeModeError::Forbidden)
    ));
    f.service
        .decide_as_person(&access, &requester, row.id, decision)
        .await
        .unwrap();
    let settled = f.settled(row.id).await;
    assert_eq!(
        settled.items.states()[0].status,
        ReviewItemStatus::Completed
    );
    assert_eq!(
        *f.actions.actors.lock().unwrap(),
        vec![requester.to_string()]
    );
}

/// An email review presented in an earlier turn and never sent: a later,
/// unrelated turn the owner prompted (whose content may be anything the
/// agent read) cannot submit it from chat. Only the person's click on the
/// card, on the revision it shows, sends it.
#[tokio::test]
async fn an_old_email_review_is_never_submitted_from_chat() {
    for kind in ["email", "calendar"] {
        let f = Fixture::new();
        let draft = match kind {
            "email" => json!({"subject":"x", "body":"Hello", "to":[{"email":"ada@example.com"}]}),
            _ => json!({
                "title": "Kickoff",
                "time": {"kind":"timed","startsAt":"2026-11-10T15:00:00Z","endsAt":"2026-11-10T15:30:00Z"},
                "attendees": [{"email":"ada@example.com"}],
            }),
        };
        let row = f
            .service
            .create(&f.edit(), &f.actions.owner, f.input(kind, vec![draft]))
            .await
            .unwrap();
        // A later turn, prompted by the owner themselves.
        *f.actions.prompter.lock().unwrap() = Some(TurnPrompter {
            action_id: agent_runtime_protocol::domain::action::AgentActionId::mint(),
            user: Some(f.actions.owner.clone()),
            kind: agent_session::domain::model::PrompterKind::User,
            client: None,
        });
        let submit = ReviewDecision::Submit {
            revision: row.revision,
            items: vec![],
        };
        let refused = f
            .service
            .decide_for_session(f.session, &f.actions.owner, row.id, submit.clone())
            .await;
        assert!(
            matches!(&refused, Err(CodeModeError::Invalid(message)) if message == SEND_ON_CARD),
            "{kind}"
        );
        let unsaved = f.store.get(f.session, row.id).await.unwrap();
        assert_eq!(unsaved.revision, row.revision);
        assert_eq!(unsaved.items.states()[0].status, ReviewItemStatus::Pending);
        assert!(f.actions.calls.lock().unwrap().is_empty(), "{kind}");

        // Neither does a program's or an API key's credential on the card route.
        assert!(matches!(
            f.service
                .decide(&f.edit(), &f.actions.owner, row.id, submit.clone())
                .await,
            Err(CodeModeError::Forbidden)
        ));
        assert!(f.actions.calls.lock().unwrap().is_empty(), "{kind}");

        // The person sends it on the card. (This fixture sends only email.)
        if kind == "calendar" {
            continue;
        }
        let sent = f
            .service
            .decide_as_person(&f.edit(), &f.actions.owner, row.id, submit)
            .await
            .unwrap();
        assert_eq!(sent.decision.unwrap().via, DecisionVia::Card);
        let settled = f.settled(row.id).await;
        assert_eq!(
            settled.items.states()[0].status,
            ReviewItemStatus::Completed
        );
    }
}

fn a_view() -> Value {
    json!({ "title": "Launch", "widgets": [{ "type": "md", "markdown": "Shipped." }] })
}

#[tokio::test]
async fn a_view_is_presented_to_the_session_and_nothing_is_saved() {
    let f = Fixture::new();
    f.service
        .present_view(
            &f.edit(),
            &f.actions.owner,
            PresentView {
                view: a_view(),
                execution_id: Some(f.execution),
            },
        )
        .await
        .unwrap();
    let views = f.actions.views.lock().unwrap();
    assert_eq!(views.len(), 1);
    assert_eq!(views[0].0, f.session);
    assert_eq!(
        views[0].1.view,
        dynamic_ui::View {
            title: Some("Launch".to_owned()),
            widgets: vec![dynamic_ui::Widget::Md {
                markdown: "Shipped.".to_owned()
            }],
        }
    );
    assert!(f.store.0.lock().unwrap().is_empty());
    assert!(f.store.2.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_view_wrapped_in_nothing_but_a_view_key_is_presented_as_the_view_inside() {
    let f = Fixture::new();
    f.service
        .present_view(
            &f.edit(),
            &f.actions.owner,
            PresentView {
                view: json!({ "view": a_view() }),
                execution_id: Some(f.execution),
            },
        )
        .await
        .unwrap();
    let views = f.actions.views.lock().unwrap();
    assert_eq!(views.len(), 1);
    assert_eq!(
        views[0].1.view,
        dynamic_ui::View {
            title: Some("Launch".to_owned()),
            widgets: vec![dynamic_ui::Widget::Md {
                markdown: "Shipped.".to_owned()
            }],
        }
    );
}

#[tokio::test]
async fn a_view_key_beside_other_view_fields_is_not_unwrapped_and_is_turned_back() {
    for view in [
        json!({ "title": "Outer", "view": a_view() }),
        json!({ "widgets": [{ "type": "md", "markdown": "Outer." }], "view": a_view() }),
        json!({ "view": a_view(), "extra": true }),
        json!({ "view": "not an object" }),
    ] {
        let f = Fixture::new();
        let result = f
            .service
            .present_view(
                &f.edit(),
                &f.actions.owner,
                PresentView {
                    view: view.clone(),
                    execution_id: None,
                },
            )
            .await;
        assert!(
            matches!(
                &result,
                Err(CodeModeError::Invalid(message))
                    if message.starts_with("The view was not presented: it does not match the PresentView schema.")
            ),
            "{view} must be turned back, got {result:?}"
        );
        assert!(f.actions.views.lock().unwrap().is_empty(), "{view}");
    }
}

#[tokio::test]
async fn a_view_the_renderer_would_not_draw_is_turned_back_with_what_to_fix() {
    let f = Fixture::new();
    let widgets = (0..12)
        .map(|_| json!({ "type": "chart" }))
        .collect::<Vec<_>>();
    let Err(CodeModeError::Invalid(message)) = f
        .service
        .present_view(
            &f.edit(),
            &f.actions.owner,
            PresentView {
                view: json!({ "widgets": widgets }),
                execution_id: None,
            },
        )
        .await
    else {
        panic!("the view is turned back");
    };
    assert_eq!(
        message,
        "The view was not presented: it does not match the PresentView schema. view.widgets[0].type should be one of `md`, `timeline`, `list`, `channelMessage`, `events`, `cards`, `tags`, `agentUpdates`, `botCredential`, `container`. Fix it and present the whole view again."
    );
    assert!(f.actions.views.lock().unwrap().is_empty());
}

#[tokio::test]
async fn an_oversized_view_is_turned_back() {
    let f = Fixture::new();
    let view = json!({ "widgets": [{ "type": "md", "markdown": "x".repeat(40 * 1024) }] });
    assert!(matches!(
        f.service
            .present_view(
                &f.edit(),
                &f.actions.owner,
                PresentView {
                    view,
                    execution_id: None
                }
            )
            .await,
        Err(CodeModeError::Invalid(message)) if message.contains("over the 32768-byte limit")
    ));
    assert!(f.actions.views.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_view_is_presented_only_by_its_session_and_execution() {
    let f = Fixture::new();
    let stranger = MacroUserIdStr::parse_from_str("macro|other@macro.local")
        .unwrap()
        .into_owned();
    let input = |execution_id| PresentView {
        view: a_view(),
        execution_id,
    };
    assert!(matches!(
        f.service
            .present_view(&f.edit(), &stranger, input(None))
            .await,
        Err(CodeModeError::Forbidden)
    ));
    assert!(matches!(
        f.service
            .present_view(
                &f.edit(),
                &f.actions.owner,
                input(Some(ExecutionId::mint()))
            )
            .await,
        Err(CodeModeError::NotFound)
    ));
    assert!(f.actions.views.lock().unwrap().is_empty());
}

/// The session the internal MCP authenticated, owned as the review service
/// says it is.
fn owned_session(f: &Fixture) -> agent_session::domain::model::AgentSession {
    let mut session = agent_session::testing::test_agent_session(f.session);
    session.owner_id = f.actions.owner.clone().into();
    session
}

#[tokio::test]
async fn show_view_presents_a_good_view_once_and_saves_nothing() {
    let f = Fixture::new();
    f.service
        .present_view_for_session(
            &owned_session(&f),
            &f.actions.owner,
            PresentView {
                view: a_view(),
                execution_id: None,
            },
        )
        .await
        .unwrap();
    let views = f.actions.views.lock().unwrap();
    assert_eq!(views.len(), 1);
    assert_eq!(views[0].0, f.session);
    assert_eq!(views[0].1.view.title.as_deref(), Some("Launch"));
    assert!(f.store.0.lock().unwrap().is_empty());
}

#[tokio::test]
async fn show_view_turns_a_bad_view_back_with_what_to_fix() {
    let f = Fixture::new();
    let Err(CodeModeError::Invalid(message)) = f
        .service
        .present_view_for_session(
            &owned_session(&f),
            &f.actions.owner,
            PresentView {
                view: json!({ "title": "Deals", "widgets": [{ "type": "table" }] }),
                execution_id: None,
            },
        )
        .await
    else {
        panic!("the view is turned back");
    };
    assert!(
        message.contains("view.widgets[0].type should be one of")
            && message.ends_with("Fix it and present the whole view again."),
        "{message}"
    );
    assert!(f.actions.views.lock().unwrap().is_empty());
}

#[tokio::test]
async fn show_view_is_refused_outside_its_session() {
    let f = Fixture::new();
    let stranger = MacroUserIdStr::parse_from_str("macro|other@macro.local")
        .unwrap()
        .into_owned();
    let input = || PresentView {
        view: a_view(),
        execution_id: None,
    };
    // A session whose owner is not the one the service knows.
    let foreign = agent_session::testing::test_agent_session(f.session);
    assert!(matches!(
        f.service
            .present_view_for_session(&foreign, &f.actions.owner, input())
            .await,
        Err(CodeModeError::Forbidden)
    ));
    // Someone who neither owns the session nor prompted its turn.
    assert!(matches!(
        f.service
            .present_view_for_session(&owned_session(&f), &stranger, input())
            .await,
        Err(CodeModeError::Forbidden)
    ));
    // An archived session.
    f.actions.archived.store(true, Ordering::SeqCst);
    assert!(matches!(
        f.service
            .present_view_for_session(&owned_session(&f), &f.actions.owner, input())
            .await,
        Err(CodeModeError::Forbidden)
    ));
    assert!(f.actions.views.lock().unwrap().is_empty());
}

/// A mapping review of one proposed import, presented and still pending.
async fn mapping_review(f: &Fixture) -> (ReviewRecord, Uuid) {
    let plan = macro_uuid::generate_uuid_v7();
    let row = f
        .service
        .create(
            &f.edit(),
            &f.actions.owner,
            f.input("mapping", vec![json!({ "planId": plan })]),
        )
        .await
        .unwrap();
    assert_eq!(row.kind(), ReviewKind::Mapping);
    (row, plan)
}

fn prompted_by(f: &Fixture, kind: agent_session::domain::model::PrompterKind) {
    *f.actions.prompter.lock().unwrap() = Some(TurnPrompter {
        action_id: agent_runtime_protocol::domain::action::AgentActionId::mint(),
        user: Some(f.actions.owner.clone()),
        kind,
        client: None,
    });
}

fn submit(row: &ReviewRecord) -> ReviewDecision {
    ReviewDecision::Submit {
        revision: row.revision,
        items: vec![],
    }
}

fn edit_plan(row: &ReviewRecord) -> ReviewDecision {
    ReviewDecision::Edit {
        revision: row.revision,
        item: row.items.states()[0].id,
        draft: Box::new(ReviewDraft::Mapping(MappingDraft {
            plan_id: macro_uuid::generate_uuid_v7(),
        })),
    }
}

/// Nothing about the review moved and no import started.
async fn assert_untouched(f: &Fixture, row: &ReviewRecord, plan: Uuid) {
    let saved = f.store.get(f.session, row.id).await.unwrap();
    assert_eq!(saved.revision, row.revision);
    assert!(saved.decision.is_none());
    assert_eq!(saved.items.states()[0].status, ReviewItemStatus::Pending);
    let ReviewItems::Mapping(items) = &saved.items else {
        panic!("a mapping review");
    };
    assert_eq!(items[0].draft.plan_id, plan);
    assert!(f.actions.calls.lock().unwrap().is_empty());
}

/// A mapping copies a connected app's data in, so the agent can never
/// approve or change it for the person, even on their word in chat.
#[tokio::test]
async fn a_mapping_review_is_never_submitted_or_edited_from_chat() {
    let f = Fixture::new();
    let (row, plan) = mapping_review(&f).await;
    prompted_by(&f, agent_session::domain::model::PrompterKind::User);
    for decision in [submit(&row), edit_plan(&row)] {
        assert!(matches!(
            f.service
                .decide_for_session(f.session, &f.actions.owner, row.id, decision)
                .await,
            Err(CodeModeError::Invalid(message)) if message == MAPPING_ON_CARD
        ));
    }
    assert_untouched(&f, &row, plan).await;
}

/// A System turn (a notification, a routine) is refused before the kind is
/// even read.
#[tokio::test]
async fn a_mapping_review_is_never_approved_by_a_system_turn() {
    let f = Fixture::new();
    let (row, plan) = mapping_review(&f).await;
    for prompter in [
        None,
        Some(agent_session::domain::model::PrompterKind::System),
    ] {
        match prompter {
            Some(kind) => prompted_by(&f, kind),
            None => *f.actions.prompter.lock().unwrap() = None,
        }
        assert!(matches!(
            f.service
                .decide_for_session(f.session, &f.actions.owner, row.id, submit(&row))
                .await,
            Err(CodeModeError::Forbidden)
        ));
    }
    assert_untouched(&f, &row, plan).await;
}

/// The card route with anything but the person's own signed-in session (an
/// API key, an API or MCP token, an account manager) cannot approve or
/// change a mapping, and neither can a caller that does not say how it
/// signed in.
#[tokio::test]
async fn a_mapping_review_is_never_approved_on_the_card_without_a_person_session() {
    let f = Fixture::new();
    let (row, plan) = mapping_review(&f).await;
    for decision in [submit(&row), edit_plan(&row)] {
        assert!(matches!(
            f.service
                .decide_on_card(
                    &f.edit(),
                    &f.actions.owner,
                    CardCredential::Other,
                    row.id,
                    decision.clone(),
                )
                .await,
            Err(CodeModeError::Forbidden)
        ));
        assert!(matches!(
            f.service
                .decide(&f.edit(), &f.actions.owner, row.id, decision)
                .await,
            Err(CodeModeError::Forbidden)
        ));
    }
    assert_untouched(&f, &row, plan).await;
}

/// Even the person cannot swap the proposal under an open card.
#[tokio::test]
async fn a_mapping_review_never_changes_its_proposal() {
    let f = Fixture::new();
    let (row, plan) = mapping_review(&f).await;
    assert!(matches!(
        f.service
            .decide_on_card(
                &f.edit(),
                &f.actions.owner,
                CardCredential::PersonSession,
                row.id,
                edit_plan(&row),
            )
            .await,
        Err(CodeModeError::Invalid(_))
    ));
    assert_untouched(&f, &row, plan).await;
}

/// The one way in: the person, on the card, in their own session.
#[tokio::test]
async fn a_person_approves_a_mapping_review_on_the_card_in_their_own_session() {
    let f = Fixture::new();
    let (row, plan) = mapping_review(&f).await;
    f.service
        .decide_on_card(
            &f.edit(),
            &f.actions.owner,
            CardCredential::PersonSession,
            row.id,
            submit(&row),
        )
        .await
        .unwrap();
    let settled = f.settled(row.id).await;
    assert_eq!(
        settled.items.states()[0].status,
        ReviewItemStatus::Completed
    );
    assert_eq!(settled.decision.as_ref().unwrap().via, DecisionVia::Card);
    let ReviewItems::Mapping(items) = &settled.items else {
        panic!("a mapping review");
    };
    assert_eq!(items[0].result, Some(MappingResult { plan_id: plan }));
    assert_eq!(*f.actions.calls.lock().unwrap(), vec!["mapped import"]);
}

/// Anyone who may decide the review may still turn the proposal down.
#[tokio::test]
async fn a_mapping_review_can_be_dismissed_from_chat() {
    let f = Fixture::new();
    let (row, _) = mapping_review(&f).await;
    prompted_by(&f, agent_session::domain::model::PrompterKind::User);
    let dismissed = f
        .service
        .decide_for_session(
            f.session,
            &f.actions.owner,
            row.id,
            ReviewDecision::Dismiss {
                revision: row.revision,
                items: vec![],
            },
        )
        .await
        .unwrap();
    assert_eq!(
        dismissed.items.states()[0].status,
        ReviewItemStatus::Dismissed
    );
    assert!(f.actions.calls.lock().unwrap().is_empty());
}

#[test]
fn a_mapping_review_names_only_its_proposal() {
    let plan = macro_uuid::generate_uuid_v7();
    for drafts in [
        json!([]),
        json!([{ "planId": plan }, { "planId": plan }]),
        json!([{ "planId": plan, "mapping": { "resources": [] } }]),
        json!([{ "planId": "not-a-uuid" }]),
    ] {
        let input = json!({ "title": "Import", "kind": "mapping", "drafts": drafts });
        assert!(
            decode::<CreateReview>(&serde_json::to_vec(&input).unwrap()).is_err(),
            "{input}"
        );
    }
}

/// A review approved before this shape kept the whole report as its result.
#[test]
fn an_older_mapping_result_still_decodes() {
    let plan = macro_uuid::generate_uuid_v7();
    let result: MappingResult =
        serde_json::from_value(json!({ "id": plan, "toolkit": "airtable", "status": "copying" }))
            .unwrap();
    assert_eq!(result.plan_id, plan);
}

async fn an_email_review(f: &Fixture) -> ReviewRecord {
    f.create(vec![
        json!({"subject":"x", "body":"Hello", "to":[{"email":"ada@example.com"}]}),
    ])
    .await
}

#[tokio::test]
async fn a_send_the_person_submits_on_the_card_in_their_own_session_is_theirs() {
    let f = Fixture::new();
    let row = an_email_review(&f).await;
    f.service
        .decide_on_card(
            &f.edit(),
            &f.actions.owner,
            CardCredential::PersonSession,
            row.id,
            submit(&row),
        )
        .await
        .unwrap();
    let settled = f.settled(row.id).await;
    assert_eq!(
        settled.items.states()[0].status,
        ReviewItemStatus::Completed
    );
    assert_eq!(
        *f.actions.submitters.lock().unwrap(),
        vec![ReviewSubmitter::Person]
    );
}

/// A send reaches people outside the workspace, so only the person's own
/// signed-in session submits it: an API key, a token or an account
/// manager's credential on the card route is refused, and nothing runs.
#[tokio::test]
async fn a_send_submitted_on_the_card_with_any_other_credential_is_refused() {
    for unknown_credential in [false, true] {
        let f = Fixture::new();
        let row = an_email_review(&f).await;
        let refused = if unknown_credential {
            f.service
                .decide(&f.edit(), &f.actions.owner, row.id, submit(&row))
                .await
        } else {
            f.service
                .decide_on_card(
                    &f.edit(),
                    &f.actions.owner,
                    CardCredential::Other,
                    row.id,
                    submit(&row),
                )
                .await
        };
        assert!(matches!(refused, Err(CodeModeError::Forbidden)));
        assert!(f.actions.submitters.lock().unwrap().is_empty());
        assert!(f.actions.calls.lock().unwrap().is_empty());
    }
}

/// The agent never submits a send from chat, whatever the turn says.
#[tokio::test]
async fn a_send_the_agent_submits_from_chat_is_refused() {
    let f = Fixture::new();
    let row = an_email_review(&f).await;
    prompted_by(&f, agent_session::domain::model::PrompterKind::User);
    let refused = f
        .service
        .decide_for_session(f.session, &f.actions.owner, row.id, submit(&row))
        .await;
    assert!(matches!(refused, Err(CodeModeError::Invalid(message)) if message == SEND_ON_CARD));
    assert!(f.actions.submitters.lock().unwrap().is_empty());
    assert!(f.actions.calls.lock().unwrap().is_empty());
}
