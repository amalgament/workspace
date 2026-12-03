//! Toolset construction tests.
//!
//! Adding a tool to a toolset runs its input schema through
//! `generate_validated_input_schema` (via `AsyncToolObject::try_from_tool`),
//! which enforces the strict-mode requirements shared by OpenAI and
//! Anthropic. On a validation failure that path `.expect()`-panics, so a tool
//! with an unsupported schema (e.g. a `HashMap` that emits
//! `additionalProperties`) used to surface only at runtime when the service
//! built its toolset.
//!
//! These tests build every toolset the crate exposes. If any tool fails
//! schema validation, construction panics and the corresponding test fails —
//! turning that runtime failure into a test-time failure.

use super::*;
use ai_toolset::ToolSet as _;

#[test]
fn connector_discovery_is_eager_only_in_agent_sessions() {
    assert!(EAGER_TOOLS.contains(&"DiscoverConnectors"));
    assert!(
        tools_for(AiHost::AgentSession)
            .toolset
            .tools
            .contains_key("DiscoverConnectors")
    );
    for host in [AiHost::Chat, AiHost::ChannelBot, AiHost::Mcp] {
        assert!(
            !tools_for(host)
                .toolset
                .tools
                .contains_key("DiscoverConnectors")
        );
    }
}

#[test]
fn no_host_offers_the_removed_subagent_tool() {
    for host in [
        AiHost::Chat,
        AiHost::AgentSession,
        AiHost::ChannelBot,
        AiHost::Mcp,
    ] {
        let tools = tools_for(host);
        assert!(!tools.toolset.tools.contains_key("Subagent"), "{host:?}");
        assert!(
            !tools.deferred.iter().any(|tool| tool.name == "Subagent"),
            "{host:?}"
        );
    }
    assert!(
        !tools_for_agent_code_mode()
            .toolset
            .tools
            .contains_key("Subagent")
    );
    assert!(!EAGER_TOOLS.contains(&"Subagent"));
}

#[test]
fn base_toolset_passes_schema_validation() {
    let tools = base_toolset();
    for name in [
        "ListDatabases",
        "DescribeDatabase",
        "QueryDatabase",
        "SaveDatabaseView",
    ] {
        assert!(
            tools.tools.contains_key(name),
            "delegated agents need {name}"
        );
    }
}

#[test]
fn database_only_toolset_exposes_exactly_its_database_capabilities() {
    let tools = database_tools();
    let names = tools
        .tools
        .keys()
        .map(String::as_str)
        .collect::<std::collections::BTreeSet<_>>();
    let expected = [
        "ListDatabases",
        "DescribeDatabase",
        "QueryDatabase",
        "SaveDatabaseView",
        "DeleteDatabaseView",
        "SaveDatabaseQuery",
        "CreateDatabaseWebhook",
        "ListDatabaseWebhooks",
    ]
    .into_iter()
    .collect();
    assert_eq!(names, expected);
    assert!(
        tools.user_tools.is_empty(),
        "database actions must not expose email/calendar composers"
    );
}

#[test]
fn dashboard_authoring_tools_are_available_in_workspace_agent_hosts() {
    for host in [AiHost::Chat, AiHost::AgentSession] {
        let tools = tools_for(host);
        for name in [
            "ListDatabases",
            "DescribeDatabase",
            "QueryDatabase",
            "SaveDatabaseQuery",
            "CreateDocument",
            "ReadContent",
            "EditDocument",
            "UpdateSharing",
        ] {
            assert!(
                tools.toolset.tools.contains_key(name),
                "{host:?} needs {name} to create or revise a Macro dashboard"
            );
        }
    }
}

#[test]
fn every_host_toolset_passes_schema_validation() {
    for host in [
        AiHost::Chat,
        AiHost::AgentSession,
        AiHost::ChannelBot,
        AiHost::Mcp,
    ] {
        let tools = tools_for_all_capabilities(host);
        assert!(
            tools.toolset.tools.contains_key("GenerateImage"),
            "{host:?} must expose image generation when it is configured"
        );
        // When to make a picture, and what to do with the result, is told in
        // the tool's own description, not in the system prompt.
        let description = &tools.toolset.tools["GenerateImage"].description;
        for guidance in [
            "Use for pictures, illustrations, diagram concepts, logo ideas, mockups",
            "The tool displays the image inline in chat.",
            "copy the returned markdown verbatim on its own line",
            "Do not cite it as a document.",
        ] {
            assert!(description.contains(guidance), "{host:?}: {guidance}");
        }
    }
}

#[test]
fn image_generation_is_not_advertised_without_a_provider() {
    for host in [
        AiHost::Chat,
        AiHost::AgentSession,
        AiHost::ChannelBot,
        AiHost::Mcp,
    ] {
        let tools = tools_for_inner(host, false, false, true, true, true, true, true, true);
        assert!(
            !tools.toolset.tools.contains_key("GenerateImage"),
            "{host:?} must not offer GenerateImage without an image provider"
        );
        assert!(
            !tools
                .deferred
                .iter()
                .any(|tool| tool.name == "GenerateImage"),
            "{host:?} must not list GenerateImage as a deferred tool"
        );
        let prompt = tools.prompt.to_string();
        assert!(
            !prompt.contains("GenerateImage"),
            "{host:?} prompt must not mention GenerateImage"
        );
        assert!(prompt.contains("Image generation is not available here"));
    }
    let code_mode = tools_for_inner(
        AiHost::AgentSession,
        true,
        false,
        true,
        true,
        true,
        true,
        true,
        true,
    );
    assert!(!code_mode.toolset.tools.contains_key("GenerateImage"));
    assert!(!code_mode.prompt.to_string().contains("GenerateImage"));
}

#[test]
fn prepaid_hosts_never_offer_server_tools_with_per_use_fees() {
    for (host, code_mode) in [
        (AiHost::Chat, false),
        (AiHost::AgentSession, false),
        (AiHost::AgentSession, true),
        (AiHost::ChannelBot, false),
        (AiHost::Mcp, false),
    ] {
        let tools = tools_for_inner(host, code_mode, true, false, true, true, true, true, true);
        let prompt = tools.prompt.to_string();
        for name in ANTHROPIC_SERVER_TOOLS {
            assert!(!tools.toolset.tools.contains_key(*name), "{host:?}: {name}");
            assert!(
                !tools.deferred.iter().any(|tool| tool.name == *name),
                "{host:?}: {name}"
            );
            assert!(!prompt.contains(name), "{host:?} prompt mentions {name}");
        }
        assert!(prompt.contains("Web search, web fetch and code execution are not available"));
    }
    assert!(
        tools_for_inner(AiHost::Chat, false, true, true, true, true, true, true, true)
            .toolset
            .tools
            .contains_key("WebSearch")
    );
}

/// Without `TAVILY_API_KEY` no host lists `WebSearch` or `WebFetch`, in its
/// tools, its deferred catalog or its prompt; with the key every host but
/// code mode (which uses `macro.web`) lists them as before.
#[test]
fn web_search_is_listed_only_where_wired() {
    for (host, code_mode) in [
        (AiHost::Chat, false),
        (AiHost::AgentSession, false),
        (AiHost::AgentSession, true),
        (AiHost::ChannelBot, false),
        (AiHost::Mcp, false),
    ] {
        let unwired = tools_for_inner(host, code_mode, true, true, true, true, false, true, true);
        let prompt = unwired.prompt.to_string();
        for name in ["WebSearch", "WebFetch"] {
            assert!(
                !unwired.toolset.tools.contains_key(name),
                "{host:?}: {name}"
            );
            assert!(
                !unwired.deferred.iter().any(|tool| tool.name == name),
                "{host:?}: {name} deferred"
            );
            assert!(!prompt.contains(name), "{host:?} prompt mentions {name}");
        }
        assert!(
            prompt.contains("Web search is not available in this workspace yet"),
            "{host:?}"
        );
        // Code execution is not web search: it stays.
        if !code_mode {
            assert!(
                unwired.toolset.tools.contains_key("BashCodeExecution"),
                "{host:?}"
            );
        }

        let wired = tools_for_inner(host, code_mode, true, true, true, true, true, true, true);
        let wired_prompt = wired.prompt.to_string();
        assert!(
            !wired_prompt.contains("Web search is not available in this workspace yet"),
            "{host:?}"
        );
        if !code_mode {
            for name in ["WebSearch", "WebFetch"] {
                assert!(wired.toolset.tools.contains_key(name), "{host:?}: {name}");
            }
        }
    }
}

