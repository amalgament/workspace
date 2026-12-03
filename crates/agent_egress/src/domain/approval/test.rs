use std::sync::Mutex;

use agent_runtime_protocol::domain::action::AgentActionId;
use http::header::CONTENT_TYPE;
use http_body_util::{BodyExt, Full};
use tokio::sync::oneshot;

use super::*;
use crate::outbound::tool_approvals::{InMemoryToolApprovalStore, InProcessToolApprovalSignals};

type MemoryStore = InMemoryToolApprovalStore;

trait OnlyApproval {
    fn only(&self) -> ToolApproval;
}

impl OnlyApproval for MemoryStore {
    fn only(&self) -> ToolApproval {
        let all = self.all();
        assert_eq!(all.len(), 1, "exactly one call was held");
        all.into_iter().next().unwrap()
    }
}

/// One announcement: the state, and the owner when it was a request.
type Heard = (ToolApprovalStatus, Option<String>);

/// What the announcer heard, in order.
#[derive(Clone, Default)]
struct RecordingAnnouncer {
    heard: Arc<Mutex<Vec<Heard>>>,
    /// Woken once per call that starts waiting.
    requested: Arc<tokio::sync::Notify>,
}

impl RecordingAnnouncer {
    fn heard(&self) -> Vec<Heard> {
        self.heard.lock().unwrap().clone()
    }
}

impl ToolApprovalAnnouncer for RecordingAnnouncer {
    async fn requested(&self, approval: &ToolApproval, owner: &MacroUserIdStr<'static>) {
        self.heard
            .lock()
            .unwrap()
            .push((approval.status, Some(owner.as_ref().to_owned())));
        self.requested.notify_one();
    }

    async fn resolved(&self, approval: &ToolApproval) {
        self.heard.lock().unwrap().push((approval.status, None));
    }
}

type Service = ToolApprovalService<MemoryStore, InProcessToolApprovalSignals, RecordingAnnouncer>;

fn service_with(timing: HoldTiming) -> (Service, MemoryStore, RecordingAnnouncer) {
    let store = MemoryStore::default();
    let announcer = RecordingAnnouncer::default();
    let service =
        ToolApprovalService::with_timing(store.clone(), store.signals(), announcer.clone(), timing);
    (service, store, announcer)
}

fn service() -> (Service, MemoryStore, RecordingAnnouncer) {
    service_with(HoldTiming::default())
}

fn owner() -> MacroUserIdStr<'static> {
    MacroUserIdStr::try_from_email("owner@macro.com").unwrap()
}

fn asker() -> MacroUserIdStr<'static> {
    MacroUserIdStr::try_from_email("asker@macro.com").unwrap()
}

fn tools_call(progress_token: Option<serde_json::Value>) -> ToolsCall {
    ToolsCall {
        id: serde_json::json!(7),
        name: "ListEmails".to_owned(),
        arguments: serde_json::json!({ "limit": 5 }),
        progress_token,
    }
}

/// A held call whose forward, once approved, answers with `answer` and
/// reports the request it was handed.
fn held(
    session: AgentSessionId,
    call: ToolsCall,
    answer: serde_json::Value,
) -> (HeldCall, oneshot::Receiver<ProxyRequest>) {
    let (forwarded, received) = oneshot::channel();
    let request = http::Request::builder()
        .method("POST")
        .uri("https://upstream.example/mcp")
        .body(
            Full::new(Bytes::from_static(b"{}"))
                .map_err(|never| match never {})
                .boxed_unsync(),
        )
        .unwrap();
    let held = HeldCall {
        session,
        owner: owner(),
        prompter: TurnPrompter {
            kind: agent_session::domain::model::PrompterKind::User,
            action_id: AgentActionId::mint(),
            user: Some(asker()),
            client: None,
        },
        server_slug: "macro".to_owned(),
        server_name: "Macro".to_owned(),
        call,
        request,
        forward: Box::new(move |request| {
            Box::pin(async move {
                let _ = forwarded.send(request);
                Ok(json_response(&answer))
            })
        }),
    };
    (held, received)
}

/// The next event the held call's stream sends, as text.
async fn next_event(body: &mut crate::domain::model::ProxyBody) -> String {
    let frame = body
        .frame()
        .await
        .expect("the stream sends another event")
        .expect("the stream does not fail");
    String::from_utf8(frame.into_data().unwrap().to_vec()).unwrap()
}

/// The JSON-RPC message an event carries.
fn message(event: &str) -> serde_json::Value {
    let data = event
        .strip_prefix("event: message\ndata: ")
        .and_then(|rest| rest.strip_suffix("\n\n"))
        .unwrap_or_else(|| panic!("not a message event: {event:?}"));
    serde_json::from_str(data).unwrap()
}

fn result_text(message: &serde_json::Value) -> &str {
    message["result"]["content"][0]["text"].as_str().unwrap()
}

#[tokio::test]
async fn an_approved_call_goes_through_and_its_answer_comes_back_on_the_stream() {
    let (service, store, announcer) = service();
    let session = AgentSessionId::new();
    let upstream = serde_json::json!({ "jsonrpc": "2.0", "id": 7, "result": { "content": [] } });
    let (call, forwarded) = held(session, tools_call(None), upstream.clone());

    let response = service.hold(call).await.unwrap();
    assert_eq!(
        response.headers()[CONTENT_TYPE],
        "text/event-stream",
        "held calls answer as a stream"
    );
    let mut body = response.into_body();
    assert!(
        next_event(&mut body).await.starts_with(':'),
        "bytes go out at once"
    );

    let pending = store.only();
    assert_eq!(pending.status, ToolApprovalStatus::Pending);
    assert_eq!(pending.owner, owner());
    assert_eq!(pending.requested_by, Some(asker()));
    assert_eq!(pending.tool_name, "ListEmails");
    assert_eq!(pending.request_id, serde_json::json!(7));

    let approved = service
        .answer(session, pending.id, ApprovalAnswer::Approve, &owner())
        .await
        .unwrap();
    assert_eq!(approved.resolved_by, Some(owner()));

    assert_eq!(message(&next_event(&mut body).await), upstream);
    assert_eq!(
        forwarded.await.unwrap().uri(),
        "https://upstream.example/mcp"
    );
    assert_eq!(
        announcer.heard(),
        [
            (
                ToolApprovalStatus::Pending,
                Some(owner().as_ref().to_owned())
            ),
            (ToolApprovalStatus::Approved, None),
        ]
    );
}

