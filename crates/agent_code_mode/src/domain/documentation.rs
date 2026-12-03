//! Bounded SDK documentation selection through the shared cognition service.
use cognition::domain::{
    Answer, BatchedOutcome, Cognition, InternalDecisionFeature, RoutingRequest, decide_in_batches,
};
use macro_user_id::user_id::MacroUserIdStr;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{Arc, LazyLock};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

#[cfg(test)]
mod eval;
mod signatures;

/// One SDK entity, generated from the real SDK by TypeDoc.
#[derive(Clone, Deserialize, Serialize, JsonSchema)]
pub struct SdkDocumentation {
    /// SDK namespace.
    pub name: String,
    /// When to use the entity: its `@routing` sentence, "Use when …; not …".
    pub description: String,
    /// How this area of Macro works: the entity's `@agent` guidance, when it
    /// has some; omitted in a compact catalog.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guide: Option<String>,
    /// Every class, method and type the entity declares, one line each and
    /// named by the symbol `ReadCodeDocs` reads; omitted in a compact catalog.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub index: Option<String>,
}

/// Where a turn's area guidance lives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Guidance {
    /// Every area's guidance is in the prompt already ([`inline_guides`]), so
    /// selected entities bring only their index.
    Inline,
    /// Selected entities bring their guidance with their index.
    Selected,
}

/// The SDK reference as generated: an index per entity, and each symbol's own
/// reference by name (`Task`, `Task.update`, `storage.Message`).
#[derive(Deserialize)]
struct Generated {
    entities: Vec<SdkDocumentation>,
    symbols: HashMap<String, String>,
}

static GENERATED: LazyLock<Generated> = LazyLock::new(|| {
    serde_json::from_str(code_mode_assets::DOCUMENTATION)
        .expect("generated SDK documentation is valid")
});

/// The system skill that comes with an entity's guidance, so a session that
/// reads how an area works also reads how to do its main job there, without
/// having to find the skill: how to write a routine. Code mode carries the
/// skill's code form; direct hosts carry its routine-tools form. No byte
/// budget counts it: it has a fixed size and comes only with the routines
/// guide, which routed guidance gives a session that needs it and inline
/// guides give every session.
fn attached_skill(entity: &str, host: GuideHost) -> Option<&'static str> {
    use system_skills::compose_routines;
    static CODE: LazyLock<String> = LazyLock::new(|| compose_routines::CODE.to_string());
    static DIRECT: LazyLock<String> = LazyLock::new(|| compose_routines::DIRECT.to_string());
    (entity == ROUTINES_ENTITY).then(|| match host {
        GuideHost::Code => CODE.as_str(),
        GuideHost::Direct => DIRECT.as_str(),
    })
}

/// The entity whose guidance carries the Compose Routines skill.
const ROUTINES_ENTITY: &str = "routines";

/// An entity's guide followed by the system skill attached to it, as `host`
/// carries it.
fn guide_with_skill(doc: &SdkDocumentation, host: GuideHost) -> Option<String> {
    match (doc.guide.as_deref(), attached_skill(&doc.name, host)) {
        (Some(guide), Some(skill)) => Some(format!("{guide}\n\n{skill}")),
        (guide, skill) => guide.or(skill).map(str::to_owned),
    }
}

/// `doc` as code mode hands it to a session in a `DescribeCodeTools` result:
/// its guide followed by the system skill attached to it, as this
/// deployment's editing state allows ([`for_editing_mode`]).
pub fn with_attached_skill(doc: &SdkDocumentation) -> SdkDocumentation {
    SdkDocumentation {
        guide: guide_with_skill(doc, GuideHost::Code).map(|guide| for_editing_mode(&guide)),
        ..doc.clone()
    }
}

/// SDK guidance or reference `text` as a session reads it in the editing
/// state in force (`AI_EDITING_MODE`): where `EditDocument` or the editing
/// worker is not offered, the text names neither. The wording is
/// `prompt::ai_editing`'s, the same `ai_tools` applies to the guidance it
/// appends to a prompt; the generated guides stay as they are, so this runs
/// where a documentation tool or routed turn hands them out.
#[must_use]
pub fn for_editing_mode(text: &str) -> String {
    use documents::domain::editing_mode::{AiEditingMode, ai_editing_mode};
    match ai_editing_mode() {
        AiEditingMode::Off => prompt::ai_editing::guides_without_editing_worker(text),
        AiEditingMode::Mechanical => prompt::ai_editing::guides_without_model_edits(text),
        AiEditingMode::Full => text.to_owned(),
    }
}

