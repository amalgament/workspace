use std::sync::Mutex;

use agent_egress::domain::error::EgressError;
use ai_toolset::{ToolResult, ToolSetError};
use macro_user_id::user_id::MacroUserIdStr;
use uuid::Uuid;

use super::*;

/// Tools named `app_*` run on a connected app; `ok_*` succeed, others fail.
struct FakeConnectors {
    ran: Mutex<Vec<String>>,
}

impl Connectors for FakeConnectors {
    fn is_connected_app(&self, tool_name: &str) -> bool {
        tool_name.starts_with("app_")
    }
    /// `app_*` tools are HubSpot's, except `app_lost_*`, whose app is not
    /// known.
    fn app_slug(&self, tool_name: &str) -> Option<&str> {
        (tool_name.starts_with("app_") && !tool_name.starts_with("app_lost_")).then_some("hubspot")
    }
}

impl ToolSet<()> for FakeConnectors {
    fn dispatch_tool_call<'a>(
        &'a self,
        _context: (),
        _request_context: RequestContext,
        tool_name: &'a str,
        _json: &'a serde_json::Value,
    ) -> ToolCallFuture<'a> {
        self.ran.lock().unwrap().push(tool_name.to_owned());
        Box::pin(async move {
            let result: Result<ToolResult<serde_json::Value>, ToolSetError> =
                if tool_name.contains("ok") {
                    Ok(Ok(serde_json::json!({ "done": true })))
                } else {
                    Ok(Err(refused("the app said no")))
                };
            result
        })
    }
    fn request_schemas(&self) -> Option<Vec<RequestSchema>> {
        None
    }
}

struct SpyMeter {
    answer: Result<OutsideAdmit, ()>,
    admitted: Mutex<Vec<String>>,
    origins: Mutex<Vec<OutsideOrigin>>,
    finished: Mutex<Vec<(Uuid, bool)>>,
}

#[async_trait::async_trait]
impl OutsideActions for SpyMeter {
    async fn admit(
        &self,
        _user: &MacroUserIdStr<'static>,
        tool: &str,
        origin: OutsideOrigin,
        _reach: ai_toolset::outside::Reach,
    ) -> Result<OutsideAdmit, EgressError> {
        self.admitted.lock().unwrap().push(tool.to_owned());
        self.origins.lock().unwrap().push(origin);
        self.answer
            .clone()
            .map_err(|()| EgressError::Internal(rootcause::report!("down").into()))
    }
    async fn finish(&self, _user: &MacroUserIdStr<'static>, action: Uuid, succeeded: bool) {
        self.finished.lock().unwrap().push((action, succeeded));
    }
}

fn setup(answer: Result<OutsideAdmit, ()>) -> (MeteredConnectors<FakeConnectors>, Arc<SpyMeter>) {
    let meter = Arc::new(SpyMeter {
        answer,
        admitted: Mutex::default(),
        origins: Mutex::default(),
        finished: Mutex::default(),
    });
    let tools = MeteredConnectors::new(
        FakeConnectors {
            ran: Mutex::default(),
        },
        meter.clone() as Arc<dyn OutsideActions>,
    );
    (tools, meter)
}

fn request() -> RequestContext {
    RequestContext::new(MacroUserIdStr::try_from_email("person@macro.com").unwrap())
}

const CHARGE: Uuid = Uuid::from_u128(3);

#[tokio::test]
async fn a_connected_app_call_is_admitted_and_charged_only_when_it_succeeds() {
    let (tools, meter) = setup(Ok(OutsideAdmit::Run {
        action: Some(CHARGE),
    }));
    let args = serde_json::json!({});
    assert!(matches!(
        tools
            .dispatch_tool_call((), request(), "app_ok_send", &args)
            .await,
        Ok(Ok(_))
    ));
    assert!(matches!(
        tools
            .dispatch_tool_call((), request(), "app_send", &args)
            .await,
        Ok(Err(_))
    ));
    assert_eq!(
        meter.admitted.lock().unwrap().as_slice(),
        ["hubspot:app_ok_send", "hubspot:app_send"]
    );
    assert_eq!(
        meter.finished.lock().unwrap().as_slice(),
        [(CHARGE, true), (CHARGE, false)]
    );
}

#[tokio::test]
async fn a_refused_or_unanswered_call_never_runs_and_the_model_is_told() {
    for (answer, text) in [
        (
            Ok(OutsideAdmit::Refuse("Nothing was sent. Limit.".to_owned())),
            "Nothing was sent. Limit.",
        ),
        (Err(()), PAUSED),
    ] {
        let (tools, _meter) = setup(answer);
        let result = tools
            .dispatch_tool_call((), request(), "app_ok_send", &serde_json::json!({}))
            .await;
        match result {
            Ok(Err(error)) => assert_eq!(error.description, text),
            _ => panic!("expected a refusal"),
        }
        assert!(tools.inner.ran.lock().unwrap().is_empty());
    }
}

#[tokio::test]
async fn a_person_connected_server_is_never_metered() {
    let (tools, meter) = setup(Ok(OutsideAdmit::Refuse("no".to_owned())));
    assert!(matches!(
        tools
            .dispatch_tool_call((), request(), "ok_own_server", &serde_json::json!({}))
            .await,
        Ok(Ok(_))
    ));
    assert!(meter.admitted.lock().unwrap().is_empty());
}

#[tokio::test]
async fn only_a_persons_chat_turn_is_attended() {
    let (tools, meter) = setup(Ok(OutsideAdmit::Run { action: None }));
    let args = serde_json::json!({});
    let _ = tools
        .dispatch_tool_call((), request().with_attended(true), "app_ok_send", &args)
        .await;
    // A classifier or a bot running the same toolset is background work.
    let _ = tools
        .dispatch_tool_call((), request(), "app_ok_send", &args)
        .await;
    assert_eq!(
        meter.origins.lock().unwrap().as_slice(),
        [OutsideOrigin::Person, OutsideOrigin::Unattended]
    );
}

/// The meter sees each call as `<app slug>:<tool>`, so it can price the app;
/// an app the connectors cannot name is `?`, the highest tier.
#[tokio::test]
async fn the_meter_is_told_the_app_or_that_it_is_unknown() {
    let meter = Arc::new(SpyMeter {
        answer: Ok(OutsideAdmit::Run { action: None }),
        admitted: Mutex::new(Vec::new()),
        origins: Mutex::new(Vec::new()),
        finished: Mutex::new(Vec::new()),
    });
    let tools = MeteredConnectors::new(
        FakeConnectors {
            ran: Mutex::new(Vec::new()),
        },
        meter.clone(),
    );
    let args = serde_json::json!({});
    let _ = tools
        .dispatch_tool_call((), request(), "app_ok_x", &args)
        .await;
    let _ = tools
        .dispatch_tool_call((), request(), "app_lost_ok", &args)
        .await;
    assert_eq!(
        meter.admitted.lock().unwrap().as_slice(),
        ["hubspot:app_ok_x", "?:app_lost_ok"]
    );
}
