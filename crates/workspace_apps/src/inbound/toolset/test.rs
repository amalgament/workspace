//! Apps tools are registered directly and teach the model the bridge.

use entity_access::domain::models::{
    EditAccessLevel, EntityAccessReceipt, OwnerAccessLevel, ViewAccessLevel,
};
use entity_access::domain::ports::NoOpEntityAccessService;
use serde_json::json;
use workspace_query::QueryResult;

use super::*;
use crate::domain::models::{
    AppDetail, AppSummary, AppVersionSummary, CellShape, CreateApp as Create, DataShareLevel,
    DataShareSkip, UpdateApp,
};

struct UncalledService;

impl AppService for UncalledService {
    async fn create(&self, _: MacroUserIdStr<'static>, _: Create) -> Result<AppDetail, AppError> {
        unreachable!("registration never calls a service")
    }
    async fn get(&self, _: EntityAccessReceipt<ViewAccessLevel>) -> Result<AppDetail, AppError> {
        unreachable!("registration never calls a service")
    }
    async fn update(
        &self,
        _: EntityAccessReceipt<EditAccessLevel>,
        _: UpdateApp,
    ) -> Result<AppDetail, AppError> {
        unreachable!("registration never calls a service")
    }
    async fn versions(
        &self,
        _: EntityAccessReceipt<ViewAccessLevel>,
    ) -> Result<Vec<AppVersionSummary>, AppError> {
        unreachable!("registration never calls a service")
    }
    async fn restore(
        &self,
        _: EntityAccessReceipt<EditAccessLevel>,
        _: i32,
        _: Option<i32>,
    ) -> Result<AppDetail, AppError> {
        unreachable!("registration never calls a service")
    }
    async fn share_with_channels(
        &self,
        _: EntityAccessReceipt<OwnerAccessLevel>,
        _: Vec<crate::domain::models::ChannelShare>,
    ) -> Result<crate::domain::models::ChannelSharing, AppError> {
        unreachable!("registration never calls a service")
    }
    async fn set_trashed(
        &self,
        _: EntityAccessReceipt<OwnerAccessLevel>,
        _: bool,
    ) -> Result<(), AppError> {
        unreachable!("registration never calls a service")
    }
    async fn delete(&self, _: EntityAccessReceipt<OwnerAccessLevel>) -> Result<(), AppError> {
        unreachable!("registration never calls a service")
    }
    async fn approve_data_share(
        &self,
        _: EntityAccessReceipt<ViewAccessLevel>,
        _: crate::domain::models::ApproveDataShare,
    ) -> Result<crate::domain::models::SharedDatabase, AppError> {
        unreachable!("registration never calls a service")
    }
    async fn list(&self, _: MacroUserIdStr<'static>) -> Result<Vec<AppSummary>, AppError> {
        unreachable!("registration never calls a service")
    }
    async fn outlines(
        &self,
        _: MacroUserIdStr<'static>,
        _: usize,
    ) -> Result<Vec<crate::domain::models::AppOutline>, AppError> {
        unreachable!("registration never calls a service")
    }
    async fn read_rows(
        &self,
        _: EntityAccessReceipt<ViewAccessLevel>,
        _: crate::domain::models::ReadAppRows,
    ) -> Result<crate::domain::models::AppRows, AppError> {
        unreachable!("registration never calls a service")
    }
    async fn add_row(
        &self,
        _: EntityAccessReceipt<ViewAccessLevel>,
        _: crate::domain::models::AddAppRow,
    ) -> Result<crate::domain::models::AppRowWritten, AppError> {
        unreachable!("registration never calls a service")
    }
    async fn update_row(
        &self,
        _: EntityAccessReceipt<ViewAccessLevel>,
        _: crate::domain::models::UpdateAppRow,
    ) -> Result<crate::domain::models::AppRowWritten, AppError> {
        unreachable!("registration never calls a service")
    }
    async fn consent(
        &self,
        _: EntityAccessReceipt<ViewAccessLevel>,
        _: i32,
    ) -> Result<AppDetail, AppError> {
        unreachable!("registration never calls a service")
    }
    async fn authorize_bridge(
        &self,
        _: EntityAccessReceipt<ViewAccessLevel>,
        _: crate::domain::models::AppBridgeCapability,
    ) -> Result<(), AppError> {
        unreachable!("registration never calls a service")
    }
    async fn authorize_file(
        &self,
        _: EntityAccessReceipt<ViewAccessLevel>,
        _: uuid::Uuid,
    ) -> Result<(), AppError> {
        unreachable!("registration never calls a service")
    }
    async fn actions(
        &self,
        _: EntityAccessReceipt<ViewAccessLevel>,
    ) -> Result<crate::domain::models::AppActions, AppError> {
        unreachable!("registration never calls a service")
    }
    async fn me(
        &self,
        _: EntityAccessReceipt<ViewAccessLevel>,
    ) -> Result<crate::domain::models::AppViewer, AppError> {
        unreachable!("registration never calls a service")
    }
    async fn run_action(
        &self,
        _: EntityAccessReceipt<ViewAccessLevel>,
        _: &str,
        _: crate::domain::models::RunAppAction,
        _: Option<bot_id::BotId>,
    ) -> Result<crate::domain::models::AppActionRun, AppError> {
        unreachable!("registration never calls a service")
    }
    async fn run_query(
        &self,
        _: EntityAccessReceipt<ViewAccessLevel>,
        _: &str,
    ) -> Result<QueryResult, AppError> {
        unreachable!("registration never calls a service")
    }
}

