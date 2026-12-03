use crate::tool_search::{SearchableTool, ToolLoader, ToolMatch};
use macro_user_id::user_id::MacroUserIdStr;
use std::ops::{Deref, DerefMut};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

/// Service context wrapper for shared state passed to tools.
///
/// This is provides access to
/// shared application state like database connections and API clients.
#[derive(Default, Debug, Clone, Copy)]
pub struct ServiceContext<S>(pub S);

impl<S> Deref for ServiceContext<S> {
    type Target = S;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl<S> DerefMut for ServiceContext<S> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

/// Request context passed into tool calls, containing per-request data like user identity.
#[derive(Clone, Debug)]
pub struct RequestContext {
    /// The ID of the user making the request.
    pub user_id: MacroUserIdStr<'static>,
    /// Catalog of on-demand (searchable) tools for this request, read by the
    /// `SearchTools` tool to match the model's query. Empty when the request has
    /// no searchable tools.
    pub searchable_tools: Arc<Vec<SearchableTool>>,
    /// The tools sent with every request, so `SearchTools` can say a match is
    /// already callable instead of reporting nothing. Empty when the request
    /// has no tool search.
    pub advertised_tools: Arc<Vec<ToolMatch>>,
    /// Loader used by `SearchTools` to load matched tools into the active
    /// request. `None` when tool search is not wired up (e.g. non-agent callers).
    pub tool_loader: Option<ToolLoader>,
    /// user has requested stream stop
    /// long-running tools should comsume this
    pub cancel: CancellationToken,
    /// Whether tool calls in this request record `execute_tool` GenAI
    /// telemetry (arguments, result, failure) on their span. On by default;
    /// off when another layer already reports the request's tool calls - the
    /// agent session actor does, for the in-process runtime - so each call is
    /// counted once.
    pub genai_telemetry: bool,
    /// The agent session the call runs in, as the server's own session id;
    /// `None` outside sessions (chat, connected agents). The outside-action
    /// meter reads the session's record to tell unattended work from a
    /// person's. Set only by the server, never from a request.
    pub session: Option<String>,
    /// A person is driving this request (a chat turn, a confirmation they
    /// clicked, a connected agent they run live). Outside a session, a request
    /// that does not say so is unattended background work. Set only by the
    /// server, at the entry points where a person acts.
    pub attended: bool,
    /// The person whose account runs this call approved this exact call
    /// themselves: they clicked Approve on its card, or their own MCP client
    /// asked them before calling. Tools that act outside the workspace at
    /// once (`SendConfirmedEmail`, `CreateConfirmedCalendarEvent`) refuse
    /// without it; text the model writes never sets it. Set only by the
    /// server, never from a request.
    pub person_approved: bool,
    /// The exact rows a person approved this call to delete, after a held
    /// delete's approval (`crates/held_approvals`). A deleting tool that
    /// names its rows deletes exactly these or nothing. Set only by the
    /// server, never from a request; `None` for every other call.
    pub approved_deletes: Option<Arc<[uuid::Uuid]>>,
}

impl RequestContext {
    /// Create a request context for `user_id` with no tool-search wiring (no
    /// searchable catalog, no loader).
    pub fn new(user_id: MacroUserIdStr<'static>) -> Self {
        Self {
            user_id,
            searchable_tools: Arc::new(Vec::new()),
            advertised_tools: Arc::new(Vec::new()),
            tool_loader: None,
            cancel: CancellationToken::new(),
            genai_telemetry: true,
            session: None,
            attended: false,
            person_approved: false,
            approved_deletes: None,
        }
    }

    /// Mark this call as approved by the person themselves (see
    /// [`Self::person_approved`]).
    pub fn with_person_approved(mut self, approved: bool) -> Self {
        self.person_approved = approved;
        self
    }

    /// Delete exactly `rows`, which a person approved (see
    /// [`Self::approved_deletes`]).
    pub fn with_approved_deletes(mut self, rows: Arc<[uuid::Uuid]>) -> Self {
        self.approved_deletes = Some(rows);
        self
    }

    /// Mark this request as driven by a person (see [`Self::attended`]).
    pub fn with_attended(mut self, attended: bool) -> Self {
        self.attended = attended;
        self
    }

    /// Where this request's outside actions come from, for the meter.
    pub fn outside_origin(&self) -> crate::outside::CallOrigin<'_> {
        match &self.session {
            Some(session) => crate::outside::CallOrigin::Session(session),
            None if self.attended => crate::outside::CallOrigin::Person,
            None => crate::outside::CallOrigin::Unattended,
        }
    }

    /// The agent session this request runs in (see [`Self::session`]).
    pub fn with_session(mut self, session: Option<String>) -> Self {
        self.session = session;
        self
    }

    /// Turn `execute_tool` GenAI telemetry for this request's tool calls on or
    /// off (see [`Self::genai_telemetry`]).
    pub fn with_genai_telemetry(mut self, enabled: bool) -> Self {
        self.genai_telemetry = enabled;
        self
    }

    /// Attach the searchable-tool catalog and loader that power `SearchTools`.
    pub fn with_tool_search(
        mut self,
        searchable_tools: Arc<Vec<SearchableTool>>,
        tool_loader: ToolLoader,
    ) -> Self {
        self.searchable_tools = searchable_tools;
        self.tool_loader = Some(tool_loader);
        self
    }

    /// Attach the tools sent with every request (see [`Self::advertised_tools`]).
    pub fn with_advertised_tools(mut self, advertised_tools: Arc<Vec<ToolMatch>>) -> Self {
        self.advertised_tools = advertised_tools;
        self
    }
}