/// Gemini rejects a whole request when one tool schema has a `$ref` loop of
/// required fields or nests too deeply, so every turn advertising that tool
/// fails.
#[test]
fn every_tool_schema_is_one_gemini_accepts() {
    let mut schemas = Vec::new();
    for tools in [
        tools_for(AiHost::Chat),
        tools_for(AiHost::AgentSession),
        tools_for(AiHost::ChannelBot),
        tools_for(AiHost::Mcp),
        tools_for_agent_code_mode(),
    ] {
        let advertised = tools.toolset.request_schemas().unwrap_or_default();
        schemas.extend(advertised.into_iter().map(|tool| (tool.name, tool.schema)));
        schemas.extend(
            tools
                .deferred
                .iter()
                .map(|tool| (tool.name.clone(), tool.schema.clone())),
        );
    }
    let base = base_toolset().request_schemas().unwrap_or_default();
    schemas.extend(base.into_iter().map(|tool| (tool.name, tool.schema)));
    assert!(schemas.iter().any(|(name, _)| name == "DisplayResults"));
    for (name, schema) in schemas {
        assert_eq!(
            ai_toolset::schema::required_ref_loop(schema.as_value()),
            None,
            "{name}"
        );
        let depth = ai_toolset::schema::nesting_depth(schema.as_value());
        assert!(
            depth <= ai_toolset::schema::GEMINI_MAX_SCHEMA_DEPTH,
            "{name} nests {depth} levels"
        );
    }
}

#[test]
fn coding_dispatch_is_available_to_every_host_but_not_the_base_toolset() {
    for host in [
        AiHost::Chat,
        AiHost::AgentSession,
        AiHost::ChannelBot,
        AiHost::Mcp,
    ] {
        let tools = tools_for(host);
        for name in [
            "ListCodingAgents",
            "ListAgentUpdates",
            "DispatchCodingAgent",
        ] {
            assert!(tools.toolset.tools.contains_key(name), "{host:?}: {name}");
        }
        for name in ["ListCodingAgents", "DispatchCodingAgent"] {
            assert!(tools.prompt.to_string().contains(name), "{host:?}: {name}");
        }
    }
    let base = base_toolset();
    for name in [
        "ListCodingAgents",
        "ListAgentUpdates",
        "DispatchCodingAgent",
    ] {
        assert!(!base.tools.contains_key(name));
    }
}

#[test]
fn code_mode_runs_confirmed_actions_through_the_sdk_instead_of_the_tools() {
    let tools = tools_for_agent_code_mode();
    let prompt = tools.prompt.to_string();
    for name in ["SendConfirmedEmail", "CreateConfirmedCalendarEvent"] {
        assert!(!tools.toolset.tools.contains_key(name), "{name}");
        assert!(
            !tools.deferred.iter().any(|tool| tool.name == name),
            "{name}"
        );
        assert!(!prompt.contains(name), "{name}");
    }
    assert!(prompt.contains("macro.email.sendConfirmed"));
    assert!(prompt.contains("macro.calendar.createConfirmed"));
}

#[test]
fn code_mode_starts_agents_through_the_sdk_instead_of_dispatch_tools() {
    let tools = tools_for_agent_code_mode();
    let prompt = tools.prompt.to_string();
    for name in [
        "ListCodingAgents",
        "DispatchCodingAgent",
        "CreateAgentSession",
    ] {
        assert!(!tools.toolset.tools.contains_key(name), "{name}");
        assert!(
            !tools.deferred.iter().any(|tool| tool.name == name),
            "{name}"
        );
        assert!(!prompt.contains(name), "{name}");
    }
    assert!(!tools.toolset.tools.contains_key("ListAgentUpdates"));
    assert!(prompt.contains("macro.agents.coding()"));
    assert!(prompt.contains("macro.agentSessions.createManaged"));
    assert!(
        !tools_for(AiHost::AgentSession)
            .prompt
            .to_string()
            .contains("createManaged")
    );
}

/// Code mode hides direct tools whose work the SDK does, while other
/// hosts keep them.
#[test]
fn code_mode_hides_tools_the_sdk_covers() {
    let code_mode = tools_for_agent_code_mode();
    let direct = tools_for(AiHost::AgentSession);
    for name in [
        "ListTags",
        "CreateTag",
        "EditTag",
        "DeleteTag",
        "OpenDirectMessage",
        "MuteNotifications",
        "GetTeamAvailability",
        "CreateDocument",
        "UpdateSharing",
        "SaveDatabaseQuery",
        "GetCompany",
        "CreateCompany",
        "CreateContact",
        "ImportCompaniesCsv",
        "ListPipelines",
        "CreatePipeline",
        "FindPipelineEntries",
        "AddToPipeline",
        "UpdatePipelineEntries",
        "RemoveFromPipeline",
        "EditPipeline",
        "ImportPipelineCsv",
        "ExportPipelineCsv",
        "ReadChannelMessageContext",
        "ShareWithChannel",
        "ListImportEntities",
        "CreateImportEntity",
        "DeleteImportEntity",
        "ImportNotionPage",
        "ListInitiatives",
        "ReadInitiative",
        "CreateInitiative",
        "UpdateInitiative",
        "UpdateInitiativeSharing",
        "DeleteInitiative",
        "ListAgents",
        "ConfigureAgent",
    ] {
        assert!(!code_mode.toolset.tools.contains_key(name), "{name}");
        assert!(
            !code_mode.deferred.iter().any(|tool| tool.name == name),
            "{name}"
        );
        assert!(direct.toolset.tools.contains_key(name), "{name}");
    }
}

#[test]
fn code_mode_manages_bots_and_presents_credential_cards_through_the_sdk() {
    let tools = tools_for_agent_code_mode();
    for name in [
        "IssueBotCredential",
        "ListBots",
        "CreateBot",
        "ConfigureBot",
        "DeleteBot",
        "GetBotWebhooks",
        "ManageBotChannelAccess",
    ] {
        assert!(!tools.toolset.tools.contains_key(name), "{name}");
        assert!(
            !tools.deferred.iter().any(|tool| tool.name == name),
            "{name}"
        );
    }
}

#[test]
fn code_mode_reads_and_edits_office_and_design_files_through_the_sdk() {
    let tools = tools_for_agent_code_mode();
    for name in [
        "ReadPresentation",
        "EditPresentation",
        "ReadWordDocument",
        "EditWordDocument",
        "ReadDesign",
        "ReadPhotoshopDocument",
        "ReadIllustratorDocument",
    ] {
        assert!(!tools.toolset.tools.contains_key(name), "{name}");
        assert!(
            !tools.deferred.iter().any(|tool| tool.name == name),
            "{name}"
        );
    }
    assert!(
        tools_for(AiHost::AgentSession)
            .toolset
            .tools
            .contains_key("EditPresentation")
    );
}

#[test]
fn project_workflows_are_available_in_every_host_alongside_folder_and_property_tools() {
    let names = [
        "ListInitiatives",
        "ReadInitiative",
        "CreateInitiative",
        "UpdateInitiative",
        "DeleteInitiative",
        "UpdateInitiativeSharing",
        "ReadInitiativeActivity",
        "SetEntityProperty",
        "ReadDiscussion",
        "Comment",
        "CommentOnText",
        "ResolveComment",
        "CreateProject",
        "ReadProject",
    ];
    for host in [
        AiHost::Chat,
        AiHost::AgentSession,
        AiHost::ChannelBot,
        AiHost::Mcp,
    ] {
        let json = frontend_schemas_builder()
            .merge(&tools_for(host))
            .build()
            .to_json_pretty()
            .expect("schemas serialize");
        let schema: serde_json::Value = serde_json::from_str(&json).unwrap();
        let tools = schema["tools"].as_array().unwrap();
        for name in names {
            assert!(
                tools.iter().any(|tool| tool["name"] == name),
                "{host:?} must expose {name}"
            );
        }
    }
}