#[tokio::test]
async fn a_declined_call_never_runs_and_says_who_declined() {
    let (service, store, _announcer) = service();
    let session = AgentSessionId::new();
    let (call, forwarded) = held(session, tools_call(None), serde_json::json!({}));
    let mut body = service.hold(call).await.unwrap().into_body();
    next_event(&mut body).await;

    service
        .answer(session, store.only().id, ApprovalAnswer::Deny, &owner())
        .await
        .unwrap();

    let answer = message(&next_event(&mut body).await);
    assert_eq!(answer["id"], 7);
    assert_eq!(answer["result"]["isError"], true);
    assert!(result_text(&answer).starts_with("owner@macro.com declined this call"));
    assert!(forwarded.await.is_err(), "nothing went upstream");
}

#[tokio::test]
async fn only_the_owner_approves_but_an_editor_may_cancel() {
    let (service, store, _announcer) = service();
    let session = AgentSessionId::new();
    let (call, _forwarded) = held(session, tools_call(None), serde_json::json!({}));
    let mut body = service.hold(call).await.unwrap().into_body();
    next_event(&mut body).await;
    let id = store.only().id;

    for answer in [ApprovalAnswer::Approve, ApprovalAnswer::Deny] {
        assert!(matches!(
            service.answer(session, id, answer, &asker()).await,
            Err(ToolApprovalError::NotOwner)
        ));
    }
    assert!(
        matches!(
            service
                .answer(AgentSessionId::new(), id, ApprovalAnswer::Cancel, &asker())
                .await,
            Err(ToolApprovalError::NotFound)
        ),
        "an approval is only answerable through its own session"
    );

    service
        .answer(session, id, ApprovalAnswer::Cancel, &asker())
        .await
        .unwrap();
    let answer = message(&next_event(&mut body).await);
    assert!(result_text(&answer).starts_with("This call was cancelled"));
    assert!(
        matches!(
            service
                .answer(session, id, ApprovalAnswer::Approve, &owner())
                .await,
            Err(ToolApprovalError::NotPending)
        ),
        "the first resolution is the only one"
    );
}

#[tokio::test]
async fn a_call_nobody_answers_expires_and_says_so() {
    let (service, store, announcer) = service_with(HoldTiming {
        keepalive_every: Duration::from_millis(5),
        limit_with_progress: Duration::from_secs(60),
        limit: Duration::from_millis(30),
    });
    let session = AgentSessionId::new();
    let (call, _forwarded) = held(session, tools_call(None), serde_json::json!({}));
    let mut body = service.hold(call).await.unwrap().into_body();

    let answer = loop {
        let event = next_event(&mut body).await;
        if !event.starts_with(':') {
            break message(&event);
        }
    };
    assert!(result_text(&answer).starts_with("owner@macro.com did not approve this call in time"));
    assert_eq!(store.only().status, ToolApprovalStatus::Expired);
    assert_eq!(
        announcer.heard().last(),
        Some(&(ToolApprovalStatus::Expired, None))
    );
}

#[tokio::test]
async fn a_client_that_asked_for_progress_is_kept_alive_with_it() {
    let (service, store, _announcer) = service_with(HoldTiming {
        keepalive_every: Duration::from_millis(5),
        limit_with_progress: Duration::from_secs(60),
        limit: Duration::from_millis(1),
    });
    let session = AgentSessionId::new();
    let (call, _forwarded) = held(
        session,
        tools_call(Some(serde_json::json!("token-1"))),
        serde_json::json!({}),
    );
    let mut body = service.hold(call).await.unwrap().into_body();
    next_event(&mut body).await;

    let progress = message(&next_event(&mut body).await);
    assert_eq!(progress["method"], "notifications/progress");
    assert_eq!(progress["params"]["progressToken"], "token-1");
    assert_eq!(progress["params"]["progress"], 1);
    let progress = message(&next_event(&mut body).await);
    assert_eq!(
        progress["params"]["progress"], 2,
        "progress only ever grows"
    );
    assert_eq!(
        store.only().status,
        ToolApprovalStatus::Pending,
        "the shorter limit is for clients that asked for no progress"
    );
}

#[tokio::test]
async fn a_client_that_hangs_up_cancels_its_call() {
    let (service, store, announcer) = service();
    let session = AgentSessionId::new();
    let (call, _forwarded) = held(session, tools_call(None), serde_json::json!({}));
    drop(service.hold(call).await.unwrap());

    let id = store.only().id;
    let mut subscription = store.signals().subscribe(id);
    if store.only().status.is_pending() {
        subscription.changed().await;
    }
    assert_eq!(store.only().status, ToolApprovalStatus::Cancelled);
    assert_eq!(
        announcer.heard().last(),
        Some(&(ToolApprovalStatus::Cancelled, None))
    );
}

#[tokio::test]
async fn the_agent_withdrawing_its_request_cancels_the_hold() {
    let (service, store, _announcer) = service();
    let session = AgentSessionId::new();
    let (call, _forwarded) = held(session, tools_call(None), serde_json::json!({}));
    let mut body = service.hold(call).await.unwrap().into_body();
    next_event(&mut body).await;

    service
        .withdraw(AgentSessionId::new(), &serde_json::json!(7))
        .await
        .unwrap();
    assert!(
        store.only().status.is_pending(),
        "another session's id is not this one"
    );

    service
        .withdraw(session, &serde_json::json!(7))
        .await
        .unwrap();
    assert!(
        result_text(&message(&next_event(&mut body).await)).starts_with("This call was cancelled")
    );
}

#[tokio::test]
async fn ending_the_session_releases_every_held_call() {
    let (service, _store, _announcer) = service();
    let session = AgentSessionId::new();
    let (call, _forwarded) = held(session, tools_call(None), serde_json::json!({}));
    let mut body = service.hold(call).await.unwrap().into_body();
    next_event(&mut body).await;

    service.release_session(session).await.unwrap();
    assert!(
        result_text(&message(&next_event(&mut body).await)).starts_with("This call was cancelled")
    );
}

#[tokio::test]
async fn without_a_way_to_ask_every_held_call_is_refused() {
    let (call, forwarded) = held(
        AgentSessionId::new(),
        tools_call(None),
        serde_json::json!({}),
    );
    let response = RefuseHeldCalls.hold(call).await.unwrap();
    let body = response.into_body().collect().await.unwrap().to_bytes();
    let answer: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(answer["id"], 7);
    assert_eq!(answer["result"]["isError"], true);
    assert!(result_text(&answer).starts_with("ListEmails did not run."));
    assert!(forwarded.await.is_err());
}