#[test]
fn every_app_tool_runs_without_a_review() {
    let tools = apps_toolset::<UncalledService, NoOpEntityAccessService>();
    assert!(tools.user_tools.is_empty());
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
        assert!(tools.tools.contains_key(name), "{name}");
    }
}

#[test]
fn writing_tools_teach_actions_and_crm_lookups() {
    for schema in [serde_json::to_value(schemars::schema_for!(CreateApp)).unwrap()] {
        let description = schema["description"].as_str().unwrap();
        assert!(description.contains("workspace.runAction("), "{description}");
        assert!(description.contains("listCompanies({query, limit})"), "{description}");
        assert!(description.contains("not in ContentSearch or NameSearch"), "{description}");
        assert!(description.contains("workspace.me()"), "{description}");
        assert!(description.contains("{viewer: 'user'}"), "{description}");
        assert!(description.contains("{viewer: 'name'} for a text column such as Added by"), "{description}");
        assert!(description.contains("never written into a record"), "{description}");
    }
}

#[test]
fn writing_tools_carry_the_bridge_reference() {
    // The contract is carried once, by CreateApp; EditApp points to it, so a
    // listing does not pay for it twice.
    let edit = serde_json::to_value(schemars::schema_for!(EditApp)).unwrap();
    let edit = edit["description"].as_str().unwrap();
    assert!(edit.contains("CreateApp's description"), "{edit}");
    assert!(!edit.contains("workspace.runQuery(name)"), "{edit}");
    for schema in [serde_json::to_value(schemars::schema_for!(CreateApp)).unwrap()] {
        let description = schema["description"].as_str().unwrap();
        assert!(
            description.contains("workspace.runQuery(name)"),
            "{description}"
        );
        assert!(description.contains("no fetch"), "{description}");
        assert!(description.contains("manifest"), "{description}");
        // The native look and UI kit the app frame injects (apps/web
        // block-app srcdoc.ts), and that the model builds with it.
        for kit in [
            "amg-card",
            "amg-primary",
            "amg-page",
            "amg-list",
            "amg-field",
            "--amg-accent",
            "amg-app",
            "amg-header",
            "amg-sidebar",
            "amg-item",
            "amg-table",
            "amg-tab",
            "amg-modal",
            "amg-empty-art",
            "CRM, Email, Calendar and Tasks",
            "write no CSS for what they cover",
            "fixed pixel width",
        ] {
            assert!(description.contains(kit), "{description}");
        }
        // How select and date cells read and write, and the check before done.
        for cells in [
            "columnInfo",
            "{id, label, ids, labels}",
            "row.Stage?.label",
            "never pass it to new Date()",
            "workspace.formatDate(value)",
            "workspace.today()",
            "optionIdOrExactLabel",
            "`tables`",
            "Before you report the app done",
            "cells:'labeled'",
            "cells:'raw'",
        ] {
            assert!(
                description.contains(cells),
                "{cells} missing: {description}"
            );
        }
    }
}

#[test]
fn a_malformed_query_names_its_entry() {
    let error = parse_queries(&[
        json!({"name": "open", "query": {"source": {"kind": "tasks"}, "query": {"kind": "count"}}}),
        json!({"name": "broken"}),
    ])
    .unwrap_err();
    assert!(
        error.description.starts_with("queries[1]"),
        "{}",
        error.description
    );
}

