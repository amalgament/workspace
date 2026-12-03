use serde_json::json;

use super::*;
use crate::outbound::agent37::fake::{
    FakeAgent37, TEST_DEPLOYMENT, TEST_EGRESS_ADDRESS, TEST_KEY, TEST_TEMPLATE,
};
use crate::outbound::agent37::types::SweepLimits;

const SIDECAR_PORT: u16 = 8700;

fn client(fake: &FakeAgent37) -> Agent37Client {
    Agent37Client::new(&fake.settings()).expect("the client should build")
}

/// A client that gives up on a request after `timeout`.
fn hasty_client(fake: &FakeAgent37, timeout: Duration) -> Agent37Client {
    let settings = fake.settings();
    let sweep: SweepLimits = settings.sweep();
    Agent37Client::new(&settings.for_test(timeout, sweep)).expect("the client should build")
}

fn new_instance() -> NewInstance {
    NewInstance {
        name: "amg-session".to_owned(),
        metadata: BTreeMap::from([
            (
                "macro.agent_session_id".to_owned(),
                "00000000-0000-0000-0000-00000000000a".to_owned(),
            ),
            (
                "amalgament.deployment".to_owned(),
                TEST_DEPLOYMENT.to_owned(),
            ),
        ]),
        env: BTreeMap::from([
            (
                "MACRO_EGRESS_URL".to_owned(),
                "https://egress.test".to_owned(),
            ),
            ("MACRO_SESSION_TOKEN".to_owned(), "session-token".to_owned()),
        ]),
        shape: Shape {
            cpu: 2,
            memory: 4,
            disk: 12,
        },
    }
}

async fn created(client: &Agent37Client) -> InstanceId {
    client
        .create(new_instance())
        .await
        .expect("create should succeed")
        .instance_id()
        .expect("the fake hands out plain ids")
}

fn missing() -> InstanceId {
    InstanceId::parse("nosuchinst").expect("a plain id should parse")
}

#[tokio::test]
async fn create_sends_the_template_the_lock_and_the_mount_path() {
    let fake = FakeAgent37::start().await;
    let instance = client(&fake)
        .create(new_instance())
        .await
        .expect("create should succeed");

    let requests = fake.requests();
    assert_eq!(requests.len(), 1);
    let request = &requests[0];
    assert!(request.is("POST", "/v1/instances"));
    assert_eq!(
        request.header("authorization"),
        Some(format!("Bearer {TEST_KEY}").as_str())
    );
    assert_eq!(
        request.body,
        json!({
            "template": TEST_TEMPLATE,
            "type": "vm",
            "region": "us",
            "resources": { "cpu": 2, "memory": 4, "disk": 12 },
            "name": "amg-session",
            "metadata": {
                "macro.agent_session_id": "00000000-0000-0000-0000-00000000000a",
                "amalgament.deployment": TEST_DEPLOYMENT,
            },
            "env": {
                "MACRO_EGRESS_URL": "https://egress.test",
                "MACRO_SESSION_TOKEN": "session-token",
            },
            "network": { "allow": [TEST_EGRESS_ADDRESS] },
            "mount_path": "/workspace",
            "auto_sleep": false,
        })
    );

    assert_eq!(instance.status, InstanceStatus::Running);
    assert_eq!(instance.mount_path.as_deref(), Some("/workspace"));
    assert_eq!(
        instance.stored_policy(),
        StoredPolicy::Allow(vec![format!("{TEST_EGRESS_ADDRESS}/32")])
    );
    assert!(
        instance
            .stored_policy()
            .matches(&EgressAddresses::parse(TEST_EGRESS_ADDRESS).expect("the address parses")),
        "agent37 writing an address back as a /32 range is the same list"
    );
}