#[test]
fn a_tools_call_is_read_with_its_progress_token() {
    let call = ToolsCall::parse(
        br#"{"jsonrpc":"2.0","id":"a","method":"tools/call","params":{"name":"Search","arguments":{"q":"x"},"_meta":{"progressToken":3}}}"#,
    )
    .unwrap();
    assert_eq!(
        call,
        ToolsCall {
            id: serde_json::json!("a"),
            name: "Search".to_owned(),
            arguments: serde_json::json!({ "q": "x" }),
            progress_token: Some(serde_json::json!(3)),
        }
    );
    assert_eq!(
        ToolsCall::parse(br#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#),
        None
    );
    assert_eq!(
        ToolsCall::parse(br#"{"jsonrpc":"2.0","method":"tools/call","params":{"name":"x"}}"#),
        None,
        "a notification has no answer to hold"
    );
}

fn in_process(session: AgentSessionId) -> InProcessCall {
    InProcessCall {
        session,
        owner: owner(),
        prompter: TurnPrompter {
            kind: agent_session::domain::model::PrompterKind::User,
            action_id: AgentActionId::mint(),
            user: Some(asker()),
            client: None,
        },
        server_slug: "macro".to_owned(),
        server_name: "Macro".to_owned(),
        tool_name: "ListEmails".to_owned(),
        arguments: serde_json::json!({}),
        wait: None,
    }
}

#[tokio::test]
async fn an_in_process_call_waits_for_the_owner_and_says_how_it_ended() {
    let (service, store, announcer) = service();
    let session = AgentSessionId::new();
    let waiting = tokio::spawn({
        let service = service.clone();
        async move { service.hold_in_process(in_process(session)).await }
    });
    // Held once the owner has been told; answer then.
    announcer.requested.notified().await;
    let id = store.only().id;
    service
        .answer(session, id, ApprovalAnswer::Deny, &owner())
        .await
        .unwrap();
    assert_eq!(waiting.await.unwrap().unwrap(), ToolApprovalStatus::Denied);
    assert_eq!(announcer.heard()[0].0, ToolApprovalStatus::Pending);
}

#[tokio::test]
async fn abandoning_an_in_process_call_cancels_it() {
    let (service, store, _announcer) = service();
    let session = AgentSessionId::new();
    {
        let hold = service.hold_in_process(in_process(session));
        tokio::pin!(hold);
        // Poll once so the call is recorded, then drop it.
        let _ = futures::poll!(&mut hold);
    }
    let id = store.only().id;
    let mut subscription = store.signals().subscribe(id);
    if store.only().status.is_pending() {
        subscription.changed().await;
    }
    assert_eq!(store.only().status, ToolApprovalStatus::Cancelled);
}

/// A program's call waits only as long as the program can. Past that it
/// expires, so its card reads as not approved in time, and approving it
/// afterwards runs nothing: the program that would have run it is gone.
#[tokio::test(start_paused = true)]
async fn an_in_process_call_past_its_wait_expires_and_a_late_approval_does_nothing() {
    let (service, store, announcer) = service();
    let session = AgentSessionId::new();
    let call = InProcessCall {
        wait: Some(Duration::from_secs(25)),
        ..in_process(session)
    };

    let status = service.hold_in_process(call).await.unwrap();

    assert_eq!(status, ToolApprovalStatus::Expired);
    let approval = store.only();
    assert_eq!(approval.status, ToolApprovalStatus::Expired);
    assert_eq!(
        announcer.heard().last(),
        Some(&(ToolApprovalStatus::Expired, None))
    );
    assert!(matches!(
        service
            .answer(session, approval.id, ApprovalAnswer::Approve, &owner())
            .await,
        Err(ToolApprovalError::NotPending)
    ));
    assert_eq!(store.only().status, ToolApprovalStatus::Expired);
}

/// The owner answering within the program's wait runs the call.
#[tokio::test]
async fn an_in_process_call_approved_within_its_wait_runs() {
    let (service, store, announcer) = service();
    let session = AgentSessionId::new();
    let call = InProcessCall {
        wait: Some(Duration::from_secs(25)),
        ..in_process(session)
    };
    let (waiting, id) = waiting_in_process(&service, &store, &announcer, call).await;
    service
        .answer(session, id, ApprovalAnswer::Approve, &owner())
        .await
        .unwrap();
    assert_eq!(
        waiting.await.unwrap().unwrap(),
        ToolApprovalStatus::Approved
    );
}

#[test]
fn a_tool_reads_only_when_its_name_says_so_and_names_no_write() {
    for read in [
        "github_get_a_repository",
        "GITHUB_GET_THE_AUTHENTICATED_USER",
        "list_issues",
        "searchFiles",
        "read_file_content",
        "linear-list-projects",
    ] {
        assert!(reads_only(read, None), "{read}");
    }
    for write in [
        "github_create_a_repository_for_the_authenticated_user",
        "get_or_create_label",
        "list_and_delete_branches",
        "updateIssue",
        "send_message",
        // Saying neither is not a read.
        "github_repository",
        "",
    ] {
        assert!(!reads_only(write, None), "{write}");
    }
}

#[test]
fn a_tools_own_annotations_beat_its_name() {
    let read_only = serde_json::json!({ "readOnlyHint": true });
    let writes = serde_json::json!({ "readOnlyHint": false });
    let destructive = serde_json::json!({ "readOnlyHint": true, "destructiveHint": true });
    let silent = serde_json::json!({ "title": "Get a repository" });

    assert!(reads_only("github_preview_merge", Some(&read_only)));
    assert!(!reads_only("github_get_a_repository", Some(&writes)));
    assert!(!reads_only("github_get_a_repository", Some(&destructive)));
    // Annotations that say nothing about writing leave it to the name.
    assert!(reads_only("github_get_a_repository", Some(&silent)));
    assert!(!reads_only("github_create_a_repository", Some(&silent)));
}

/// A program's call to create a repository named `name` in turn `turn`.
fn program_call(
    session: AgentSessionId,
    turn: AgentActionId,
    name: &str,
    wait: Option<Duration>,
) -> (InProcessCall, serde_json::Value) {
    let arguments = serde_json::json!({ "name": name, "private": true });
    let key = program_call_key(turn, "github", "github_create_a_repository", &arguments);
    let call = InProcessCall {
        session,
        owner: owner(),
        prompter: TurnPrompter {
            kind: agent_session::domain::model::PrompterKind::System,
            action_id: turn,
            user: None,
            client: None,
        },
        server_slug: "github".to_owned(),
        server_name: "GitHub".to_owned(),
        tool_name: "github_create_a_repository".to_owned(),
        arguments,
        wait,
    };
    (call, key)
}

/// Ask about a program's call to create `name` in `turn`.
async fn ask(
    service: &Service,
    session: AgentSessionId,
    turn: AgentActionId,
    name: &str,
) -> ProgramAsk {
    let (call, key) = program_call(session, turn, name, None);
    service.ask_for_program(call, key).await.unwrap()
}

#[test]
fn a_calls_key_ignores_key_order_but_not_any_argument_or_the_turn() {
    let turn = AgentActionId::mint();
    let key = |turn, arguments: serde_json::Value| {
        program_call_key(turn, "github", "github_create_a_repository", &arguments)
    };
    let one = key(turn, serde_json::json!({ "name": "site", "private": true }));
    assert_eq!(
        one,
        key(turn, serde_json::json!({ "private": true, "name": "site" }))
    );
    assert_ne!(
        one,
        key(
            turn,
            serde_json::json!({ "name": "site", "private": false })
        )
    );
    assert_ne!(
        one,
        key(
            AgentActionId::mint(),
            serde_json::json!({ "name": "site", "private": true })
        )
    );
}

#[tokio::test]
async fn a_programs_card_stays_open_after_the_program_has_its_answer() {
    let (service, store, announcer) = service();
    let session = AgentSessionId::new();

    let asked = ask(&service, session, AgentActionId::mint(), "site").await;

    assert_eq!(asked, ProgramAsk::Waiting);
    assert_eq!(store.only().status, ToolApprovalStatus::Pending);
    assert_eq!(announcer.heard()[0].0, ToolApprovalStatus::Pending);
    assert!(
        waiting_for_approval("o@m.com", "T", &store.only().arguments)
            .starts_with("Waiting for o@m.com to approve T (name: site, private: true).")
    );
}

#[tokio::test]
async fn an_approved_call_runs_on_its_identical_rerun_once_with_no_new_card() {
    let (service, store, _announcer) = service();
    let session = AgentSessionId::new();
    let turn = AgentActionId::mint();
    ask(&service, session, turn, "site").await;
    service
        .answer(session, store.only().id, ApprovalAnswer::Approve, &owner())
        .await
        .unwrap();

    assert_eq!(
        ask(&service, session, turn, "site").await,
        ProgramAsk::Approved
    );
    assert_eq!(store.all().len(), 1, "no new card");

    // Used once: the next identical call asks again.
    assert_eq!(
        ask(&service, session, turn, "site").await,
        ProgramAsk::Waiting
    );
    assert_eq!(store.all().len(), 2);
}

#[tokio::test]
async fn a_rerun_with_other_arguments_asks_again() {
    let (service, store, _announcer) = service();
    let session = AgentSessionId::new();
    let turn = AgentActionId::mint();
    ask(&service, session, turn, "site").await;
    service
        .answer(session, store.only().id, ApprovalAnswer::Approve, &owner())
        .await
        .unwrap();

    assert_eq!(
        ask(&service, session, turn, "other").await,
        ProgramAsk::Waiting
    );
    assert_eq!(store.all().len(), 2, "a card for the other call");
    assert_eq!(
        ask(&service, session, turn, "site").await,
        ProgramAsk::Approved,
        "the approved call is still there to use"
    );
}

#[tokio::test]
async fn the_turn_ending_cancels_an_open_card_and_an_approval_stays_in_its_turn() {
    let (service, store, _announcer) = service();
    let session = AgentSessionId::new();
    let turn = AgentActionId::mint();
    ask(&service, session, turn, "site").await;

    service.release_session(session).await.unwrap();
    assert_eq!(store.only().status, ToolApprovalStatus::Cancelled);

    // Approved in this turn, then asked for by the next one: a new card.
    ask(&service, session, turn, "site").await;
    let open = store
        .all()
        .into_iter()
        .find(|approval| approval.status.is_pending())
        .unwrap()
        .id;
    service
        .answer(session, open, ApprovalAnswer::Approve, &owner())
        .await
        .unwrap();
    assert_eq!(
        ask(&service, session, AgentActionId::mint(), "site").await,
        ProgramAsk::Waiting
    );
    assert_eq!(store.all().len(), 3);
}

#[tokio::test(start_paused = true)]
async fn an_unused_approval_expires_after_its_window() {
    let (service, store, _announcer) = service();
    let session = AgentSessionId::new();
    let turn = AgentActionId::mint();
    ask(&service, session, turn, "site").await;
    service
        .answer(session, store.only().id, ApprovalAnswer::Approve, &owner())
        .await
        .unwrap();

    tokio::time::advance(APPROVAL_REUSE_WINDOW + Duration::from_secs(1)).await;

    assert_eq!(
        ask(&service, session, turn, "site").await,
        ProgramAsk::Waiting
    );
}

#[tokio::test]
async fn a_rerun_waits_on_the_open_card_and_runs_once_it_is_approved() {
    let (service, store, _announcer) = service();
    let session = AgentSessionId::new();
    let turn = AgentActionId::mint();
    ask(&service, session, turn, "site").await;
    let id = store.only().id;

    let (rerun, key) = program_call(session, turn, "site", Some(Duration::from_secs(20)));
    let waiting = tokio::spawn({
        let service = service.clone();
        async move { service.ask_for_program(rerun, key).await }
    });
    service
        .answer(session, id, ApprovalAnswer::Approve, &owner())
        .await
        .unwrap();

    assert_eq!(waiting.await.unwrap().unwrap(), ProgramAsk::Approved);
    assert_eq!(store.all().len(), 1, "no new card");
}

#[tokio::test(start_paused = true)]
async fn a_rerun_out_of_time_leaves_the_card_open() {
    let (service, store, _announcer) = service();
    let session = AgentSessionId::new();
    let turn = AgentActionId::mint();
    ask(&service, session, turn, "site").await;

    let (rerun, key) = program_call(session, turn, "site", Some(Duration::from_secs(20)));
    assert_eq!(
        service.ask_for_program(rerun, key).await.unwrap(),
        ProgramAsk::Waiting
    );
    assert_eq!(store.only().status, ToolApprovalStatus::Pending);
}

#[test]
fn only_approval_lets_a_call_run() {
    assert_eq!(refusal(ToolApprovalStatus::Approved, "o@m.com", "T"), None);
    for status in [
        ToolApprovalStatus::Denied,
        ToolApprovalStatus::Cancelled,
        ToolApprovalStatus::Expired,
    ] {
        assert!(
            refusal(status, "o@m.com", "T")
                .unwrap()
                .contains("T did not run")
        );
    }
}

#[test]
fn only_public_lookups_on_macro_skip_the_owner() {
    assert!(!spends_owner_access(MACRO_SERVER_SLUG, "WebSearch"));
    assert!(!spends_owner_access(MACRO_SERVER_SLUG, "WebFetch"));
    assert!(spends_owner_access(MACRO_SERVER_SLUG, "ListEmails"));
    assert!(spends_owner_access(MACRO_SERVER_SLUG, "ReadContent"));
    assert!(
        spends_owner_access("linear", "WebSearch"),
        "a connected app is always the owner's own account"
    );
}

#[test]
fn drives_writes_wait_for_the_owner_in_their_own_turn() {
    for write in [
        "copy_file",
        "create_file",
        "edit_google_doc",
        "restore_file",
        "trash_file",
        "update_file",
    ] {
        assert!(owner_confirms("google_drive", write), "{write}");
    }
    for read in [
        "download_file_content",
        "get_file_metadata",
        "get_file_permissions",
        "list_files",
        "list_recent_files",
        "list_shared_drives",
        "read_file_content",
        "search_files",
    ] {
        assert!(!owner_confirms("google_drive", read), "{read}");
    }
    assert!(
        !owner_confirms("linear", "create_file"),
        "another app's tool of the same name is not Drive's"
    );
    assert!(!owner_confirms(MACRO_SERVER_SLUG, "trash_file"));
}

/// Adding a domain's DNS records changes the business's live domain, so the
/// owner's card shows in their own turn even with Ask first off.
#[test]
fn adding_domain_records_waits_for_the_owner_in_their_own_turn() {
    assert!(owner_confirms(MACRO_SERVER_SLUG, "AddDomainRecords"));
    assert!(!owner_confirms(MACRO_SERVER_SLUG, "FindDnsProvider"));
    assert!(!owner_confirms("cloudflare_api_key", "AddDomainRecords"));
}

/// Hold `call` in-process on a task, and the approval it is waiting on once
/// the owner has been told.
async fn waiting_in_process(
    service: &Service,
    store: &MemoryStore,
    announcer: &RecordingAnnouncer,
    call: InProcessCall,
) -> (
    tokio::task::JoinHandle<Result<ToolApprovalStatus, EgressError>>,
    ToolApprovalId,
) {
    let before: Vec<ToolApprovalId> = store.all().iter().map(|approval| approval.id).collect();
    let waiting = tokio::spawn({
        let service = service.clone();
        async move { service.hold_in_process(call).await }
    });
    announcer.requested.notified().await;
    let id = store
        .all()
        .into_iter()
        .find(|approval| !before.contains(&approval.id))
        .expect("the call was held")
        .id;
    (waiting, id)
}

#[tokio::test]
async fn approving_for_good_lets_that_person_use_that_macro_tool_without_asking_again() {
    let (service, store, announcer) = service();
    let session = AgentSessionId::new();
    let (waiting, id) = waiting_in_process(&service, &store, &announcer, in_process(session)).await;

    let approved = service
        .answer(session, id, ApprovalAnswer::ApproveAndRemember, &owner())
        .await
        .unwrap();
    assert_eq!(approved.status, ToolApprovalStatus::Approved);
    assert!(approved.remembered, "the log says it was approved for good");
    assert_eq!(
        waiting.await.unwrap().unwrap(),
        ToolApprovalStatus::Approved
    );

    assert_eq!(
        service.hold_in_process(in_process(session)).await.unwrap(),
        ToolApprovalStatus::Approved,
        "the same person calling the same tool runs at once"
    );
    assert_eq!(store.all().len(), 1, "and nothing was held for it");
    assert_eq!(
        announcer.heard(),
        [
            (
                ToolApprovalStatus::Pending,
                Some(owner().as_ref().to_owned())
            ),
            (ToolApprovalStatus::Approved, None),
        ],
        "nobody was asked about the second call"
    );
}

#[tokio::test]
async fn approving_one_macro_tool_for_good_still_asks_about_anything_else() {
    let (service, store, announcer) = service();
    let session = AgentSessionId::new();
    let (waiting, id) = waiting_in_process(&service, &store, &announcer, in_process(session)).await;
    service
        .answer(session, id, ApprovalAnswer::ApproveAndRemember, &owner())
        .await
        .unwrap();
    waiting.await.unwrap().unwrap();

    let other_tool = InProcessCall {
        tool_name: "SendEmail".to_owned(),
        ..in_process(session)
    };
    let (other_tool, _) = waiting_in_process(&service, &store, &announcer, other_tool).await;
    other_tool.abort();

    let someone_else = InProcessCall {
        prompter: TurnPrompter {
            kind: agent_session::domain::model::PrompterKind::User,
            action_id: AgentActionId::mint(),
            user: Some(MacroUserIdStr::try_from_email("someone@macro.com").unwrap()),
            client: None,
        },
        ..in_process(session)
    };
    let (someone_else, _) = waiting_in_process(&service, &store, &announcer, someone_else).await;
    someone_else.abort();

    let (another_session, _) = waiting_in_process(
        &service,
        &store,
        &announcer,
        in_process(AgentSessionId::new()),
    )
    .await;
    another_session.abort();

    assert_eq!(store.all().len(), 4, "each of those was held");
}

#[tokio::test]
async fn approving_a_connected_app_for_good_covers_its_reads_but_never_a_write() {
    let (service, store, _announcer) = service();
    let session = AgentSessionId::new();
    let linear = |call: ToolsCall| {
        let (held, forwarded) = held(session, call, serde_json::json!({ "jsonrpc": "2.0" }));
        (
            HeldCall {
                server_slug: "linear".to_owned(),
                server_name: "Linear".to_owned(),
                ..held
            },
            forwarded,
        )
    };
    // A known read, approved for good.
    let (first, _) = linear(ToolsCall {
        name: "get_issue".to_owned(),
        ..tools_call(None)
    });
    let mut body = service.hold(first).await.unwrap().into_body();
    next_event(&mut body).await;
    service
        .answer(
            session,
            store.only().id,
            ApprovalAnswer::ApproveAndRemember,
            &owner(),
        )
        .await
        .unwrap();

    let (read, forwarded) = linear(ToolsCall {
        name: "list_issues".to_owned(),
        ..tools_call(None)
    });
    let response = service.hold(read).await.unwrap();
    assert_ne!(
        response
            .headers()
            .get(CONTENT_TYPE)
            .map(|value| value.as_bytes()),
        Some(b"text/event-stream".as_slice()),
        "the read is not held"
    );
    forwarded.await.expect("it went straight upstream");
    assert_eq!(store.all().len(), 1, "and nothing was recorded for it");

    // A write leaves the workspace: "always" never covers it, so it gets
    // its own card with its own arguments.
    let (write, _) = linear(ToolsCall {
        name: "create_issue".to_owned(),
        ..tools_call(None)
    });
    let response = service.hold(write).await.unwrap();
    assert_eq!(
        response
            .headers()
            .get(CONTENT_TYPE)
            .map(|value| value.as_bytes()),
        Some(b"text/event-stream".as_slice()),
        "the write is held"
    );
    assert_eq!(store.all().len(), 2);
}

#[tokio::test]
async fn an_outward_call_is_never_approved_for_good() {
    let (service, store, announcer) = service();
    let session = AgentSessionId::new();
    let send = || InProcessCall {
        tool_name: "SendConfirmedEmail".to_owned(),
        arguments: serde_json::json!({"to":[{"email":"ada@example.com"}],"subject":"Hi"}),
        ..in_process(session)
    };
    let (waiting, id) = waiting_in_process(&service, &store, &announcer, send()).await;
    let approved = service
        .answer(session, id, ApprovalAnswer::ApproveAndRemember, &owner())
        .await
        .unwrap();
    assert!(!approved.remembered, "approved once, not for good");
    assert_eq!(
        waiting.await.unwrap().unwrap(),
        ToolApprovalStatus::Approved
    );
    // The next send asks again.
    let (again, _) = waiting_in_process(&service, &store, &announcer, send()).await;
    again.abort();
    assert_eq!(store.all().len(), 2);
}

#[test]
fn what_leaves_the_workspace_is_outward_and_internal_work_is_not() {
    use crate::domain::approval::sends_outward;
    let none = serde_json::json!({});
    for tool in [
        "SendConfirmedEmail",
        "CreateConfirmedCalendarEvent",
        "UpdateCalendarEvent",
        "InviteTeamMember",
        "InviteOutsideTeamMember",
        "CallConnection",
        "PublishApp",
    ] {
        assert!(sends_outward("macro", tool, &none), "{tool}");
    }
    assert!(sends_outward(
        "macro",
        "CreateCalendarEvent",
        &serde_json::json!({"attendees":[{"email":"ada@example.com"}]})
    ));
    assert!(!sends_outward(
        "macro",
        "CreateCalendarEvent",
        &serde_json::json!({"attendees":[]})
    ));
    assert!(sends_outward(
        "macro",
        "ChangeBooking",
        &serde_json::json!({"change":{"action":"cancel"}})
    ));
    assert!(!sends_outward(
        "macro",
        "ChangeBooking",
        &serde_json::json!({"change":{"action":"attendance","attendance":"attended"}})
    ));
    assert!(sends_outward(
        "macro",
        "UpdateSharing",
        &serde_json::json!({"linkScope":"public"})
    ));
    assert!(!sends_outward(
        "macro",
        "UpdateSharing",
        &serde_json::json!({"linkScope":"team"})
    ));
    assert!(sends_outward(
        "macro",
        "SetFormAccess",
        &serde_json::json!({"intent":{"draft":{"audience":"public"}}})
    ));
    for tool in [
        "CreateDocument",
        "QueryDatabase",
        "EditContact",
        "AddToPipeline",
        "SendChannelMessage",
        "ExecuteCode",
        "SendEmail",
        "ListEmails",
    ] {
        assert!(!sends_outward("macro", tool, &none), "{tool}");
    }
    // Any write to a connected app or a custom server leaves; reads stay.
    assert!(sends_outward(
        "gohighlevel",
        "GOHIGHLEVEL_CREATE_CONTACT",
        &none
    ));
    assert!(sends_outward("custom-abc", "send_message", &none));
    // A custom server's names prove nothing: even a read-named tool asks.
    assert!(sends_outward("custom-abc", "get_contacts", &none));
    assert!(
        sends_outward("shopify", "do_something", &none),
        "unknown names fail closed"
    );
    assert!(!sends_outward(
        "gohighlevel",
        "GOHIGHLEVEL_GET_CONTACTS",
        &none
    ));
}

#[tokio::test]
async fn approving_for_good_also_approves_what_that_person_is_already_waiting_on() {
    let (service, store, announcer) = service();
    let session = AgentSessionId::new();
    let (first, first_id) =
        waiting_in_process(&service, &store, &announcer, in_process(session)).await;
    let (second, _) = waiting_in_process(&service, &store, &announcer, in_process(session)).await;
    let other_tool = InProcessCall {
        tool_name: "SendEmail".to_owned(),
        ..in_process(session)
    };
    let (other_tool, other_id) = waiting_in_process(&service, &store, &announcer, other_tool).await;

    service
        .answer(
            session,
            first_id,
            ApprovalAnswer::ApproveAndRemember,
            &owner(),
        )
        .await
        .unwrap();

    assert_eq!(first.await.unwrap().unwrap(), ToolApprovalStatus::Approved);
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), second)
            .await
            .expect("the second call to the same tool did not need its own click")
            .unwrap()
            .unwrap(),
        ToolApprovalStatus::Approved
    );
    assert_eq!(
        store.get(other_id).await.unwrap().unwrap().status,
        ToolApprovalStatus::Pending,
        "a call it does not cover still waits"
    );
    other_tool.abort();
}