/// Every host, including MCP, can take the item actions the app's menus
/// offer: editing channel messages and comments, trashing, duplicating,
/// renaming, sharing, favoriting, and muting items, DMs, CRM records, calls,
/// skills, and routines.
#[test]
fn app_item_actions_are_available_in_every_host() {
    let names = [
        "EditChannelMessage",
        "DeleteChannelMessage",
        "ReactToChannelMessage",
        "OpenDirectMessage",
        "EditComment",
        "DeleteComment",
        "CreateSkill",
        "MoveToTrash",
        "DuplicateItem",
        "RenameItem",
        "UpdateSharing",
        "SetFavorite",
        "MuteNotifications",
        "RunRoutine",
        "DeleteRoutine",
        "CreateCompany",
        "CreateContact",
        "UpdateCallRecord",
        "DeleteCallRecord",
    ];
    for host in [
        AiHost::Chat,
        AiHost::AgentSession,
        AiHost::ChannelBot,
        AiHost::Mcp,
    ] {
        let tools = tools_for(host);
        for name in names {
            assert!(
                tools.toolset.tools.contains_key(name),
                "{host:?} must expose {name}"
            );
        }
    }
}

/// Every host reads the design files the native engines open, and each
/// reader's description says the file is read-only to tools.
#[test]
fn design_file_readers_are_available_in_every_host_with_their_guidance() {
    for host in [
        AiHost::Chat,
        AiHost::AgentSession,
        AiHost::ChannelBot,
        AiHost::Mcp,
    ] {
        let tools = tools_for(host);
        for name in [
            "ReadDesign",
            "ReadPhotoshopDocument",
            "ReadIllustratorDocument",
        ] {
            let tool = &tools.toolset.tools[name];
            assert!(
                tool.description
                    .contains("describe changes for the user to make"),
                "{host:?}: {name}"
            );
        }
    }
    assert!(base_toolset().tools.contains_key("ReadPhotoshopDocument"));
    assert!(base_toolset().tools.contains_key("ReadIllustratorDocument"));
}

/// Document answers get the one SQL tool, not a read-only twin: the access
/// they run over refuses the writes (see `databases_sql`'s view-only tests).
#[test]
fn document_answers_expose_discovery_and_the_one_query_tool() {
    let tools = database_read_only_tools();
    let names = tools
        .tools
        .keys()
        .map(String::as_str)
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(
        names,
        ["ListDatabases", "DescribeDatabase", "QueryDatabase"]
            .into_iter()
            .collect()
    );
    assert_eq!(
        tools.tools["QueryDatabase"].annotations,
        database_tools().tools["QueryDatabase"].annotations,
        "the same QueryDatabase every host gets"
    );
    assert!(tools.user_tools.is_empty());
}

/// An agent session finishes user tools in the turn, so it keeps chat's
/// deferring registrations - and gets the prompt that says a review card,
/// not a pending composer, is what follows the call.
#[test]
fn the_agent_session_host_keeps_chats_user_tools_with_the_review_prompt() {
    let session = tools_for(AiHost::AgentSession);
    assert!(
        session
            .toolset
            .user_tools
            .contains_key("CreateCalendarEvent")
    );
    assert!(session.toolset.user_tools.contains_key("SendEmail"));
    // The confirmed twins execute in the loop, beside the deferring tools,
    // for the prompts a session reads out of a thread.
    assert!(session.toolset.tools.contains_key("SendConfirmedEmail"));
    assert!(
        session
            .toolset
            .tools
            .contains_key("CreateConfirmedCalendarEvent")
    );
    let prompt = session.prompt.to_string();
    assert!(prompt.contains("review card"));
    assert!(!prompt.contains("PendingUserExecution"));
    let names = |host: AiHost, skip: &[&str]| -> std::collections::BTreeSet<String> {
        tools_for(host)
            .toolset
            .request_schemas()
            .expect("schemas")
            .into_iter()
            .map(|schema| schema.name.to_string())
            .filter(|name| !skip.contains(&name.as_str()))
            .collect()
    };
    // Publishing an app and connecting an MCP server wait for the person's
    // review card, which only a session has.
    let session_names = names(
        AiHost::AgentSession,
        &["DiscoverConnectors", "PublishApp", "ConnectMcpServer"],
    );
    let chat_names = names(AiHost::Chat, &["DisplayResults", "ReadToolResult"]);
    assert_eq!(
        (
            session_names.difference(&chat_names).collect::<Vec<_>>(),
            chat_names.difference(&session_names).collect::<Vec<_>>(),
        ),
        (Vec::<&String>::new(), Vec::<&String>::new()),
        "the same tools as chat except agent-session connector discovery, the reviewed \
         PublishApp and ConnectMcpServer, chat's ReadToolResult, and chat's DisplayResults, which sessions replace with the \
         harness's execution.views.present (session only, chat only)"
    );
}

/// Publishing an app runs only on a person's approval: an agent session
/// reviews it in the turn (a user tool); the public MCP server lists it as a
/// plain tool and holds it itself, so a direct runner's tool search finds
/// it; chat and channel bots leave it to the app bar. Every host reads a
/// publication and takes one down.
#[test]
fn publishing_an_app_is_reviewed_in_a_session_and_held_over_mcp() {
    let session = tools_for(AiHost::AgentSession).toolset;
    assert!(session.user_tools.contains_key("PublishApp"));

    let mcp = tools_for(AiHost::Mcp).toolset;
    assert!(mcp.tools.contains_key("PublishApp"));
    assert!(!mcp.user_tools.contains_key("PublishApp"));

    for host in [AiHost::Chat, AiHost::ChannelBot] {
        let tools = tools_for(host).toolset;
        assert!(!tools.tools.contains_key("PublishApp"), "{host:?}");
        assert!(!tools.user_tools.contains_key("PublishApp"), "{host:?}");
    }
    for host in [AiHost::Chat, AiHost::ChannelBot, AiHost::AgentSession, AiHost::Mcp] {
        let tools = tools_for(host).toolset;
        assert!(tools.tools.contains_key("ReadPublication"), "{host:?}");
        assert!(tools.tools.contains_key("UnpublishApp"), "{host:?}");
    }
}

/// Hosts without a composer cannot finish a deferred user tool, so their
/// toolsets must execute calendar creation directly and omit SendEmail
/// entirely — a `UserToolResponse` output there would mean a call that
/// nothing can ever execute.
#[test]
fn composerless_hosts_execute_calendar_create_directly_and_omit_send_email() {
    for host in [AiHost::ChannelBot, AiHost::Mcp] {
        let json = frontend_schemas_builder()
            .merge(&tools_for(host))
            .build()
            .to_json_pretty()
            .expect("host schemas serialize");
        let schemas: serde_json::Value = serde_json::from_str(&json).expect("valid schema json");
        let tools = schemas["tools"].as_array().expect("tools array");

        let create = tools
            .iter()
            .find(|tool| tool["name"] == "CreateCalendarEvent")
            .expect("composer-less toolset keeps CreateCalendarEvent");
        assert_eq!(create["output"], "ToolCalendarEvent", "{host:?}");

        assert!(
            !tools.iter().any(|tool| tool["name"] == "SendEmail"),
            "{host:?} toolset must not expose SendEmail"
        );
        // The confirmed twins are for the in-process agent's thread turns;
        // these hosts already create directly and keep their own policy.
        for name in ["SendConfirmedEmail", "CreateConfirmedCalendarEvent"] {
            assert!(
                !tools.iter().any(|tool| tool["name"] == name),
                "{host:?} toolset must not expose {name}"
            );
        }
    }
}

#[test]
fn no_tools_passes_schema_validation() {
    let _ = no_tools();
}

#[test]
fn search_toolset_passes_schema_validation() {
    let _ = search_toolset();
}

#[test]
fn frontend_schemas_build() {
    let json = all_tool_frontend_schemas().to_json_pretty().unwrap();
    let schemas: serde_json::Value = serde_json::from_str(&json).unwrap();
    let mut names = std::collections::HashSet::new();
    for tool in schemas["tools"].as_array().unwrap() {
        let name = tool["name"].as_str().unwrap();
        assert!(names.insert(name), "duplicate frontend tool: {name}");
    }
    assert!(names.contains("QueryDatabase"));
    assert!(names.contains("DiscoverConnectors"));
    // DisplayResults renders from the fold's decoded view, not a tool schema.
    for name in tools_for(AiHost::Chat).toolset.tools.keys() {
        if name == "DisplayResults" {
            assert!(
                !names.contains(name.as_str()),
                "DisplayResults has a frontend schema"
            );
            continue;
        }
        // Ours: the tools kept out of the web tool types by name have no
        // frontend schema, and must not get one by accident.
        if WEB_GENERIC_CARD_TOOLS.contains(&name.as_str()) {
            assert!(
                !names.contains(name.as_str()),
                "{name} is on the generic-card list and has a frontend schema"
            );
            continue;
        }
        assert!(names.contains(name.as_str()), "missing chat tool: {name}");
    }
    for name in [
        "CreateDatabase",
        "CreateTable",
        "RenameDatabase",
        "RenameTable",
        "ReorderTables",
        "DeleteTable",
        "AddColumn",
        "AddColumnOptions",
        "RenameColumn",
        "ChangeColumnType",
        "DeleteColumn",
        "ReorderColumns",
    ] {
        assert!(
            !names.contains(name),
            "removed tool {name} must not be generated"
        );
    }
}