/// The bytes of `doc`'s index and guide.
fn documentation_size(doc: &SdkDocumentation) -> usize {
    doc.index.as_ref().map_or(0, String::len) + doc.guide.as_ref().map_or(0, String::len)
}

/// Every SDK entity this deployment offers, with its index and guide,
/// supplied at build time. Byte budgets count these; a session gets an
/// entity's attached skill on top ([`with_attached_skill`]).
///
/// Without web search ([`web_search::configured`]) the `web` entity is left
/// out, so no catalog, guide or routed turn tells a session about
/// `macro.web`; a call that is made anyway is refused as unavailable.
pub fn sdk_documentation() -> &'static [SdkDocumentation] {
    static OFFERED: LazyLock<Vec<SdkDocumentation>> =
        LazyLock::new(|| offered_entities(&GENERATED.entities, web_search::configured()));
    &OFFERED
}

/// The SDK entity that searches and reads the public web (`macro.web`).
pub const WEB_ENTITY: &str = "web";

/// The generated symbols of [`WEB_ENTITY`]: its namespace, options and
/// results. (`Webhook…` symbols are not among them.)
const WEB_SYMBOL_PREFIXES: [&str; 3] = ["WebNamespace", "WebSearch", "WebFetch"];

/// `entities` without the ones this deployment does not offer.
pub(crate) fn offered_entities(
    entities: &[SdkDocumentation],
    web_search: bool,
) -> Vec<SdkDocumentation> {
    entities
        .iter()
        .filter(|doc| web_search || doc.name != WEB_ENTITY)
        .cloned()
        .collect()
}

/// Whether `symbol` belongs to an entity this deployment does not offer.
fn withheld_symbol(symbol: &str, web_search: bool) -> bool {
    !web_search
        && WEB_SYMBOL_PREFIXES
            .iter()
            .any(|prefix| symbol.starts_with(prefix))
}

/// The symbol `ReadCodeDocs` serves the PresentView schema under. The schema
/// is not part of the generated SDK reference: it is the format of
/// `execution.views.present(view)`, served on demand instead of riding in
/// `ExecuteCode`'s description on every request.
pub const PRESENT_VIEW_SYMBOL: &str = "PresentView";

/// The reference [`PRESENT_VIEW_SYMBOL`] reads.
static PRESENT_VIEW_REFERENCE: LazyLock<String> = LazyLock::new(|| {
    format!(
        "PresentView: when to present a view and its format. execution.views.present(view) takes the `view` property of this JSON Schema:\n{}",
        dynamic_ui::present_view_schema()
    )
});

/// The reference for one symbol an entity index or another reference names.
pub fn symbol_reference(symbol: &str) -> Option<&'static str> {
    if symbol == PRESENT_VIEW_SYMBOL {
        return Some(PRESENT_VIEW_REFERENCE.as_str());
    }
    if withheld_symbol(symbol, web_search::configured()) {
        return None;
    }
    GENERATED.symbols.get(symbol).map(String::as_str)
}

/// What `ReadCodeDocs` returns in place of a reference that still names a
/// tool the editing state withholds after [`for_editing_mode`]: generated
/// types whose upstream doc comments point at a worker tool.
pub const WITHHELD_REFERENCE: &str = "This type belongs to a document kind that cannot be read or edited with tools in this workspace.";

/// Whether `text` names, as a word, a tool the editing state in force
/// withholds (`prompt::ai_editing`'s lists, by what the state runs).
#[must_use]
pub fn names_withheld_tool(text: &str) -> bool {
    use documents::domain::editing_mode::ai_editing_mode;
    use prompt::ai_editing::{MECHANICAL_WORKER_TOOLS, MODEL_EDIT_TOOLS};
    let mode = ai_editing_mode();
    let model = (!mode.runs_model_edits()).then_some(MODEL_EDIT_TOOLS);
    let worker = (!mode.runs_worker()).then_some(MECHANICAL_WORKER_TOOLS);
    let is_name = |c: char| c.is_ascii_alphanumeric() || c == '_';
    model.into_iter().chain(worker).flatten().any(|tool| {
        text.match_indices(tool).any(|(start, _)| {
            !text[..start].chars().next_back().is_some_and(is_name)
                && !text[start + tool.len()..]
                    .chars()
                    .next()
                    .is_some_and(is_name)
        })
    })
}

