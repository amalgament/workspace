//! The sandbox model route: off unless configured, the session token is the
//! only credential it takes, the payer is the session's owner whatever the
//! request claims, a model the workspace does not offer is refused before
//! anything is sent, and only the body goes on.

use super::*;
use crate::domain::model::ModelPayer;
use crate::domain::ports::MeteredModels;

const OFFERED: &str = "claude-haiku-4-5";

/// Records what it was asked to send and for whom, offering only
/// [`OFFERED`].
#[derive(Default)]
struct SpyModels {
    forwarded: Mutex<Vec<(ModelPayer, bytes::Bytes)>>,
}

impl SpyModels {
    fn forwarded(&self) -> Vec<(ModelPayer, bytes::Bytes)> {
        self.forwarded.lock().expect("lock").clone()
    }
}

#[async_trait::async_trait]
impl MeteredModels for SpyModels {
    fn offers(&self, model: &str) -> bool {
        model == OFFERED
    }

    async fn forward(
        &self,
        payer: &ModelPayer,
        body: bytes::Bytes,
    ) -> Result<ProxyResponse, EgressError> {
        self.forwarded
            .lock()
            .expect("lock")
            .push((payer.clone(), body));
        Ok(http::Response::new(empty_body()))
    }
}

type Service = EgressServiceImpl<StubSessions, SpyCredentials, SpyGithubTokens, SpyForwarder>;

fn service(sessions: StubSessions, models: Option<Arc<SpyModels>>) -> Service {
    let service = EgressServiceImpl::new(
        sessions,
        SpyCredentials::knowing(),
        SpyGithubTokens::default(),
        SpyForwarder::answering(&[]),
    );
    service.with_metered_models(models.map(|models| models as Arc<dyn MeteredModels>))
}

fn token() -> SessionToken {
    SessionToken::new("sandbox-session-token")
}

/// A Messages request for `model`, carrying the headers a caller might use
/// to pass itself off as someone else or to reach the gateway on its own key.
fn model_request(model: &str) -> (ProxyRequest, bytes::Bytes) {
    let body = bytes::Bytes::from(
        serde_json::json!({
            "model": model,
            "max_tokens": 50,
            "metadata": {"user_id": "someone-else@macro.com"},
            "messages": [{"role": "user", "content": "hi"}],
        })
        .to_string(),
    );
    let mut request = http::Request::new(
        Full::new(body.clone())
            .map_err(|never| match never {})
            .boxed_unsync(),
    );
    *request.method_mut() = Method::POST;
    *request.headers_mut() = header_map(&[
        ("authorization", "Bearer sandbox-session-token"),
        ("x-api-key", "sk-callers-own-key"),
        ("x-amalgament-payer", "someone-else@macro.com"),
        ("x-amalgament-team", "another-team"),
        ("x-internal-macro-user-id", "someone-else@macro.com"),
    ]);
    (request, body)
}

#[tokio::test]
async fn model_route_is_unroutable_when_off() {
    let service = service(StubSessions::granting(), None);
    let (request, _) = model_request(OFFERED);
    let refused = service.proxy_model(&token(), request).await;
    assert!(matches!(refused, Err(EgressError::Unroutable(_))));
}

/// The router mounts the model route only for a service that serves it, so
/// off is the absence of the route, not a refusal from it.
#[test]
fn model_route_is_served_only_with_metered_models() {
    assert!(!service(StubSessions::granting(), None).serves_models());
    let models = Arc::new(SpyModels::default());
    assert!(service(StubSessions::granting(), Some(models)).serves_models());
}

