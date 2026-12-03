use std::io;

use serde_json::json;

use super::*;
use crate::domain::model::AgentKind;
use crate::outbound::agent37::fake::{
    FakeAgent37, TEST_DEPLOYMENT, TEST_EGRESS_ADDRESS, TEST_EGRESS_HOST, TEST_KEY, TEST_TEMPLATE,
    tagged,
};
use crate::outbound::agent37::types::RawAgent37Settings;
use crate::outbound::daytona::AnthropicApiKey;
use crate::testing::helpers::egress::test_egress;

const SESSION: AgentSessionId = AgentSessionId::TEST_A;
const OTHER_SESSION: AgentSessionId = AgentSessionId::TEST_B;

fn manager(fake: &FakeAgent37) -> Agent37ContainerManager {
    Agent37ContainerManager::new(&fake.settings(), PendingCommands::new())
        .expect("the manager should build")
}

fn manager_with(
    fake: &FakeAgent37,
    change: impl FnOnce(&mut RawAgent37Settings),
) -> Agent37ContainerManager {
    let mut raw = fake.raw_settings();
    change(&mut raw);
    let settings = Agent37Settings::from_raw(raw).expect("the settings should be valid");
    Agent37ContainerManager::new(&settings, PendingCommands::new())
        .expect("the manager should build")
}

fn spawn_command(session: AgentSessionId, size: SandboxSize) -> SpawnContainer {
    SpawnContainer {
        session_id: session,
        kind: AgentKind::SandboxedCoder,
        size,
        egress: test_egress(),
    }
}

/// The message of the container error a call failed with. Every agent37
/// failure reaches the domain as `HarnessError::Container`, as Daytona's do.
fn container_error<T>(result: Result<T>) -> String {
    match result {
        Err(HarnessError::Container(message)) => message,
        Err(other) => panic!("expected a container error, got {other}"),
        Ok(_) => panic!("expected a container error, got success"),
    }
}

/// Seed fields for an instance tagged with a session and, maybe, a deployment.
fn tag(session: AgentSessionId, deployment: Option<&str>) -> serde_json::Value {
    tagged(Some(session.to_string().as_str()), deployment, 0)
}

fn sequence(fake: &FakeAgent37) -> Vec<String> {
    fake.requests()
        .iter()
        .map(|request| format!("{} {}", request.method, request.path))
        .collect()
}

fn ran_a_command(fake: &FakeAgent37) -> bool {
    fake.requests()
        .iter()
        .any(|request| request.path.ends_with("/exec"))
}

fn only_id(fake: &FakeAgent37) -> String {
    let ids = fake.ids();
    assert_eq!(ids.len(), 1, "expected exactly one instance, got {ids:?}");
    ids[0].clone()
}

#[tokio::test]
async fn spawn_creates_a_locked_instance_checks_the_lock_then_boots_it() {
    let fake = FakeAgent37::start().await;
    let manager = manager(&fake);

    let _attachment = manager
        .spawn(spawn_command(SESSION, SandboxSize::Small))
        .await
        .expect("spawn");

    let creates = fake.creates();
    assert_eq!(creates.len(), 1);
    let body = &creates[0];
    assert_eq!(body["network"], json!({ "allow": [TEST_EGRESS_ADDRESS] }));
    assert_eq!(body["mount_path"], "/workspace");
    assert_eq!(body["type"], "vm");
    assert_eq!(body["region"], "us");
    assert_eq!(body["template"], TEST_TEMPLATE);
    assert_eq!(body["auto_sleep"], false);
    assert_eq!(
        body["resources"],
        json!({ "cpu": 2, "memory": 4, "disk": 12 })
    );
    assert_eq!(body["name"], format!("amg-{SESSION}"));
    assert_eq!(body["metadata"][SESSION_LABEL], SESSION.to_string());
    assert_eq!(body["metadata"][DEPLOYMENT_LABEL], TEST_DEPLOYMENT);
    // Its kind, which decides what may ever delete it.
    assert_eq!(body["metadata"][super::KIND_LABEL], super::CODING_KIND);
    assert_eq!(
        body["metadata"]
            .as_object()
            .expect("metadata is an object")
            .len(),
        3
    );

    // The read-back comes before anything is run in the instance.
    let id = only_id(&fake);
    assert_eq!(
        sequence(&fake),
        [
            "POST /v1/instances".to_owned(),
            format!("GET /v1/instances/{id}"),
            format!("POST /v1/instances/{id}/exec"),
            format!("GET /i/{id}-8700/ping"),
            format!("GET /i/{id}-8700"),
        ]
    );

    // The one command run writes the egress host's address into the hosts
    // file before the readiness recipe clones through it.
    let boot = fake
        .requests()
        .into_iter()
        .find(|request| request.is("POST", &format!("/v1/instances/{id}/exec")))
        .expect("the boot command was sent");
    let command = boot.body["command"].as_str().expect("a command");
    let hosts = command
        .find(&format!("for address in {TEST_EGRESS_ADDRESS}; do"))
        .expect("the hosts entry is written");
    let clone = command.find("git clone").expect("the repo is cloned");
    assert!(hosts < clone, "the hosts entry comes before the clone");
}