/// Every symbol [`symbol_reference`] reads, for tests that read them all.
#[cfg(test)]
pub(crate) fn symbol_names() -> Vec<&'static str> {
    GENERATED
        .symbols
        .keys()
        .map(String::as_str)
        .chain([PRESENT_VIEW_SYMBOL])
        .collect()
}

/// A compact reference for a prompt that always needs the same methods:
/// from each entity index, the header of every class or namespace that
/// declares one of `methods` (such as `EmailThread.messages`) with those
/// method lines, and the `Fields:` line of each class in `fields_of`. A
/// session given it needs no `ReadCodeDocs` call for these. Names the SDK
/// doesn't have are left out.
pub fn index_digest(methods: &[&str], fields_of: &[&str]) -> String {
    let mut digest = Vec::new();
    for index in sdk_documentation()
        .iter()
        .filter_map(|doc| doc.index.as_deref())
    {
        for section in index.split("\n### ").skip(1) {
            let mut lines = section.lines();
            let Some(header) = lines.next() else {
                continue;
            };
            let class = header.split(' ').next().unwrap_or(header);
            let mut kept = Vec::new();
            for line in lines {
                let symbol = line
                    .strip_prefix("- `")
                    .and_then(|rest| rest.split('`').next());
                if symbol.is_some_and(|symbol| methods.contains(&symbol))
                    || (line.starts_with("Fields:") && fields_of.contains(&class))
                {
                    kept.push(line);
                }
            }
            if !kept.is_empty() {
                digest.push(format!("### {header}"));
                digest.extend(kept.into_iter().map(str::to_owned));
            }
        }
    }
    digest.join("\n")
}

/// One entity's `@agent` guidance as the SDK declares it, without an attached
/// skill, for hosts that carry a single area whole.
pub fn entity_guide(name: &str) -> Option<&'static str> {
    sdk_documentation()
        .iter()
        .find(|doc| doc.name == name)
        .and_then(|doc| doc.guide.as_deref())
}

/// The entity whose guidance is searching across the workspace.
const SEARCH_ENTITY: &str = "search";

/// How to search across the workspace in code: the `search` entity's guidance,
/// also the `search` guide topic.
pub fn search_guide() -> &'static str {
    entity_guide(SEARCH_ENTITY).unwrap_or_default()
}

/// The areas MCP clients write into and must know the rules of before the
/// first call: database tables, CRM pipelines and document content.
const MCP_GUIDES: [&str; 3] = ["databases", "crm", "documents"];

/// The guidance external MCP clients get in the server instructions.
pub fn mcp_guides() -> &'static str {
    static MCP: LazyLock<String> = LazyLock::new(|| {
        MCP_GUIDES
            .iter()
            .filter_map(|name| {
                entity_guide(name).map(|guide| format!("\n# Macro {name}\n{guide}\n"))
            })
            .collect()
    });
    &MCP
}

/// Which prompt carries the area guidance inline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GuideHost {
    /// A code-mode agent session: every area.
    Code,
    /// A host whose tools run directly: the areas whose guidance does not
    /// depend on calling the SDK.
    Direct,
}

/// Entities whose guidance is about calling the SDK, which direct-tool hosts
/// cannot do; those hosts keep their own tool guidance for them.
const SDK_ONLY_GUIDES: [&str; 2] = ["agentSessions", "tasks"];

/// Every area's guidance as one prompt section, for prompts that do not route
/// entities per turn. The search guide stays a `DescribeCodeTools` topic, as
/// it is SDK how-to rather than how an area works. Each guide comes with its
/// attached skill, in the form that host can follow.
pub fn inline_guides(host: GuideHost) -> &'static str {
    fn render(host: GuideHost) -> String {
        sdk_documentation()
            .iter()
            .filter(|doc| doc.name != SEARCH_ENTITY)
            .filter(|doc| host == GuideHost::Code || !SDK_ONLY_GUIDES.contains(&doc.name.as_str()))
            .filter_map(|doc| {
                guide_with_skill(doc, host)
                    .map(|guide| format!("\n# Macro {}\n{guide}\n", doc.name))
            })
            .collect()
    }
    static CODE: LazyLock<String> = LazyLock::new(|| render(GuideHost::Code));
    static DIRECT: LazyLock<String> = LazyLock::new(|| render(GuideHost::Direct));
    match host {
        GuideHost::Code => &CODE,
        GuideHost::Direct => &DIRECT,
    }
}

