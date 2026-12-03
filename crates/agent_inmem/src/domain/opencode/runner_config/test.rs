use super::*;

fn limits(context_window: u64, max_output: u64, long_tier: Option<u64>) -> agent::ModelLimits {
    agent::ModelLimits {
        context_window,
        max_output,
        long_tier_threshold: long_tier,
        held_window: None,
    }
}

fn models() -> RunnerModels {
    RunnerModels::new(
        [
            RunnerModel::new(
                "vercel/anthropic/claude-sonnet-5.5",
                "Claude Sonnet 5.5",
                Some(limits(1_000_000, 64_000, None)),
            ),
            RunnerModel::new(
                "vercel/anthropic/claude-haiku-5.5",
                "Claude Haiku 5.5",
                Some(limits(1_000_000, 64_000, Some(100_000))),
            ),
            RunnerModel::new(
                "vercel/openai/gpt-6.2-sol",
                "GPT-6.2 Sol",
                Some(limits(1_050_000, 128_000, Some(272_000))),
            ),
            // The same model as the first, by its chat id.
            RunnerModel::new("anthropic/claude-sonnet-5-5", "Claude Sonnet 5.5", None),
            // No route through the proxy.
            RunnerModel::new("fireworks/kimi-k3", "Kimi K3", None),
        ]
        .into_iter()
        .flatten(),
    )
}

#[test]
fn the_output_ceiling_is_prepaids() {
    assert_eq!(
        OUTPUT_TOKEN_CEILING,
        ai_billing::outbound::prepaid_run::OUTPUT_TOKEN_CEILING
    );
}

/// The limits are the funded ones `agent_inmem` compacts against: at most
/// 200,000 tokens of prompt, and under a long tier its threshold over 1.3.
#[test]
fn limits_are_the_funded_window_and_the_prepaid_output_ceiling() {
    let models = models();
    let sonnet = models
        .for_picker("vercel/anthropic/claude-sonnet-5.5")
        .expect("sonnet");
    assert_eq!(sonnet.prompt_window, 200_000);
    assert_eq!(sonnet.context_window, 1_000_000);
    assert_eq!(sonnet.max_output, 32_000);
    let haiku = models
        .for_picker("vercel/anthropic/claude-haiku-5.5")
        .expect("haiku");
    assert_eq!(haiku.prompt_window, 76_923);
    let gpt = models.for_picker("vercel/openai/gpt-6.2-sol").expect("gpt");
    assert_eq!(gpt.prompt_window, 200_000);
    assert_eq!(gpt.max_output, 32_000);
}

#[test]
fn one_runner_model_per_wire_id_and_none_without_a_route() {
    let models = models();
    assert_eq!(models.all().len(), 3);
    assert_eq!(
        models
            .for_picker("anthropic/claude-sonnet-5-5")
            .map(|model| model.picker_id.as_str()),
        Some("vercel/anthropic/claude-sonnet-5.5")
    );
    assert!(models.for_picker("fireworks/kimi-k3").is_none());
    // Auto resolves to Haiku 5.5, which the runner offers.
    assert!(models.for_picker("auto").is_some());
    assert_eq!(
        models
            .for_opencode("anthropic/openai--gpt-6-2-sol")
            .map(|model| model.picker_id.as_str()),
        Some("vercel/openai/gpt-6.2-sol")
    );
}

#[test]
fn the_config_offers_exactly_the_runner_models() {
    let config = runner_config(&models(), "auto");
    let provider = &config["provider"]["anthropic"];
    assert_eq!(
        provider["whitelist"],
        json!([
            "anthropic--claude-sonnet-5-5",
            "anthropic--claude-haiku-5-5",
            "openai--gpt-6-2-sol"
        ])
    );
    assert_eq!(
        provider["models"]["openai--gpt-6-2-sol"],
        json!({
            "id": "openai/gpt-6.2-sol",
            "name": "GPT-6.2 Sol",
            "limit": {"context": 1_050_000, "input": 200_000, "output": 32_000},
        })
    );
    assert_eq!(
        config["model"],
        json!("anthropic/anthropic--claude-haiku-5-5")
    );
    assert_eq!(config["small_model"], config["model"]);
}

/// opencode's own tools are all denied but the workspace server's and the
/// question form, last match winning; its MCP server is the egress's with
/// Code Mode off; the title agent is off.
#[test]
fn the_config_keeps_the_runner_sealed() {
    let config = runner_config(&models(), "vercel/openai/gpt-6.2-sol");
    assert_eq!(config["model"], json!("anthropic/openai--gpt-6-2-sol"));
    let mut expected = vec![json!({"action": "*", "resource": "*", "effect": "deny"})];
    for tool in [
        "macro_*", "question", "bash", "read", "write", "edit", "glob", "grep", "list",
    ] {
        expected.push(json!({"action": tool, "resource": "*", "effect": "allow"}));
    }
    assert_eq!(config["permissions"], json!(expected));
    // Files stay in the runner's working folder.
    assert_eq!(config["permission"]["external_directory"], json!("deny"));
    // Both servers ask for direct tools: the starter set and tool search on
    // the workspace server, no code mode on the session's own.
    for (name, path) in [("macro", "/mcp-macro"), ("macro_internal", "/mcp/internal")] {
        let server = &config["mcp"]["servers"][name];
        assert_eq!(server["codemode"], json!(false), "{name}");
        assert_eq!(server["url"], json!(format!("{{env:EGRESS_URL}}{path}")), "{name}");
        assert_eq!(server["headers"]["x-amalgament-catalog"], json!("direct"), "{name}");
        assert_eq!(
            server["headers"]["Authorization"],
            json!("Bearer {env:MACRO_SESSION_TOKEN}"),
            "{name}"
        );
    }
    assert_eq!(config["agents"]["title"]["disabled"], json!(true));
}

