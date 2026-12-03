//! Connected apps over public MCP: the caller's own connection and a
//! teammate's share run; ReadConnection runs only reads and CallConnection
//! runs the rest on call; another person's private connection, a delete, a
//! do-not-contact refusal and a caller out of credit run nothing;
//! the meter charges the caller; calls are rate limited.

use std::collections::HashMap;
use std::sync::Mutex;

use ai_toolset::outside::{OutsideCharge, OutsideGate};
use pipedream_mcp::domain::models::SharedConnection;
use uuid::Uuid;

use super::*;
use crate::public_mcp::agent_actions::{
    ActionClass, Admitted, AgentActions, RATE_LIMITED, RateLimiter, classify,
};

fn user(name: &str) -> MacroUserIdStr<'static> {
    MacroUserIdStr::try_from(format!("macro|{name}@test.com")).unwrap()
}

fn connection(name: &str) -> PipedreamConnection {
    PipedreamConnection {
        user_id: user(name),
        app_slug: "gmail".to_owned(),
        server_name: "Gmail".to_owned(),
        account_id: format!("account-{name}"),
        enabled: true,
        provider: Default::default(),
    }
}

const READ: &str = "GMAIL_FETCH_EMAILS";
const SEND: &str = "GMAIL_SEND_EMAIL";
const DELETE: &str = "GMAIL_DELETE_MESSAGE";

/// Alice owns Gmail. `shares` names who it is shared with, and how.
struct Sharing {
    own: Vec<PipedreamConnection>,
    shares: Vec<(MacroUserIdStr<'static>, ShareMode)>,
    finished: Mutex<Vec<UseOutcome>>,
}

impl Sharing {
    fn new(shares: Vec<(&str, ShareMode)>) -> Arc<Self> {
        Self::owning(&["alice"], shares)
    }

    /// `owners` each connected Gmail themselves; Alice's is the one shared.
    fn owning(owners: &[&str], shares: Vec<(&str, ShareMode)>) -> Arc<Self> {
        Arc::new(Self {
            own: owners.iter().map(|owner| connection(owner)).collect(),
            shares: shares
                .into_iter()
                .map(|(name, mode)| (user(name), mode))
                .collect(),
            finished: Mutex::new(Vec::new()),
        })
    }

    fn shared(&self, grantee: &MacroUserIdStr<'static>) -> Vec<SharedConnection> {
        self.shares
            .iter()
            .filter(|(to, _)| to == grantee)
            .map(|(_, mode)| SharedConnection {
                share_id: Uuid::nil(),
                connection: connection("alice"),
                mode: *mode,
            })
            .collect()
    }
}

#[async_trait]
impl ShareGate for Sharing {
    async fn shared_with(
        &self,
        grantee: &MacroUserIdStr<'static>,
    ) -> anyhow::Result<Vec<SharedConnection>> {
        Ok(self.shared(grantee))
    }

    async fn usable(
        &self,
        grantee: &MacroUserIdStr<'static>,
    ) -> anyhow::Result<pipedream_mcp::domain::service::sharing::UsableConnections> {
        Ok(pipedream_mcp::domain::service::sharing::UsableConnections {
            own: self
                .own
                .iter()
                .filter(|own| &own.user_id == grantee)
                .cloned()
                .collect(),
            shared: self.shared(grantee),
        })
    }

    async fn authorize(&self, request: ConnectionUse<'_>) -> Result<UseGrant, UseRefusal> {
        if request.principal == request.owner {
            return self
                .own
                .iter()
                .find(|own| &own.user_id == request.owner && own.app_slug == request.app_slug)
                .cloned()
                .map(UseGrant::Own)
                .ok_or(UseRefusal::NotConnected);
        }
        self.shared(request.principal)
            .into_iter()
            .find(|shared| &shared.connection.user_id == request.owner)
            .map(|shared| UseGrant::Shared {
                shared,
                read_only: false,
                use_id: Uuid::nil(),
            })
            .ok_or(UseRefusal::NotShared)
    }

    async fn finish(&self, _id: Uuid, outcome: UseOutcome) {
        self.finished.lock().unwrap().push(outcome);
    }