#[test]
fn a_mention_links_the_app_by_id_and_keeps_its_name_valid_json() {
    let id = Uuid::parse_str("0195d2f0-0000-7000-8000-000000000001").unwrap();
    let tag = mention(id, "Jo's \"intake\" board");
    let payload = tag
        .strip_prefix("<m-document-mention>")
        .and_then(|rest| rest.strip_suffix("</m-document-mention>"))
        .unwrap();
    let parsed: serde_json::Value = serde_json::from_str(payload).unwrap();
    assert_eq!(
        parsed,
        json!({
            "documentId": "0195d2f0-0000-7000-8000-000000000001",
            "documentName": "Jo's \"intake\" board",
            "blockName": "app"
        })
    );
}

#[test]
fn creating_an_app_never_claims_it_opened() {
    let schema = serde_json::to_value(schemars::schema_for!(CreateApp)).unwrap();
    let description = schema["description"].as_str().unwrap();
    assert!(!description.contains("open it for them"), "{description}");
    assert!(description.contains("`mention`"), "{description}");
}

/// A model that wraps code in CDATA, an XML habit, still saves a working
/// app: the wrapper is removed and the result says so.
#[test]
fn a_cdata_wrapper_is_removed_and_reported() {
    let mut unwrapped = Vec::new();
    assert_eq!(
        without_cdata("js", "  <![CDATA[\nconst a = 1;\n]]>\n", &mut unwrapped),
        "const a = 1;"
    );
    assert_eq!(
        without_cdata("html", "<![CDATA[<p>Hi</p>]]>", &mut unwrapped),
        "<p>Hi</p>"
    );
    // Code that only mentions CDATA, or is not wholly wrapped, is kept.
    let kept = "const s = '<![CDATA[x]]>'; run();";
    assert_eq!(without_cdata("css", kept, &mut unwrapped), kept);
    assert_eq!(unwrapped, ["js", "html"]);
    let notice = cdata_notice(&unwrapped).expect("a notice");
    assert!(notice.contains("js, html"), "{notice}");
    assert_eq!(cdata_notice(&[]), None);
}

/// The tool result names what it fixed and carries the table samples only
/// when there are some.
#[test]
fn a_tool_result_leaves_out_an_empty_notice_and_samples() {
    let app = ToolApp {
        app_id: Uuid::nil(),
        name: "Deals".into(),
        version: 1,
        note: String::new(),
        html: String::new(),
        css: String::new(),
        js: String::new(),
        queries: Vec::new(),
        manifest: AppManifest::default(),
        can_edit: true,
        mention: String::new(),
        restore_point: None,
        notice: None,
        tables: Vec::new(),
        shared_data: Vec::new(),
        shared_data_note: None,
    };
    let wire = serde_json::to_value(&app).unwrap();
    assert!(
        wire.get("notice").is_none()
            && wire.get("tables").is_none()
            && wire.get("sharedData").is_none()
            && wire.get("sharedDataNote").is_none()
            && wire.get("restorePoint").is_none(),
        "{wire}"
    );
}

fn shared(name: &str, level: DataShareLevel, outcome: DataShareOutcome) -> SharedDatabase {
    SharedDatabase {
        database_id: Uuid::nil(),
        name: name.to_owned(),
        level,
        outcome,
    }
}

/// Sharing an app through the tools says what else the team got, what was
/// skipped and why, and that making the app private keeps the data shared.
#[test]
fn a_tool_result_says_what_data_sharing_the_app_shared() {
    let detail = AppDetail {
        id: Uuid::nil(),
        name: "Pipeline".into(),
        owner_id: "macro|alice@test.com".into(),
        team_id: Some(Uuid::nil()),
        sharing: crate::domain::models::AppSharing::Team,
        access: AccessLevel::Owner,
        version: 2,
        source: crate::domain::models::AppSource::default(),
        queries: Vec::new(),
        manifest: AppManifest::default(),
        author_id: "macro|alice@test.com".into(),
        consented: true,
        note: String::new(),
        created_at: chrono::Utc::now(),
        updated_at: chrono::Utc::now(),
        shared_data: vec![
            shared("Loans", DataShareLevel::View, DataShareOutcome::Shared),
            shared(
                "Requests",
                DataShareLevel::Edit,
                DataShareOutcome::AlreadyShared,
            ),
            shared(
                "Leads",
                DataShareLevel::Edit,
                DataShareOutcome::Skipped {
                    reason: DataShareSkip::NotOwner,
                },
            ),
        ],
        shared_channels: 0,
    };

    let tool = ToolApp::from(detail);

    let note = tool.shared_data_note.as_deref().expect("a note");
    assert!(
        note.contains("Also shared with the team: Loans (can view), Requests (can edit)."),
        "{note}"
    );
    assert!(
        note.contains("Leads (can edit): only its owner can share it"),
        "{note}"
    );
    assert!(note.contains("does not unshare"), "{note}");
    let wire = serde_json::to_value(&tool).unwrap();
    assert_eq!(
        wire["sharedData"][2]["outcome"],
        json!({"kind": "skipped", "reason": "not_owner"})
    );
    assert_eq!(wire["sharedData"][0]["level"], "view");
}

