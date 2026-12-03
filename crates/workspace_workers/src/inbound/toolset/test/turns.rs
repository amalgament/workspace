//! A turn with no person behind it runs only a version a person approved
//! to run on its own; a person's turn runs what they may run.

use std::sync::Mutex;

use ai_toolset::{AsyncTool, RequestContext, ServiceContext};
use chrono::Utc;
use entity_access::domain::models::{
    AccessError, AccessLevel, BotAccessScope, CallChannelInfo, EditAccessLevel,
    EntityAccessReceipt, EntityPermission, EntityType, OwnerAccessLevel, RequiredPermission,
    TeamRole, UserTeamInfo, ViewAccessLevel,
};
use entity_access::domain::ports::EntityAccessService;
use macro_user_id::lowercased::Lowercase;
use macro_user_id::user_id::MacroUserId;

use super::super::*;
use crate::domain::models::{
    CreateWorker as Create, UpdateWorker, WorkerControls, WorkerSharing, WorkerSummary,
    WorkerVersionDetail, WorkerVersionSummary,
};

const USER: &str = "macro|ada@example.com";

fn user() -> MacroUserIdStr<'static> {
    MacroUserIdStr::parse_from_str(USER).unwrap()
}

/// Mints receipts without checking anything; the run service checks.
#[derive(Clone)]
struct Granting;

impl EntityAccessService for Granting {
    async fn generate_entity_access_receipt<T: RequiredPermission>(
        &self,
        _: &MacroUserId<Lowercase<'_>>,
        _: Option<i64>,
        entity_id: &str,
        entity_type: EntityType,
    ) -> Result<EntityAccessReceipt<T>, AccessError> {
        Ok(EntityAccessReceipt::dangerously_assert_authenticated_user(
            user(),
            entity_id,
            entity_type,
        ))
    }
    async fn generate_bot_entity_access_receipt<T: RequiredPermission>(
        &self,
        _: entity_access::domain::models::BotId,
        _: BotAccessScope,
        _: &str,
        _: EntityType,
    ) -> Result<EntityAccessReceipt<T>, AccessError> {
        Err(AccessError::internal("unused"))
    }
    async fn get_access_level(
        &self,
        _: Option<&MacroUserId<Lowercase<'_>>>,
        _: &str,
        _: EntityType,
    ) -> Result<Option<AccessLevel>, AccessError> {
        Err(AccessError::internal("unused"))
    }
    async fn check_access(
        &self,
        _: Option<&MacroUserId<Lowercase<'_>>>,
        _: &str,
        _: EntityType,
        _: AccessLevel,
    ) -> Result<AccessLevel, AccessError> {
        Err(AccessError::internal("unused"))
    }
    async fn check_public_access(
        &self,
        _: &str,
        _: EntityType,
        _: AccessLevel,
    ) -> Result<AccessLevel, AccessError> {
        Err(AccessError::internal("unused"))
    }
    async fn get_entity_permission(
        &self,
        _: Option<&MacroUserId<Lowercase<'_>>>,
        _: &str,
        _: EntityType,
        _: Option<i64>,
    ) -> Result<EntityPermission, AccessError> {
        Err(AccessError::internal("unused"))
    }
    async fn get_crm_entity_permission_with_team(
        &self,
        _: Option<&MacroUserId<Lowercase<'_>>>,
        _: &str,
        _: EntityType,
    ) -> Result<(EntityPermission, Uuid, TeamRole), AccessError> {
        Err(AccessError::internal("unused"))
    }
    async fn get_users_by_entity(
        &self,
        _: &str,
        _: EntityType,
    ) -> Result<Vec<MacroUserIdStr<'static>>, AccessError> {
        Err(AccessError::internal("unused"))
    }
    async fn get_call_channel(&self, _: &Uuid) -> Result<Option<CallChannelInfo>, AccessError> {
        Err(AccessError::internal("unused"))
    }
    async fn get_call_channel_by_channel_id(
        &self,
        _: &Uuid,
    ) -> Result<Option<CallChannelInfo>, AccessError> {
        Err(AccessError::internal("unused"))
    }
    async fn get_user_team(
        &self,
        _: &MacroUserId<Lowercase<'_>>,
    ) -> Result<Option<UserTeamInfo>, AccessError> {
        Ok(None)
    }
}

/// A worker written by the AI as the user: allowed for attended runs, and
/// approved to run on its own only when `approved`.
struct OneWorker {
    approved: bool,
    support_seat: bool,
}