/// How the Jev relevance pass ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SelectionStatus {
    /// Jev ranked the catalog.
    Selected,
    /// No cognition service is configured.
    Unconfigured,
    /// The caller cancelled before Jev answered.
    Cancelled,
    /// Every Jev call failed.
    ProviderError,
    /// No Jev call answered before the deadline.
    Timeout,
}

impl SelectionStatus {
    fn as_str(self) -> &'static str {
        match self {
            Self::Selected => "selected",
            Self::Unconfigured => "unconfigured",
            Self::Cancelled => "cancelled",
            Self::ProviderError => "provider_error",
            Self::Timeout => "timeout",
        }
    }
}

/// The entities Jev considers relevant, most relevant first.
struct Ranking<'a> {
    entities: Vec<&'a SdkDocumentation>,
    status: SelectionStatus,
    /// Parallel Jev calls made, 32 entities per call.
    batches: usize,
    /// Whether `entities` came from [`keyword_ranking`] because Jev did not
    /// answer.
    fallback: bool,
}

impl<'a> Ranking<'a> {
    fn nothing(status: SelectionStatus) -> Self {
        Self {
            entities: Vec::new(),
            status,
            batches: 0,
            fallback: false,
        }
    }

    /// This ranking, or when Jev was unavailable, failed or missed its
    /// deadline, the entities the request names ([`keyword_ranking`]). A
    /// routed turn has no area guidance in its prompt, so without this a
    /// Jev outage would leave every turn without the guides it needs. A
    /// cancelled turn gets nothing.
    fn or_keywords(self, request: RoutingRequest<'_>, docs: &'a [SdkDocumentation]) -> Self {
        match self.status {
            SelectionStatus::Selected | SelectionStatus::Cancelled => self,
            SelectionStatus::Unconfigured
            | SelectionStatus::ProviderError
            | SelectionStatus::Timeout => Self {
                entities: keyword_ranking(request, docs),
                fallback: true,
                ..self
            },
        }
    }
}

/// Words in a request that point at an area, beyond the area's own name.
/// Only words that name one area clearly; a miss costs one
/// `DescribeCodeTools` call, a wrong pick only bytes.
const AREA_WORDS: &[(&str, &[&str])] = &[
    (
        "documents",
        &[
            "doc", "docs", "note", "notes", "markdown", "write-up", "memo",
        ],
    ),
    (
        "databases",
        &[
            "table", "tables", "tracker", "rows", "column", "columns", "roster", "log",
        ],
    ),
    (
        "crm",
        &[
            "pipeline",
            "pipelines",
            "deal",
            "deals",
            "contact",
            "contacts",
            "company",
            "companies",
            "lead",
            "leads",
        ],
    ),
    ("email", &["mail", "inbox", "emails", "reply", "draft"]),
    (
        "calendar",
        &["meeting", "meetings", "event", "events", "availability"],
    ),
    (
        "routines",
        &[
            "automation",
            "automate",
            "recurring",
            "daily",
            "weekly",
            "monthly",
            "remind",
        ],
    ),
    ("channels", &["channel", "post", "dm"]),
    ("tasks", &["todo", "todos", "assign", "assigned"]),
    ("forms", &["survey", "responses", "intake"]),
    ("calls", &["transcript", "recording"]),
    ("spreadsheets", &["xlsx", "excel", "sheet", "sheets"]),
    ("canvases", &["diagram", "whiteboard"]),
    (
        "connectedApps",
        &[
            "integration",
            "integrations",
            "connect",
            "connected",
            "slack",
            "linear",
            "notion",
            "jira",
        ],
    ),
    (
        "agentSessions",
        &[
            "repo",
            "repository",
            "repositories",
            "bug",
            "coding",
            "code",
        ],
    ),
    ("githubPullRequests", &["github", "pr"]),
];

/// The words an entity's own name gives a request: `documents` and
/// `document`. A compound name (`githubPullRequests`) gives none, since its
/// parts ("request", "pull") are ordinary words; its area words carry it.
fn name_words(name: &str) -> Vec<String> {
    if name.chars().any(char::is_uppercase) || name.len() <= 2 {
        return Vec::new();
    }
    let mut words = vec![name.to_owned()];
    if let Some(singular) = name.strip_suffix('s') {
        words.push(singular.to_owned());
    }
    words
}

