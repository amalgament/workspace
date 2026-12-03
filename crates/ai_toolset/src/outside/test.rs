use std::sync::Mutex;

use super::*;

#[test]
fn an_open_world_change_is_an_outside_action_unless_listed() {
    let send = ToolAnnotations::destructive("Send email").with_open_world();
    let event = ToolAnnotations::additive("Create calendar event").with_open_world();
    assert!(is_outside_action("SendEmail", &send));
    assert!(is_outside_action("CreateCalendarEvent", &event));
    // A new tool of that kind is metered by default.
    assert!(is_outside_action("PostToSomeAppAddedLater", &send));
    // Reads, workspace-only changes and the listed exceptions are not.
    let search = ToolAnnotations::read_only("Search the web").with_open_world();
    assert!(!is_outside_action("WebSearch", &search));
    assert!(!is_outside_action(
        "CreateDocument",
        &ToolAnnotations::additive("Create document")
    ));
    for name in NOT_OUTSIDE_ACTIONS {
        assert!(!is_outside_action(name, &send), "{name}");
    }
}

struct SpyMeter {
    answer: Result<OutsideGate, ()>,
    finished: Mutex<Vec<(OutsideCharge, bool)>>,
    sessions: Mutex<Vec<Option<String>>>,
    reaches: Mutex<Vec<Reach>>,
}

impl OutsideActionMeter for SpyMeter {
    fn admit<'a>(
        &'a self,
        _user: &'a MacroUserIdStr<'static>,
        _tool: &'a str,
        origin: CallOrigin<'a>,
        reach: Reach,
    ) -> MeterFuture<'a, Result<OutsideGate, ()>> {
        self.reaches.lock().unwrap().push(reach);
        self.sessions.lock().unwrap().push(match origin {
            CallOrigin::Session(session) => Some(session.to_owned()),
            CallOrigin::Person | CallOrigin::Unattended | CallOrigin::UnattendedRun(_) => None,
        });
        let answer = self.answer.clone();
        Box::pin(async move { answer })
    }
    fn finish<'a>(
        &'a self,
        _user: &'a MacroUserIdStr<'static>,
        charge: OutsideCharge,
        succeeded: bool,
    ) -> MeterFuture<'a, ()> {
        self.finished.lock().unwrap().push((charge, succeeded));
        Box::pin(async {})
    }
}

fn meter(answer: Result<OutsideGate, ()>) -> Arc<dyn OutsideActionMeter> {
    Arc::new(SpyMeter {
        answer,
        finished: Mutex::default(),
        sessions: Mutex::default(),
        reaches: Mutex::default(),
    })
}

fn user() -> MacroUserIdStr<'static> {
    MacroUserIdStr::try_from_email("person@macro.com").unwrap()
}

#[tokio::test]
async fn a_metered_call_runs_once_admitted_and_is_charged_only_on_success() {
    let charge = OutsideCharge("c1".to_owned());
    let spy = Arc::new(SpyMeter {
        answer: Ok(OutsideGate::Run {
            charge: Some(charge.clone()),
        }),
        finished: Mutex::default(),
        sessions: Mutex::default(),
        reaches: Mutex::default(),
    });
    let as_meter: Arc<dyn OutsideActionMeter> = spy.clone();
    let ok: crate::ToolResult<u8> = metered(
        Some(&as_meter),
        &user(),
        CallOrigin::Session("s1"),
        "SendEmail",
        &serde_json::json!({}),
        async { Ok(1) },
    )
    .await;
    assert_eq!(ok.ok(), Some(1));
    let failed: crate::ToolResult<u8> = metered(
        Some(&as_meter),
        &user(),
        CallOrigin::Session("s1"),
        "SendEmail",
        &serde_json::json!({}),
        async { Err(refused("the provider said no".to_owned())) },
    )
    .await;
    assert!(failed.is_err());
    assert_eq!(
        spy.finished.lock().unwrap().as_slice(),
        [(charge.clone(), true), (charge, false)]
    );
    // The session reaches the meter, for its unattended check.
    assert_eq!(
        spy.sessions.lock().unwrap().as_slice(),
        [Some("s1".to_owned()), Some("s1".to_owned())]
    );
}

