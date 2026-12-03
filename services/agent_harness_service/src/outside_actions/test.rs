use super::*;

fn admission(
    linked: bool,
    allowed: bool,
    action: Option<Uuid>,
    reason: Option<OutsideActionDenial>,
) -> OutsideActionAdmission {
    OutsideActionAdmission {
        linked,
        allowed,
        action_id: action,
        acknowledged: false,
        reason,
    }
}

#[test]
fn an_unlinked_user_is_refused_where_a_link_is_required() {
    let unlinked = admission(false, true, None, None);
    assert_eq!(
        decide(&unlinked, true),
        OutsideAdmit::Refuse(NOT_LINKED.to_owned())
    );
    assert_eq!(decide(&unlinked, false), OutsideAdmit::Run { action: None });
}

#[test]
fn an_allowed_call_runs_with_its_charge() {
    let action = Uuid::from_u128(9);
    assert_eq!(
        decide(&admission(true, true, Some(action), None), true),
        OutsideAdmit::Run {
            action: Some(action)
        }
    );
    assert_eq!(
        decide(&admission(true, true, None, None), true),
        OutsideAdmit::Run { action: None }
    );
}

#[test]
fn every_refusal_says_nothing_was_sent_and_why() {
    for (reason, text) in [
        (OutsideActionDenial::PurchaseRequired, PURCHASE_REQUIRED),
        (
            OutsideActionDenial::AcknowledgementRequired,
            ACKNOWLEDGEMENT_REQUIRED,
        ),
        (OutsideActionDenial::DailyCapReached, DAILY_CAP),
        (OutsideActionDenial::RunCapReached, RUN_CAP),
        (
            OutsideActionDenial::UnattendedAwaitsApproval,
            UNATTENDED_AWAITS_APPROVAL,
        ),
        (OutsideActionDenial::NoCredit, NO_CREDIT),
        (OutsideActionDenial::LimitReached, LIMIT_REACHED),
        (OutsideActionDenial::NotMember, NOT_MEMBER),
        (OutsideActionDenial::NotChargedYet, NOT_CHARGED_YET),
        (OutsideActionDenial::SupportNoBudget, SUPPORT_NO_BUDGET),
        (OutsideActionDenial::SelfOnlyLimitReached, SELF_ONLY_LIMIT),
    ] {
        assert_eq!(
            decide(&admission(true, false, None, Some(reason)), true),
            OutsideAdmit::Refuse(text.to_owned())
        );
        assert!(
            text.starts_with("Nothing was sent.") || text.starts_with("Nothing was changed."),
            "{text}"
        );
    }
    assert!(DAILY_CAP.contains("midnight UTC"));
    // Before a purchase: a plain next step, never a code.
    assert!(!PURCHASE_REQUIRED.contains("PURCHASE_REQUIRED"));
    for text in [PURCHASE_REQUIRED, SELF_ONLY_LIMIT] {
        assert!(text.contains("do it yourself in the app"), "{text}");
        assert!(
            text.contains("https://account.amalgament.com/billing"),
            "{text}"
        );
    }
    // A refusal with no reason is still a refusal.
    assert!(matches!(
        decide(&admission(true, false, None, None), true),
        OutsideAdmit::Refuse(_)
    ));
}

// The unattended check, end to end through the adapter: the session's
// record decides, and a routine's call waits for the owner's approval on
// both the egress port and the native-tool port.

use ai_toolset::outside::Reach;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use agent_runtime_protocol::domain::action::AgentActionId;
use agent_session::domain::model::{AgentSessionId, PrompterKind, SessionSource, TurnPrompter};

#[test]
fn only_a_persons_session_prompted_by_a_person_is_attended() {
    let run = AgentActionId::from_uuid(Uuid::from_u128(4));
    let prompted = |kind| TurnPrompter {
        kind,
        action_id: run,
        user: None,
        client: None,
    };
    for (source, prompter, unattended) in [
        (
            SessionSource::User,
            Some(prompted(PrompterKind::User)),
            false,
        ),
        (SessionSource::User, None, false),
        (
            SessionSource::User,
            Some(prompted(PrompterKind::System)),
            true,
        ),
        (
            SessionSource::Routine,
            Some(prompted(PrompterKind::User)),
            true,
        ),
        (SessionSource::Routine, None, true),
        (
            SessionSource::Agent,
            Some(prompted(PrompterKind::User)),
            true,
        ),
    ] {
        let origin = origin_of(source, prompter.as_ref());
        assert_eq!(origin.unattended, unattended, "{source:?} {prompter:?}");
        assert_eq!(origin.run, prompter.map(|_| Uuid::from_u128(4)));
    }
}