#[tokio::test]
async fn only_the_owner_approves_for_good_and_never_for_a_bot() {
    let (service, store, announcer) = service();
    let session = AgentSessionId::new();
    let (waiting, id) = waiting_in_process(&service, &store, &announcer, in_process(session)).await;
    assert!(matches!(
        service
            .answer(session, id, ApprovalAnswer::ApproveAndRemember, &asker())
            .await,
        Err(ToolApprovalError::NotOwner)
    ));
    waiting.abort();

    let from_a_bot = InProcessCall {
        prompter: TurnPrompter {
            kind: agent_session::domain::model::PrompterKind::User,
            action_id: AgentActionId::mint(),
            user: None,
            client: None,
        },
        ..in_process(session)
    };
    let (waiting, id) = waiting_in_process(&service, &store, &announcer, from_a_bot).await;
    assert!(
        matches!(
            service
                .answer(session, id, ApprovalAnswer::ApproveAndRemember, &owner())
                .await,
            Err(ToolApprovalError::NobodyToRemember)
        ),
        "there is no person to remember"
    );
    assert_eq!(
        store.get(id).await.unwrap().unwrap().status,
        ToolApprovalStatus::Pending,
        "and the call still waits for a plain answer"
    );
    waiting.abort();
}

#[test]
fn every_named_delete_on_macro_always_asks() {
    let none = serde_json::json!({});
    for tool in [
        "MoveToTrash",
        "DropDraft",
        "DisconnectConnection",
        "DeleteBot",
        "DeleteCalendarEvent",
        "DeleteCallRecord",
        "DeleteChannel",
        "DeleteChannelMessage",
        "DeleteComment",
        "DeleteDashboard",
        "DeleteDatabaseView",
        "DeleteEmailDraft",
        "DeleteImportEntity",
        "DeleteInitiative",
        "DeleteRoutine",
        "DeleteTag",
        "RemoveFromPipeline",
        "RemoveMember",
    ] {
        assert!(deletes(MACRO_SERVER_SLUG, tool, &none), "{tool}");
    }
    for tool in [
        "ListEmails",
        "EditDocument",
        "CreateTag",
        "RestoreFromTrash",
    ] {
        assert!(!deletes(MACRO_SERVER_SLUG, tool, &none), "{tool}");
    }
    assert!(
        !deletes("google_drive", "DeleteFile", &none),
        "connected apps keep their own rules"
    );
}