/// The web exclusion list names only tools the model is really offered, each
/// once, and none of them reaches the generated TypeScript. A renamed or
/// removed tool fails here instead of leaving a dead name on the list.
#[test]
fn web_generic_card_tools_are_real_and_left_out_of_the_frontend_schemas() {
    let offered = tools_for_all_capabilities(AiHost::AgentSession);
    // The custom connection use tools are offered once a host installs the
    // calls (`custom_connection_use_wired`), which no test process does.
    let connection_use =
        toolset_with_custom_connection_use(AsyncToolCollection::new(), AiHost::AgentSession, true);
    let mut seen = std::collections::HashSet::new();
    for name in WEB_GENERIC_CARD_TOOLS {
        assert!(seen.insert(*name), "listed twice: {name}");
        assert!(
            offered.toolset.tools.contains_key(*name) || connection_use.tools.contains_key(*name),
            "{name} is not a tool agent sessions are offered"
        );
    }
    let json = all_tool_frontend_schemas().to_json_pretty().unwrap();
    let schemas: serde_json::Value = serde_json::from_str(&json).unwrap();
    for tool in schemas["tools"].as_array().unwrap() {
        let name = tool["name"].as_str().unwrap();
        assert!(
            !WEB_GENERIC_CARD_TOOLS.contains(&name),
            "{name} is on the web exclusion list and still generated"
        );
    }
}

#[test]
fn frontend_schemas_distinguish_user_tool_response_types() {
    let json = all_tool_frontend_schemas()
        .to_json_pretty()
        .expect("frontend schemas serialize");
    let schemas: serde_json::Value = serde_json::from_str(&json).expect("valid schema json");
    let tools = schemas["tools"].as_array().expect("tools array");
    let output_for = |name: &str| {
        tools
            .iter()
            .find(|tool| tool["name"] == name)
            .and_then(|tool| tool["output"].as_str())
            .expect("tool output schema")
    };

    assert_eq!(
        output_for("CreateCalendarEvent"),
        "UserToolResponseForToolCalendarEvent"
    );
    assert_eq!(
        output_for("SendEmail"),
        "UserToolResponseForSendEmailResponse"
    );
}

/// The configure-agent system skill walks an agent through `ListAgents` and
/// `ConfigureAgent`; a host that reads the skill must be able to follow it.
#[test]
fn every_host_exposes_agent_configuration() {
    for host in [
        AiHost::Chat,
        AiHost::AgentSession,
        AiHost::ChannelBot,
        AiHost::Mcp,
    ] {
        let tools = tools_for(host);
        for name in ["ListAgents", "ConfigureAgent", "ConfigureBot"] {
            assert!(
                tools.toolset.tools.contains_key(name),
                "{host:?} missing {name}"
            );
        }
    }
}

#[test]
fn every_host_exposes_skill_discovery_and_reading() {
    for host in [
        AiHost::Chat,
        AiHost::AgentSession,
        AiHost::ChannelBot,
        AiHost::Mcp,
    ] {
        let tools = tools_for(host);
        for name in ["ListSkills", "SearchSkills", "ReadSkill"] {
            assert!(
                tools.toolset.tools.contains_key(name),
                "{host:?} missing {name}"
            );
        }
        assert!(
            tools.toolset.tools["SearchSkills"]
                .description
                .contains("ReadSkill"),
            "{host:?} missing skill reading instructions"
        );
    }
}

#[test]
fn hosts_with_tool_search_defer_all_but_the_core_tools() {
    for host in [AiHost::Chat, AiHost::AgentSession, AiHost::ChannelBot] {
        let tools = tools_for(host);
        let lazy = DeferredToolSet::new(tools.toolset.clone(), tools.deferred.clone());
        let sent: Vec<String> = lazy
            .request_schemas()
            .unwrap_or_default()
            .into_iter()
            .map(|schema| schema.name)
            .collect();
        let catalog: Vec<String> = lazy
            .searchable_catalog()
            .into_iter()
            .map(|tool| tool.name)
            .collect();
        let prompt = tools.prompt.to_string();

        for name in ["ReadContent", "ContentSearch", "LoadTools", "SearchTools"] {
            assert!(sent.contains(&name.to_string()), "{host:?} sends {name}");
        }
        // An agent session sends its starter set, databases included.
        let deferred_names: &[&str] = if host == AiHost::AgentSession {
            &["EditPresentation", "EditSpreadsheet"]
        } else {
            &["EditPresentation", "EditSpreadsheet", "QueryDatabase"]
        };
        for &name in deferred_names {
            assert!(!sent.contains(&name.to_string()), "{host:?} defers {name}");
            assert!(
                catalog.contains(&name.to_string()),
                "{host:?} catalogs {name}"
            );
            assert!(
                prompt
                    .lines()
                    .any(|line| line.split(", ").any(|listed| listed == name)),
                "{host:?} lists {name} in the prompt"
            );
        }
        assert_eq!(
            sent.len() + catalog.len(),
            tools.toolset.tools.len(),
            "{host:?}: every tool is either sent or catalogued"
        );
    }
}

/// Trash and restore, the app and worker lists and the contact tools run
/// directly on every host, and stay out of the always-sent prefix.
#[test]
fn trash_list_and_contact_tools_reach_every_host_and_are_deferred() {
    let names = [
        "MoveToTrash",
        "RestoreFromTrash",
        "ListApps",
        "ListWorkers",
        "GetContact",
        "SearchContacts",
        "EditContact",
    ];
    for host in [
        AiHost::Chat,
        AiHost::AgentSession,
        AiHost::ChannelBot,
        AiHost::Mcp,
    ] {
        let tools = tools_for(host);
        for name in names {
            assert!(tools.toolset.tools.contains_key(name), "{host:?}: {name}");
            assert!(
                !tools.toolset.user_tools.contains_key(name),
                "{host:?}: {name} runs without a review"
            );
        }
    }
    for host in [AiHost::Chat, AiHost::AgentSession, AiHost::ChannelBot] {
        let tools = tools_for(host);
        let lazy = DeferredToolSet::new(tools.toolset.clone(), tools.deferred.clone());
        let sent: Vec<String> = lazy
            .request_schemas()
            .unwrap_or_default()
            .into_iter()
            .map(|schema| schema.name)
            .collect();
        for name in names {
            assert!(!sent.contains(&name.to_string()), "{host:?} defers {name}");
            assert!(
                tools.deferred.iter().any(|tool| tool.name == name),
                "{host:?} catalogs {name}"
            );
        }
    }
    for name in ["MoveToTrash", "RestoreFromTrash", "ListApps"] {
        assert!(base_toolset().tools.contains_key(name), "{name}");
    }
}

#[test]
fn the_mcp_host_defers_nothing() {
    let tools = tools_for(AiHost::Mcp);

    assert!(tools.deferred.is_empty());
    assert!(!tools.prompt.to_string().contains("LoadTools"));
}

