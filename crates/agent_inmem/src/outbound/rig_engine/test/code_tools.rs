use super::*;
use mcp_toolset::{ListedServer, RemoteMcpToolSet};
use rmcp::{ServerHandler, ServiceExt};

struct StubServer;
impl ServerHandler for StubServer {}

async fn remote(
    names: &[&str],
) -> (
    rmcp::service::RunningService<rmcp::RoleServer, StubServer>,
    RemoteMcpToolSet,
) {
    remote_named("macro_internal", names).await
}

async fn remote_named(
    server_name: &str,
    names: &[&str],
) -> (
    rmcp::service::RunningService<rmcp::RoleServer, StubServer>,
    RemoteMcpToolSet,
) {
    let (server_io, client_io) = tokio::io::duplex(4096);
    let (server, client) = tokio::join!(
        StubServer.serve(server_io),
        mcp_toolset::client_info().serve(client_io),
    );
    let tools = names
        .iter()
        .map(|name| {
            rmcp::model::Tool::new(
                (*name).to_owned(),
                "Fixture tool",
                Arc::new(
                    serde_json::json!({"type":"object"})
                        .as_object()
                        .unwrap()
                        .clone(),
                ),
            )
        })
        .collect();
    let remote = RemoteMcpToolSet::from_listed(
        vec![ListedServer {
            name: server_name.into(),
            client: Arc::new(client.unwrap()),
            tools,
            app: None,
        }],
        None,
    );
    (server.unwrap(), remote)
}

/// A conversation is given every tool its servers list but code mode's,
/// which it can neither see, search nor call.
#[tokio::test]
async fn conversation_turns_never_get_code_mode() {
    let (server, tools) = remote(&[
        "ExecuteCode",
        "DescribeCodeTools",
        "ReadCodeDocs",
        "PresentReview",
        "link_task",
    ])
    .await;
    let set = mcp_select::CombinedToolSet::new(
        Arc::new(AsyncToolCollection::<()>::new()),
        chat_tools::WithoutCodeMode::new(tools),
    )
    .with_eager_mcp_tools(EAGER_INTERNAL_MCP_TOOLS);
    let mut listed: Vec<String> = AiToolSet::<()>::request_schemas(&set)
        .unwrap_or_default()
        .into_iter()
        .map(|schema| schema.name)
        .chain(
            AiToolSet::<()>::searchable_catalog(&set)
                .into_iter()
                .map(|tool| tool.name),
        )
        .collect();
    listed.sort();
    assert_eq!(
        listed,
        [
            "mcp__macro_internal__PresentReview",
            "mcp__macro_internal__link_task",
        ]
    );
    for code in crate::domain::mcp::CODE_MODE_MCP_TOOLS {
        let refused = AiToolSet::<()>::dispatch_tool_call(
            &set,
            (),
            RequestContext::new(MacroUserIdStr::try_from_email("owner@example.com").unwrap()),
            code,
            &serde_json::json!({}),
        )
        .await;
        assert!(
            matches!(refused, Err(ai_toolset::ToolSetError::NotFound(_))),
            "{code}"
        );
    }
    server.cancel().await.unwrap();
}

/// An unseen turn (a routine draft) takes only its hand-back from the
/// servers, sent eagerly, and refuses a call to anything else they list,
/// code mode's tools included.
#[tokio::test]
async fn unseen_turns_get_only_the_draft_hand_back_from_servers() {
    let (server, tools) = remote(&[
        "ExecuteCode",
        "DescribeCodeTools",
        "ReadCodeDocs",
        "PresentReview",
        "SubmitRoutineDraft",
        "link_task",
    ])
    .await;
    let set = mcp_select::CombinedToolSet::new(
        Arc::new(AsyncToolCollection::<()>::new()),
        unseen::DraftMcpTools::new(tools),
    )
    .with_eager_mcp_tools(unseen::UNSEEN_MCP_TOOLS);

    let advertised: Vec<_> = AiToolSet::<()>::request_schemas(&set)
        .unwrap()
        .into_iter()
        .map(|schema| schema.name)
        .collect();
    assert_eq!(advertised, ["mcp__macro_internal__SubmitRoutineDraft"]);
    assert!(AiToolSet::<()>::searchable_catalog(&set).is_empty());
    for name in [
        "mcp__macro_internal__ExecuteCode",
        "mcp__macro_internal__PresentReview",
    ] {
        let refused = AiToolSet::<()>::dispatch_tool_call(
            &set,
            (),
            RequestContext::new(MacroUserIdStr::try_from_email("owner@example.com").unwrap()),
            name,
            &serde_json::json!({}),
        )
        .await;
        assert!(
            matches!(refused, Err(ai_toolset::ToolSetError::NotFound(_))),
            "{name}"
        );
    }
    server.cancel().await.unwrap();
}