#[tokio::test]
async fn model_call_is_charged_to_the_session_owner_whatever_it_claims() {
    let sessions = StubSessions::granting();
    let grant = sessions.0.clone().expect("granting");
    let models = Arc::new(SpyModels::default());
    let service = service(sessions, Some(Arc::clone(&models)));

    let (request, body) = model_request(OFFERED);
    service
        .proxy_model(&token(), request)
        .await
        .expect("an offered model is forwarded");

    let forwarded = models.forwarded();
    assert_eq!(forwarded.len(), 1);
    let (payer, sent) = &forwarded[0];
    assert_eq!(payer.owner, owner());
    assert_eq!(payer.session, grant.session);
    // Only the body goes on, unchanged: none of the caller's headers can.
    assert_eq!(sent, &body);
}

/// A runtime sends several model requests per turn, each its own funded run;
/// the payer names the turn the grant says is running, so they can be tied
/// back to the answer. Before any turn there is none.
#[tokio::test]
async fn model_call_names_the_running_turn() {
    let sessions = prompted_by(Some(owner()));
    let turn = sessions
        .0
        .as_ref()
        .expect("granting")
        .prompter
        .as_ref()
        .map(|prompter| prompter.action_id);
    let models = Arc::new(SpyModels::default());
    let in_turn = service(sessions, Some(Arc::clone(&models)));
    let (request, _) = model_request(OFFERED);
    in_turn
        .proxy_model(&token(), request)
        .await
        .expect("an offered model is forwarded");
    assert_eq!(models.forwarded()[0].0.turn, turn);
    assert!(turn.is_some());

    let models = Arc::new(SpyModels::default());
    let before_any_turn = service(StubSessions::granting(), Some(Arc::clone(&models)));
    let (request, _) = model_request(OFFERED);
    before_any_turn
        .proxy_model(&token(), request)
        .await
        .expect("an offered model is forwarded");
    assert_eq!(models.forwarded()[0].0.turn, None);
}

#[tokio::test]
async fn model_not_offered_is_refused_before_anything_is_sent() {
    let models = Arc::new(SpyModels::default());
    let service = service(StubSessions::granting(), Some(Arc::clone(&models)));

    let (request, _) = model_request("claude-opus-5-5");
    let refused = service.proxy_model(&token(), request).await;
    assert!(
        matches!(refused, Err(EgressError::ModelNotOffered(model)) if model == "claude-opus-5-5")
    );
    assert!(models.forwarded().is_empty());
}

#[tokio::test]
async fn model_call_needs_a_live_session_token() {
    let models = Arc::new(SpyModels::default());
    let service = service(StubSessions::refusing(), Some(Arc::clone(&models)));

    let (request, _) = model_request(OFFERED);
    let refused = service.proxy_model(&token(), request).await;
    assert!(matches!(refused, Err(EgressError::Unauthenticated(_))));
    assert!(models.forwarded().is_empty());
}

#[tokio::test]
async fn model_request_that_is_not_a_messages_request_is_refused() {
    let models = Arc::new(SpyModels::default());
    let service = service(StubSessions::granting(), Some(Arc::clone(&models)));

    for body in ["not json", r#"{"max_tokens":5}"#] {
        let refused = service.proxy_model(&token(), json_request(body)).await;
        assert!(
            matches!(refused, Err(EgressError::ModelRequestRefused(_))),
            "{body}"
        );
    }
    let refused = service
        .proxy_model(&token(), request(Method::GET, &[]))
        .await;
    assert!(matches!(refused, Err(EgressError::MethodNotAllowed(_))));
    assert!(models.forwarded().is_empty());
}

#[tokio::test]
async fn model_call_from_a_non_billable_session_is_refused_with_nothing_sent() {
    let StubSessions(Ok(mut grant)) = StubSessions::granting() else {
        unreachable!("granting grants");
    };
    grant.billing = agent_session::domain::model::SessionBilling::NonBillable;
    let models = Arc::new(SpyModels::default());
    let service = service(StubSessions(Ok(grant)), Some(Arc::clone(&models)));

    let (request, _) = model_request(OFFERED);
    let refused = service.proxy_model(&token(), request).await;
    assert!(matches!(refused, Err(EgressError::ModelNotBillable)));
    assert!(models.forwarded().is_empty());
}