    async fn record(&self, _record: pipedream_mcp::domain::models::ShareUse) {}
}

/// Reads are marked read-only; everything else is not.
#[derive(Default)]
struct Backend {
    ran: Mutex<Vec<(String, String)>>,
    data: Option<Value>,
    /// What the app offers; one read when unset.
    actions: Option<Vec<DescribedAction>>,
}

#[async_trait]
impl ConnectionBackend for Backend {
    async fn actions(
        &self,
        _connection: &PipedreamConnection,
    ) -> anyhow::Result<Vec<DescribedAction>> {
        if let Some(actions) = &self.actions {
            return Ok(actions.clone());
        }
        Ok(vec![DescribedAction {
            name: READ.to_owned(),
            description: "Fetch emails".to_owned(),
            input_schema: json!({"type": "object"}),
        }])
    }

    async fn read_only(&self, _app: &str, action: &str) -> Option<bool> {
        HashMap::from([(READ, true), (DELETE, true), (SEND, false)])
            .get(action)
            .copied()
    }

    async fn execute(
        &self,
        connection: &PipedreamConnection,
        action: &str,
        _arguments: &Value,
        _purpose: ProxyPurpose,
    ) -> anyhow::Result<AppToolAnswer> {
        self.ran
            .lock()
            .unwrap()
            .push((connection.account_id.clone(), action.to_owned()));
        Ok(AppToolAnswer {
            successful: true,
            data: self.data.clone().unwrap_or_else(|| json!({"messages": []})),
            error: None,
        })
    }
}

#[derive(Default)]
struct Gates {
    blocked: Option<String>,
    refuse: Option<String>,
    admitted: Mutex<Vec<(String, String)>>,
    finished: Mutex<Vec<(String, bool)>>,
}

#[async_trait]
impl ConnectionGates for Gates {
    async fn check_send(
        &self,
        _user: &MacroUserIdStr<'static>,
        _tool: &str,
        _arguments: &Value,
    ) -> Result<(), String> {
        self.blocked.clone().map_or(Ok(()), Err)
    }

    async fn admit(&self, user: &MacroUserIdStr<'static>, tool: &str) -> Result<OutsideGate, ()> {
        self.admitted
            .lock()
            .unwrap()
            .push((user.as_ref().to_owned(), tool.to_owned()));
        Ok(match &self.refuse {
            Some(text) => OutsideGate::Refuse(text.clone()),
            None => OutsideGate::Run {
                charge: Some(OutsideCharge("charge".to_owned())),
            },
        })
    }