/// Every host is told a table of records is a database. Only a host that
/// defers the database tool is told to load it, and a host that defers
/// nothing is never told to load anything.
#[test]
fn a_table_request_is_steered_to_databases_on_deferring_and_eager_hosts() {
    const RULE: &str =
        "A request to create a table, list, tracker, log or roster of records means a database";
    const LOAD: &str = "needs `QueryDatabase`: load it with `LoadTools` first.";

    let eager = tools_for(AiHost::Mcp);
    let eager_prompt = eager.prompt.to_string();
    assert!(eager.toolset.tools.contains_key("QueryDatabase"));
    assert!(eager_prompt.contains(RULE));
    assert!(!eager_prompt.contains(LOAD));

    for host in [AiHost::Chat, AiHost::AgentSession] {
        let deferring = tools_for(host);
        let prompt = deferring.prompt.to_string();
        assert!(prompt.contains(RULE), "{host:?}");
        assert_eq!(
            prompt.contains(LOAD),
            deferring
                .deferred
                .iter()
                .any(|tool| tool.name == "QueryDatabase"),
            "{host:?}"
        );
    }
    // The agent session sends the database tool in its starter set, so it is
    // never told to load it.
    assert!(
        !tools_for(AiHost::AgentSession)
            .deferred
            .iter()
            .any(|tool| tool.name == "QueryDatabase"),
        "the agent session sends the database tool"
    );
}

/// Only an MCP client can PUT bytes to the upload URL, so the tool is not
/// offered to in-app hosts, which would call it and then have no way to use it.
#[test]
fn channel_media_uploads_are_mcp_only() {
    assert!(
        tools_for(AiHost::Mcp)
            .toolset
            .tools
            .contains_key("CreateChannelMediaUpload")
    );
    for host in [AiHost::Chat, AiHost::AgentSession, AiHost::ChannelBot] {
        assert!(
            !tools_for(host)
                .toolset
                .tools
                .contains_key("CreateChannelMediaUpload"),
            "{host:?}"
        );
    }
}

#[test]
fn every_eager_tool_exists() {
    // Every capability: the web and server tools are eager where offered.
    let session = tools_for_all_capabilities(AiHost::AgentSession);
    let chat = tools_for_all_capabilities(AiHost::Chat);
    for name in EAGER_TOOLS {
        assert!(
            session.toolset.tools.contains_key(*name) || chat.toolset.tools.contains_key(*name),
            "{name} is not a tool"
        );
    }
}

#[test]
fn forms_are_discoverable_and_execute_directly_on_every_host() {
    for host in [
        AiHost::Chat,
        AiHost::AgentSession,
        AiHost::ChannelBot,
        AiHost::Mcp,
    ] {
        let tools = tools_for(host);
        for name in [
            "CreateForm",
            "ReadForm",
            "EditForm",
            "ListForms",
            "SetFormAccess",
        ] {
            assert!(tools.toolset.tools.contains_key(name), "{host:?}: {name}");
            if !matches!(host, AiHost::Mcp) {
                assert!(tools.prompt.to_string().contains(name), "{host:?}: {name}");
            }
        }
        assert!(!tools.toolset.user_tools.contains_key("SetFormAccess"));
    }
    let delegated = base_toolset();
    for name in ["CreateForm", "ReadForm", "EditForm", "ListForms"] {
        assert!(delegated.tools.contains_key(name));
    }
    assert!(!delegated.tools.contains_key("SetFormAccess"));
}

#[test]
fn apps_are_built_and_changed_directly_on_every_host() {
    for host in [
        AiHost::Chat,
        AiHost::AgentSession,
        AiHost::ChannelBot,
        AiHost::Mcp,
    ] {
        let tools = tools_for(host);
        for name in [
            "CreateApp",
            "ReadApp",
            "EditApp",
            "ListAppActions",
            "RunAppAction",
            "RestoreApp",
            "TestApp",
            "RemoveAppTestRows",
        ] {
            assert!(tools.toolset.tools.contains_key(name), "{host:?}: {name}");
            assert!(
                !tools.toolset.user_tools.contains_key(name),
                "{host:?}: {name}"
            );
        }
    }
    let delegated = base_toolset();
    for name in ["CreateApp", "ReadApp", "EditApp"] {
        assert!(delegated.tools.contains_key(name), "{name}");
    }
}

/// The worker tools, on every host but subagents.
const WORKER_TOOLS: [&str; 5] = [
    "CreateWorker",
    "ReadWorker",
    "EditWorker",
    "RunWorker",
    "ListWorkerRuns",
];

#[test]
fn workers_are_built_run_and_read_directly_on_every_host() {
    for host in [
        AiHost::Chat,
        AiHost::AgentSession,
        AiHost::ChannelBot,
        AiHost::Mcp,
    ] {
        let tools = tools_for(host);
        for name in WORKER_TOOLS {
            assert!(tools.toolset.tools.contains_key(name), "{host:?}: {name}");
            assert!(
                !tools.toolset.user_tools.contains_key(name),
                "{host:?}: {name}"
            );
        }
        // Only a person's own session allows a version; no tool does.
        assert!(
            !tools
                .toolset
                .tools
                .keys()
                .any(|name| name.contains("Worker") && name.contains("Consent")),
            "{host:?}"
        );
        assert!(
            !tools
                .toolset
                .tools
                .keys()
                .any(|name| name.contains("Worker")
                    && (name.contains("Publish") || name.contains("Approve"))),
            "{host:?}"
        );
    }
    let delegated = base_toolset();
    for name in WORKER_TOOLS {
        assert!(!delegated.tools.contains_key(name), "{name}");
    }
}

const CODE_PROJECT_TOOLS: [&str; 11] = [
    "CreateCodeProject",
    "ListCodeProjects",
    "ListFiles",
    "ReadFiles",
    "WriteFiles",
    "ProjectHistory",
    "DiffProject",
    "RestoreProject",
    "CreateDraft",
    "MergeDraft",
    "DropDraft",
];

const EVERY_HOST: [AiHost; 4] = [
    AiHost::Chat,
    AiHost::AgentSession,
    AiHost::ChannelBot,
    AiHost::Mcp,
];

#[test]
fn code_project_tools_are_on_every_host_when_wired_but_not_subagents() {
    let delegated = base_toolset();
    for name in CODE_PROJECT_TOOLS {
        for host in EVERY_HOST {
            assert!(
                tools_for_inner(host, false, true, true, true, true, true, true, true)
                    .toolset
                    .tools
                    .contains_key(name),
                "{host:?}: {name}"
            );
        }
        assert!(!delegated.tools.contains_key(name), "{name}");
    }
}

#[test]
fn code_project_tools_are_offered_to_no_host_with_the_switch_off() {
    for host in EVERY_HOST {
        for code_mode in [false, true] {
            let tools = tools_for_inner(host, code_mode, true, true, false, true, true, true, true);
            for name in CODE_PROJECT_TOOLS {
                assert!(!tools.toolset.tools.contains_key(name), "{host:?}: {name}");
                assert!(
                    !tools.deferred.iter().any(|tool| tool.name == name),
                    "{host:?}: {name} deferred"
                );
            }
        }
        // A process that never wired the service is such a host.
        if !code_projects_wired() {
            assert!(
                !tools_for(host)
                    .toolset
                    .tools
                    .contains_key("CreateCodeProject"),
                "{host:?}"
            );
        }
    }
}

#[test]
fn booking_link_mutations_execute_without_a_review_on_every_host() {
    for host in [
        AiHost::Chat,
        AiHost::AgentSession,
        AiHost::ChannelBot,
        AiHost::Mcp,
    ] {
        let tools = tools_for(host).toolset;
        assert!(tools.tools.contains_key("ListBookingLinks"));
        for name in ["CreateBookingLink", "EditBookingLink"] {
            assert!(tools.tools.contains_key(name));
            assert!(!tools.user_tools.contains_key(name));
        }
    }
}

mod booking_links;
mod list_built_things;

#[test]
fn booking_management_has_mcp_and_chat_parity() {
    let names = [
        "ReadBookingSettings",
        "UpdateBookingSettings",
        "ListBookings",
        "GetBookingInsights",
        "GetBookingRescheduleSlots",
        "ChangeBooking",
    ];
    for host in [
        AiHost::Chat,
        AiHost::AgentSession,
        AiHost::ChannelBot,
        AiHost::Mcp,
    ] {
        let tools = tools_for(host);
        for name in names {
            assert!(
                tools.toolset.tools.contains_key(name),
                "{host:?} must expose {name}"
            );
        }
    }
}

#[test]
fn code_mode_manages_booking_links_through_the_sdk_instead_of_the_tools() {
    let standard = tools_for(AiHost::AgentSession);
    let direct = tools_for_agent_code_mode();
    for name in [
        "ReadBookingSettings",
        "UpdateBookingSettings",
        "ListBookings",
        "GetBookingInsights",
        "GetBookingRescheduleSlots",
        "ChangeBooking",
        "ListBookingLinks",
        "CreateBookingLink",
        "EditBookingLink",
    ] {
        assert!(standard.toolset.tools.contains_key(name), "{name}");
        assert!(!direct.toolset.tools.contains_key(name), "{name}");
        assert!(
            !direct.deferred.iter().any(|tool| tool.name == name),
            "{name}"
        );
    }
}