/// The guard on the network lock.
///
/// It fails if a create body can be built without a policy: if `network`
/// becomes optional or skippable, if a second place builds the body, or if a
/// named open policy appears anywhere in the code that talks to agent37.
#[tokio::test]
async fn a_create_body_cannot_be_built_without_a_network_policy() {
    let fake = FakeAgent37::start().await;
    let client = client(&fake);

    // Whatever the caller passes, the body carries a non-empty allow list
    // and nothing else as its policy.
    let bare = NewInstance {
        name: String::new(),
        metadata: BTreeMap::new(),
        env: BTreeMap::new(),
        shape: Shape {
            cpu: 2,
            memory: 4,
            disk: 2,
        },
    };
    for new in [new_instance(), bare] {
        let body = serde_json::to_value(client.create_body(new)).expect("the body serializes");
        let network = body
            .get("network")
            .and_then(serde_json::Value::as_object)
            .expect("every create body has a network object");
        assert_eq!(
            network.keys().collect::<Vec<_>>(),
            ["allow"],
            "the policy is an allow list and nothing else"
        );
        let allow = network["allow"]
            .as_array()
            .expect("the allow list is an array");
        assert!(!allow.is_empty(), "the allow list is never empty");
        assert!(
            allow
                .iter()
                .all(|entry| entry.as_str().is_some_and(|entry| !entry.is_empty()))
        );
    }

    // The source: one struct literal builds the body, its `network` field is
    // a plain field, and no named policy is written anywhere.
    let client_source = include_str!("../client.rs");
    assert_eq!(
        client_source.matches("CreateInstanceRequest {").count(),
        1,
        "the create body is built in exactly one place"
    );
    assert!(
        client_source.contains("    network: NetworkPolicyBody<'a>,\n    mount_path:"),
        "the create body's network field must stay a plain, required field"
    );
    assert!(
        !client_source.contains("skip_serializing"),
        "no field of a request to agent37 may be skipped"
    );
    assert!(
        !client_source.contains("Option<NetworkPolicyBody"),
        "the network policy must not become optional"
    );
    for source in [
        client_source,
        include_str!("../manager.rs"),
        include_str!("../types.rs"),
        include_str!("../sweeper.rs"),
    ] {
        for open in ["allow-all", "allow_all", "AllowAll"] {
            assert!(
                !source.contains(open),
                "an open network policy must not be expressible: found {open:?}"
            );
        }
    }
}

/// The key is root on every sandbox and can spend. It must never ride into
/// one.
#[tokio::test]
async fn create_refuses_an_environment_that_holds_the_key() {
    let fake = FakeAgent37::start().await;
    let mut new = new_instance();
    new.env
        .insert("LEAKED".to_owned(), format!("prefix-{TEST_KEY}"));

    let error = client(&fake)
        .create(new)
        .await
        .expect_err("the create should be refused");

    assert!(matches!(error, Agent37Error::KeyInEnvironment));
    assert!(fake.requests().is_empty(), "nothing should have been sent");
}

#[tokio::test]
async fn get_reads_an_instance_and_answers_none_for_an_unknown_one() {
    let fake = FakeAgent37::start().await;
    let client = client(&fake);
    let id = created(&client).await;

    let instance = client
        .get(&id)
        .await
        .expect("get should succeed")
        .expect("the instance exists");
    assert_eq!(instance.id, id.as_str());
    assert_eq!(
        instance.metadata_str("amalgament.deployment"),
        Some(TEST_DEPLOYMENT)
    );
    assert_eq!(instance.resources, Some(new_instance().shape));

    assert!(
        client
            .get(&missing())
            .await
            .expect("an unknown id is not an error")
            .is_none()
    );
}

#[tokio::test]
async fn list_returns_every_instance_newest_first() {
    let fake = FakeAgent37::start().await;
    let client = client(&fake);
    let first = created(&client).await;
    let second = created(&client).await;

    let listed = client.list().await.expect("list should succeed");

    let ids: Vec<&str> = listed.iter().map(|instance| instance.id.as_str()).collect();
    assert_eq!(ids, [second.as_str(), first.as_str()]);
}

