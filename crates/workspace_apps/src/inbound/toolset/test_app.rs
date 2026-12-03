use ai_toolset::{
    AsyncTool, RequestContext, ServiceContext, ToolAnnotated, ToolAnnotations, ToolCallError,
    ToolResult,
};
use async_trait::async_trait;
use entity_access::domain::models::ViewAccessLevel;
use entity_access::domain::ports::EntityAccessService;
use schemars::JsonSchema;
use serde::Deserialize;
use uuid::Uuid;

use super::{AppsToolContext, tool_error};
use crate::domain::app_test::{MAX_TEST_STEPS, TestReport, TestStep};
use crate::domain::ports::AppService;

/// What the tool answers where no test browser is wired.
pub const NO_TEST_RUNS: &str = "Test runs are not available here yet, so the app was not run. \
    Tell the person plainly that you could not run it yourself, and say what you checked instead \
    (the `tables` sample against the code, and a direct query of the rows).";

/// Run an app the way a person would and see what happens.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    title = "TestApp",
    description = format!("Run an app the way the person would, to check it works before you say \
        it is done: it loads the app's current version as the person (with their permissions) \
        in an isolated browser, does the steps you write in order, and reports what happened: \
        each step's result and the visible text after it, console errors, workspace calls that \
        failed with the error the app got, its toasts, and the rows the flow added, read back. \
        Run it after every CreateApp and EditApp. Steps (at most {MAX_TEST_STEPS}): \
        {{action:'fill', target, value}} (a field by its label, placeholder or name, or a CSS \
        selector), {{action:'click', target}} (a button or link by its text, or a selector), \
        {{action:'select', target, value}} (an option's text), {{action:'check', target, \
        checked?}}, {{action:'waitForText', text, timeoutMs?}} (after a click that loads or \
        saves), {{action:'expectText', text}} and {{action:'expectNoText', text}}. Test the \
        main flow: fill the form with values marked as test data (such as 'Test Ada'), save, \
        wait for the new entry, and expect the totals it should change. Writes are real, as \
        the person, but a test only adds rows and changes rows it added; it never creates \
        tasks or documents, sends nothing outside the workspace, and only records downloads, \
        prints and copies. It changes nothing else: when a run after EditApp fails, fix the \
        change with EditApp and test again, or bring back EditApp's `restorePoint` with \
        RestoreApp (the person approves it). When `testRows` is not empty, tell the person which test rows \
        were added and offer to remove them with RemoveAppTestRows. Then tell the person, in \
        plain words, what you tested and what happened, before you say the app is done; \
        never claim a flow works that the test did not run.")
)]
pub struct TestApp {
    /// The app's id.
    pub app_id: Uuid,
    /// What to do, in order.
    #[serde(default)]
    pub steps: Vec<TestStep>,
}

impl ToolAnnotated for TestApp {
    const ANNOTATIONS: ToolAnnotations = ToolAnnotations::additive("Test app");
}

#[async_trait]
impl<Service, EntityAccess> AsyncTool<AppsToolContext<Service, EntityAccess>> for TestApp
where
    Service: AppService,
    EntityAccess: EntityAccessService,
{
    type Output = TestReport;

    #[tracing::instrument(skip_all, fields(app_id = %self.app_id, steps = self.steps.len()), err)]
    async fn call(
        &self,
        context: ServiceContext<AppsToolContext<Service, EntityAccess>>,
        request: RequestContext,
    ) -> ToolResult<Self::Output> {
        let Some(testing) = context.testing.clone() else {
            return Err(ToolCallError {
                description: NO_TEST_RUNS.to_owned(),
                internal_error: anyhow::anyhow!("no app test runner in this host"),
            });
        };
        let receipt = context
            .receipt::<ViewAccessLevel>(&request.user_id, self.app_id, "test")
            .await?;
        testing.test(receipt, &self.steps).await.map_err(tool_error)
    }
}