#[test]
fn code_mode_retains_direct_lifecycles_and_hides_sdk_methods_from_lazy_discovery() {
    // With every capability configured, so the image tool is in scope.
    let standard = tools_for_all_capabilities(AiHost::AgentSession);
    let direct = tools_for_inner(
        AiHost::AgentSession,
        true,
        true,
        true,
        true,
        true,
        true,
        true,
        true,
    );
    let sdk = tools_for_all_capabilities(AiHost::AgentSession).toolset;
    assert!(direct.toolset.tools.len() < standard.toolset.tools.len());
    // macro.search, macro.workspace and macro.chats replace the search tools.
    for name in [
        "ReadContent",
        "EditDocument",
        "NameSearch",
        "ListEntities",
        "ContentSearch",
        "DiscoverConnectors",
        "ConnectMcpServer",
        "ReadCanvas",
        "EditCanvas",
        "ApplyCanvasEdits",
        "ListAgentUpdates",
        "RenderCanvas",
        "ReadSpreadsheet",
        "CalculateSpreadsheet",
        "EditSpreadsheet",
        "ListSkills",
        "SearchSkills",
        "ReadSkill",
    ] {
        assert!(standard.toolset.tools.contains_key(name), "{name}");
        assert!(sdk.tools.contains_key(name), "{name}");
        assert!(!direct.toolset.tools.contains_key(name), "{name}");
        assert!(!direct.deferred.iter().any(|t| t.name == name), "{name}");
    }
    // Tools the SDK does not replace.
    for name in [
        "SearchTools",
        "LoadTools",
        "BashCodeExecution",
        "TextEditorCodeExecution",
        // The SDK trashes documents and folders only, so code mode keeps the
        // tool that also reaches databases, forms and pipelines.
        "MoveToTrash",
        "RestoreFromTrash",
    ] {
        assert!(direct.toolset.tools.contains_key(name), "{name}");
    }
    for name in standard.toolset.user_tools.keys() {
        assert!(direct.toolset.user_tools.contains_key(name), "{name}");
        if matches!(name.as_str(), "SendEmail" | "CreateCalendarEvent") {
            assert!(!direct.toolset.tools.contains_key(name), "{name}");
            assert!(
                !direct.deferred.iter().any(|tool| tool.name == *name),
                "{name}"
            );
        } else {
            assert!(direct.toolset.tools.contains_key(name), "{name}");
        }
    }
    let standard_deferred =
        DeferredToolSet::new(standard.toolset.clone(), standard.deferred.clone());
    assert!(
        standard_deferred
            .request_schemas()
            .unwrap()
            .iter()
            .any(|schema| schema.name == "ListEntities")
    );
    let deferred = DeferredToolSet::new(direct.toolset.clone(), direct.deferred.clone());
    let eager = deferred.request_schemas().unwrap();
    for name in ["SendEmail", "CreateCalendarEvent"] {
        assert!(standard.toolset.tools.contains_key(name));
        assert!(sdk.tools.contains_key(name));
        assert!(!eager.iter().any(|tool| tool.name == name));
        assert!(deferred.routing_description(name).is_none());
    }
    let prompt = direct.prompt.to_string();
    assert!(!prompt.contains("the turn waits while the user"));
    assert!(!prompt.contains("you MUST use the `SendEmail` tool"));
    assert!(prompt.contains("Do not wait for the user to act on a saved review"));
    // Code mode reads metadata through the SDK, so it is not a deferred tool.
    assert!(
        !prompt
            .lines()
            .any(|line| line.split(", ").any(|name| name == "ReadMetadata"))
    );
    let code_mode = prompt::code_mode::PROMPT.to_string();
    assert!(prompt.contains(&code_mode));
    assert!(!standard.prompt.to_string().contains(&code_mode));
    for host in [AiHost::Chat, AiHost::ChannelBot, AiHost::Mcp] {
        assert!(!tools_for(host).prompt.to_string().contains(&code_mode));
    }
}

#[test]
fn session_reader_is_available_to_every_conversation_host_and_mcp() {
    for host in [
        AiHost::Chat,
        AiHost::AgentSession,
        AiHost::ChannelBot,
        AiHost::Mcp,
    ] {
        let tools = tools_for(host);
        assert!(tools.toolset.tools.contains_key("ReadAgentSession"));
        assert!(
            !tools
                .deferred
                .iter()
                .any(|tool| tool.name == "ReadAgentSession")
        );
    }
    assert!(base_toolset().tools.contains_key("ReadAgentSession"));
}

#[test]
fn code_mode_hides_tools_the_sdk_replaces() {
    // Every capability on, so the tools a provider gates (GenerateImage) are
    // checked too, whatever the environment the test runs in.
    let standard = tools_for_all_capabilities(AiHost::AgentSession);
    let code_mode = tools_for_inner(
        AiHost::AgentSession,
        true,
        true,
        true,
        true,
        true,
        true,
        true,
        true,
    );
    let prompt = code_mode.prompt.to_string();
    for name in [
        "ReadAgentSession",
        "ManageAgentSession",
        "ReadAgentSessionSharing",
        "UpdateAgentSessionSharing",
        "ListDatabases",
        "DescribeDatabase",
        "QueryDatabase",
        "SaveDatabaseView",
        "DeleteDatabaseView",
        "CreateRoutine",
        "ListRoutines",
        "ReadRoutine",
        "UpdateRoutine",
        "RunRoutine",
        "DeleteRoutine",
        "ReadCalendarEvent",
        "AddSharedCalendarEvent",
        "GenerateImage",
        "DuplicateItem",
        "RenameItem",
    ] {
        assert!(standard.toolset.tools.contains_key(name), "{name}");
        assert!(!code_mode.toolset.tools.contains_key(name), "{name}");
        assert!(
            !code_mode.deferred.iter().any(|tool| tool.name == name),
            "{name}"
        );
    }
    assert!(prompt.contains("macro.agentSessions.byId()"));
    assert!(!code_mode.toolset.tools.contains_key("ReadChat"));
    assert!(!prompt.contains("ReadChat"));
}

#[test]
fn conversation_tools_only_advertise_new_sessions() {
    for tools in [
        tools_for(AiHost::Chat),
        tools_for(AiHost::AgentSession),
        tools_for(AiHost::ChannelBot),
        tools_for(AiHost::Mcp),
    ] {
        assert!(!tools.toolset.tools.contains_key("ReadChat"));
        assert!(!tools.prompt.to_string().contains("ReadChat"));
        for name in [
            "ReadAgentSession",
            "ReadAgentSessionSharing",
            "UpdateAgentSessionSharing",
            "CreateAgentSession",
            "ManageAgentSession",
        ] {
            assert!(tools.toolset.tools.contains_key(name), "missing {name}");
        }
        for schema in tools.toolset.request_schemas().unwrap() {
            let json = serde_json::to_string(&schema.schema).unwrap();
            if [
                "NameSearch",
                "ContentSearch",
                "ListEntities",
                "RenameItem",
                "MoveToTrash",
                "MoveToProject",
                "DuplicateItem",
                "UpdateSharing",
                "ShareWithChannel",
                "SetFavorite",
                "GetEntityProperties",
                "SetEntityProperty",
                "BulkSetEntityPropertyOptions",
                "ListNotifications",
            ]
            .contains(&schema.name.as_str())
            {
                assert!(
                    !json.contains("\"chat\""),
                    "{} advertises legacy chats",
                    schema.name
                );
                assert!(
                    !json.contains("\"chats\""),
                    "{} advertises legacy chat search",
                    schema.name
                );
                assert!(
                    !json.contains("\"ai_chat\""),
                    "{} advertises legacy chat listing",
                    schema.name
                );
            }
        }
    }
    assert!(!base_toolset().tools.contains_key("ReadChat"));
}