/// A list must survive instances that are not ours and not shaped like ours.
#[tokio::test]
async fn list_tolerates_instances_with_odd_fields() {
    let fake = FakeAgent37::start().await;
    fake.seed(json!({
        "metadata": { "owner": 7, "nested": { "a": 1 } },
        "network": "allow-all",
        "resources": null,
        "created": null,
        "status": "migrating",
    }));
    fake.seed(json!({ "metadata": null, "network": null }));

    let listed = client(&fake).list().await.expect("list should succeed");

    assert_eq!(listed.len(), 2);
    assert_eq!(listed[1].status, InstanceStatus::Other);
    assert_eq!(listed[1].metadata_str("owner"), None);
    assert_eq!(
        listed[1].stored_policy(),
        StoredPolicy::Named("allow-all".to_owned())
    );
    assert_eq!(listed[0].stored_policy(), StoredPolicy::Missing);
}

#[tokio::test]
async fn delete_removes_an_instance_and_a_repeat_counts_as_done() {
    let fake = FakeAgent37::start().await;
    let client = client(&fake);
    let id = created(&client).await;

    client.delete(&id).await.expect("delete should succeed");
    assert!(fake.ids().is_empty());
    client
        .delete(&id)
        .await
        .expect("a repeat delete is already the state asked for");
}

#[tokio::test]
async fn stop_and_start_change_the_instance_and_a_missing_one_counts_as_stopped() {
    let fake = FakeAgent37::start().await;
    let client = client(&fake);
    let id = created(&client).await;

    client.stop(&id).await.expect("stop should succeed");
    assert_eq!(fake.instances()[0]["status"], "stopped");
    client.start(&id).await.expect("start should succeed");
    let running = client
        .wait_for_running(&id, Duration::from_secs(5))
        .await
        .expect("the instance should be running");
    assert_eq!(running.status, InstanceStatus::Running);

    client
        .stop(&missing())
        .await
        .expect("an unknown instance is already stopped");
    let error = client
        .start(&missing())
        .await
        .expect_err("an unknown instance cannot be started");
    assert!(matches!(
        error,
        Agent37Error::Api { status, code: Some(code), .. }
            if status == reqwest::StatusCode::NOT_FOUND && code == "not_found"
    ));
}

/// `409 try_again` means a sleep checkpoint is being written. The call is
/// repeated, a bounded number of times.
#[tokio::test]
async fn a_try_again_answer_is_retried() {
    let fake = FakeAgent37::start().await;
    let client = client(&fake);
    let id = created(&client).await;
    let path = format!("/v1/instances/{id}/stop");
    fake.respond("stop", 409, json!({ "error": { "code": "try_again" } }));
    fake.respond("stop", 503, json!({ "error": { "code": "try_again" } }));

    client.stop(&id).await.expect("the third attempt succeeds");

    assert_eq!(fake.count("POST", &path), 3);
    assert_eq!(fake.instances()[0]["status"], "stopped");
}

#[tokio::test]
async fn a_try_again_answer_is_not_retried_forever() {
    let fake = FakeAgent37::start().await;
    let client = client(&fake);
    let id = created(&client).await;
    let path = format!("/v1/instances/{id}/start");
    for _ in 0..10 {
        fake.respond("start", 409, json!({ "error": { "code": "try_again" } }));
    }

    let error = client.start(&id).await.expect_err("the retries run out");

    assert!(error.is_try_again());
    assert_eq!(fake.count("POST", &path), 5);
}

#[tokio::test]
async fn a_create_is_never_retried() {
    let fake = FakeAgent37::start().await;
    fake.respond("create", 503, json!({ "error": { "code": "try_again" } }));

    client(&fake)
        .create(new_instance())
        .await
        .expect_err("the create fails");

    assert_eq!(fake.count("POST", "/v1/instances"), 1);
    assert!(fake.ids().is_empty());
}