/// The sandbox gets the egress URL and its session token. No model vendor
/// key, and never the workspace key.
#[tokio::test]
async fn the_sandbox_environment_holds_only_the_egress_variables() {
    let fake = FakeAgent37::start().await;
    let manager = manager(&fake);

    let _attachment = manager
        .spawn(spawn_command(SESSION, SandboxSize::Small))
        .await
        .expect("spawn");

    let body = fake.creates().remove(0);
    assert_eq!(
        body["env"],
        json!({
            "ACP_WORKSPACE": "/workspace/repo",
            "MACRO_EGRESS_URL": format!("https://{TEST_EGRESS_HOST}"),
            "MACRO_SESSION_TOKEN": "test-session-token",
        })
    );
    assert!(
        !body.to_string().contains(TEST_KEY),
        "the create body carried the workspace key"
    );
    assert_eq!(
        sandbox_env(test_egress(), &AnthropicApiKey::new(String::new()))
            .keys()
            .collect::<Vec<_>>(),
        ["ACP_WORKSPACE", "MACRO_EGRESS_URL", "MACRO_SESSION_TOKEN"]
    );
}

/// Every create carries the egress addresses and nothing else, whatever the
/// size or session: no name, so DNS stays off inside the sandbox.
#[tokio::test]
async fn every_create_carries_only_the_egress_addresses() {
    let fake = FakeAgent37::start().await;
    let manager = manager_with(&fake, |raw| {
        raw.egress_addresses = Some("203.0.113.10, 198.51.100.4".to_owned());
    });

    let mut attachments = Vec::new();
    for (session, size) in [
        (SESSION, SandboxSize::Small),
        (OTHER_SESSION, SandboxSize::Default),
        (AgentSessionId::new(), SandboxSize::Large),
    ] {
        attachments.push(
            manager
                .spawn(spawn_command(session, size))
                .await
                .expect("spawn"),
        );
    }

    let creates = fake.creates();
    assert_eq!(creates.len(), 3);
    for body in creates {
        assert_eq!(
            body["network"],
            json!({ "allow": ["198.51.100.4", "203.0.113.10"] })
        );
        let entries = body["network"]["allow"].as_array().expect("a list");
        assert!(
            entries.iter().all(|entry| entry
                .as_str()
                .is_some_and(|entry| entry.parse::<Ipv4Addr>().is_ok())),
            "every entry is a literal address: {entries:?}"
        );
    }
}

/// With no address list, an empty one, or a name or range on it, there are
/// no settings and so no manager: no path to a create at all.
#[tokio::test]
async fn a_manager_cannot_be_built_without_an_address_only_list() {
    let fake = FakeAgent37::start().await;
    for egress_addresses in [
        None,
        Some(""),
        Some(" , "),
        Some(TEST_EGRESS_HOST),
        Some("203.0.113.10, egress.test"),
        Some("*.egress.test"),
        Some("203.0.113.0/24"),
    ] {
        let mut raw = fake.raw_settings();
        raw.egress_addresses = egress_addresses.map(str::to_owned);
        assert!(
            Agent37Settings::from_raw(raw).is_err(),
            "{egress_addresses:?} should be refused"
        );
    }
    assert!(fake.requests().is_empty());
}

#[tokio::test]
async fn spawn_refuses_an_instance_whose_create_response_shows_another_policy() {
    let fake = FakeAgent37::start().await;
    let manager = manager(&fake);
    fake.store_network(json!("allow-all"));

    let message = container_error(
        manager
            .spawn(spawn_command(SESSION, SandboxSize::Small))
            .await,
    );

    assert!(message.contains("network policy"), "{message}");
    assert!(fake.ids().is_empty(), "the unlocked instance was deleted");
    assert!(
        !ran_a_command(&fake),
        "nothing ran in the unlocked instance"
    );
    assert!(manager.managed.cached(SESSION).is_none());
}

#[tokio::test]
async fn spawn_refuses_an_instance_whose_read_back_shows_another_policy() {
    for reported in [
        json!({ "allow": [TEST_EGRESS_ADDRESS, "evil.example.com"] }),
        json!({ "allow": [TEST_EGRESS_HOST] }),
        json!({ "allow": [format!("{TEST_EGRESS_ADDRESS}/24")] }),
        json!({ "allow": [] }),
        json!("allow-all"),
        json!(null),
    ] {
        let fake = FakeAgent37::start().await;
        let manager = manager(&fake);
        fake.report_network(reported.clone());

        let message = container_error(
            manager
                .spawn(spawn_command(SESSION, SandboxSize::Small))
                .await,
        );

        assert!(message.contains("network policy"), "{reported}: {message}");
        assert!(
            fake.ids().is_empty(),
            "{reported}: the instance was deleted"
        );
        assert!(!ran_a_command(&fake), "{reported}: nothing ran in it");
    }
}