#[test]
fn unrouted_prompts_inline_the_sdk_area_guidance_and_routed_ones_leave_it_to_the_turn() {
    use agent_code_mode::domain::{GuideHost, inline_guides};
    let code = tools_for_agent_code_mode();
    let unrouted = code.prompt.to_string();
    let routed = code.routed_prompt.to_string();
    assert!(unrouted.contains(inline_guides(GuideHost::Code)));
    assert!(!routed.contains("How Macro databases work"));
    assert_eq!(
        unrouted.replacen(inline_guides(GuideHost::Code), "", 1),
        routed
    );
    for host in [AiHost::AgentSession, AiHost::Chat, AiHost::ChannelBot] {
        let tools = tools_for(host);
        let prompt = tools.prompt.to_string();
        assert!(
            prompt.contains(inline_guides(GuideHost::Direct)),
            "{host:?}"
        );
        assert!(prompt.contains("DispatchCodingAgent"), "{host:?}");
        assert_eq!(prompt, tools.routed_prompt.to_string(), "{host:?}");
    }
}

#[test]
fn code_mode_reads_memory_and_activity_through_the_sdk() {
    let names = [
        "ReadMemory",
        "UpdateMemory",
        "GetUserActivity",
        "ReadInitiativeActivity",
    ];
    let code_mode = tools_for_agent_code_mode();
    let direct = tools_for(AiHost::AgentSession);
    for name in names {
        assert!(!code_mode.toolset.tools.contains_key(name), "{name}");
        assert!(direct.toolset.tools.contains_key(name), "{name}");
    }
    // Deleted: the SDK's macro.activity.mine() reads the same range.
    for host in [
        AiHost::AgentSession,
        AiHost::Chat,
        AiHost::ChannelBot,
        AiHost::Mcp,
    ] {
        assert!(!tools_for(host).toolset.tools.contains_key("ReadActivity"));
    }
    assert!(!code_mode.toolset.tools.contains_key("ReadActivity"));
}

/// Characters of tool schemas a chat or agent-session request may carry on
/// every step once deferred tools go out by name only. About 50k characters
/// (about 11k tokens) today; the full set is about 530k (about 120k tokens).
const MAX_EAGER_SCHEMA_CHARS: usize = 80_000;

#[test]
fn deferred_hosts_send_only_eager_schemas_on_every_request() {
    for host in [AiHost::Chat, AiHost::AgentSession] {
        let tools = tools_for(host);
        assert!(!tools.deferred.is_empty(), "{host:?} defers no tools");
        let wrapped = DeferredToolSet::new(tools.toolset.clone(), tools.deferred.clone());
        let sent = wrapped.request_schemas().unwrap_or_default();
        for schema in &sent {
            assert!(
                !tools.deferred.iter().any(|tool| tool.name == schema.name),
                "{host:?} sends deferred {} on every request",
                schema.name
            );
        }
        let chars: usize = sent
            .iter()
            .map(|schema| schema.schema.as_value().to_string().len())
            .sum();
        assert!(
            chars <= MAX_EAGER_SCHEMA_CHARS,
            "{host:?} sends {chars} schema characters every step"
        );
        let catalog: Vec<String> = wrapped
            .searchable_catalog()
            .into_iter()
            .map(|tool| tool.name)
            .collect();
        for tool in tools.deferred.iter() {
            assert!(
                catalog.contains(&tool.name),
                "{} cannot be loaded",
                tool.name
            );
        }
    }
}
/// A cut result's note tells the model to call `ReadToolResult`, so chat must
/// send its schema on every request rather than defer it behind `LoadTools`.
#[test]
fn chat_offers_read_tool_result_eagerly() {
    let chat = tools_for(AiHost::Chat);
    assert!(chat.toolset.tools.contains_key("ReadToolResult"));
    assert!(
        chat.deferred
            .iter()
            .all(|tool| tool.name != "ReadToolResult"),
        "ReadToolResult must not be deferred"
    );
    for host in [AiHost::AgentSession, AiHost::ChannelBot, AiHost::Mcp] {
        assert!(
            !tools_for(host).toolset.tools.contains_key("ReadToolResult"),
            "{host:?}"
        );
    }
}

