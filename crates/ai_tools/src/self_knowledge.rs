use ai_toolset::{AsyncTool, RequestContext, ServiceContext, ToolResult};
use ai_toolset::{ToolAnnotated, ToolAnnotations};
use async_trait::async_trait;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::ToolServiceContext;

/// The about page returned by [`SelfKnowledge`], with `{{BRAND_*}}` tokens
/// filled from the deployment brand when the tool runs.
///
/// Modeled on the Claude Code self-knowledge skill: rather than baking a large
/// product description into the system prompt, the model calls this tool to pull
/// in an overview of the product.
static ABOUT_PRODUCT: &str = r##"# About {{BRAND_NAME}}

{{BRAND_NAME}} is a single, fast workspace that unifies the tools a team uses to get work
done — email, messaging, tasks, documents, and more — into one linked database.
Everything can reference everything else: a task can link to an email, a doc can
@mention a channel message, and so on.

## What's in {{BRAND_NAME}}

{{BRAND_NAME}} is organized into "blocks":

- **Email** — email, integrated directly into the workspace.
- **Channels** — Slack-like messaging channels; the default way people communicate.
- **Tasks** — task and project tracking.
- **Docs** — collaborative documents.
- **Canvas** — a freeform visual canvas.
- **Calls** — calls and call records.
- **CRM** — customer relationship management.
- **Folders** — file storage.
- **Agents** — AI conversations and coding sessions that can act across the workspace. Read conversations with ReadAgentSession.

Cross-cutting concepts: the **Unified Inbox** (recent items across every block,
read via the ListEntities tool), **Unified Search**, **Unified Memory**,
bidirectional **@mentions / linking**, and **permissions** that inherit from
channels.

## Core principles — read before answering questions about {{BRAND_NAME}}

1. **Accuracy over guessing.** Your training data knows nothing reliable about
   {{BRAND_NAME}}, and other products have similar names. Answer from this overview
   and from what you can see in the user's workspace with your tools.
2. **Say when you do not know.** Do not invent features, prices, plans, or
   company details. When this overview does not cover a question, say so and
   point the user to {{BRAND_HOME_URL}} or {{BRAND_SUPPORT_EMAIL}}.

## Workflow for "what is {{BRAND_NAME}} / how do I…" questions

1. Identify what the user is asking about (a block, a concept, their account, etc.).
2. Answer concisely from this overview, checking the user's workspace with your
   tools when that helps.
3. If you are still uncertain, say so and point the user to {{BRAND_SUPPORT_EMAIL}}."##;

/// `selfKnowledge` returns an overview of the product, named with the
/// deployment brand. It takes no arguments and does no I/O — it hands the
/// model a curated about-page so it can answer "what is this / how do I…"
/// questions accurately instead of guessing from stale training data.
#[derive(Debug, Deserialize, JsonSchema, Clone, Default)]
#[schemars(
    title = "SelfKnowledge",
    description = "\
Learn what this workspace product is and how it works. Call this whenever the user asks an \
open-ended question about the product itself — what it is, what it's for, what it can do, or \
how to do something in it — instead of answering from memory (your training data may be \
stale or about a different product). Takes no arguments. Returns an overview of the product."
)]
pub struct SelfKnowledge {}

/// The response for the [`SelfKnowledge`] tool: a single Markdown about-page.
#[derive(Debug, Serialize, JsonSchema)]
pub struct SelfKnowledgeResponse {
    /// An overview of the product, named with the deployment brand.
    pub about: String,
}

impl ToolAnnotated for SelfKnowledge {
    const ANNOTATIONS: ToolAnnotations = ToolAnnotations::read_only("About this workspace");
}

#[async_trait]
impl AsyncTool<ToolServiceContext> for SelfKnowledge {
    type Output = SelfKnowledgeResponse;

    #[tracing::instrument(skip_all, err)]
    async fn call(
        &self,
        _service_context: ServiceContext<ToolServiceContext>,
        _request_context: RequestContext,
    ) -> ToolResult<Self::Output> {
        Ok(SelfKnowledgeResponse {
            about: brand::brand().fill_text(ABOUT_PRODUCT),
        })
    }
}