#[tokio::test]
async fn spawn_refuses_an_instance_with_no_policy_in_the_response() {
    let fake = FakeAgent37::start().await;
    let manager = manager(&fake);
    fake.store_network(json!(null));

    let message = container_error(
        manager
            .spawn(spawn_command(SESSION, SandboxSize::Small))
            .await,
    );

    assert!(message.contains("Missing"), "{message}");
    assert!(fake.ids().is_empty());
    assert!(!ran_a_command(&fake));
}

/// A sandbox whose egress URL names an address that is not on the list
/// could never clone, and one whose host cannot go into a hosts file could
/// never resolve it. Both are refused before anything is created.
#[tokio::test]
async fn spawn_refuses_an_egress_host_the_sandbox_could_not_reach() {
    for (base_url, shown) in [
        (
            "https://198.51.100.99/agent-harness-egress",
            "198.51.100.99",
        ),
        ("https://[2001:db8::1]/agent-harness-egress", "2001:db8::1"),
        ("not a url", "not a url"),
    ] {
        let fake = FakeAgent37::start().await;
        let manager = manager(&fake);
        let mut command = spawn_command(SESSION, SandboxSize::Small);
        command.egress.base_url = base_url.to_owned();

        let message = container_error(manager.spawn(command).await);

        assert!(message.contains(shown), "{base_url}: {message}");
        assert!(
            fake.requests().is_empty(),
            "{base_url}: nothing should have been sent"
        );
    }
}

/// An egress URL that names the listed address, or a plain name the hosts
/// entry will point at that address, is let through.
#[tokio::test]
async fn spawn_accepts_an_egress_host_by_listed_address_or_by_name() {
    for base_url in [
        format!("https://{TEST_EGRESS_ADDRESS}/agent-harness-egress"),
        "https://egress.example.com/agent-harness-egress".to_owned(),
    ] {
        let fake = FakeAgent37::start().await;
        let manager = manager(&fake);
        let mut command = spawn_command(SESSION, SandboxSize::Small);
        command.egress.base_url = base_url.clone();

        let _attachment = manager
            .spawn(command)
            .await
            .unwrap_or_else(|error| panic!("{base_url}: {error}"));
        assert_eq!(fake.creates().len(), 1, "{base_url}");
    }
}

/// agent37 VM disks mount with `lost+found` in them, so the repository goes
/// into a subfolder, and sessions on this provider work there.
#[test]
fn sessions_work_in_a_subfolder_of_the_mounted_disk() {
    assert_eq!(REPO_DIR, "/workspace/repo");
    assert!(REPO_DIR.starts_with(&format!("{MOUNT_PATH}/")));
    assert_eq!(
        sandbox_env(test_egress(), &AnthropicApiKey::new(String::new()))
            .get(provision::WORKSPACE_VARIABLE),
        Some(&REPO_DIR.to_owned())
    );
}

#[tokio::test]
async fn the_manager_reports_the_subfolder_as_the_sandbox_workspace() {
    let fake = FakeAgent37::start().await;
    assert_eq!(manager(&fake).sandbox_workspace(), REPO_DIR);
}