/// The entities whose name or area words the request uses, most matches
/// first and then in catalog order. Deterministic, for turns Jev did not
/// rank.
fn keyword_ranking<'a>(
    request: RoutingRequest<'_>,
    docs: &'a [SdkDocumentation],
) -> Vec<&'a SdkDocumentation> {
    let text = format!(
        "{} {}",
        request.latest,
        request.previous.unwrap_or_default()
    );
    let words: std::collections::HashSet<String> = text
        .split(|character: char| !character.is_alphanumeric() && character != '-')
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
        .collect();
    let mut scored: Vec<(usize, usize, &SdkDocumentation)> = docs
        .iter()
        .enumerate()
        .filter(|(_, doc)| doc.name != SEARCH_ENTITY)
        .filter_map(|(position, doc)| {
            let area = AREA_WORDS
                .iter()
                .find(|(name, _)| *name == doc.name)
                .map_or(&[][..], |(_, words)| *words);
            let score = name_words(&doc.name)
                .iter()
                .filter(|word| words.contains(word.as_str()))
                .count()
                + area.iter().filter(|word| words.contains(**word)).count();
            (score > 0).then_some((score, position, doc))
        })
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    scored.into_iter().map(|(_, _, doc)| doc).collect()
}

/// An entity's `@routing` sentence without its "; not …" clause, for the
/// per-turn catalog: the clause only steers between neighbouring entities,
/// which `DescribeCodeTools` and the loaded indexes settle.
fn short_description(description: &str) -> &str {
    description
        .split_once("; not ")
        .map_or(description, |(use_when, _)| use_when)
        .trim_end_matches('.')
}

/// Ask Jev which entities help with `request`, every entity in parallel calls
/// of 32. Entities whose call fails or misses the deadline are not ranked; the
/// rest still are.
async fn rank_entities<'a>(
    user: &MacroUserIdStr<'static>,
    request: RoutingRequest<'_>,
    docs: &'a [SdkDocumentation],
    cognition: Option<&Arc<dyn Cognition>>,
    deadline: Duration,
    cancel: &CancellationToken,
) -> Ranking<'a> {
    let Some(cognition) = cognition else {
        return Ranking::nothing(SelectionStatus::Unconfigured);
    };
    let input = request.decision_input("userRequest");
    let questions: Vec<String> = docs
        .iter()
        .map(|doc| {
            format!(
                "Would the SDK entity {} help with this request? {}",
                doc.name, doc.description
            )
        })
        .collect();
    let decision = tokio::select! {
        biased;
        _ = cancel.cancelled() => return Ranking::nothing(SelectionStatus::Cancelled),
        // Per-turn routing is platform overhead, never charged to `user`.
        decision = decide_in_batches(&input, &questions, deadline, |request| {
            cognition.decide_as(
                user,
                InternalDecisionFeature::AgentDocumentationSelection,
                request,
            )
        }) => decision,
    };

    let status = match decision.outcome() {
        BatchedOutcome::Answered => SelectionStatus::Selected,
        BatchedOutcome::TimedOut => SelectionStatus::Timeout,
        BatchedOutcome::Failed => SelectionStatus::ProviderError,
    };
    if status != SelectionStatus::Selected {
        return Ranking {
            batches: decision.batches,
            ..Ranking::nothing(status)
        };
    }

    let mut ranked: Vec<_> = docs
        .iter()
        .zip(decision.answers)
        .filter_map(|(doc, answer)| match answer {
            Answer::Probability(score) if score.is_finite() && score >= 0.5 => Some((score, doc)),
            Answer::Probability(_) | Answer::Failed | Answer::TimedOut => None,
        })
        .collect();
    ranked.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.name.cmp(&b.1.name)));
    Ranking {
        entities: ranked.into_iter().map(|(_, doc)| doc).collect(),
        status: SelectionStatus::Selected,
        batches: decision.batches,
        fallback: false,
    }
}

/// Most entities a turn loads.
const TURN_ENTITIES: usize = 3;

/// Most bytes of catalog, indexes and guides a turn's SDK part holds once its
/// most relevant entity is in; an attached skill comes on top.
const TURN_DOCUMENTATION_BYTES: usize = 32 * 1024;