#[test]
fn a_database_query_asks_only_when_it_deletes() {
    let sql = |sql: &str| serde_json::json!({ "sql": sql });
    for deleting in [
        "DELETE FROM \"Leads\" WHERE id = 1",
        "delete from leads",
        "DROP TABLE leads",
        "ALTER TABLE leads DROP COLUMN email",
        "truncate leads",
    ] {
        assert!(
            deletes(MACRO_SERVER_SLUG, "QueryDatabase", &sql(deleting)),
            "{deleting}"
        );
    }
    for keeping in [
        "SELECT * FROM leads",
        "UPDATE leads SET deleted_at = now()",
        "INSERT INTO leads (name) VALUES ('Dropbox')",
        // Rows labelled for deletion are updated, not deleted: the words a
        // statement quotes are data, not its verb.
        "UPDATE leads SET stage = 'Won' WHERE name = 'TEST delete me'",
        "UPDATE leads SET \"Drop-off Date\" = '2026-11-03' WHERE name = 'Pat'",
        "UPDATE leads SET notes = NULL WHERE name = 'Remove after test'",
    ] {
        assert!(
            !deletes(MACRO_SERVER_SLUG, "QueryDatabase", &sql(keeping)),
            "{keeping}"
        );
    }
}

#[tokio::test]
async fn a_delete_is_never_approved_for_good() {
    let (service, store, announcer) = service();
    let session = AgentSessionId::new();
    let trash = || InProcessCall {
        tool_name: "MoveToTrash".to_owned(),
        ..in_process(session)
    };
    let (waiting, id) = waiting_in_process(&service, &store, &announcer, trash()).await;
    let approved = service
        .answer(session, id, ApprovalAnswer::ApproveAndRemember, &owner())
        .await
        .unwrap();
    assert_eq!(approved.status, ToolApprovalStatus::Approved);
    assert!(!approved.remembered, "a delete is approved once");
    assert_eq!(
        waiting.await.unwrap().unwrap(),
        ToolApprovalStatus::Approved
    );

    let (again, _) = waiting_in_process(&service, &store, &announcer, trash()).await;
    again.abort();
    assert_eq!(store.all().len(), 2, "the next delete asks again");
}