/// The hosts recipe itself, run with bash against a scratch file: it points
/// the egress name at every address, keeps other lines, and a second run
/// leaves the same file.
#[test]
fn the_hosts_recipe_points_the_egress_name_at_the_addresses() {
    let addresses = EgressAddresses::parse("203.0.113.10,198.51.100.4").expect("addresses parse");
    let script = egress_hosts_script(&addresses);
    let hosts = std::env::temp_dir().join(format!("agent37-hosts-{}", uuid::Uuid::now_v7()));
    std::fs::write(&hosts, "127.0.0.1 localhost\n").expect("seed the hosts file");

    let run = |url: &str| {
        let output = std::process::Command::new("bash")
            .arg("-c")
            .arg(&script)
            .env("MACRO_EGRESS_URL", url)
            .env("EGRESS_HOSTS_FILE", &hosts)
            .output()
            .expect("bash runs");
        assert!(
            output.status.success(),
            "{url}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        std::fs::read_to_string(&hosts).expect("read the hosts file")
    };

    let expected = "127.0.0.1 localhost\n\
        198.51.100.4 egress.example.com # amalgament-egress\n\
        203.0.113.10 egress.example.com # amalgament-egress\n";
    assert_eq!(
        run("https://Egress.Example.com:443/agent-harness-egress"),
        expected
    );
    assert_eq!(
        run("https://egress.example.com/agent-harness-egress"),
        expected
    );
    // An address needs no name, so the file is left as it was.
    assert_eq!(run("https://203.0.113.10/agent-harness-egress"), expected);
    let _ = std::fs::remove_file(&hosts);
}

#[tokio::test]
async fn spawn_refuses_a_size_the_instance_type_has_no_shape_for() {
    let fake = FakeAgent37::start().await;
    let manager = manager_with(&fake, |raw| raw.instance_type = Some("default".to_owned()));

    let message = container_error(
        manager
            .spawn(spawn_command(SESSION, SandboxSize::Large))
            .await,
    );

    assert!(message.contains("no default shape"), "{message}");
    assert!(fake.requests().is_empty(), "nothing should have been sent");
}

#[tokio::test]
async fn a_failed_boot_deletes_the_instance() {
    let fake = FakeAgent37::start().await;
    let manager = manager(&fake);
    fake.exec_exit(1);

    let message = container_error(
        manager
            .spawn(spawn_command(SESSION, SandboxSize::Small))
            .await,
    );

    assert!(message.contains("command exited 1"), "{message}");
    assert!(fake.ids().is_empty(), "the instance was deleted, not left");
    assert!(manager.managed.cached(SESSION).is_none());
}

/// API failures and timeouts reach the domain as the same error Daytona's
/// do: `HarnessError::Container` carrying the provider's message.
#[tokio::test]
async fn api_errors_and_timeouts_become_container_errors() {
    let fake = FakeAgent37::start().await;
    let manager = manager(&fake);

    fake.respond("create", 503, json!({ "error": { "code": "no_capacity" } }));
    let message = container_error(
        manager
            .spawn(spawn_command(SESSION, SandboxSize::Small))
            .await,
    );
    assert!(message.contains("no capacity"), "{message}");

    fake.respond(
        "create",
        402,
        json!({ "error": { "code": "insufficient_balance" } }),
    );
    let message = container_error(
        manager
            .spawn(spawn_command(SESSION, SandboxSize::Small))
            .await,
    );
    assert!(message.contains("balance"), "{message}");

    fake.respond("list", 500, json!({ "error": { "code": "internal" } }));
    let message = container_error(manager.resume(OTHER_SESSION).await);
    assert!(message.contains("failed to list instances"), "{message}");

    fake.respond("list", 500, json!({ "error": { "code": "internal" } }));
    let message = container_error(manager.teardown(OTHER_SESSION).await);
    assert!(message.contains("failed to list instances"), "{message}");

    let hasty = {
        let settings = fake.settings();
        let sweep = settings.sweep();
        Agent37ContainerManager::new(
            &settings.for_test(Duration::from_millis(200), sweep),
            PendingCommands::new(),
        )
        .expect("the manager should build")
    };
    fake.delay("list", Duration::from_secs(5));
    let message = container_error(hasty.session_token(OTHER_SESSION).await);
    assert_eq!(message, "failed to list instances");
}

/// The instance id is kept by the manager and used directly. Nothing is
/// listed while this process still knows the id.
#[tokio::test]
async fn resume_uses_the_stored_instance_id() {
    let fake = FakeAgent37::start().await;
    let manager = manager(&fake);
    let first = manager
        .spawn(spawn_command(SESSION, SandboxSize::Small))
        .await
        .expect("spawn");
    drop(first);
    let id = only_id(&fake);
    assert_eq!(
        manager.managed.cached(SESSION).map(|id| id.to_string()),
        Some(id.clone())
    );

    let _attachment = manager.resume(SESSION).await.expect("resume");

    assert_eq!(fake.count("GET", "/v1/instances"), 0, "no list was needed");
    assert_eq!(fake.count("GET", &format!("/v1/instances/{id}")), 2);
    assert_eq!(fake.count("POST", "/v1/instances"), 1, "no second instance");
}

/// After a restart the id is gone. It is found again by listing every
/// instance and matching our metadata, then kept.
#[tokio::test]
async fn resume_recovers_the_instance_by_metadata_after_a_restart() {
    let fake = FakeAgent37::start().await;
    drop(
        manager(&fake)
            .spawn(spawn_command(SESSION, SandboxSize::Small))
            .await
            .expect("spawn"),
    );
    let id = only_id(&fake);
    // Noise the match must skip: another session, another deployment, no
    // metadata at all.
    fake.seed(tag(OTHER_SESSION, Some(TEST_DEPLOYMENT)));
    fake.seed(tag(SESSION, Some("other")));
    fake.seed(json!({}));

    let restarted = manager(&fake);
    assert!(restarted.managed.cached(SESSION).is_none());
    let _attachment = restarted.resume(SESSION).await.expect("resume");

    assert_eq!(fake.count("GET", "/v1/instances"), 1, "one list to recover");
    assert_eq!(
        restarted.managed.cached(SESSION).map(|id| id.to_string()),
        Some(id.clone())
    );

    let _again = restarted.resume(SESSION).await.expect("resume again");
    assert_eq!(
        fake.count("GET", "/v1/instances"),
        1,
        "the recovered id is used from then on"
    );
    assert_eq!(fake.count("POST", &format!("/v1/instances/{id}/exec")), 3);
}

#[tokio::test]
async fn recovery_never_matches_another_deployments_instance() {
    let fake = FakeAgent37::start().await;
    fake.seed(tag(SESSION, Some("other")));
    fake.seed(tag(SESSION, None));

    let message = container_error(manager(&fake).resume(SESSION).await);

    assert!(message.contains("no sandbox to resume"), "{message}");
    assert!(!ran_a_command(&fake));
}

/// An id this process holds for an instance agent37 no longer has is
/// forgotten, and the session's instance is looked for again.
#[tokio::test]
async fn a_stored_id_for_a_deleted_instance_is_forgotten() {
    let fake = FakeAgent37::start().await;
    let manager = manager(&fake);
    drop(
        manager
            .spawn(spawn_command(SESSION, SandboxSize::Small))
            .await
            .expect("spawn"),
    );
    let gone = InstanceId::parse(&only_id(&fake)).expect("a plain id");
    manager.client.delete(&gone).await.expect("delete");

    let message = container_error(manager.resume(SESSION).await);

    assert!(message.contains("no sandbox to resume"), "{message}");
    assert!(manager.managed.cached(SESSION).is_none());
    assert_eq!(fake.count("GET", "/v1/instances"), 1);
}

#[tokio::test]
async fn resume_starts_a_stopped_instance() {
    let fake = FakeAgent37::start().await;
    let manager = manager(&fake);
    drop(
        manager
            .spawn(spawn_command(SESSION, SandboxSize::Small))
            .await
            .expect("spawn"),
    );
    let id = only_id(&fake);
    fake.set_status(&id, "stopped");

    let _attachment = manager.resume(SESSION).await.expect("resume");

    assert_eq!(fake.count("POST", &format!("/v1/instances/{id}/start")), 1);
    assert_eq!(fake.instances()[0]["status"], "running");
}

/// The lock is checked again on resume. An instance that no longer holds the
/// policy we sent is stopped and not handed to the session.
#[tokio::test]
async fn resume_refuses_an_instance_whose_policy_changed() {
    let fake = FakeAgent37::start().await;
    let manager = manager(&fake);
    drop(
        manager
            .spawn(spawn_command(SESSION, SandboxSize::Small))
            .await
            .expect("spawn"),
    );
    let id = only_id(&fake);
    let commands_before = fake.count("POST", &format!("/v1/instances/{id}/exec"));
    fake.report_network(json!("allow-all"));

    let message = container_error(manager.resume(SESSION).await);

    assert!(message.contains("network policy"), "{message}");
    assert_eq!(fake.count("POST", &format!("/v1/instances/{id}/stop")), 1);
    assert_eq!(
        fake.count("POST", &format!("/v1/instances/{id}/exec")),
        commands_before,
        "nothing ran in the instance after the check failed"
    );
    assert_eq!(
        fake.count("GET", &format!("/i/{id}-8700")),
        1,
        "no new dial"
    );
}

#[tokio::test]
async fn session_token_reads_the_token_back_out_of_the_instance() {
    let fake = FakeAgent37::start().await;
    let manager = manager(&fake);
    let _attachment = manager
        .spawn(spawn_command(SESSION, SandboxSize::Small))
        .await
        .expect("spawn");

    assert_eq!(
        manager.session_token(SESSION).await.expect("session token"),
        Some("test-session-token".to_owned())
    );
    assert_eq!(
        manager
            .session_token(OTHER_SESSION)
            .await
            .expect("a session with no instance has no token"),
        None
    );
}

/// The end of a session deletes its instance. It is not stopped: a stopped
/// agent37 instance keeps billing its disk.
#[tokio::test]
async fn teardown_deletes_the_instance_and_does_not_stop_it() {
    let fake = FakeAgent37::start().await;
    let manager = manager(&fake);
    let _attachment = manager
        .spawn(spawn_command(SESSION, SandboxSize::Small))
        .await
        .expect("spawn");
    let id = only_id(&fake);

    manager.teardown(SESSION).await.expect("teardown");

    assert!(fake.ids().is_empty());
    assert_eq!(fake.count("DELETE", &format!("/v1/instances/{id}")), 1);
    assert_eq!(fake.count("POST", &format!("/v1/instances/{id}/stop")), 0);
    assert!(manager.managed.cached(SESSION).is_none());

    manager
        .teardown(SESSION)
        .await
        .expect("a session with no instance is already torn down");
    assert_eq!(fake.count("DELETE", &format!("/v1/instances/{id}")), 1);
}

/// After a restart teardown finds the session's instances by metadata, and
/// takes a duplicate with it. Nothing else is touched.
#[tokio::test]
async fn teardown_after_a_restart_deletes_every_instance_of_the_session() {
    let fake = FakeAgent37::start().await;
    fake.seed(tag(SESSION, Some(TEST_DEPLOYMENT)));
    fake.seed(tag(SESSION, Some(TEST_DEPLOYMENT)));
    let other_session = fake.seed(tag(OTHER_SESSION, Some(TEST_DEPLOYMENT)));
    let other_deployment = fake.seed(tag(SESSION, Some("other")));
    let untagged = fake.seed(json!({}));

    manager(&fake).teardown(SESSION).await.expect("teardown");

    let mut left = fake.ids();
    left.sort();
    assert_eq!(left, [other_session, other_deployment, untagged]);
}

/// agent37 rebuilds the container on resize, so no size change is ever
/// reported as in place.
#[tokio::test]
async fn a_size_change_is_a_restart_and_never_in_place() {
    let fake = FakeAgent37::start().await;
    let machine = manager(&fake);
    let shared = manager_with(&fake, |raw| raw.instance_type = Some("default".to_owned()));
    let sizes = [SandboxSize::Small, SandboxSize::Default, SandboxSize::Large];

    for from in sizes {
        for to in sizes {
            for manager in [&machine, &shared] {
                let effect = manager.resize_effect(from, to);
                assert_ne!(effect, SandboxResizeEffect::InPlace, "{from:?} to {to:?}");
                if from == to {
                    assert_eq!(effect, SandboxResizeEffect::NoOp);
                }
            }
        }
    }
    assert_eq!(
        machine.resize_effect(SandboxSize::Small, SandboxSize::Default),
        SandboxResizeEffect::Restart
    );
    assert_eq!(
        machine.resize_effect(SandboxSize::Default, SandboxSize::Small),
        SandboxResizeEffect::Restart
    );
    assert_eq!(
        machine.resize_effect(SandboxSize::Default, SandboxSize::Large),
        SandboxResizeEffect::Restart
    );
    // The shared type has no 8 vCPU shape.
    assert_eq!(
        shared.resize_effect(SandboxSize::Default, SandboxSize::Large),
        SandboxResizeEffect::Unsupported
    );
    assert_eq!(
        shared.resize_effect(SandboxSize::Large, SandboxSize::Small),
        SandboxResizeEffect::Restart
    );
}

#[tokio::test]
async fn resize_rebuilds_at_the_new_shape_and_keeps_the_disk() {
    let fake = FakeAgent37::start().await;
    let manager = manager(&fake);
    let _attachment = manager
        .spawn(spawn_command(SESSION, SandboxSize::Small))
        .await
        .expect("spawn");
    let id = only_id(&fake);
    let path = format!("/v1/instances/{id}/resize");

    manager
        .resize(SESSION, SandboxSize::Default)
        .await
        .expect("resize");

    let request = fake
        .requests()
        .into_iter()
        .find(|request| request.is("POST", &path))
        .expect("the resize was sent");
    assert_eq!(request.body, json!({ "cpu": 4, "memory": 8, "disk": 12 }));

    manager
        .resize(SESSION, SandboxSize::Default)
        .await
        .expect("already that shape");
    assert_eq!(fake.count("POST", &path), 1, "an equal shape sends nothing");

    let message = container_error(manager.resize(OTHER_SESSION, SandboxSize::Default).await);
    assert!(message.contains("no sandbox to resize"), "{message}");
}

/// agent37 disks only grow. A move to a shape whose limit is below the disk
/// the instance has is refused, not sent.
#[tokio::test]
async fn resize_refuses_a_shape_the_disk_does_not_fit() {
    let fake = FakeAgent37::start().await;
    let manager = manager(&fake);
    let _attachment = manager
        .spawn(spawn_command(SESSION, SandboxSize::Default))
        .await
        .expect("spawn");
    let id = only_id(&fake);

    let message = container_error(manager.resize(SESSION, SandboxSize::Small).await);

    assert!(message.contains("disks only grow"), "{message}");
    assert_eq!(fake.count("POST", &format!("/v1/instances/{id}/resize")), 0);
}

#[tokio::test]
async fn shutdown_stops_what_the_manager_owns_and_deletes_nothing() {
    let fake = FakeAgent37::start().await;
    let manager = manager(&fake);
    let _attachment = manager
        .spawn(spawn_command(SESSION, SandboxSize::Small))
        .await
        .expect("spawn");
    let id = only_id(&fake);

    assert_eq!(manager.shutdown_all().await, 0);

    assert_eq!(fake.count("POST", &format!("/v1/instances/{id}/stop")), 1);
    assert_eq!(fake.instances()[0]["status"], "stopped");
    let message = container_error(
        manager
            .spawn(spawn_command(OTHER_SESSION, SandboxSize::Small))
            .await,
    );
    assert!(message.contains("shutting down"), "{message}");
    assert_eq!(fake.ids(), [id], "the late instance was deleted");
}

#[tokio::test]
async fn releasing_a_container_deletes_its_instance() {
    let fake = FakeAgent37::start().await;
    let manager = manager(&fake);
    let attachment = manager
        .spawn(spawn_command(SESSION, SandboxSize::Small))
        .await
        .expect("spawn");
    let mut taken = None;
    let _rest = attachment.map_transport(|container| taken = Some(container));
    let container = taken.expect("the attachment carries the container");

    container.release().await;

    assert!(fake.ids().is_empty());
}

/// What metering will read: the shape agent37 gave and the running stretch
/// in whole billed minutes.
#[tokio::test]
async fn usage_reports_billed_minutes_for_the_running_stretch() {
    let fake = FakeAgent37::start().await;
    let manager = manager(&fake);
    assert_eq!(manager.usage(SESSION), None);
    let _attachment = manager
        .spawn(spawn_command(SESSION, SandboxSize::Small))
        .await
        .expect("spawn");

    let usage = manager.usage(SESSION).expect("the instance is running");

    let shape = Shape {
        cpu: 2,
        memory: 4,
        disk: 12,
    };
    assert_eq!(usage.shape, shape);
    assert_eq!(
        usage.billed_minutes, 1,
        "a started minute is a billed minute"
    );
    assert_eq!(
        usage.cost_nanos,
        Agent37Prices::list_price(InstanceType::Vm).running_cost_nanos(shape, 1)
    );
}

/// A writer that keeps everything logged, so a test can search it.
#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<u8>>>);

impl Captured {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().expect("the log buffer is not poisoned"))
            .into_owned()
    }
}