#[tokio::test]
async fn api_errors_keep_their_status_and_code() {
    let fake = FakeAgent37::start().await;
    let client = client(&fake);

    fake.respond(
        "create",
        402,
        json!({ "error": { "code": "insufficient_balance", "message": "top up" } }),
    );
    assert!(matches!(
        client.create(new_instance()).await,
        Err(Agent37Error::InsufficientBalance { .. })
    ));

    fake.respond(
        "create",
        409,
        json!({ "error": { "code": "instance_limit_reached" } }),
    );
    assert!(matches!(
        client.create(new_instance()).await,
        Err(Agent37Error::InstanceLimit { .. })
    ));

    fake.respond("create", 503, json!({ "error": { "code": "no_capacity" } }));
    assert!(matches!(
        client.create(new_instance()).await,
        Err(Agent37Error::NoCapacity { .. })
    ));

    fake.respond(
        "create",
        400,
        json!({ "error": { "code": "invalid_request", "message": "unknown template" } }),
    );
    let error = client
        .create(new_instance())
        .await
        .expect_err("a bad request is an error");
    assert!(matches!(
        &error,
        Agent37Error::Api { status, code: Some(code), body, .. }
            if *status == reqwest::StatusCode::BAD_REQUEST
                && code == "invalid_request"
                && body.contains("unknown template")
    ));

    fake.respond("list", 200, json!({ "unexpected": true }));
    assert!(matches!(
        client.list().await,
        Err(Agent37Error::Decode { .. })
    ));
}

/// Requests turned away before an instance come back as a flat
/// `{"error": "not_found"}`, not the API's nested shape. Both are read.
#[tokio::test]
async fn the_flat_error_shape_is_read_too() {
    let fake = FakeAgent37::start().await;

    let error = client(&fake)
        .exec(&missing(), "true", Duration::from_secs(5))
        .await
        .expect_err("there is no such instance");

    assert!(matches!(
        error,
        Agent37Error::Api { status, code: Some(code), .. }
            if status == reqwest::StatusCode::NOT_FOUND && code == "not_found"
    ));
}

#[tokio::test]
async fn exec_runs_as_root_on_the_sandbox_host_with_the_key_header() {
    let fake = FakeAgent37::start().await;
    let client = client(&fake);
    let id = created(&client).await;

    let output = client
        .exec(&id, "echo hello", Duration::from_secs(5))
        .await
        .expect("exec should succeed");

    assert_eq!(output, "ready\n");
    let request = fake
        .requests()
        .into_iter()
        .find(|request| request.is("POST", &format!("/v1/instances/{id}/exec")))
        .expect("the exec was sent");
    assert_eq!(
        request.body,
        json!({ "command": "echo hello", "user": "root" })
    );
    assert_eq!(request.header("x-agent37-key"), Some(TEST_KEY));
    assert_eq!(request.header("authorization"), None);
}

#[tokio::test]
async fn a_failed_command_is_an_error_with_its_exit_code() {
    let fake = FakeAgent37::start().await;
    let client = client(&fake);
    let id = created(&client).await;
    fake.exec_exit(3);

    let error = client
        .exec(&id, "false", Duration::from_secs(5))
        .await
        .expect_err("a nonzero exit is an error");

    assert!(matches!(error, Agent37Error::Command { code: 3, .. }));
}

#[tokio::test]
async fn resize_sends_the_whole_shape() {
    let fake = FakeAgent37::start().await;
    let client = client(&fake);
    let id = created(&client).await;
    let shape = Shape {
        cpu: 4,
        memory: 8,
        disk: 12,
    };

    client
        .resize(&id, shape)
        .await
        .expect("resize should succeed");

    let request = fake
        .requests()
        .into_iter()
        .find(|request| request.is("POST", &format!("/v1/instances/{id}/resize")))
        .expect("the resize was sent");
    assert_eq!(request.body, json!({ "cpu": 4, "memory": 8, "disk": 12 }));
    assert_eq!(
        client
            .get(&id)
            .await
            .expect("get should succeed")
            .expect("the instance exists")
            .resources,
        Some(shape)
    );
}