/// Load the entities a request needs, ranked by Jev (or by keyword when Jev
/// does not answer), at most [`TURN_ENTITIES`]: their indexes, and with
/// [`Guidance::Selected`] their guidance too, each guide followed by its
/// attached skill. The byte cap bounds prompt growth and leaves out an
/// attached skill; it is not an exact tokenizer count. Every other entity is
/// one `DescribeCodeTools` call away.
#[tracing::instrument(skip_all, fields(guidance = ?guidance, batches = tracing::field::Empty, selected = tracing::field::Empty, bytes = tracing::field::Empty, selection_status = tracing::field::Empty, selected_entities = tracing::field::Empty, keyword_fallback = tracing::field::Empty))]
pub async fn select_documentation(
    user: &MacroUserIdStr<'static>,
    request: RoutingRequest<'_>,
    cognition: Option<&Arc<dyn Cognition>>,
    guidance: Guidance,
    cancel: &CancellationToken,
) -> String {
    let docs = sdk_documentation();
    let mut output = String::from(
        "\n<macro_sdk>\nUse the real workspace SDK in ExecuteCode. Entity indexes below list each class, method and type by symbol, with method signatures. Read the symbols a program needs with ReadCodeDocs for their parameters, options and return types, all together in one call, unless their reference is already in context. For an entity not loaded here, DescribeCodeTools with its name returns its index and how that area works; read it before working there. A request to create a table, list, tracker, log or roster of records means a database (`databases`), not a document.\nAvailable entities:\n",
    );
    for doc in docs {
        output.push_str(&format!(
            "{}: {}\n",
            doc.name,
            short_description(&doc.description)
        ));
    }
    let started = tokio::time::Instant::now();
    let ranking = rank_entities(
        user,
        request,
        docs,
        cognition,
        Duration::from_millis(1000),
        cancel,
    )
    .await
    .or_keywords(request, docs);
    let mut selected_entities = Vec::new();
    let mut counted = output.len();
    for doc in ranking.entities {
        if selected_entities.len() == TURN_ENTITIES {
            break;
        }
        let Some(index) = doc.index.as_ref() else {
            continue;
        };
        let guide = match guidance {
            Guidance::Selected => doc.guide.as_deref().map(for_editing_mode),
            Guidance::Inline => None,
        };
        let section = match &guide {
            Some(guide) => format!("\n{index}\n{guide}\n"),
            None => format!("\n{index}"),
        };
        // The most relevant entity always loads, whatever its size.
        if selected_entities.is_empty() || counted + section.len() <= TURN_DOCUMENTATION_BYTES {
            counted += section.len();
            output.push_str(&section);
            if let (Some(_), Some(skill)) = (guide, attached_skill(&doc.name, GuideHost::Code)) {
                output.push_str(&format!("\n{}\n", for_editing_mode(skill)));
            }
            selected_entities.push(doc.name.as_str());
        }
    }
    let span = tracing::Span::current();
    span.record("batches", ranking.batches);
    span.record("selected", selected_entities.len());
    span.record("selected_entities", selected_entities.join(","));
    span.record("bytes", output.len());
    span.record("selection_status", ranking.status.as_str());
    span.record("keyword_fallback", ranking.fallback);
    tracing::debug!(
        elapsed_ms = started.elapsed().as_millis() as u64,
        selected = selected_entities.len(),
        bytes = output.len(),
        "selected SDK documentation"
    );
    output.push_str("</macro_sdk>\n");
    output
}

/// Budget for one documentation tool result. Claude Code moved an 87K
/// character response out of context into a file; reference Markdown tokenizes
/// densely, so stay well below that. A small-window model reads every result
/// again on each later call, so this stays small too: the first entity or
/// reference always comes back whole, and the rest are named for another
/// call.
const DOCUMENTATION_BYTES: usize = 16 * 1024;

/// Every SDK entity Jev considers relevant to a described task.
#[derive(Clone, Serialize, JsonSchema)]
pub struct TaskDocumentation {
    /// How the Jev pass ended. When it did not select, the entities are the
    /// ones the task names, chosen by keyword.
    pub status: SelectionStatus,
    /// Relevant entities, most relevant first, each with its index.
    pub entities: Vec<SdkDocumentation>,
    /// Relevant entities left out for size; request them by name.
    pub omitted: Vec<String>,
    /// The references of the methods the task most likely calls and of the
    /// option types they take: their exact signatures, so a program needs
    /// no `ReadCodeDocs` call for them. Empty when no method fits by name.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub references: Vec<SymbolReference>,
}