fn manifest(cells: Option<CellShape>) -> AppManifest {
    AppManifest {
        tasks: true,
        cells,
        ..AppManifest::default()
    }
}

/// New js is written against the labeled reference; code left as it was
/// keeps the shape it was written for; an explicit shape always wins.
#[test]
fn an_edit_without_a_manifest_leaves_the_stored_cells_alone() {
    use crate::inbound::toolset::edit_app::edited_manifest;
    let raw = Some(manifest(None));
    let labeled = Some(CellShape::Labeled);
    // New js and no manifest: the stored manifest is left untouched.
    assert_eq!(edited_manifest(None, raw.clone(), true), None);
    // Only html or css changed: nothing about the manifest changes.
    assert_eq!(edited_manifest(None, raw.clone(), false), None);
    // A manifest sent with new js and no shape takes labeled.
    assert_eq!(
        edited_manifest(Some(manifest(None)), raw.clone(), true),
        Some(manifest(labeled))
    );
    // A manifest sent without new js keeps the current shape.
    assert_eq!(
        edited_manifest(Some(manifest(None)), raw.clone(), false),
        Some(manifest(None))
    );
    assert_eq!(
        edited_manifest(Some(manifest(None)), Some(manifest(labeled)), false),
        Some(manifest(labeled))
    );
    // An explicit raw stays raw, even with new js.
    assert_eq!(
        edited_manifest(Some(manifest(Some(CellShape::Raw))), raw, true),
        Some(manifest(Some(CellShape::Raw)))
    );
    // Already labeled and only js sent: nothing to change.
    assert_eq!(edited_manifest(None, Some(manifest(labeled)), true), None);
}

#[test]
fn driving_an_app_asks_once_for_missing_values_and_never_invents_rows() {
    let schema = serde_json::to_value(schemars::schema_for!(RunAppAction)).unwrap();
    let description = schema["description"].as_str().unwrap();
    assert!(description.contains("ask once, in one short question"), "{description}");
    assert!(description.contains("run it right away"), "{description}");
    assert!(description.contains("Never invent placeholder"), "{description}");
}

#[test]
fn editing_prefers_patches_and_every_build_is_tested() {
    let edit = serde_json::to_value(schemars::schema_for!(EditApp)).unwrap();
    let description = edit["description"].as_str().unwrap();
    for words in ["Prefer `edits`", "restorePoint", "TestApp", "RestoreApp"] {
        assert!(description.contains(words), "{words}: {description}");
    }
    let create = serde_json::to_value(schemars::schema_for!(CreateApp)).unwrap();
    assert!(
        create["description"].as_str().unwrap().contains("run it with TestApp"),
        "{create}"
    );
    let test = serde_json::to_value(schemars::schema_for!(TestApp)).unwrap();
    let description = test["description"].as_str().unwrap();
    assert!(!description.contains("restoreOnFailure"), "{description}");
    for words in ["RestoreApp", "RemoveAppTestRows", "plain words", "sends nothing outside"] {
        assert!(description.contains(words), "{words}: {description}");
    }
    // The steps' schema names each action the runner takes.
    let steps = test.to_string();
    for action in ["fill", "click", "select", "check", "waitForText", "expectText", "expectNoText", "timeoutMs"] {
        assert!(steps.contains(action), "{action}");
    }
}

#[test]
fn an_edit_reads_as_part_old_and_new_text() {
    let edit: EditApp = serde_json::from_value(json!({
        "appId": Uuid::nil(),
        "baseVersion": 3,
        "note": "Green button",
        "edits": [{"part": "js", "oldText": "a", "newText": "b"}],
    }))
    .unwrap();
    assert_eq!(
        edit.edits,
        vec![AppEdit {
            part: EditPart::Js,
            old_text: "a".to_owned(),
            new_text: "b".to_owned(),
        }]
    );
}