#[tokio::test]
async fn a_network_policy_change_sends_an_address_list_and_reports_when_it_is_pending() {
    let fake = FakeAgent37::start().await;
    let client = client(&fake);
    let id = created(&client).await;
    let tighter = EgressAddresses::parse("198.51.100.4").expect("one address parses");

    assert_eq!(
        client
            .set_network_policy(&id, &tighter)
            .await
            .expect("the change should succeed"),
        PolicyChange::InForce
    );
    let request = fake
        .requests()
        .into_iter()
        .find(|request| request.is("PATCH", &format!("/v1/instances/{id}")))
        .expect("the change was sent");
    assert_eq!(
        request.body,
        json!({ "network": { "allow": ["198.51.100.4"] } })
    );
    let stored = client
        .get(&id)
        .await
        .expect("get should succeed")
        .expect("the instance exists")
        .stored_policy();
    assert!(stored.matches(&tighter));

    fake.respond("patch", 503, json!({ "error": { "code": "try_again" } }));
    assert_eq!(
        client
            .set_network_policy(&id, &tighter)
            .await
            .expect("saved but not yet in force is not an error"),
        PolicyChange::Pending
    );
}

/// Only the exact address list that was sent counts as a match. agent37
/// writes an address back as a `/32` range, which is the same address; any
/// name, wider range, or extra or missing entry is not.
#[test]
fn a_stored_policy_matches_only_the_list_that_was_sent() {
    let sent = EgressAddresses::parse("203.0.113.9,198.51.100.4").expect("two addresses parse");
    let stored = |network: serde_json::Value| -> StoredPolicy {
        let instance: Instance =
            serde_json::from_value(json!({ "id": "abcdefghij", "network": network }))
                .expect("an instance parses");
        instance.stored_policy()
    };

    for same in [
        json!({ "allow": ["198.51.100.4", "203.0.113.9"] }),
        json!({ "allow": ["203.0.113.9/32", "198.51.100.4/32"] }),
        json!({ "allow": ["203.0.113.9", "198.51.100.4/32", "203.0.113.9/32"] }),
    ] {
        assert!(stored(same.clone()).matches(&sent), "{same} should match");
    }
    for different in [
        json!("allow-all"),
        json!("deny-all"),
        json!({ "allow": ["203.0.113.9"] }),
        json!({ "allow": ["203.0.113.9", "198.51.100.4", "192.0.2.1"] }),
        json!({ "allow": ["203.0.113.9", "198.51.100.4", "egress.example.com"] }),
        json!({ "allow": ["203.0.113.0/24", "198.51.100.4"] }),
        json!({ "allow": ["203.0.113.9/31", "198.51.100.4"] }),
        json!({ "allow": [] }),
        json!({ "allow": "203.0.113.9" }),
        json!({ "allow": ["203.0.113.9", 7] }),
        json!({ "deny": [] }),
        json!(null),
        json!(true),
    ] {
        assert!(
            !stored(different.clone()).matches(&sent),
            "{different} should not match"
        );
    }
}

#[tokio::test]
async fn waiting_for_an_instance_reports_a_failed_or_missing_one() {
    let fake = FakeAgent37::start().await;
    let client = client(&fake);
    let id = created(&client).await;
    fake.set_status(id.as_str(), "error");

    assert!(matches!(
        client.wait_for_running(&id, Duration::from_secs(5)).await,
        Err(Agent37Error::InstanceStart { .. })
    ));
    assert!(matches!(
        client
            .wait_for_running(&missing(), Duration::from_secs(5))
            .await,
        Err(Agent37Error::InstanceMissing { .. })
    ));

    fake.set_status(id.as_str(), "stopped");
    assert!(matches!(
        client
            .wait_for_running(&id, Duration::from_millis(300))
            .await,
        Err(Agent37Error::InstanceStartTimeout { .. })
    ));
}