impl io::Write for Captured {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0
            .lock()
            .expect("the log buffer is not poisoned")
            .extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Everything the adapter logs, at every level, through a spawn, a resume, a
/// refused policy, failures that echo the key back, and a teardown.
///
/// Other tests run on other threads with no subscriber. While this test's
/// subscriber is the only one registered, a callsite one of them reaches
/// first is judged by that thread's subscriber and cached as "never", which
/// drops this test's lines. A second registered subscriber, held for the
/// whole test, makes every callsite ask all of them instead.
#[tokio::test]
async fn the_key_never_appears_in_logs() {
    let _second_subscriber = tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default());
    let captured = Captured::default();
    let writer = captured.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_ansi(false)
        .with_writer(move || writer.clone())
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    let fake = FakeAgent37::start().await;
    let manager = manager(&fake);
    let echo = json!({
        "error": { "code": "unauthorized", "message": format!("bad token Bearer {TEST_KEY}") },
        "x-agent37-key": TEST_KEY,
    });

    let attachment = manager
        .spawn(spawn_command(SESSION, SandboxSize::Small))
        .await
        .expect("spawn");
    drop(attachment);
    let id = only_id(&fake);
    drop(manager.resume(SESSION).await.expect("resume"));
    manager.session_token(SESSION).await.expect("session token");