impl WorkerService for OneWorker {
    async fn create(
        &self,
        _: MacroUserIdStr<'static>,
        _: Create,
    ) -> Result<WorkerDetail, WorkerError> {
        unreachable!()
    }
    async fn get(
        &self,
        receipt: EntityAccessReceipt<ViewAccessLevel>,
    ) -> Result<WorkerDetail, WorkerError> {
        Ok(WorkerDetail {
            id: receipt.entity().entity_id.parse().unwrap(),
            name: "Lead follow-up".to_owned(),
            owner_id: USER.to_owned(),
            team_id: None,
            sharing: WorkerSharing::Private,
            access: AccessLevel::Owner,
            version: 3,
            source: "export async function main() {}".to_owned(),
            manifest: WorkerManifest::default(),
            author_id: USER.to_owned(),
            consented: true,
            approved_unattended: self.approved,
            webhook_enabled: false,
            note: "Created by AI".to_owned(),
            created_at: Utc::now(),
            updated_at: Utc::now(),
            project_id: None,
        })
    }
    async fn update(
        &self,
        _: EntityAccessReceipt<EditAccessLevel>,
        _: UpdateWorker,
    ) -> Result<WorkerDetail, WorkerError> {
        unreachable!()
    }
    async fn versions(
        &self,
        _: EntityAccessReceipt<ViewAccessLevel>,
    ) -> Result<Vec<WorkerVersionSummary>, WorkerError> {
        unreachable!()
    }
    async fn version(
        &self,
        _: EntityAccessReceipt<ViewAccessLevel>,
        _: i32,
    ) -> Result<WorkerVersionDetail, WorkerError> {
        unreachable!()
    }
    async fn restore(
        &self,
        _: EntityAccessReceipt<EditAccessLevel>,
        _: i32,
    ) -> Result<WorkerDetail, WorkerError> {
        unreachable!()
    }
    async fn delete(&self, _: EntityAccessReceipt<OwnerAccessLevel>) -> Result<(), WorkerError> {
        unreachable!()
    }
    async fn list(&self, _: MacroUserIdStr<'static>) -> Result<Vec<WorkerSummary>, WorkerError> {
        unreachable!()
    }
    async fn consent(
        &self,
        _: EntityAccessReceipt<ViewAccessLevel>,
        _: i32,
        _: bool,
    ) -> Result<WorkerDetail, WorkerError> {
        unreachable!("tools never allow a version")
    }
    async fn support_seat(&self, _: MacroUserIdStr<'static>) -> Result<bool, WorkerError> {
        Ok(self.support_seat)
    }
    async fn controls(&self, _: MacroUserIdStr<'static>) -> Result<WorkerControls, WorkerError> {
        unreachable!()
    }
    async fn set_controls(
        &self,
        _: MacroUserIdStr<'static>,
        _: WorkerControls,
    ) -> Result<WorkerControls, WorkerError> {
        unreachable!()
    }
}

/// Counts runs and keeps the version each asked for; every run succeeds at
/// version 3, or is refused as stale when it asked for another.
#[derive(Default)]
struct CountingRuns(Mutex<usize>, Mutex<Vec<Option<i32>>>);

#[async_trait]
impl WorkerRuns for CountingRuns {
    async fn run(
        &self,
        worker_id: Uuid,
        run_as: RunAs,
        request: StartRun,
    ) -> Result<WorkerRun, WorkerError> {
        self.1.lock().unwrap().push(request.version);
        if let Some(asked) = request.version.filter(|asked| *asked != 3) {
            return Err(WorkerError::Stale {
                base: asked,
                current: 3,
            });
        }
        *self.0.lock().unwrap() += 1;
        Ok(WorkerRun {
            id: Uuid::now_v7(),
            worker_id,
            version: 3,
            team_id: None,
            run_as: run_as.user().as_ref().to_owned(),
            trigger: request.trigger,
            routine_id: None,
            profile: request.trigger.profile(),
            status: crate::domain::run::models::RunStatus::Succeeded,
            input: None,
            result: None,
            error: None,
            logs: None,
            truncated: false,
            api_calls: 0,
            created_at: Utc::now(),
            finished_at: Some(Utc::now()),
            duration_ms: Some(5),
        })
    }
    async fn runs(
        &self,
        _: Uuid,
        _: MacroUserIdStr<'static>,
    ) -> Result<Vec<WorkerRun>, WorkerError> {
        unreachable!()
    }
    async fn get_run(&self, _: Uuid, _: MacroUserIdStr<'static>) -> Result<WorkerRun, WorkerError> {
        unreachable!()
    }
}

/// A session store answering one fixed turn kind.
struct Turns(Result<bool, String>);

#[async_trait]
impl WorkerTurns for Turns {
    async fn unattended(&self, _: &str) -> Result<bool, String> {
        self.0.clone()
    }
}

async fn run_in(
    approved: bool,
    turns: Option<Turns>,
    request: RequestContext,
) -> (Result<ToolRun, ai_toolset::ToolCallError>, usize) {
    run_as(approved, false, turns, request).await
}