#[tokio::test]
async fn a_refused_or_unanswered_call_never_runs() {
    for (answer, text) in [
        (
            Ok(OutsideGate::Refuse("Nothing was sent. Limit.".to_owned())),
            "Nothing was sent. Limit.",
        ),
        (Err(()), PAUSED),
    ] {
        let ran = Mutex::new(false);
        let result: crate::ToolResult<u8> = metered(
            Some(&meter(answer)),
            &user(),
            CallOrigin::Person,
            "SendEmail",
            &serde_json::json!({}),
            async {
                *ran.lock().unwrap() = true;
                Ok(1)
            },
        )
        .await;
        assert_eq!(
            result.err().map(|error| error.description),
            Some(text.to_owned())
        );
        assert!(!*ran.lock().unwrap());
    }
}

#[tokio::test]
async fn without_a_meter_the_call_just_runs() {
    let result: crate::ToolResult<u8> = metered(
        None,
        &user(),
        CallOrigin::Unattended,
        "SendEmail",
        &serde_json::json!({}),
        async { Ok(2) },
    )
    .await;
    assert_eq!(result.ok(), Some(2));
}

#[test]
fn a_request_with_no_session_and_no_person_is_unattended() {
    let user = user();
    let background = crate::RequestContext::new(user.clone());
    assert_eq!(background.outside_origin(), CallOrigin::Unattended);
    let person = crate::RequestContext::new(user.clone()).with_attended(true);
    assert_eq!(person.outside_origin(), CallOrigin::Person);
    let session = crate::RequestContext::new(user).with_session(Some("s1".to_owned()));
    assert_eq!(session.outside_origin(), CallOrigin::Session("s1"));
}

#[tokio::test]
async fn the_meter_is_told_whether_a_call_reaches_anyone() {
    let spy = Arc::new(SpyMeter {
        answer: Ok(OutsideGate::Run { charge: None }),
        finished: Mutex::default(),
        sessions: Mutex::default(),
        reaches: Mutex::default(),
    });
    let as_meter: Arc<dyn OutsideActionMeter> = spy.clone();
    let calls = [
        ("CreateCalendarEvent", serde_json::json!({"title": "Focus"})),
        (
            "CreateCalendarEvent",
            serde_json::json!({"title": "Sync", "attendees": [{"email": "a@example.com"}]}),
        ),
        ("SendEmail", serde_json::json!({"to": ["a@example.com"]})),
    ];
    for (tool, arguments) in &calls {
        let _: crate::ToolResult<u8> = metered(
            Some(&as_meter),
            &user(),
            CallOrigin::Person,
            tool,
            arguments,
            async { Ok(1) },
        )
        .await;
    }
    assert_eq!(
        *spy.reaches.lock().unwrap(),
        vec![Reach::SelfOnly, Reach::Others, Reach::Others]
    );
}

/// No meter installed and nothing said metering is off: an agent's or
/// unattended outside action is refused before it runs; a person's runs.
#[tokio::test]
async fn without_a_meter_an_agents_outside_action_is_refused() {
    for origin in [CallOrigin::Session("s1"), CallOrigin::Unattended] {
        let ran = Mutex::new(false);
        let result: crate::ToolResult<u8> = metered_outside(
            None,
            &user(),
            origin,
            "SendConfirmedEmail",
            &serde_json::json!({}),
            async {
                *ran.lock().unwrap() = true;
                Ok(2)
            },
        )
        .await;
        assert_eq!(
            result.err().map(|error| error.description),
            Some(NO_METER.to_owned())
        );
        assert!(!*ran.lock().unwrap(), "{origin:?}");
    }
    let result: crate::ToolResult<u8> = metered_outside(
        None,
        &user(),
        CallOrigin::Person,
        "SendConfirmedEmail",
        &serde_json::json!({}),
        async { Ok(2) },
    )
    .await;
    assert_eq!(result.ok(), Some(2));
}
