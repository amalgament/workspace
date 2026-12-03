use super::*;
use agent_egress::domain::approval::ToolApprovalId;
use agent_egress::outbound::tool_approvals::InMemoryToolApprovalStore;
use agent_runtime_protocol::domain::action::AgentActionId;
use macro_user_id::user_id::MacroUserIdStr;
use serde_json::json;

fn owner() -> MacroUserIdStr<'static> {
    MacroUserIdStr::try_from_email("owner@example.com").unwrap()
}

/// A card for `tool` on Macro's server in `session`, request 7, resolved
/// `status`.
async fn card(
    store: &InMemoryToolApprovalStore,
    session: AgentSessionId,
    tool: &str,
    arguments: Value,
    status: ToolApprovalStatus,
) {
    let approval = ToolApproval {
        id: ToolApprovalId::mint(),
        session,
        turn_action_id: AgentActionId::mint(),
        request_id: json!(7),
        owner: owner(),
        requested_by: Some(owner()),
        server_slug: MACRO_SERVER_SLUG.to_owned(),
        server_name: "Amalgament".to_owned(),
        tool_name: tool.to_owned(),
        arguments,
        status: ToolApprovalStatus::Pending,
        resolved_by: None,
        remembered: false,
    };
    store.insert(&approval).await.unwrap();
    if status != ToolApprovalStatus::Pending {
        store
            .resolve(approval.id, status, Some(&owner()), false)
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn an_approved_in_app_delete_runs_once() {
    let store = InMemoryToolApprovalStore::new();
    let session = AgentSessionId::new();
    let trash = json!({"entity_id": "e1"});
    card(
        &store,
        session,
        "MoveToTrash",
        trash.clone(),
        ToolApprovalStatus::Approved,
    )
    .await;
    let cards = CardApprovals::new(store);
    // The egress strips the actor choice; one that came along anyway is not
    // part of the call.
    let mut called = trash.clone();
    called["acting_as"] = json!("requester");
    assert!(
        cards
            .approved(session, &json!(7), "MoveToTrash", &called)
            .await
    );
    // Used once.
    assert!(
        !cards
            .approved(session, &json!(7), "MoveToTrash", &trash)
            .await
    );
}

#[tokio::test]
async fn an_unapproved_or_different_delete_does_not_run() {
    let session = AgentSessionId::new();
    let trash = json!({"entity_id": "e1"});
    for status in [
        ToolApprovalStatus::Pending,
        ToolApprovalStatus::Denied,
        ToolApprovalStatus::Expired,
    ] {
        let store = InMemoryToolApprovalStore::new();
        card(&store, session, "MoveToTrash", trash.clone(), status).await;
        assert!(
            !CardApprovals::new(store)
                .approved(session, &json!(7), "MoveToTrash", &trash)
                .await,
            "{status:?}"
        );
    }
    // Approved, but for other arguments, another tool, another request or
    // another session.
    for (session_asked, request, tool, arguments) in [
        (session, json!(7), "MoveToTrash", json!({"entity_id": "e2"})),
        (session, json!(7), "DeleteDashboard", trash.clone()),
        (session, json!(8), "MoveToTrash", trash.clone()),
        (
            AgentSessionId::new(),
            json!(7),
            "MoveToTrash",
            trash.clone(),
        ),
    ] {
        let store = InMemoryToolApprovalStore::new();
        card(
            &store,
            session,
            "MoveToTrash",
            trash.clone(),
            ToolApprovalStatus::Approved,
        )
        .await;
        assert!(
            !CardApprovals::new(store)
                .approved(session_asked, &request, tool, &arguments)
                .await,
            "{tool} {request} {arguments}"
        );
    }
}