/// Select entity indexes for a task the agent describes, for clients that
/// never show the server the user's request. The budget counts each
/// entity's index and guide; its attached skill comes on top.
#[tracing::instrument(name = "code_mode.task_documentation", skip_all, fields(batches = tracing::field::Empty, selected = tracing::field::Empty, omitted = tracing::field::Empty, references = tracing::field::Empty, bytes = tracing::field::Empty, selection_status = tracing::field::Empty, selected_entities = tracing::field::Empty))]
pub async fn documentation_for_task(
    user: &MacroUserIdStr<'static>,
    task: &str,
    cognition: Option<&Arc<dyn Cognition>>,
    cancel: &CancellationToken,
) -> TaskDocumentation {
    let docs = sdk_documentation();
    // The agent is waiting on this call, unlike the per-turn prompt path.
    let ranking = rank_entities(
        user,
        RoutingRequest {
            latest: task,
            previous: None,
        },
        docs,
        cognition,
        Duration::from_secs(5),
        cancel,
    )
    .await
    .or_keywords(
        RoutingRequest {
            latest: task,
            previous: None,
        },
        docs,
    );
    let mut bytes = 0;
    let mut entities = Vec::new();
    let mut omitted = Vec::new();
    for doc in ranking.entities {
        let size = documentation_size(doc);
        // The first entity always comes back, whatever its size.
        if entities.is_empty() || bytes + size <= DOCUMENTATION_BYTES {
            bytes += size;
            entities.push(with_attached_skill(doc));
        } else {
            omitted.push(doc.name.clone());
        }
    }
    let span = tracing::Span::current();
    span.record("batches", ranking.batches);
    span.record("selected", entities.len());
    span.record("omitted", omitted.len());
    let references = signatures::task_references(
        task,
        &entities
            .iter()
            .filter_map(|doc| doc.index.as_deref())
            .collect::<Vec<_>>(),
    );
    span.record("references", references.len());
    // What the result holds, the attached skill included, like the routed
    // prompt's `bytes`.
    span.record(
        "bytes",
        entities.iter().map(documentation_size).sum::<usize>(),
    );
    span.record("selection_status", ranking.status.as_str());
    span.record(
        "selected_entities",
        entities
            .iter()
            .map(|doc| doc.name.as_str())
            .collect::<Vec<_>>()
            .join(","),
    );
    TaskDocumentation {
        status: ranking.status,
        entities,
        omitted,
        references,
    }
}

/// One symbol's reference.
#[derive(Clone, Serialize, JsonSchema)]
pub struct SymbolReference {
    /// The symbol as requested.
    pub symbol: String,
    /// Its TypeDoc reference; symbols it names in backticks can be read too.
    pub reference: String,
}

/// The references for requested symbols, within one result's budget.
#[derive(Clone, Serialize, JsonSchema)]
pub struct SymbolReferences {
    /// References in request order.
    pub references: Vec<SymbolReference>,
    /// Requested symbols left out for size; request them again.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub omitted: Vec<String>,
    /// Requested symbols no index or reference names.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub unknown: Vec<String>,
}

/// The references for `symbols`, in order, until they fill the budget.
#[tracing::instrument(name = "code_mode.read_symbols", skip_all, fields(requested = symbols.len(), read = tracing::field::Empty, unknown = tracing::field::Empty, bytes = tracing::field::Empty))]
pub fn read_symbols(symbols: &[String]) -> SymbolReferences {
    let mut bytes = 0;
    let mut result = SymbolReferences {
        references: Vec::new(),
        omitted: Vec::new(),
        unknown: Vec::new(),
    };
    for symbol in symbols {
        let Some(reference) = symbol_reference(symbol.trim()) else {
            result.unknown.push(symbol.clone());
            continue;
        };
        // The first reference is always returned; none is larger than the budget.
        if !result.references.is_empty() && bytes + reference.len() > DOCUMENTATION_BYTES {
            result.omitted.push(symbol.clone());
            continue;
        }
        bytes += reference.len();
        result.references.push(SymbolReference {
            symbol: symbol.clone(),
            reference: reference.to_owned(),
        });
    }
    let span = tracing::Span::current();
    span.record("read", result.references.len());
    span.record("unknown", result.unknown.len());
    span.record("bytes", bytes);
    result
}

#[cfg(test)]
mod test;