#[tokio::test]
async fn approving_a_query_for_good_does_not_cover_a_deleting_query() {
    let (service, store, announcer) = service();
    let session = AgentSessionId::new();
    let query = |sql: &str| InProcessCall {
        tool_name: "QueryDatabase".to_owned(),
        arguments: serde_json::json!({ "sql": sql }),
        ..in_process(session)
    };
    let (waiting, id) = waiting_in_process(&service, &store, &announcer, query("SELECT 1")).await;
    service
        .answer(session, id, ApprovalAnswer::ApproveAndRemember, &owner())
        .await
        .unwrap();
    waiting.await.unwrap().unwrap();

    assert_eq!(
        service.hold_in_process(query("SELECT 2")).await.unwrap(),
        ToolApprovalStatus::Approved,
        "reads stay remembered"
    );
    let (deleting, _) =
        waiting_in_process(&service, &store, &announcer, query("DELETE FROM leads")).await;
    deleting.abort();
    assert_eq!(store.all().len(), 2, "the deleting query was held");
}

/// Ask first asks before Macro tools that change things, and never before
/// one that only reads.
#[test]
fn ask_first_covers_macro_changes_and_never_reads() {
    let none = serde_json::Value::Null;
    for change in [
        "CreateDocument",
        "EditDocument",
        "SendChannelMessage",
        "CreateCalendarEvent",
        "UpdateSharing",
        "InviteTeamMember",
        // Not yet classified: fails closed.
        "SomeToolAddedLater",
    ] {
        assert!(changes_things(MACRO_SERVER_SLUG, change, &none), "{change}");
    }
    for read in [
        "ReadContent",
        "ListEntities",
        "ContentSearch",
        "GetThread",
        "DescribeDatabase",
    ] {
        assert!(!changes_things(MACRO_SERVER_SLUG, read, &none), "{read}");
    }
    // Tools that use nobody's access, and the program runner, whose calls
    // are asked about one by one.
    for exempt in ["WebSearch", "WebFetch", "SelfKnowledge", "ExecuteCode"] {
        assert!(
            !changes_things(MACRO_SERVER_SLUG, exempt, &none),
            "{exempt}"
        );
    }
}