#[tokio::test]
async fn the_sidecar_is_pinged_and_dialed_at_the_instances_own_address() {
    let fake = FakeAgent37::start().await;
    let client = client(&fake);
    let id = created(&client).await;
    let slot = format!("/i/{id}-{SIDECAR_PORT}");

    assert_eq!(
        client.port_url(&id, SIDECAR_PORT),
        format!("{}{slot}", fake.base)
    );
    client
        .wait_for_ping(&id, SIDECAR_PORT, Duration::from_secs(5))
        .await
        .expect("the sidecar should answer");
    let socket = client
        .dial_sidecar(&id, SIDECAR_PORT)
        .await
        .expect("the websocket should open");
    drop(socket);

    let requests = fake.requests();
    let ping = requests
        .iter()
        .find(|request| request.is("GET", &format!("{slot}/ping")))
        .expect("the ping was sent");
    assert_eq!(ping.header("x-agent37-key"), Some(TEST_KEY));
    let dial = requests
        .iter()
        .find(|request| request.is("GET", &slot))
        .expect("the dial was sent");
    assert_eq!(dial.header("x-agent37-key"), Some(TEST_KEY));
    assert_eq!(dial.header("upgrade"), Some("websocket"));
}

#[tokio::test]
async fn a_sidecar_that_never_answers_is_a_ping_timeout() {
    let fake = FakeAgent37::start().await;
    let client = client(&fake);
    let id = created(&client).await;
    for _ in 0..20 {
        fake.respond("ping", 502, json!({ "error": "upstream_error" }));
    }

    assert!(matches!(
        client
            .wait_for_ping(&id, SIDECAR_PORT, Duration::from_millis(400))
            .await,
        Err(Agent37Error::PingTimeout { .. })
    ));
}

/// The key goes to the three agent37 hosts settings checked and to no other.
///
/// A second server stands in for "any other host". The API is made to point
/// at it every way a response can: an instance `url`, and a redirect. It must
/// see nothing at all.
#[tokio::test]
async fn the_key_is_sent_to_no_host_but_agent37s() {
    let fake = FakeAgent37::start().await;
    let elsewhere = FakeAgent37::start().await;
    let client = client(&fake);
    let id = InstanceId::parse(&fake.seed(json!({
        "url": format!("{}/i/trap", elsewhere.base),
    })))
    .expect("the fake hands out plain ids");

    // Addresses come from the checked template, not from the response.
    client
        .wait_for_ping(&id, SIDECAR_PORT, Duration::from_secs(5))
        .await
        .expect("the sidecar should answer");
    drop(
        client
            .dial_sidecar(&id, SIDECAR_PORT)
            .await
            .expect("the websocket should open"),
    );
    client
        .exec(&id, "true", Duration::from_secs(5))
        .await
        .expect("exec should succeed");

    // A redirect is not followed, on the control API or the exec host.
    fake.redirect("get", &format!("{}/v1/instances/{id}", elsewhere.base));
    assert!(matches!(
        client.get(&id).await,
        Err(Agent37Error::Api { status, .. }) if status == reqwest::StatusCode::TEMPORARY_REDIRECT
    ));
    fake.redirect(
        "exec",
        &format!("{}/v1/instances/{id}/exec", elsewhere.base),
    );
    assert!(
        client
            .exec(&id, "true", Duration::from_secs(5))
            .await
            .is_err()
    );
    fake.redirect("list", &format!("{}/v1/instances", elsewhere.base));
    assert!(client.list().await.is_err());

    assert!(
        elsewhere.requests().is_empty(),
        "another host received a request: {:?}",
        elsewhere
            .requests()
            .iter()
            .map(|request| request.path.clone())
            .collect::<Vec<_>>()
    );
    // And every request agent37 did get carried the key in exactly one
    // place, the one that host reads.
    for request in fake.requests() {
        let control = request.path.starts_with("/v1/") && !request.path.ends_with("/exec");
        assert_eq!(
            request.header("authorization").is_some(),
            control,
            "{}",
            request.path
        );
        assert_eq!(
            request.header("x-agent37-key").is_some(),
            !control,
            "{}",
            request.path
        );
    }
}