async fn run_as(
    approved: bool,
    support_seat: bool,
    turns: Option<Turns>,
    request: RequestContext,
) -> (Result<ToolRun, ai_toolset::ToolCallError>, usize) {
    let runs = Arc::new(CountingRuns::default());
    let worker = OneWorker {
        approved,
        support_seat,
    };
    let mut context = WorkersToolContext::new(Arc::new(worker), Arc::new(Granting))
        .with_runs(runs.clone())
        .with_app_origin("https://app.example.com/");
    if let Some(turns) = turns {
        context = context.with_turns(Arc::new(turns));
    }
    let result = RunWorker {
        worker_id: Uuid::now_v7(),
        input: serde_json::Value::Null,
    }
    .call(ServiceContext(context), request)
    .await;
    let count = *runs.0.lock().unwrap();
    (result, count)
}

fn session_turn() -> RequestContext {
    RequestContext::new(user())
        .with_session(Some("0193a1b2-0000-7000-8000-000000000001".to_owned()))
}

#[tokio::test]
async fn a_routine_turn_cannot_run_an_unapproved_version() {
    let (result, ran) = run_in(false, Some(Turns(Ok(true))), session_turn()).await;
    let error = result.unwrap_err();
    assert_eq!(ran, 0, "nothing runs");
    assert!(
        error.description.contains("not approved"),
        "{}",
        error.description
    );
}

#[tokio::test]
async fn a_persons_turn_runs_the_same_unapproved_version() {
    let (result, ran) = run_in(false, Some(Turns(Ok(false))), session_turn()).await;
    let run = result.unwrap();
    assert_eq!(ran, 1);
    assert_eq!(run.version, 3);
    assert_eq!(
        run.code_url.as_deref(),
        Some(
            format!(
                "https://app.example.com/app/worker/{}?worker_version=3",
                run.worker_id
            )
            .as_str()
        )
    );
}

#[tokio::test]
async fn a_routine_turn_runs_an_approved_version() {
    let (result, ran) = run_in(true, Some(Turns(Ok(true))), session_turn()).await;
    assert!(result.is_ok());
    assert_eq!(ran, 1);
}

#[tokio::test]
async fn an_unreadable_or_unwired_session_counts_as_unattended() {
    let (result, ran) = run_in(false, Some(Turns(Err("down".to_owned()))), session_turn()).await;
    assert!(result.is_err());
    assert_eq!(ran, 0);
    let (result, ran) = run_in(false, None, session_turn()).await;
    assert!(result.is_err());
    assert_eq!(ran, 0);
}

#[tokio::test]
async fn background_work_needs_approval_and_a_person_does_not() {
    let (result, ran) = run_in(false, None, RequestContext::new(user())).await;
    assert!(result.is_err());
    assert_eq!(ran, 0);
    let (result, ran) = run_in(false, None, RequestContext::new(user()).with_attended(true)).await;
    assert!(result.is_ok());
    assert_eq!(ran, 1);
}

#[tokio::test]
async fn a_support_seats_routine_turn_is_refused_even_when_approved() {
    let (result, ran) = run_as(true, true, Some(Turns(Ok(true))), session_turn()).await;
    let error = result.unwrap_err();
    assert_eq!(ran, 0, "nothing runs");
    assert!(
        error.description.contains("support seat"),
        "{}",
        error.description
    );
}

#[tokio::test]
async fn a_support_seats_own_turn_runs() {
    let (result, ran) = run_as(false, true, Some(Turns(Ok(false))), session_turn()).await;
    assert!(result.is_ok());
    assert_eq!(ran, 1);
}

#[tokio::test]
async fn a_routine_turn_pins_the_version_it_checked() {
    let runs = Arc::new(CountingRuns::default());
    let context = WorkersToolContext::new(
        Arc::new(OneWorker {
            approved: true,
            support_seat: false,
        }),
        Arc::new(Granting),
    )
    .with_runs(runs.clone())
    .with_turns(Arc::new(Turns(Ok(true))));
    RunWorker {
        worker_id: Uuid::now_v7(),
        input: serde_json::Value::Null,
    }
    .call(ServiceContext(context), session_turn())
    .await
    .unwrap();
    assert_eq!(*runs.1.lock().unwrap(), vec![Some(3)]);
}

#[tokio::test]
async fn a_persons_turn_runs_the_current_version_unpinned() {
    let runs = Arc::new(CountingRuns::default());
    let context = WorkersToolContext::new(
        Arc::new(OneWorker {
            approved: false,
            support_seat: false,
        }),
        Arc::new(Granting),
    )
    .with_runs(runs.clone());
    RunWorker {
        worker_id: Uuid::now_v7(),
        input: serde_json::Value::Null,
    }
    .call(
        ServiceContext(context),
        RequestContext::new(user()).with_attended(true),
    )
    .await
    .unwrap();
    assert_eq!(*runs.1.lock().unwrap(), vec![None]);
}

#[test]
fn a_version_that_moved_on_while_starting_says_run_it_again() {
    let error = super::super::run_worker::run_error(WorkerError::Stale {
        base: 3,
        current: 4,
    });
    assert_eq!(
        error.description,
        "This changed while it was starting. Run it again to use the latest version."
    );
}
