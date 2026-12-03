//! A reviewed send at the outside-action meter. Each case builds the request
//! the review path builds (`review_request`), reads its origin as the tool
//! dispatch does, and runs it through the dispatch's own wrapper
//! (`ai_toolset::outside::metered`) and the real meter adapter, against a
//! stand-in for the authentication service that records every admission.
use super::*;
use crate::outside_actions::{
    AuthOutsideActions, SessionOrigin, SessionOrigins, UNATTENDED_AWAITS_APPROVAL, origin_of,
};
use agent_runtime_protocol::domain::action::AgentActionId;
use agent_session::domain::model::{PrompterKind, SessionSource, TurnPrompter};
use ai_toolset::outside::{CallOrigin, OutsideActionMeter};
use authentication_service_client::AuthServiceClient;
use macro_user_id::cowlike::CowLike;
use std::sync::Mutex;
use uuid::Uuid;

const SESSION: u128 = 7;
const TURN: u128 = 4;

fn account_holder() -> MacroUserIdStr<'static> {
    MacroUserIdStr::parse_from_str("macro|reviews@macro.local")
        .unwrap()
        .into_owned()
}

fn session() -> AgentSessionId {
    AgentSessionId::new_from_uuid(Uuid::from_u128(SESSION))
}

/// The session record the meter reads, and the sessions it was asked about.
struct Origins {
    origin: SessionOrigin,
    asked: Mutex<Vec<AgentSessionId>>,
}

#[async_trait]
impl SessionOrigins for Origins {
    async fn origin(&self, session: AgentSessionId) -> anyhow::Result<SessionOrigin> {
        self.asked.lock().unwrap().push(session);
        Ok(self.origin)
    }
}

/// A session of `source` in a turn its account holder prompted, which is the
/// only turn `DecideReview` accepts.
fn prompted_by_the_person(source: SessionSource) -> SessionOrigin {
    origin_of(
        source,
        Some(&TurnPrompter {
            kind: PrompterKind::User,
            action_id: AgentActionId::from_uuid(Uuid::from_u128(TURN)),
            user: Some(account_holder()),
            client: None,
        }),
    )
}