struct FakeOrigins(SessionOrigin);

#[async_trait::async_trait]
impl SessionOrigins for FakeOrigins {
    async fn origin(&self, _session: AgentSessionId) -> anyhow::Result<SessionOrigin> {
        Ok(self.0)
    }
}

/// A stand-in for the authentication service's admission route: it refuses
/// unattended work until `approved`, and keeps each request's body.
async fn stand_in(approved: Arc<AtomicBool>, seen: Arc<Mutex<Vec<serde_json::Value>>>) -> String {
    let app = axum::Router::new().route(
        "/internal/amalgament/outside-actions/admit",
        axum::routing::post(move |axum::Json(body): axum::Json<serde_json::Value>| {
            let approved = approved.clone();
            let seen = seen.clone();
            async move {
                let unattended = body["requireAcknowledgement"] == serde_json::Value::Bool(true);
                seen.lock().unwrap().push(body);
                let ok = approved.load(Ordering::SeqCst);
                axum::Json(if unattended && !ok {
                    serde_json::json!({ "linked": true, "allowed": false, "acknowledged": false, "reason": "unattended_awaits_approval" })
                } else {
                    serde_json::json!({ "linked": true, "allowed": true, "acknowledged": ok })
                })
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://{address}")
}

fn routine() -> SessionOrigin {
    SessionOrigin {
        unattended: true,
        run: Some(Uuid::from_u128(4)),
    }
}

fn user() -> MacroUserIdStr<'static> {
    MacroUserIdStr::try_from_email("owner@macro.com").unwrap()
}

#[tokio::test]
async fn a_routines_egress_call_waits_for_approval_then_runs() {
    let approved = Arc::new(AtomicBool::new(false));
    let seen = Arc::new(Mutex::new(Vec::new()));
    let url = stand_in(approved.clone(), seen.clone()).await;
    let meter = AuthOutsideActions::new(
        Arc::new(AuthServiceClient::new("key".into(), url)),
        Arc::new(FakeOrigins(routine())),
        true,
    );
    let session = OutsideOrigin::Session(AgentSessionId::new_from_uuid(Uuid::from_u128(1)));
    assert_eq!(
        OutsideActions::admit(&meter, &user(), "gmail:send", session, Reach::Others)
            .await
            .unwrap(),
        OutsideAdmit::Refuse(UNATTENDED_AWAITS_APPROVAL.to_owned())
    );
    approved.store(true, Ordering::SeqCst);
    assert_eq!(
        OutsideActions::admit(&meter, &user(), "gmail:send", session, Reach::Others)
            .await
            .unwrap(),
        OutsideAdmit::Run { action: None }
    );
    // The run and the unattended flag came from the session's record.
    let seen = seen.lock().unwrap();
    assert_eq!(seen[0]["runId"], Uuid::from_u128(4).to_string());
    assert_eq!(seen[0]["requireAcknowledgement"], true);
}

#[tokio::test]
async fn a_routines_native_write_waits_for_approval_then_runs() {
    use ai_toolset::outside::{OutsideActionMeter, OutsideGate};
    let approved = Arc::new(AtomicBool::new(false));
    let seen = Arc::new(Mutex::new(Vec::new()));
    let url = stand_in(approved.clone(), seen.clone()).await;
    let meter = AuthOutsideActions::new(
        Arc::new(AuthServiceClient::new("key".into(), url)),
        Arc::new(FakeOrigins(routine())),
        true,
    );
    let session = Uuid::from_u128(1).to_string();
    assert_eq!(
        OutsideActionMeter::admit(
            &meter,
            &user(),
            "SendEmail",
            ai_toolset::outside::CallOrigin::Session(&session),
            Reach::Others
        )
        .await,
        Ok(OutsideGate::Refuse(UNATTENDED_AWAITS_APPROVAL.to_owned()))
    );
    approved.store(true, Ordering::SeqCst);
    assert_eq!(
        OutsideActionMeter::admit(
            &meter,
            &user(),
            "SendEmail",
            ai_toolset::outside::CallOrigin::Session(&session),
            Reach::Others
        )
        .await,
        Ok(OutsideGate::Run { charge: None })
    );
    // A request with a session that is not a uuid is refused, never run.
    assert_eq!(
        OutsideActionMeter::admit(
            &meter,
            &user(),
            "SendEmail",
            ai_toolset::outside::CallOrigin::Session("not-a-uuid"),
            Reach::Others
        )
        .await,
        Err(())
    );
}

#[tokio::test]
async fn a_persons_call_never_waits_and_background_work_does() {
    let approved = Arc::new(AtomicBool::new(false));
    let seen = Arc::new(Mutex::new(Vec::new()));
    let url = stand_in(approved.clone(), seen.clone()).await;
    let meter = AuthOutsideActions::new(
        Arc::new(AuthServiceClient::new("key".into(), url)),
        Arc::new(FakeOrigins(routine())),
        true,
    );
    assert_eq!(
        OutsideActions::admit(
            &meter,
            &user(),
            "gmail:send",
            OutsideOrigin::Person,
            Reach::Others
        )
        .await
        .unwrap(),
        OutsideAdmit::Run { action: None }
    );
    // No session and no person (a projection, a channel bot, a classifier):
    // unattended, so it waits for the owner's approval.
    assert_eq!(
        OutsideActions::admit(
            &meter,
            &user(),
            "gmail:send",
            OutsideOrigin::Unattended,
            Reach::Others
        )
        .await
        .unwrap(),
        OutsideAdmit::Refuse(UNATTENDED_AWAITS_APPROVAL.to_owned())
    );
    approved.store(true, Ordering::SeqCst);
    assert_eq!(
        OutsideActions::admit(
            &meter,
            &user(),
            "gmail:send",
            OutsideOrigin::Unattended,
            Reach::Others
        )
        .await
        .unwrap(),
        OutsideAdmit::Run { action: None }
    );
    let seen = seen.lock().unwrap();
    assert_eq!(seen[0]["requireAcknowledgement"], false);
    assert_eq!(seen[1]["requireAcknowledgement"], true);
}

/// A call is premium (3 credits, never free) when its app is in the most
/// expensive tier, or when the app could not be named; our own tools and
/// cheaper apps are not.
#[test]
fn premium_calls_are_the_most_expensive_tier_or_an_unknown_app() {
    assert!(super::is_premium("salesforce:SALESFORCE_CREATE_LEAD"));
    assert!(super::is_premium("quickbooks:QUICKBOOKS_CREATE_INVOICE"));
    assert!(super::is_premium("?:mcp__Mystery__DO_THING"));
    assert!(super::is_premium("some_new_app:DO_THING"));
    assert!(!super::is_premium("gmail:GMAIL_SEND_EMAIL"));
    assert!(!super::is_premium("slack:SLACK_SEND_MESSAGE"));
    assert!(!super::is_premium("asana:ASANA_CREATE_TASK"));
    assert!(!super::is_premium("SendEmail"));
}

/// An event-triggered routine (a webhook's `database.rows_added`) runs in a
/// session the scheduler records as `SessionSource::Routine`, prompted for
/// the owner (`scheduled_action`'s `a_rows_added_run_starts_a_routine_session`).
/// Its outside calls are refused until an owner approves the price.
#[tokio::test]
async fn an_event_routines_outside_call_is_refused_until_the_price_is_approved() {
    let approved = Arc::new(AtomicBool::new(false));
    let seen = Arc::new(Mutex::new(Vec::new()));
    let url = stand_in(approved.clone(), seen.clone()).await;
    let origin = origin_of(
        SessionSource::Routine,
        Some(&TurnPrompter {
            kind: PrompterKind::User,
            action_id: AgentActionId::from_uuid(Uuid::from_u128(5)),
            user: Some(user()),
            client: None,
        }),
    );
    let meter = AuthOutsideActions::new(
        Arc::new(AuthServiceClient::new("key".into(), url)),
        Arc::new(FakeOrigins(origin)),
        true,
    );
    let session = OutsideOrigin::Session(AgentSessionId::new_from_uuid(Uuid::from_u128(1)));

    assert_eq!(
        OutsideActions::admit(
            &meter,
            &user(),
            "slack:send_message",
            session,
            Reach::Others
        )
        .await
        .unwrap(),
        OutsideAdmit::Refuse(UNATTENDED_AWAITS_APPROVAL.to_owned())
    );
    assert_eq!(seen.lock().unwrap()[0]["requireAcknowledgement"], true);
}

/// Whether a call is self-only reaches the authentication service, read
/// from its arguments by the one classifier; a call that reaches others
/// sends nothing extra, as before.
#[tokio::test]
async fn a_self_only_call_is_sent_as_self_only() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let url = stand_in(Arc::new(AtomicBool::new(true)), seen.clone()).await;
    let meter: Arc<dyn ai_toolset::outside::OutsideActionMeter> =
        Arc::new(AuthOutsideActions::new(
            Arc::new(AuthServiceClient::new("key".into(), url)),
            Arc::new(FakeOrigins(routine())),
            true,
        ));
    for (tool, arguments) in [
        ("CreateCalendarEvent", serde_json::json!({"title": "Focus"})),
        (
            "CreateCalendarEvent",
            serde_json::json!({"title": "Sync", "attendees": [{"email": "a@example.com"}]}),
        ),
        ("SendEmail", serde_json::json!({"to": ["a@example.com"]})),
    ] {
        let _: ai_toolset::ToolResult<()> = ai_toolset::outside::metered(
            Some(&meter),
            &user(),
            ai_toolset::outside::CallOrigin::Person,
            tool,
            &arguments,
            async { Ok(()) },
        )
        .await;
    }
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 3);
    assert_eq!(seen[0]["selfOnly"], true);
    assert!(seen[1].get("selfOnly").is_none());
    assert!(seen[2].get("selfOnly").is_none());
}

/// The ledger's per-run limit, as the authentication service applies it
/// (100 calls per `runId`); calls without a run are not limited per run.
async fn per_run_stand_in(seen: Arc<Mutex<Vec<serde_json::Value>>>) -> String {
    let counts = Arc::new(Mutex::new(std::collections::HashMap::<String, u32>::new()));
    let app = axum::Router::new().route(
        "/internal/amalgament/outside-actions/admit",
        axum::routing::post(move |axum::Json(body): axum::Json<serde_json::Value>| {
            let (seen, counts) = (seen.clone(), counts.clone());
            async move {
                let run = body["runId"].as_str().map(str::to_owned);
                seen.lock().unwrap().push(body);
                let over = run.is_some_and(|run| {
                    let mut counts = counts.lock().unwrap();
                    let calls = counts.entry(run).or_default();
                    let over = *calls >= 100;
                    if !over {
                        *calls += 1;
                    }
                    over
                });
                axum::Json(if over {
                    serde_json::json!({ "linked": true, "allowed": false, "acknowledged": true, "reason": "run_cap_reached" })
                } else {
                    serde_json::json!({ "linked": true, "allowed": true, "acknowledged": true })
                })
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://{address}")
}

#[tokio::test]
async fn a_routine_runs_101st_outside_action_is_refused_by_its_run_limit() {
    use ai_toolset::outside::{OutsideActionMeter, OutsideGate};
    let seen = Arc::new(Mutex::new(Vec::new()));
    let url = per_run_stand_in(seen.clone()).await;
    let meter = AuthOutsideActions::new(
        Arc::new(AuthServiceClient::new("key".into(), url)),
        Arc::new(FakeOrigins(routine())),
        true,
    );
    let run = Uuid::from_u128(0x5151).to_string();
    let admit = |run: String| {
        let meter = &meter;
        async move {
            OutsideActionMeter::admit(
                meter,
                &user(),
                "outlook:OUTLOOK_CREATE_DRAFT",
                ai_toolset::outside::CallOrigin::UnattendedRun(&run),
                Reach::Others,
            )
            .await
        }
    };
    for _ in 0..100 {
        assert_eq!(admit(run.clone()).await, Ok(OutsideGate::Run { charge: None }));
    }
    assert_eq!(
        admit(run.clone()).await,
        Ok(OutsideGate::Refuse(RUN_CAP.to_owned()))
    );
    // Another run of the same routine has its own limit.
    assert_eq!(
        admit(Uuid::from_u128(0x5152).to_string()).await,
        Ok(OutsideGate::Run { charge: None })
    );
    // Every call reached the ledger as unattended work in its run.
    let seen = seen.lock().unwrap();
    assert_eq!(seen[0]["runId"], run);
    assert_eq!(seen[0]["requireAcknowledgement"], true);
    drop(seen);
    // A run id that is not a uuid is refused, never run.
    assert_eq!(admit("not-a-run".into()).await, Err(()));
}