    async fn finish(&self, user: &MacroUserIdStr<'static>, _charge: OutsideCharge, ok: bool) {
        self.finished
            .lock()
            .unwrap()
            .push((user.as_ref().to_owned(), ok));
    }
}

/// Alice has a name; everyone else is unknown.
struct Names;

#[async_trait]
impl PeopleNames for Names {
    async fn names(&self, people: &[MacroUserIdStr<'static>]) -> HashMap<String, String> {
        people
            .iter()
            .filter(|person| person.as_ref() == "macro|alice@test.com")
            .map(|person| (person.as_ref().to_owned(), "Alice Owner".to_owned()))
            .collect()
    }
}

struct World {
    sharing: Arc<Sharing>,
    backend: Arc<Backend>,
    gates: Arc<Gates>,
    connections: McpConnections,
}

fn world(shares: Vec<(&str, ShareMode)>, gates: Gates, backend: Backend) -> World {
    world_of(Sharing::new(shares), gates, backend)
}

fn world_of(sharing: Arc<Sharing>, gates: Gates, backend: Backend) -> World {
    let backend = Arc::new(backend);
    let gates = Arc::new(gates);
    let connections = McpConnections::new(
        sharing.clone(),
        backend.clone(),
        gates.clone(),
        Arc::new(Names),
    );
    World {
        sharing,
        backend,
        gates,
        connections,
    }
}

async fn call(world: &World, caller: &str, action: &str) -> CallToolResult {
    call_through(world, CALL_CONNECTION, caller, action).await
}

async fn call_through(world: &World, tool: &str, caller: &str, action: &str) -> CallToolResult {
    let (_, result) = world
        .connections
        .call_tool(
            &user(caller),
            tool,
            json!({"app": "gmail", "action": action, "arguments": {"query": "x"}}),
        )
        .await;
    result.unwrap()
}

fn text(result: &CallToolResult) -> String {
    serde_json::to_string(&result.content).unwrap()
}

fn failed(result: &CallToolResult) -> bool {
    result.is_error == Some(true)
}

#[tokio::test]
async fn the_callers_own_connection_runs_and_charges_them() {
    let world = world(vec![], Gates::default(), Backend::default());
    let result = call(&world, "alice", READ).await;
    assert!(!failed(&result), "{}", text(&result));
    assert_eq!(
        *world.backend.ran.lock().unwrap(),
        vec![("account-alice".to_owned(), READ.to_owned())]
    );
    assert_eq!(
        *world.gates.admitted.lock().unwrap(),
        vec![("macro|alice@test.com".to_owned(), format!("gmail:{READ}"))]
    );
    assert_eq!(
        *world.gates.finished.lock().unwrap(),
        vec![("macro|alice@test.com".to_owned(), true)]
    );
    assert!(result.structured_content.is_some());
}

#[tokio::test]
async fn a_team_share_runs_for_the_member_on_the_owners_account_charged_to_the_member() {
    let world = world(
        vec![("bob", ShareMode::ReadWrite)],
        Gates::default(),
        Backend::default(),
    );
    let result = call(&world, "bob", READ).await;
    assert!(!failed(&result), "{}", text(&result));
    assert_eq!(
        *world.backend.ran.lock().unwrap(),
        vec![("account-alice".to_owned(), READ.to_owned())]
    );
    // The caller is charged, never the connection's owner.
    assert_eq!(
        world.gates.admitted.lock().unwrap()[0].0,
        "macro|bob@test.com"
    );
    assert_eq!(
        *world.sharing.finished.lock().unwrap(),
        vec![UseOutcome::Ok]
    );
}

#[tokio::test]
async fn another_persons_private_connection_is_refused() {
    let world = world(vec![], Gates::default(), Backend::default());
    let result = call(&world, "carol", READ).await;
    assert!(failed(&result));
    assert!(text(&result).contains("not connected"), "{}", text(&result));
    assert!(world.backend.ran.lock().unwrap().is_empty());
    assert!(world.gates.admitted.lock().unwrap().is_empty());

    let (_, described) = world
        .connections
        .call_tool(&user("carol"), DESCRIBE_CONNECTION, json!({"app": "gmail"}))
        .await;
    assert!(failed(&described.unwrap()));
}

#[tokio::test]
async fn read_connection_runs_a_read_and_refuses_anything_else() {
    let world = world(vec![], Gates::default(), Backend::default());
    let read = call_through(&world, READ_CONNECTION, "alice", READ).await;
    assert!(!failed(&read), "{}", text(&read));
    for action in [SEND, DELETE] {
        let refused = call_through(&world, READ_CONNECTION, "alice", action).await;
        assert!(failed(&refused));
        assert!(
            text(&refused).contains("is not a read"),
            "{}",
            text(&refused)
        );
    }
    assert_eq!(
        *world.backend.ran.lock().unwrap(),
        vec![("account-alice".to_owned(), READ.to_owned())]
    );
    assert_eq!(world.gates.admitted.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn call_connection_runs_an_outward_action_on_call_through_every_gate() {
    let world = world(vec![], Gates::default(), Backend::default());
    let result = call(&world, "alice", SEND).await;
    assert!(!failed(&result), "{}", text(&result));
    assert_eq!(
        *world.backend.ran.lock().unwrap(),
        vec![("account-alice".to_owned(), SEND.to_owned())]
    );
    assert_eq!(
        *world.gates.admitted.lock().unwrap(),
        vec![("macro|alice@test.com".to_owned(), format!("gmail:{SEND}"))]
    );
    assert_eq!(
        *world.gates.finished.lock().unwrap(),
        vec![("macro|alice@test.com".to_owned(), true)]
    );
}

#[tokio::test]
async fn a_delete_never_runs_through_either_tool() {
    let world = world(vec![], Gates::default(), Backend::default());
    let result = call(&world, "alice", DELETE).await;
    assert!(failed(&result));
    assert!(
        text(&result).contains("deletes always ask"),
        "{}",
        text(&result)
    );
    assert!(failed(
        &call_through(&world, READ_CONNECTION, "alice", DELETE).await
    ));
    assert!(world.backend.ran.lock().unwrap().is_empty());
    assert!(world.gates.admitted.lock().unwrap().is_empty());
    assert!(names_a_delete("HUBSPOT_REMOVE_CONTACT"));
    assert!(names_a_delete("gmail_move_to_trash"));
    assert!(!names_a_delete("GMAIL_SEND_EMAIL"));
    assert!(!names_a_delete("SHEETS_UNDELETED_ROWS"));
}

#[tokio::test]
async fn a_view_only_share_refuses_an_outward_action() {
    let world = world(
        vec![("bob", ShareMode::ReadOnly)],
        Gates::default(),
        Backend::default(),
    );
    let result = call(&world, "bob", SEND).await;
    assert!(failed(&result));
    assert!(world.backend.ran.lock().unwrap().is_empty());
    assert!(world.gates.admitted.lock().unwrap().is_empty());
    let read = call_through(&world, READ_CONNECTION, "bob", READ).await;
    assert!(!failed(&read), "{}", text(&read));
}

#[tokio::test]
async fn do_not_contact_refuses_before_anything_is_charged() {
    let gates = Gates {
        blocked: Some("Nothing was sent: that contact asked not to be contacted.".to_owned()),
        ..Gates::default()
    };
    let world = world(vec![], gates, Backend::default());
    let result = call(&world, "alice", READ).await;
    assert!(failed(&result));
    assert!(text(&result).contains("not to be contacted"));
    assert!(world.backend.ran.lock().unwrap().is_empty());
    assert!(world.gates.admitted.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_caller_out_of_credit_is_refused_and_the_share_use_is_closed() {
    let gates = Gates {
        refuse: Some(crate::outside_actions::NO_CREDIT.to_owned()),
        ..Gates::default()
    };
    let world = world(
        vec![("bob", ShareMode::ReadWrite)],
        gates,
        Backend::default(),
    );
    let result = call(&world, "bob", READ).await;
    assert!(failed(&result));
    assert!(text(&result).contains("out of credits"));
    assert!(world.backend.ran.lock().unwrap().is_empty());
    assert_eq!(
        *world.sharing.finished.lock().unwrap(),
        vec![UseOutcome::Refused]
    );
}

#[tokio::test]
async fn describe_lists_the_apps_actions_and_shared_apps() {
    let world = world(
        vec![("bob", ShareMode::ReadOnly)],
        Gates::default(),
        Backend::default(),
    );
    let (_, result) = world
        .connections
        .call_tool(&user("bob"), DESCRIBE_CONNECTION, json!({"app": "gmail"}))
        .await;
    let value = result.unwrap().structured_content.unwrap();
    assert_eq!(value["via"], "shared");
    assert_eq!(value["view_only"], true);
    assert_eq!(value["actions"][0]["name"], READ);

    let (_, listed) = world
        .connections
        .call_tool(&user("bob"), DESCRIBE_CONNECTION, json!({}))
        .await;
    let listed = listed.unwrap().structured_content.unwrap();
    assert_eq!(listed["apps"][0]["app"], "gmail");
    assert_eq!(listed["apps"][0]["accounts"][0]["mode"], "read_only");
}

const SHARE_KEY: &str = "00000000-0000-0000-0000-000000000000";

async fn call_as(
    world: &World,
    tool: &str,
    caller: &str,
    action: &str,
    account: Option<&str>,
) -> CallToolResult {
    let mut args = json!({"app": "gmail", "action": action, "arguments": {"query": "x"}});
    if let Some(account) = account {
        args["account"] = json!(account);
    }
    let (_, result) = world.connections.call_tool(&user(caller), tool, args).await;
    result.unwrap()
}

#[tokio::test]
async fn describe_lists_the_callers_own_account_and_each_share_by_owner_name() {
    let world = world_of(
        Sharing::owning(&["alice", "bob"], vec![("bob", ShareMode::ReadWrite)]),
        Gates::default(),
        Backend::default(),
    );
    let (_, listed) = world
        .connections
        .call_tool(&user("bob"), DESCRIBE_CONNECTION, json!({}))
        .await;
    let listed = listed.unwrap().structured_content.unwrap();
    let apps = listed["apps"].as_array().unwrap();
    assert_eq!(apps.len(), 1, "one entry per app: {listed}");
    let accounts = apps[0]["accounts"].as_array().unwrap();
    assert_eq!(accounts.len(), 2);
    assert_eq!(accounts[0]["account"], OWN_ACCOUNT);
    assert_eq!(accounts[0]["owner"], "you");
    assert_eq!(accounts[1]["account"], SHARE_KEY);
    assert_eq!(accounts[1]["owner"], "Alice Owner");
    assert_eq!(accounts[1]["mode"], "read_write");
    assert!(
        !listed.to_string().contains("@test.com"),
        "no emails: {listed}"
    );
}

#[tokio::test]
async fn a_chosen_share_runs_on_the_owners_account_through_the_gate_even_with_an_own_one() {
    let world = world_of(
        Sharing::owning(&["alice", "bob"], vec![("bob", ShareMode::ReadWrite)]),
        Gates::default(),
        Backend::default(),
    );
    let result = call_as(&world, CALL_CONNECTION, "bob", SEND, Some(SHARE_KEY)).await;
    assert!(!failed(&result), "{}", text(&result));
    assert_eq!(
        *world.backend.ran.lock().unwrap(),
        vec![("account-alice".to_owned(), SEND.to_owned())]
    );
    // Through the share gate: its use is recorded and finished.
    assert_eq!(
        *world.sharing.finished.lock().unwrap(),
        vec![UseOutcome::Ok]
    );
    // Charged to the caller.
    assert_eq!(
        world.gates.admitted.lock().unwrap()[0].0,
        "macro|bob@test.com"
    );

    let unknown = call_as(&world, CALL_CONNECTION, "bob", SEND, Some("nope")).await;
    assert!(failed(&unknown));
    assert!(
        text(&unknown).contains("no account nope"),
        "{}",
        text(&unknown)
    );
}

#[tokio::test]
async fn a_chosen_view_only_share_refuses_an_act_but_reads() {
    let world = world_of(
        Sharing::owning(&["alice", "bob"], vec![("bob", ShareMode::ReadOnly)]),
        Gates::default(),
        Backend::default(),
    );
    let refused = call_as(&world, CALL_CONNECTION, "bob", SEND, Some(SHARE_KEY)).await;
    assert!(failed(&refused));
    assert!(world.backend.ran.lock().unwrap().is_empty());
    let read = call_as(&world, READ_CONNECTION, "bob", READ, Some(SHARE_KEY)).await;
    assert!(!failed(&read), "{}", text(&read));
    assert_eq!(
        *world.backend.ran.lock().unwrap(),
        vec![("account-alice".to_owned(), READ.to_owned())]
    );
}

#[tokio::test]
async fn without_an_account_the_callers_own_is_used_else_the_first_share() {
    let both = world_of(
        Sharing::owning(&["alice", "bob"], vec![("bob", ShareMode::ReadWrite)]),
        Gates::default(),
        Backend::default(),
    );
    let result = call_as(&both, CALL_CONNECTION, "bob", SEND, None).await;
    assert!(!failed(&result), "{}", text(&result));
    let own = call_as(&both, CALL_CONNECTION, "bob", SEND, Some(OWN_ACCOUNT)).await;
    assert!(!failed(&own), "{}", text(&own));
    assert_eq!(
        *both.backend.ran.lock().unwrap(),
        vec![
            ("account-bob".to_owned(), SEND.to_owned()),
            ("account-bob".to_owned(), SEND.to_owned()),
        ]
    );

    let share_only = world(
        vec![("bob", ShareMode::ReadWrite)],
        Gates::default(),
        Backend::default(),
    );
    let result = call_as(&share_only, CALL_CONNECTION, "bob", SEND, None).await;
    assert!(!failed(&result), "{}", text(&result));
    assert_eq!(
        *share_only.backend.ran.lock().unwrap(),
        vec![("account-alice".to_owned(), SEND.to_owned())]
    );
    let no_own = call_as(&share_only, CALL_CONNECTION, "bob", SEND, Some(OWN_ACCOUNT)).await;
    assert!(failed(&no_own));
    assert!(text(&no_own).contains("not connected"), "{}", text(&no_own));
}

/// An app the size of the biggest real ones: 300 actions, each with a long
/// description and a large schema.
fn large_app() -> Backend {
    let actions = (0..300)
        .map(|index| DescribedAction {
            name: format!("BIGAPP_ACTION_NUMBER_{index:03}"),
            description: format!(
                "Does thing number {index} in the spreadsheet. {}",
                "More detail about every field and edge case. ".repeat(20)
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "field": {"type": "string", "description": "x".repeat(400)},
                    "marker": {"const": format!("schema-{index}")},
                },
            }),
        })
        .collect();
    Backend {
        actions: Some(actions),
        ..Backend::default()
    }
}

async fn describe(world: &World, args: Value) -> CallToolResult {
    let (_, result) = world
        .connections
        .call_tool(&user("alice"), DESCRIBE_CONNECTION, args)
        .await;
    result.unwrap()
}

#[tokio::test]
async fn describing_a_large_app_lists_names_compactly_and_pages_to_every_action() {
    let world = world(vec![], Gates::default(), large_app());
    let result = describe(&world, json!({"app": "gmail"})).await;
    let size = text(&result).chars().count();
    assert!(size < 20_000, "the text a client reads: {size}");
    let value = result.structured_content.unwrap();
    assert!(value.to_string().chars().count() < 20_000);
    assert!(
        !value.to_string().contains("schema-"),
        "no schemas in a listing"
    );
    assert_eq!(value["total_actions"], 300);
    assert_eq!(value["actions"][0]["name"], "BIGAPP_ACTION_NUMBER_000");
    assert_eq!(
        value["actions"][0]["description"],
        "Does thing number 0 in the spreadsheet."
    );

    // Following next_offset reaches every action, each once.
    let mut seen = Vec::new();
    let mut offset = Some(0);
    while let Some(at) = offset {
        let page = describe(&world, json!({"app": "gmail", "offset": at}))
            .await
            .structured_content
            .unwrap();
        assert!(page.to_string().chars().count() < 20_000);
        for action in page["actions"].as_array().unwrap() {
            seen.push(action["name"].as_str().unwrap().to_owned());
        }
        offset = page["next_offset"].as_u64().map(|next| next as usize);
    }
    assert_eq!(seen.len(), 300);
    assert_eq!(seen.last().unwrap(), "BIGAPP_ACTION_NUMBER_299");
}

#[tokio::test]
async fn describing_with_a_query_filters_and_with_an_action_gives_its_schema() {
    let world = world(vec![], Gates::default(), large_app());
    let filtered = describe(&world, json!({"app": "gmail", "query": "number_29"}))
        .await
        .structured_content
        .unwrap();
    let names: Vec<&str> = filtered["actions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|action| action["name"].as_str().unwrap())
        .collect();
    assert_eq!(names.len(), 10, "290 to 299: {names:?}");
    assert!(names.contains(&"BIGAPP_ACTION_NUMBER_299"));
    assert!(filtered.get("next_offset").is_none());

    let none = describe(
        &world,
        json!({"app": "gmail", "query": "THING NUMBER 7 nope"}),
    )
    .await
    .structured_content
    .unwrap();
    assert_eq!(none["matching_actions"], 0);

    let one = describe(
        &world,
        json!({"app": "gmail", "action": "BIGAPP_ACTION_NUMBER_250"}),
    )
    .await
    .structured_content
    .unwrap();
    assert_eq!(one["action"]["name"], "BIGAPP_ACTION_NUMBER_250");
    assert_eq!(
        one["action"]["input_schema"]["properties"]["marker"]["const"],
        "schema-250"
    );
    assert!(one["action"]["description"].as_str().unwrap().len() > 500);
    assert!(one.get("actions").is_none());

    let missing = describe(&world, json!({"app": "gmail", "action": "NOPE"})).await;
    assert!(failed(&missing));
    assert!(text(&missing).contains("no action named NOPE"));
}

#[test]
fn both_run_tools_say_to_describe_an_action_for_its_schema() {
    let tools = McpConnections::definitions();
    for tool in &tools[..2] {
        assert!(tool.description.as_deref().unwrap_or_default().contains(
            "then DescribeConnection with app and action for that action's input schema"
        ));
    }
    let describe = &tools[2].input_schema["properties"];
    assert!(describe.get("query").is_some());
    assert!(describe.get("action").is_some());
}

#[tokio::test]
async fn a_result_past_the_cap_is_cut_and_never_structured() {
    let backend = Backend {
        data: Some(json!("x".repeat(MAX_RESULT_CHARS + 10))),
        ..Backend::default()
    };
    let world = world(vec![], Gates::default(), backend);
    let result = call(&world, "alice", READ).await;
    assert!(result.structured_content.is_none());
    assert!(text(&result).contains("Truncated"));
}

#[test]
fn only_marked_reads_not_named_like_sends_deletes_or_payments_run_at_once() {
    assert!(!is_outward("gmail", READ, Some(true)));
    assert!(is_outward("gmail", READ, None));
    assert!(is_outward("gmail", READ, Some(false)));
    assert!(is_outward("gmail", SEND, Some(true)));
    assert!(is_outward("gmail", DELETE, Some(true)));
    assert!(is_outward("stripe", "STRIPE_CREATE_REFUND", Some(true)));
    assert!(is_outward("hubspot", "HUBSPOT_REMOVE_CONTACT", Some(true)));
}

#[tokio::test]
async fn calling_a_connected_app_is_its_own_class_and_rate_limited() {
    assert_eq!(classify(CALL_CONNECTION), ActionClass::ConnectedApp);
    assert_eq!(classify(DESCRIBE_CONNECTION), ActionClass::Read);
    let actions = AgentActions::new(None, Some(RateLimiter::new(1, 100)));
    assert!(matches!(
        actions.admit("u", CALL_CONNECTION, &json!({})).await,
        Admitted::Run { action: None }
    ));
    assert!(matches!(
        actions.admit("u", CALL_CONNECTION, &json!({})).await,
        Admitted::Refuse(RATE_LIMITED)
    ));
}

#[test]
fn the_tools_are_listed_with_schemas_and_honest_annotations() {
    let tools = McpConnections::definitions();
    let names: Vec<&str> = tools.iter().map(|tool| tool.name.as_ref()).collect();
    assert_eq!(
        names,
        vec![READ_CONNECTION, CALL_CONNECTION, DESCRIBE_CONNECTION]
    );
    assert!(
        tools
            .iter()
            .all(|tool| tool.input_schema.contains_key("properties"))
    );
    let read = tools[0].annotations.as_ref().unwrap();
    assert_eq!(read.read_only_hint, Some(true));
    assert_eq!(read.destructive_hint, Some(false));
    let act = tools[1].annotations.as_ref().unwrap();
    assert_eq!(act.read_only_hint, Some(false));
    assert_eq!(act.destructive_hint, Some(true));
    assert_eq!(act.open_world_hint, Some(true));
    assert!(McpConnections::serves(READ_CONNECTION));
    assert!(McpConnections::serves(CALL_CONNECTION));
    assert!(!McpConnections::serves("ListConnections"));
}

#[tokio::test]
async fn do_not_contact_refuses_an_outward_action_before_anything_runs() {
    let gates = Gates {
        blocked: Some("Nothing was sent: that contact asked not to be contacted.".to_owned()),
        ..Gates::default()
    };
    let world = world(vec![], gates, Backend::default());
    let result = call(&world, "alice", SEND).await;
    assert!(failed(&result));
    assert!(world.backend.ran.lock().unwrap().is_empty());
    assert!(world.gates.admitted.lock().unwrap().is_empty());
}