/// The spike's checked-in config is the same fixed setup.
#[test]
fn the_spike_config_matches_the_generated_fixed_setup() {
    let spike: Value = serde_json::from_str(include_str!(
        "../../../../../agent_harness/runner/opencode.runner.json"
    ))
    .expect("the spike config is JSON");
    let generated = runner_config(&models(), "auto");
    for key in ["permissions", "mcp", "agents", "permission", "instructions"] {
        assert_eq!(spike[key], generated[key], "{key}");
    }
}

/// The chat AI runs on direct tools only: both servers ask for the direct
/// catalog, no instructions file is read (the bridge carries RUNNER.md), and
/// RUNNER.md names no code mode.
#[test]
fn the_runner_asks_for_direct_tools_and_carries_its_rules() {
    let config = runner_config(&models(), "auto");
    for server in ["macro", "macro_internal"] {
        assert_eq!(
            config["mcp"]["servers"][server]["headers"]["x-amalgament-catalog"],
            "direct",
            "{server}"
        );
    }
    assert_eq!(config["instructions"], json!([]));
    for needle in [
        "SearchTools",
        "DescribeTool",
        "CallTool",
        "QueryDatabase",
        "ShowView",
        "ReadViewFormat",
        "DispatchCodingAgent",
    ] {
        assert!(RUNNER_RULES.contains(needle), "RUNNER.md lacks {needle}");
    }
    for gone in ["ExecuteCode", "DescribeCodeTools", "ReadCodeDocs", "turn_id"] {
        assert!(!RUNNER_RULES.contains(gone), "RUNNER.md still names {gone}");
    }
}

/// The runner never gets opencode's own web tools: web access goes only
/// through the workspace's WebSearch and WebFetch, which ask the owner, and
/// the runner's network reaches only the egress.
#[test]
fn the_runner_has_no_web_tools_of_its_own() {
    for web in ["webfetch", "websearch", "*"] {
        assert!(!ALLOWED_TOOLS.contains(&web), "{web} is allowed");
    }
    let config = runner_config(&models(), "auto");
    let allowed: Vec<&str> = config["permissions"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|rule| rule["effect"] == "allow")
        .map(|rule| rule["action"].as_str().unwrap())
        .collect();
    assert!(!allowed.iter().any(|action| action.contains("web")), "{allowed:?}");
    assert!(RUNNER_RULES.contains("WebFetch"));
}

/// The public catalog an outside MCP client is listed, every capability
/// on, each tool as the egress searches it.
fn public_catalog() -> Vec<Value> {
    let toolset = ai_tools::tools_for_all_capabilities(ai_tools::AiHost::Mcp).toolset;
    toolset
        .tools
        .iter()
        .map(|(name, tool)| {
            json!({
                "name": name,
                "description": tool.description,
                "inputSchema": tool.input_schema,
            })
        })
        .collect()
}

fn found(catalog: &[Value], query: &str, limit: u64) -> Vec<String> {
    agent_egress::domain::direct_tools::search(catalog, query, Some(limit))
        .lines()
        .filter_map(|line| line.strip_prefix("- "))
        .filter_map(|line| line.split(':').next())
        .map(str::to_owned)
        .collect()
}

/// Every public tool is within a runner's reach: a search for its own name
/// finds it first, and DescribeTool gives its schema.
#[test]
fn every_public_tool_is_reachable_through_search_and_describe() {
    let catalog = public_catalog();
    assert!(catalog.len() > 150, "the public catalog shrank to {}", catalog.len());
    let mut missed = Vec::new();
    for tool in &catalog {
        let name = tool["name"].as_str().unwrap_or_default();
        if !found(&catalog, name, 3).iter().any(|found| found == name) {
            missed.push(name.to_owned());
        }
        assert!(
            agent_egress::domain::direct_tools::describe(&catalog, name).is_some(),
            "{name} cannot be described"
        );
    }
    assert!(missed.is_empty(), "searching a tool's own name missed it: {missed:?}");
}

/// Plain words find the tool a person means, in the first results.
#[test]
fn plain_requests_find_their_tool() {
    let catalog = public_catalog();
    let mut missed = Vec::new();
    for (query, wanted) in [
        ("create a database with rows", "QueryDatabase"),
        ("write a summary document", "CreateDocument"),
        ("list CRM companies", "ListCompanies"),
        ("create an app", "CreateApp"),
        ("change an app", "EditApp"),
        ("make a dashboard", "CreateDashboard"),
        ("custom connection", "CreateCustomConnection"),
        ("connect an API with a username and password", "CreateCustomConnection"),
        ("set up a connection with its own sign-in host and data host", "CreateCustomConnection"),
        ("connect Google Drive", "StartConnection"),
        ("which apps are connected", "ListConnections"),
        ("create a contact in the CRM", "CreateContact"),
        ("run this every Monday at 9", "CreateRoutine"),
        ("send a message to a channel", "SendChannelMessage"),
        ("start a coding agent to build a script", "DispatchCodingAgent"),
        ("which coding agents can I use", "ListCodingAgents"),
    ] {
        let results = found(&catalog, query, 8);
        if !results.iter().any(|name| name == wanted) {
            missed.push(format!("{query:?} -> {results:?}, not {wanted}"));
        }
    }
    assert!(missed.is_empty(), "{missed:#?}");
}