/// An error is what gets logged and shown, so nothing agent37 answers may
/// carry the key into one.
#[tokio::test]
async fn the_key_never_appears_in_an_error() {
    let fake = FakeAgent37::start().await;
    let client = client(&fake);
    let id = created(&client).await;
    let echo = json!({
        "error": { "code": "unauthorized", "message": format!("bad token Bearer {TEST_KEY}") },
        "received": { "authorization": format!("Bearer {TEST_KEY}"), "x-agent37-key": TEST_KEY },
    });

    let mut errors = Vec::new();
    fake.respond("create", 401, echo.clone());
    errors.push(
        client
            .create(new_instance())
            .await
            .expect_err("create fails"),
    );
    fake.respond("get", 500, echo.clone());
    errors.push(client.get(&id).await.expect_err("get fails"));
    fake.respond("list", 200, json!({ "data": TEST_KEY }));
    errors.push(client.list().await.expect_err("list does not parse"));
    fake.respond("delete", 500, echo.clone());
    errors.push(client.delete(&id).await.expect_err("delete fails"));
    fake.respond("stop", 400, echo.clone());
    errors.push(client.stop(&id).await.expect_err("stop fails"));
    fake.respond("exec", 500, echo.clone());
    errors.push(
        client
            .exec(&id, "true", Duration::from_secs(5))
            .await
            .expect_err("exec fails"),
    );
    fake.respond(
        "exec",
        200,
        json!({ "exit_code": 1, "stdout": TEST_KEY, "stderr": TEST_KEY }),
    );
    errors.push(
        client
            .exec(&id, "printenv", Duration::from_secs(5))
            .await
            .expect_err("a nonzero exit is an error"),
    );
    fake.respond("patch", 403, echo);
    errors.push(
        client
            .set_network_policy(
                &id,
                &EgressAddresses::parse("198.51.100.4").expect("one address parses"),
            )
            .await
            .expect_err("the change fails"),
    );

    assert_eq!(errors.len(), 8);
    for error in errors {
        let shown = format!("{error} | {error:?}");
        assert!(
            !shown.contains(TEST_KEY),
            "an error leaked the key: {shown}"
        );
        let mut source = std::error::Error::source(&error);
        while let Some(inner) = source {
            let shown = format!("{inner} | {inner:?}");
            assert!(!shown.contains(TEST_KEY), "an error source leaked the key");
            source = inner.source();
        }
    }
}

/// Command output comes back through the same redaction.
#[tokio::test]
async fn the_key_is_redacted_out_of_command_output() {
    let fake = FakeAgent37::start().await;
    let client = client(&fake);
    let id = created(&client).await;
    fake.respond(
        "exec",
        200,
        json!({ "exit_code": 0, "stdout": format!("AGENT37_KEY={TEST_KEY}\n"), "stderr": "" }),
    );

    let output = client
        .exec(&id, "printenv", Duration::from_secs(5))
        .await
        .expect("exec should succeed");

    assert_eq!(output, "AGENT37_KEY=[redacted]\n");
}

#[tokio::test]
async fn a_request_that_times_out_is_a_request_error() {
    let fake = FakeAgent37::start().await;
    let client = hasty_client(&fake, Duration::from_millis(200));
    let id = InstanceId::parse(&fake.seed(json!({}))).expect("the fake hands out plain ids");
    fake.delay("get", Duration::from_secs(5));

    let error = client.get(&id).await.expect_err("the request times out");

    match error {
        Agent37Error::Request { operation, source } => {
            assert_eq!(operation, "get instance");
            assert!(source.is_timeout(), "expected a timeout, got {source:?}");
        }
        other => panic!("expected a request error, got {other:?}"),
    }
}

#[tokio::test]
async fn a_request_without_the_right_key_is_refused_by_the_fake() {
    // Proves the fake checks the key, so the tests above that succeed did
    // send it where agent37 reads it.
    let fake = FakeAgent37::start().await;
    let other = FakeAgent37::start().await;
    let mut raw = other.raw_settings();
    raw.api_key = Some("sk_live_some0other0workspace".to_owned());
    raw.api_url = Some(format!("{}/v1", fake.base));
    let settings = crate::outbound::agent37::types::Agent37Settings::from_raw(raw)
        .expect("the settings should be valid");
    let stranger = Agent37Client::new(&settings).expect("the client should build");

    assert!(matches!(
        stranger.list().await,
        Err(Agent37Error::Api { status, .. }) if status == reqwest::StatusCode::UNAUTHORIZED
    ));
}