/// A `QueryDatabase` read runs; anything that may write asks, and a call
/// with no SQL asks.
#[test]
fn ask_first_reads_query_database_sql() {
    let sql = |sql: &str| serde_json::json!({ "sql": sql });
    for read in [
        "SELECT * FROM deals",
        "with t as (select 1) select * from t",
        "SELECT 1; SELECT 2;",
        "EXPLAIN SELECT id FROM deals",
    ] {
        assert!(
            !changes_things(MACRO_SERVER_SLUG, "QueryDatabase", &sql(read)),
            "{read}"
        );
    }
    for write in [
        "INSERT INTO deals VALUES (1)",
        "update deals set x = 1",
        "SELECT 1; DELETE FROM deals",
        "SELECT * INTO copy FROM deals",
        "WITH gone AS (DELETE FROM deals RETURNING *) SELECT * FROM gone",
        "CREATE TABLE t (id int)",
        "REPLACE INTO deals VALUES (1)",
        "",
    ] {
        assert!(
            changes_things(MACRO_SERVER_SLUG, "QueryDatabase", &sql(write)),
            "{write}"
        );
    }
    assert!(changes_things(
        MACRO_SERVER_SLUG,
        "QueryDatabase",
        &serde_json::Value::Null
    ));
}

/// A connected app's tool changes things unless its name says it reads.
#[test]
fn ask_first_covers_connected_app_writes() {
    let none = serde_json::Value::Null;
    for write in ["send_email", "create_issue", "update_deal", "do_the_thing"] {
        assert!(changes_things("linear", write, &none), "{write}");
    }
    for read in ["list_issues", "get_deal", "search_messages"] {
        assert!(!changes_things("linear", read, &none), "{read}");
    }
}