    fake.respond("create", 401, echo.clone());
    container_error(
        manager
            .spawn(spawn_command(OTHER_SESSION, SandboxSize::Small))
            .await,
    );
    fake.respond(
        "exec",
        200,
        json!({ "exit_code": 2, "stdout": TEST_KEY, "stderr": TEST_KEY }),
    );
    container_error(
        manager
            .spawn(spawn_command(OTHER_SESSION, SandboxSize::Small))
            .await,
    );
    fake.report_network(json!({ "allow": [TEST_KEY] }));
    container_error(manager.resume(SESSION).await);
    fake.respond("delete", 500, echo.clone());
    container_error(manager.teardown(SESSION).await);
    fake.respond("list", 500, echo);
    container_error(manager.resume(AgentSessionId::new()).await);
    manager.teardown(SESSION).await.expect("teardown");
    assert_eq!(manager.shutdown_all().await, 0);

    let logged = captured.text();
    assert!(
        logged.contains(&id),
        "the capture should have seen the adapter's logs"
    );
    assert!(logged.contains("instance created"));
    assert!(logged.contains("[redacted]"));
    assert!(!logged.contains(TEST_KEY), "a log line leaked the key");
    assert!(!format!("{:?}", fake.settings()).contains(TEST_KEY));
}

/// With metered model access an agent37 sandbox is pointed at the egress's
/// metered model route and signs in with its session token, as Daytona and
/// local sandboxes are. Still no vendor key and never the workspace key.
#[tokio::test]
async fn agent37_sandbox_env_with_metered_access_points_at_the_egress_model_route() {
    let fake = FakeAgent37::start().await;
    let manager = manager(&fake).with_model_access(AnthropicApiKey::metered_egress());

    let _attachment = manager
        .spawn(spawn_command(SESSION, SandboxSize::Small))
        .await
        .expect("spawn");

    let body = fake.creates().remove(0);
    assert_eq!(
        body["env"],
        json!({
            "ACP_WORKSPACE": "/workspace/repo",
            "ANTHROPIC_API_KEY": "test-session-token",
            "ANTHROPIC_BASE_URL": format!("https://{TEST_EGRESS_HOST}/model/v1"),
            "MACRO_EGRESS_URL": format!("https://{TEST_EGRESS_HOST}"),
            "MACRO_SESSION_TOKEN": "test-session-token",
        })
    );
    assert!(
        !body.to_string().contains(TEST_KEY),
        "the create body carried the workspace key"
    );
}