/// A drafting session is listed what a conversation is (the eager starter
/// set and tool search over the rest) without what asks the person, plus
/// its hand-back, and nothing of code mode.
#[tokio::test]
async fn a_drafting_session_lists_the_direct_catalog_and_its_hand_back() {
    let native = NativeTools::new();
    let (server, tools) = remote(&["ExecuteCode", "SubmitRoutineDraft", "PresentReview"]).await;
    let listing = |set: &dyn AiToolSet<InMemToolContext>| {
        let mut names: Vec<String> = set
            .request_schemas()
            .unwrap_or_default()
            .into_iter()
            .map(|schema| schema.name)
            .chain(set.searchable_catalog().into_iter().map(|tool| tool.name))
            .collect();
        names.sort();
        names
    };
    let draft = DeferredToolSet::new(
        Arc::new(
            mcp_select::CombinedToolSet::new(
                Arc::clone(&native.unseen),
                unseen::DraftMcpTools::new(tools),
            )
            .with_eager_mcp_tools(unseen::UNSEEN_MCP_TOOLS),
        ),
        Arc::clone(&native.deferred),
    );
    let conversation = DeferredToolSet::new(native.for_turn(false), Arc::clone(&native.deferred));

    let mut expected = listing(&conversation);
    expected.push("mcp__macro_internal__SubmitRoutineDraft".to_owned());
    expected.sort();
    let listed = listing(&draft);
    assert_eq!(listed, expected);
    for name in ["SearchTools", "LoadTools", "NameSearch"] {
        assert!(listed.iter().any(|listed| listed == name), "{name}");
    }
    assert!(!listed.iter().any(|name| name.contains("ExecuteCode")
        || name.contains("DescribeCodeTools")
        || name.contains("ReadCodeDocs")
        || name == "AskUser"));
    // The hand-back goes out with every request; the rest stay deferred.
    let eager: Vec<String> = draft
        .request_schemas()
        .unwrap_or_default()
        .into_iter()
        .map(|schema| schema.name)
        .collect();
    assert!(eager.contains(&"mcp__macro_internal__SubmitRoutineDraft".to_owned()));
    server.cancel().await.unwrap();
}

/// A draft never sends, deletes, browses or makes its routine: such a call
/// is refused before anything runs, and any other passes through.
#[tokio::test]
async fn a_draft_refuses_what_would_leave_the_workspace() {
    let set = unseen::NothingLeaves::new(
        Arc::new(AsyncToolCollection::<()>::new()),
        vec!["SendEmail".to_owned()],
    );
    let call = |name: &'static str, arguments: serde_json::Value| {
        let set = &set;
        async move {
            AiToolSet::<()>::dispatch_tool_call(
                set,
                (),
                RequestContext::new(MacroUserIdStr::try_from_email("owner@example.com").unwrap()),
                name,
                &arguments,
            )
            .await
        }
    };
    for name in [
        "SendEmail",
        "DeleteDocument",
        "MoveToTrash",
        "WebSearch",
        "CreateRoutine",
        "RunRoutine",
        "InviteTeamMember",
    ] {
        let refused = call(name, serde_json::json!({})).await;
        assert!(
            matches!(&refused, Ok(Err(error)) if error.description.contains("routine draft")),
            "{name}: {refused:?}"
        );
    }
    let deleting = call(
        "QueryDatabase",
        serde_json::json!({ "sql": "DELETE FROM tasks" }),
    )
    .await;
    assert!(matches!(deleting, Ok(Err(_))), "{deleting:?}");
    // Reads reach the tools underneath (here, none by that name).
    for name in ["NameSearch", "ListRoutines"] {
        let passed = call(name, serde_json::json!({})).await;
        assert!(
            matches!(passed, Err(ai_toolset::ToolSetError::NotFound(_))),
            "{name}"
        );
    }
}