/// The owner's own turn: deletes ask either way; other changes ask only
/// with Ask first on; reads never. A turn somebody else prompted is held
/// whatever the owner chose.
#[test]
fn approval_prompter_follows_ask_first_only_in_the_owners_turn() {
    use crate::domain::model::{SessionGrant, SessionOrigin, TurnPrompter};
    let owner = owner();
    let other = MacroUserIdStr::try_from_email("other@example.com").unwrap();
    let grant = |prompter: &MacroUserIdStr<'static>| SessionGrant {
        session: AgentSessionId::new(),
        owner: owner.clone(),
        agent: bot_id::BotId::TEST_A,
        repo: None,
        code_project: None,
        mcp_servers: Vec::new(),
        prompter: Some(TurnPrompter {
            kind: agent_session::domain::model::PrompterKind::User,
            action_id: agent_runtime_protocol::domain::action::AgentActionId::mint(),
            user: Some(prompter.clone()),
            client: None,
        }),
        billing: agent_session::domain::model::SessionBilling::default(),
        origin: SessionOrigin::Other,
        unattended: false,
    };
    let none = serde_json::Value::Null;
    let own = grant(&owner);
    assert!(
        own.approval_prompter(MACRO_SERVER_SLUG, "CreateDocument", &none, true)
            .is_some()
    );
    assert!(
        own.approval_prompter(MACRO_SERVER_SLUG, "CreateDocument", &none, false)
            .is_none()
    );
    assert!(
        own.approval_prompter(MACRO_SERVER_SLUG, "MoveToTrash", &none, false)
            .is_some()
    );
    assert!(
        own.approval_prompter(MACRO_SERVER_SLUG, "MoveToTrash", &none, true)
            .is_some()
    );
    assert!(
        own.approval_prompter(MACRO_SERVER_SLUG, "ReadContent", &none, true)
            .is_none()
    );
    assert!(own.ask_first_applies(MACRO_SERVER_SLUG, "CreateDocument", &none));
    assert!(!own.ask_first_applies(MACRO_SERVER_SLUG, "ReadContent", &none));

    let theirs = grant(&other);
    assert!(!theirs.ask_first_applies(MACRO_SERVER_SLUG, "CreateDocument", &none));
    for ask_first in [true, false] {
        assert!(
            theirs
                .approval_prompter(MACRO_SERVER_SLUG, "ReadContent", &none, ask_first)
                .is_some()
        );
        assert!(
            theirs
                .approval_prompter(MACRO_SERVER_SLUG, "CreateDocument", &none, ask_first)
                .is_some()
        );
    }
}

/// Only exact, known reads skip a card; a name that merely sounds like a
/// read, or an app's own read-only hint, does not.
#[test]
fn only_known_reads_are_reads() {
    use crate::domain::approval::known_read;
    for (app, read) in [
        ("github", "github_get_a_repository"),
        ("github", "GITHUB_GET_THE_AUTHENTICATED_USER"),
        ("linear", "list_issues"),
        ("notion", "notion-search"),
    ] {
        assert!(known_read(app, read, None), "{app} {read}");
    }
    for (app, unknown) in [
        ("github", "get_and_email_report"),
        ("github", "fetch_url"),
        ("github", "searchFiles"),
        ("github", "github_preview_merge"),
        ("github", ""),
        // A listed name on another app is not a known read there.
        ("shopify", "list_issues"),
        ("mailchimp", "get_me"),
        ("custom-abc", "list_users"),
    ] {
        assert!(!known_read(app, unknown, None), "{app} {unknown}");
    }
    let read_only = serde_json::json!({ "readOnlyHint": true });
    assert!(!known_read(
        "github",
        "github_preview_merge",
        Some(&read_only)
    ));
    let destructive = serde_json::json!({ "destructiveHint": true });
    assert!(!known_read(
        "github",
        "github_get_a_repository",
        Some(&destructive)
    ));
    let none = serde_json::json!({});
    assert!(sends_outward("github", "get_and_email_report", &none));
    assert!(sends_outward("macro", "AddDomainRecords", &none));
    assert!(!sends_outward("github", "github_get_a_repository", &none));
}

/// Adding a custom MCP server always asks and is never remembered, like a
/// delete; only Macro's own tool counts, and a connected app's tool of the
/// same name does not.
#[test]
fn adding_an_outside_system_always_asks() {
    use super::{adds_outside_system, always_asks};
    let none = serde_json::Value::Null;
    assert!(adds_outside_system(MACRO_SERVER_SLUG, "ConnectMcpServer"));
    assert!(always_asks(MACRO_SERVER_SLUG, "ConnectMcpServer", &none));
    // Security review (HIGH): sharing hands out the owner's sign-in, so it
    // always asks too, and is never remembered.
    assert!(adds_outside_system(MACRO_SERVER_SLUG, "ShareMcpServer"));
    assert!(always_asks(MACRO_SERVER_SLUG, "ShareMcpServer", &none));
    assert!(!always_asks(MACRO_SERVER_SLUG, "UnshareMcpServer", &none));
    assert!(always_asks(MACRO_SERVER_SLUG, "MoveToTrash", &none));
    assert!(!always_asks(MACRO_SERVER_SLUG, "ListConnections", &none));
    assert!(!adds_outside_system("linear", "ConnectMcpServer"));
}

#[test]
fn a_custom_connection_change_always_gets_a_card_and_a_read_does_not() {
    let read = serde_json::json!({"connectionId": "c", "path": "/v1/items"});
    let get = serde_json::json!({"connectionId": "c", "method": "GET", "path": "/v1/items"});
    let head = serde_json::json!({"connectionId": "c", "method": "HEAD", "path": "/v1/items"});
    for reading in [&read, &get, &head] {
        assert!(!sends_outward(
            MACRO_SERVER_SLUG,
            CALL_CUSTOM_CONNECTION,
            reading
        ));
        assert!(!changes_things(
            MACRO_SERVER_SLUG,
            CALL_CUSTOM_CONNECTION,
            reading
        ));
        assert!(!never_standing(
            MACRO_SERVER_SLUG,
            CALL_CUSTOM_CONNECTION,
            reading
        ));
    }
    for method in ["POST", "PUT", "PATCH", "DELETE", "post", "TRACE"] {
        let change =
            serde_json::json!({"connectionId": "c", "method": method, "path": "/v1/items"});
        assert!(
            sends_outward(MACRO_SERVER_SLUG, CALL_CUSTOM_CONNECTION, &change),
            "{method}"
        );
        assert!(changes_things(
            MACRO_SERVER_SLUG,
            CALL_CUSTOM_CONNECTION,
            &change
        ));
        assert!(never_standing(
            MACRO_SERVER_SLUG,
            CALL_CUSTOM_CONNECTION,
            &change
        ));
    }
    // A method that is not text cannot pass for a read.
    let odd = serde_json::json!({"connectionId": "c", "method": 1, "path": "/v1/items"});
    assert!(sends_outward(
        MACRO_SERVER_SLUG,
        CALL_CUSTOM_CONNECTION,
        &odd
    ));
    // Listing calls nothing.
    assert!(MACRO_READS.contains(&"ListCustomConnections"));
    assert!(!changes_things(
        MACRO_SERVER_SLUG,
        "ListCustomConnections",
        &serde_json::json!({})
    ));
}