/// A direct vendor key never enters an agent37 sandbox: with direct access
/// the environment is the egress variables alone.
#[test]
fn agent37_sandbox_env_never_holds_a_direct_vendor_key() {
    let env = sandbox_env(
        test_egress(),
        &AnthropicApiKey::new("sk-ant-direct-vendor-key".to_owned()),
    );
    assert_eq!(
        env.keys().collect::<Vec<_>>(),
        ["ACP_WORKSPACE", "MACRO_EGRESS_URL", "MACRO_SESSION_TOKEN"]
    );
    assert!(!env.values().any(|value| value.contains("sk-ant-direct")));
}

/// The container and its two transport halves out of an attachment.
fn halves(
    attachment: agent_session::domain::connection::RuntimeAttachment<Agent37Container>,
) -> (
    crate::outbound::sidecar::SidecarSender,
    tokio::sync::mpsc::UnboundedReceiver<ToServerMessage>,
) {
    let mut taken = None;
    let _rest = attachment.map_transport(|container| taken = Some(container));
    taken.expect("the attachment carries the container").split()
}

fn is_ready(message: Option<ToServerMessage>) -> bool {
    matches!(
        message,
        Some(ToServerMessage::Event {
            event: agent_runtime_protocol::domain::schema::v0::SystemEvent::AcpReady
        })
    )
}