/// The authentication service's admission route: unattended work is refused
/// pending the owner's approval, and every request's body is kept.
async fn admissions(seen: Arc<Mutex<Vec<serde_json::Value>>>) -> String {
    let app = axum::Router::new().route(
        "/internal/amalgament/outside-actions/admit",
        axum::routing::post(move |axum::Json(body): axum::Json<serde_json::Value>| {
            let seen = seen.clone();
            async move {
                let unattended = body["requireAcknowledgement"] == serde_json::Value::Bool(true);
                seen.lock().unwrap().push(body);
                axum::Json(if unattended {
                    serde_json::json!({ "linked": true, "allowed": false, "acknowledged": false, "reason": "unattended_awaits_approval" })
                } else {
                    serde_json::json!({ "linked": true, "allowed": true, "acknowledged": false })
                })
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://{address}")
}

/// What one reviewed send met at the meter.
struct Metered {
    /// The send ran, or the refusal the caller reads.
    outcome: Result<(), String>,
    /// How many times the send itself ran.
    sends: usize,
    /// Every admission the authentication service received.
    admissions: Vec<serde_json::Value>,
    /// The sessions whose record the meter read.
    asked: Vec<AgentSessionId>,
}

/// Submit one reviewed `SendEmail` as `submitter`, in a session whose record
/// reads `record`.
async fn send_reviewed(submitter: ReviewSubmitter, record: SessionOrigin) -> Metered {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let origins = Arc::new(Origins {
        origin: record,
        asked: Mutex::default(),
    });
    let meter: Arc<dyn OutsideActionMeter> = Arc::new(AuthOutsideActions::new(
        Arc::new(AuthServiceClient::new(
            "key".into(),
            admissions(seen.clone()).await,
        )),
        origins.clone(),
        true,
    ));
    let user = account_holder();
    let request = review_request(&user, submitter);
    let sends = Mutex::new(0_usize);
    let outcome = ai_toolset::outside::metered(
        Some(&meter),
        &user,
        request.outside_origin(),
        "SendEmail",
        &serde_json::json!({}),
        async {
            *sends.lock().unwrap() += 1;
            Ok(())
        },
    )
    .await
    .map_err(|error| error.description);
    let admissions = seen.lock().unwrap().clone();
    let asked = origins.asked.lock().unwrap().clone();
    Metered {
        outcome,
        sends: sends.into_inner().unwrap(),
        admissions,
        asked,
    }
}

#[test]
fn each_submitter_reaches_the_meter_as_who_is_behind_it() {
    let user = account_holder();
    let id = session().to_string();

    assert_eq!(
        review_request(&user, ReviewSubmitter::Person).outside_origin(),
        CallOrigin::Person
    );
    assert_eq!(
        review_request(&user, ReviewSubmitter::Chat(session())).outside_origin(),
        CallOrigin::Session(&id)
    );
    assert_eq!(
        review_request(&user, ReviewSubmitter::Other).outside_origin(),
        CallOrigin::Unattended
    );
}

#[tokio::test]
async fn a_chat_approval_in_a_session_the_person_prompted_needs_no_owner_approval() {
    let met = send_reviewed(
        ReviewSubmitter::Chat(session()),
        prompted_by_the_person(SessionSource::User),
    )
    .await;

    assert_eq!(met.outcome, Ok(()));
    assert_eq!(met.sends, 1);
    // The session's own record decided, and it was this session's.
    assert_eq!(met.asked, vec![session()]);
    assert_eq!(met.admissions.len(), 1);
    assert_eq!(met.admissions[0]["requireAcknowledgement"], false);
    // The turn is the run, so the session's per-run limit applies.
    assert_eq!(
        met.admissions[0]["runId"],
        Uuid::from_u128(TURN).to_string()
    );
}

#[tokio::test]
async fn a_chat_approval_in_a_routines_session_waits_for_the_owners_approval() {
    let met = send_reviewed(
        ReviewSubmitter::Chat(session()),
        prompted_by_the_person(SessionSource::Routine),
    )
    .await;

    assert_eq!(met.outcome, Err(UNATTENDED_AWAITS_APPROVAL.to_owned()));
    assert_eq!(met.sends, 0);
    assert_eq!(met.asked, vec![session()]);
    assert_eq!(met.admissions.len(), 1);
    assert_eq!(met.admissions[0]["requireAcknowledgement"], true);
}

#[tokio::test]
async fn a_card_submit_in_the_persons_own_session_is_attended() {
    // The session's record is never read: even a routine's session does not
    // make the person's own click unattended.
    let met = send_reviewed(
        ReviewSubmitter::Person,
        prompted_by_the_person(SessionSource::Routine),
    )
    .await;

    assert_eq!(met.outcome, Ok(()));
    assert_eq!(met.sends, 1);
    assert!(met.asked.is_empty());
    assert_eq!(met.admissions.len(), 1);
    assert_eq!(met.admissions[0]["requireAcknowledgement"], false);
}

#[tokio::test]
async fn a_card_submit_with_a_key_or_token_waits_for_the_owners_approval() {
    // The session's record is never read: a person's session does not make
    // a key or token attended.
    let met = send_reviewed(
        ReviewSubmitter::Other,
        prompted_by_the_person(SessionSource::User),
    )
    .await;

    assert_eq!(met.outcome, Err(UNATTENDED_AWAITS_APPROVAL.to_owned()));
    assert_eq!(met.sends, 0);
    assert!(met.asked.is_empty());
    assert_eq!(met.admissions.len(), 1);
    assert_eq!(met.admissions[0]["requireAcknowledgement"], true);
}