/// Every tool that writes to an outside app is metered as an outside action
/// (owner decision 2026-11-10). The set is pinned: a new tool that reaches
/// outside Macro and changes something lands here, and so does a provider
/// write whose annotations forget `open_world`.
#[test]
fn the_tools_that_write_to_outside_apps_are_exactly_the_metered_ones() {
    let mut outside = std::collections::BTreeSet::new();
    for host in [
        AiHost::Chat,
        AiHost::AgentSession,
        AiHost::ChannelBot,
        AiHost::Mcp,
    ] {
        let tools = tools_for_all_capabilities(host);
        for (name, tool) in tools
            .toolset
            .tools
            .iter()
            .chain(tools.toolset.user_tools.iter())
        {
            if ai_toolset::outside::is_outside_action(name, &tool.annotations) {
                outside.insert(name.clone());
            }
        }
    }
    let expected: std::collections::BTreeSet<String> = [
        "AddSharedCalendarEvent",
        // Rendering the person's own site uses metered browser time.
        "CaptureSite",
        "ChangeBooking",
        "ComparePage",
        "CreateCalendarEvent",
        "CreateConfirmedCalendarEvent",
        "DeleteCalendarEvent",
        "SendConfirmedEmail",
        "SendEmail",
        "UpdateCalendarEvent",
        "UpdateThreadLabels",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    assert_eq!(outside, expected);
}

#[test]
fn workspace_setup_tools_reach_every_host_but_not_subagents() {
    const SETUP_TOOLS: [&str; 8] = [
        "InviteTeamMember",
        "SetMemberRole",
        "UpdateTeamSettings",
        "InviteOutsideTeamMember",
        "MakeTeamAdmin",
        "TurnOnDomainAutoJoin",
        "RemoveMember",
        "SetCrmDefaultStages",
    ];
    for host in [
        AiHost::Chat,
        AiHost::AgentSession,
        AiHost::ChannelBot,
        AiHost::Mcp,
    ] {
        let tools = tools_for(host);
        for name in SETUP_TOOLS {
            assert!(tools.toolset.tools.contains_key(name), "{host:?}: {name}");
        }
    }
    let subagent = base_toolset();
    for name in SETUP_TOOLS {
        assert!(!subagent.tools.contains_key(name), "{name}");
    }
}

/// Changes that grant team access never apply without a person: an agent
/// session registers them as user tools (reviewed in the turn), and every
/// other host registers the settings-link form, which changes nothing.
#[test]
fn team_access_changes_never_apply_directly_on_any_host() {
    const GATED: [&str; 4] = [
        "InviteOutsideTeamMember",
        "MakeTeamAdmin",
        "TurnOnDomainAutoJoin",
        "RemoveMember",
    ];
    let session = tools_for(AiHost::AgentSession);
    for name in GATED {
        assert!(session.toolset.user_tools.contains_key(name), "{name}");
    }
    for host in [AiHost::Chat, AiHost::ChannelBot, AiHost::Mcp] {
        let tools = tools_for(host);
        for name in GATED {
            assert!(
                !tools.toolset.user_tools.contains_key(name),
                "{host:?}: {name}"
            );
            let tool = &tools.toolset.tools[name];
            assert_eq!(
                tool.annotations.kind,
                ai_toolset::ToolKind::ReadOnly,
                "{host:?}: {name} must be the link form"
            );
        }
    }
}

#[test]
fn custom_connections_are_started_on_every_host_but_channel_bots() {
    for host in [AiHost::Chat, AiHost::AgentSession, AiHost::Mcp] {
        let tools = tools_for_inner(host, false, true, true, true, true, true, true, true);
        assert!(
            tools.toolset.tools.contains_key("CreateCustomConnection"),
            "{host:?}"
        );
    }
    assert!(
        !tools_for_inner(
            AiHost::ChannelBot,
            false,
            true,
            true,
            true,
            true,
            true,
            true
        , true)
        .toolset
        .tools
        .contains_key("CreateCustomConnection")
    );
}

#[test]
fn create_custom_connection_is_offered_only_where_workers_run() {
    for host in [AiHost::Chat, AiHost::AgentSession, AiHost::Mcp] {
        let names = |custom_connections| {
            tools_for_inner(
                host,
                false,
                true,
                true,
                true,
                custom_connections,
                true,
                true,
                true,
            )
            .toolset
            .tools
            .keys()
            .cloned()
            .collect::<Vec<_>>()
        };
        assert!(
            names(true)
                .iter()
                .any(|name| name == "CreateCustomConnection")
        );
        assert!(
            !names(false)
                .iter()
                .any(|name| name == "CreateCustomConnection")
        );
    }
}

/// An agent session sends only its starter set's schemas; every other tool
/// is deferred, and every starter tool exists.
#[test]
fn an_agent_session_defers_all_but_its_starter_set() {
    let session = tools_for_all_capabilities(AiHost::AgentSession);
    for name in AGENT_SESSION_EAGER_TOOLS {
        assert!(
            session.toolset.tools.contains_key(*name),
            "{name} is not an agent session tool"
        );
    }
    let mut eager_bytes = 0;
    for name in AGENT_SESSION_EAGER_TOOLS {
        let tool = &session.toolset.tools[*name];
        let bytes = tool.description.len()
            + serde_json::to_string(&tool.input_schema).map_or(0, |schema| schema.len());
        eager_bytes += bytes;
        println!("agent session eager {name}: {bytes} bytes");
    }
    println!("agent session eager total: {eager_bytes} bytes");
    let deferred: std::collections::HashSet<&str> = session
        .deferred
        .iter()
        .map(|tool| tool.name.as_str())
        .collect();
    for name in session.toolset.tools.keys() {
        assert_eq!(
            deferred.contains(name.as_str()),
            !AGENT_SESSION_EAGER_TOOLS.contains(&name.as_str()),
            "{name}"
        );
    }
}

/// With direct tools in chat, an agent session reaches the connection tools
/// code mode used to reach through the SDK: each is deferred (one
/// `SearchTools` away, loaded by it) and a plain search finds it.
#[test]
fn an_agent_session_finds_the_connection_tools_by_search() {
    let session = tools_for_all_capabilities(AiHost::AgentSession);
    for name in [
        "ConnectMcpServer",
        "CreateCustomConnection",
        "StartConnection",
    ] {
        assert!(
            session.toolset.tools.contains_key(name),
            "{name} is not offered"
        );
        assert!(
            session.deferred.iter().any(|tool| tool.name == name),
            "{name} is not searchable"
        );
    }
    for (query, wanted) in [
        ("connect Zapier MCP server", "ConnectMcpServer"),
        (
            "custom connection for an API with a username and password",
            "CreateCustomConnection",
        ),
        ("connect Google Drive", "StartConnection"),
    ] {
        let ranked = ai_toolset::tool_search::rank(&session.deferred, query, |tool| {
            (&tool.name, &tool.description)
        });
        let top: Vec<&str> = ranked
            .iter()
            .take(5)
            .map(|tool| tool.name.as_str())
            .collect();
        assert!(
            top.contains(&wanted),
            "{query:?} found {top:?}, not {wanted}"
        );
    }
}

#[test]
fn mcp_server_sharing_tools_are_offered_only_where_custom_servers_are_served() {
    const SHARING: [&str; 2] = ["ShareMcpServer", "UnshareMcpServer"];
    let names = |host, sharing| {
        tools_for_inner(host, false, true, true, true, true, true, sharing, true)
            .toolset
            .tools
            .keys()
            .cloned()
            .collect::<Vec<_>>()
    };
    for host in [AiHost::Chat, AiHost::AgentSession, AiHost::Mcp] {
        let offered = names(host, true);
        let withheld = names(host, false);
        for tool in SHARING {
            assert!(offered.iter().any(|name| name == tool), "{host:?}: {tool}");
            assert!(
                !withheld.iter().any(|name| name == tool),
                "{host:?}: {tool}"
            );
        }
    }
    // A channel bot never hands out anyone's sign-in.
    let bot = names(AiHost::ChannelBot, true);
    for tool in SHARING {
        assert!(!bot.iter().any(|name| name == tool), "{tool}");
    }
}

/// Security review: sharing a custom MCP server hands out the owner's sign-in,
/// and adding one adds an outside system, so neither runs on presence
/// alone. Agent sessions offer `ShareMcpServer` as a user tool (made only
/// once the person approves the call); chat and public MCP get the Settings
/// link variant, which shares nothing. `ConnectMcpServer` is offered only
/// where a card asks first (agent sessions), never in chat.
#[test]
fn sharing_is_reviewed_or_linked_and_adding_a_server_needs_a_card() {
    let tools = |host| {
        tools_for_inner(host, false, true, true, true, true, true, true, true).toolset
    };
    let session = tools(AiHost::AgentSession);
    assert!(session.user_tools.contains_key("ShareMcpServer"));
    assert!(session.tools.contains_key("ConnectMcpServer"));
    for host in [AiHost::Chat, AiHost::Mcp] {
        let toolset = tools(host);
        assert!(toolset.tools.contains_key("ShareMcpServer"), "{host:?}");
        assert!(
            !toolset.user_tools.contains_key("ShareMcpServer"),
            "{host:?}"
        );
        assert!(!toolset.tools.contains_key("ConnectMcpServer"), "{host:?}");
    }
}

/// The content scheduler's tools stay searchable (people whose flag is off
/// lose them per session through `ai_toolset::hidden`), but the shared
/// prompt never names them.
#[test]
fn the_shared_prompt_never_names_the_flagged_content_tools() {
    let tools = tools_for(AiHost::AgentSession);
    let prompt = tools.prompt.to_string();
    for name in content_scheduler::domain::gate::TOOLS {
        assert!(tools.toolset.tools.contains_key(*name), "{name}");
        assert!(!prompt.contains(name), "{name}");
    }
}

/// Without a browser (no `BROWSER_RUN_*`) no host lists the site capture
/// tools, which would only refuse, nor names them among its deferred tools;
/// `ReadSiteStyle`, which needs no browser, stays.
#[test]
fn site_capture_tools_are_listed_only_where_a_browser_is_configured() {
    const CAPTURE: [&str; 4] = ["CaptureSite", "ReadSiteCapture", "ComparePage", "ImportSite"];
    for host in [
        AiHost::Chat,
        AiHost::AgentSession,
        AiHost::ChannelBot,
        AiHost::Mcp,
    ] {
        let off = tools_for_inner(host, false, true, true, true, true, true, true, false);
        let on = tools_for_inner(host, false, true, true, true, true, true, true, true);
        for name in CAPTURE {
            assert!(!off.toolset.tools.contains_key(name), "{host:?}: {name}");
            assert!(
                !off.deferred.iter().any(|tool| tool.name == name),
                "{host:?}: {name}"
            );
            assert!(on.toolset.tools.contains_key(name), "{host:?}: {name}");
        }
        assert!(off.toolset.tools.contains_key("ReadSiteStyle"), "{host:?}");
    }
}

#[test]
fn custom_connection_use_is_offered_only_where_a_change_gets_a_card() {
    const USE: [&str; 2] = ["ListCustomConnections", "CallCustomConnection"];
    for host in [
        AiHost::Chat,
        AiHost::AgentSession,
        AiHost::ChannelBot,
        AiHost::Mcp,
    ] {
        let off = toolset_with_custom_connection_use(AsyncToolCollection::new(), host, false);
        let on = toolset_with_custom_connection_use(AsyncToolCollection::new(), host, true);
        let carded = matches!(host, AiHost::AgentSession | AiHost::Mcp);
        for name in USE {
            assert!(!off.tools.contains_key(name), "{host:?}: {name}");
            assert_eq!(on.tools.contains_key(name), carded, "{host:?}: {name}");
        }
    }
}

#[test]
fn without_the_switch_no_host_is_offered_custom_connection_use() {
    // Nothing installs the calls in tests, as in a host with the switch off.
    assert!(!custom_connection_use_wired());
    for host in [
        AiHost::Chat,
        AiHost::AgentSession,
        AiHost::ChannelBot,
        AiHost::Mcp,
    ] {
        let tools = tools_for_inner(host, false, true, true, true, true, true, true, true);
        for name in ["ListCustomConnections", "CallCustomConnection"] {
            assert!(!tools.toolset.tools.contains_key(name), "{host:?}: {name}");
            assert!(
                !tools.deferred.iter().any(|tool| tool.name == name),
                "{host:?}: {name}"
            );
        }
        // Creating one stays offered as before.
        let creates = tools.toolset.tools.contains_key("CreateCustomConnection")
            || tools
                .deferred
                .iter()
                .any(|tool| tool.name == "CreateCustomConnection");
        assert_eq!(creates, !matches!(host, AiHost::ChannelBot), "{host:?}");
    }
}