/// Production, 2026-11-19: agent37's proxy kept the harness's socket open
/// after the idle reaper stopped the instance, so the session never learned
/// its runtime was gone and the next prompt waited forever. The fake holds
/// its socket open the same way. An idle stop now closes the transport, so
/// the session sees it end and its next prompt resumes the sandbox.
#[tokio::test]
async fn an_idle_stop_closes_the_transport_and_resume_reconnects() {
    let fake = FakeAgent37::start().await;
    let manager = manager(&fake);
    let attachment = manager
        .spawn(spawn_command(SESSION, SandboxSize::Small))
        .await
        .expect("spawn");
    let (_sender, mut inbound) = halves(attachment);
    assert!(is_ready(inbound.recv().await));
    let id = only_id(&fake);

    crate::outbound::agent37::stops::stop_reaped(
        &manager.client,
        &manager.managed,
        vec![InstanceId::parse(&id).expect("a fake id parses")],
    )
    .await;

    assert_eq!(fake.instances()[0]["status"], "stopped");
    let ended = tokio::time::timeout(Duration::from_secs(5), inbound.recv())
        .await
        .expect("the transport ends once the instance is stopped, not never");
    assert!(
        ended.is_none(),
        "nothing more arrives from a stopped sandbox"
    );

    // The next prompt finds the session disconnected and resumes it.
    let resumed = manager.resume(SESSION).await.expect("resume");
    assert_eq!(fake.count("POST", &format!("/v1/instances/{id}/start")), 1);
    assert_eq!(fake.instances()[0]["status"], "running");
    let (_sender, mut inbound) = halves(resumed);
    assert!(
        is_ready(inbound.recv().await),
        "the resumed sandbox is ready for the prompt"
    );
}

/// A stop for any other reason (here, the out-of-credit path's bookkeeping)
/// closes the transport too.
#[tokio::test]
async fn marking_a_session_stopped_closes_its_transport() {
    let fake = FakeAgent37::start().await;
    let manager = manager(&fake);
    let attachment = manager
        .spawn(spawn_command(SESSION, SandboxSize::Small))
        .await
        .expect("spawn");
    let (_sender, mut inbound) = halves(attachment);
    assert!(is_ready(inbound.recv().await));

    manager.managed.mark_session_stopped(SESSION);

    let ended = tokio::time::timeout(Duration::from_secs(5), inbound.recv())
        .await
        .expect("the transport ends promptly");
    assert!(ended.is_none());
}

/// A sandbox that cannot be woken fails the resume, and so the prompt
/// waiting on it, with a container error, promptly. Nothing hangs, and the
/// next try works.
#[tokio::test]
async fn a_failed_wake_is_an_error_not_a_hang_and_a_retry_works() {
    let fake = FakeAgent37::start().await;
    let manager = manager(&fake);
    drop(
        manager
            .spawn(spawn_command(SESSION, SandboxSize::Small))
            .await
            .expect("spawn"),
    );
    let id = only_id(&fake);
    crate::outbound::agent37::stops::stop_reaped(
        &manager.client,
        &manager.managed,
        vec![InstanceId::parse(&id).expect("a fake id parses")],
    )
    .await;

    fake.respond("start", 500, json!({ "error": { "code": "internal" } }));
    let failed = tokio::time::timeout(Duration::from_secs(30), manager.resume(SESSION))
        .await
        .expect("a failed wake answers, it does not hang");
    let _message = container_error(failed);

    let retried = tokio::time::timeout(Duration::from_secs(30), manager.resume(SESSION))
        .await
        .expect("the retry answers");
    let (_sender, mut inbound) = halves(retried.expect("the retry wakes the sandbox"));
    assert!(is_ready(inbound.recv().await));
}
