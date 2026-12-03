//! The runner's opencode config, generated from the model catalog.
//!
//! One entry per picker model the metered proxy can serve, keyed by
//! [`config_key`] with the wire id as its `id`, and a provider `whitelist`
//! of exactly those keys. opencode 2.3.2 accepts the whitelist but still
//! lists its whole bundled catalog in its ACP model option (checked
//! locally, 2026-11-22), so the bridge, not the config, is what keeps the
//! session's model list ours and refuses any other model. Each entry's limits are the ones `agent_inmem` holds and
//! compacts against, so opencode's own compaction starts before a prompt
//! could pass the funded ceiling:
//! - `input`: the funded window ([`funded_window`]: the route's window, at
//!   most 200,000 tokens, and under a long price tier its threshold over
//!   1.3), which opencode compacts against;
//! - `context`: the model's own window;
//! - `output`: the model's output limit, at most [`OUTPUT_TOKEN_CEILING`],
//!   which opencode sends as `max_tokens`.
//!
//! The rest is the runner's fixed setup: the session's `macro` and
//! `macro_internal` MCP servers on the egress with Code Mode off (opencode
//! would otherwise wrap every MCP tool in its own `execute`), every opencode
//! tool denied but `macro_*` (both servers' tools) and `question` (the
//! person's question form, our `AskUser`), and the title agent off. The config reaches opencode as `OPENCODE_CONFIG_CONTENT`;
//! `runner/opencode.runner.json` is the same fixed setup for the spike.

use serde_json::{Map, Value, json};

use super::model_ids::{PROVIDER, config_key, opencode_model, wire_id};
use crate::domain::agent::compaction::funded_window;
use crate::domain::models::resolve;

#[cfg(test)]
mod test;

/// The most output a funded attempt may ask for:
/// `ai_billing::outbound::prepaid_run::OUTPUT_TOKEN_CEILING`, which clamps
/// every funded request (pinned equal in this module's tests).
pub const OUTPUT_TOKEN_CEILING: u64 = 32_000;

/// The output limit of a model the catalog has no limits for.
const UNKNOWN_OUTPUT: u64 = 8_192;

/// The opencode tools the runner allows, after denying every tool: the
/// workspace servers' tools; `question`, which asks the person through an
/// ACP form exactly as `AskUser` does; and the sandbox's own shell and file
/// tools, as a person's Claude Code has, for computing on data the workspace
/// tools fetched. The file tools stay in the runner's working folder
/// (`external_directory` is denied). No `webfetch`: the runner's network
/// reaches only the egress (agent37's address allow list), so it would fail;
/// the workspace's own web tools are one `SearchTools` away.
pub const ALLOWED_TOOLS: [&str; 9] = [
    "macro_*", "question", "bash", "read", "write", "edit", "glob", "grep", "list",
];

/// The runner's rules (`runner/RUNNER.md`), which the bridge leads every
/// prompt with (`OpencodeBridge`). The config names no instructions file:
/// a runner image built before direct tools carries code mode's RUNNER.md,
/// and reading both would contradict.
pub const RUNNER_RULES: &str = include_str!("../../../../agent_harness/runner/RUNNER.md");

/// One of the session's egress servers as the runner declares it, with
/// opencode's Code Mode wrapper off, with the session token.
fn egress_server(url: &str) -> Value {
    json!({
        "type": "remote",
        "url": url,
        "headers": {"Authorization": "Bearer {env:MACRO_SESSION_TOKEN}"},
        "codemode": false,
        "oauth": false,
    })
}

/// The session's two servers, each asking the egress for the direct
/// catalog ([`agent_egress::domain::sandbox_tools::COMPACT_CATALOG_HEADER`]
/// set to `direct`): on `macro` (`/mcp-macro`) a starter set of the public
/// MCP tools and the meta-tools that search, describe and call the rest
/// (`agent_egress::domain::direct_tools`); on `macro_internal` the session
/// and review tools without code mode, which the chat AI does not use.
fn direct_server(url: &str) -> Value {
    let mut server = egress_server(url);
    server["headers"][agent_egress::domain::sandbox_tools::COMPACT_CATALOG_HEADER] =
        Value::String(agent_egress::domain::sandbox_tools::COMPACT_CATALOG_DIRECT.to_owned());
    server
}

/// One picker model the runner can run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunnerModel {
    /// The id the picker shows and the session row stores.
    pub picker_id: String,
    /// The name the picker shows.
    pub name: String,
    /// What the metered proxy is sent ([`wire_id`]).
    pub wire_id: String,
    /// The funded window: the prompt opencode compacts against.
    pub prompt_window: u64,
    /// The model's own window.
    pub context_window: u64,
    /// The output limit sent as `max_tokens`.
    pub max_output: u64,
}

impl RunnerModel {
    /// The runner entry for picker model `picker_id`, or `None` when the
    /// metered proxy has no route for it. `limits` are its route's
    /// reviewed limits, when the catalog has them.
    #[must_use]
    pub fn new(picker_id: &str, name: &str, limits: Option<agent::ModelLimits>) -> Option<Self> {
        let wire_id = wire_id(picker_id)?;
        let routable = resolve(picker_id);
        let context_window = limits
            .map(|limits| limits.context_window)
            .or_else(|| crate::domain::models::context_window(routable))
            .unwrap_or_else(|| funded_window(routable, None));
        let prompt_window = funded_window(routable, limits).min(context_window);
        let max_output = limits
            .map_or(UNKNOWN_OUTPUT, |limits| limits.max_output)
            .min(OUTPUT_TOKEN_CEILING);
        Some(Self {
            picker_id: picker_id.to_owned(),
            name: name.to_owned(),
            wire_id,
            prompt_window,
            context_window,
            max_output,
        })
    }

    /// The value opencode's `model` option takes for this model.
    #[must_use]
    pub fn opencode_model(&self) -> String {
        opencode_model(&self.wire_id)
    }
}

/// The models one runner offers, in picker order, one per wire id.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RunnerModels {
    models: Vec<RunnerModel>,
}

impl RunnerModels {
    /// `models` in their order; a later model with a wire id already taken
    /// (`anthropic/claude-sonnet-5-5` and `vercel/anthropic/claude-sonnet-5.5`)
    /// is the same runner model and is dropped.
    #[must_use]
    pub fn new(models: impl IntoIterator<Item = RunnerModel>) -> Self {
        let mut kept: Vec<RunnerModel> = Vec::new();
        for model in models {
            if !kept.iter().any(|kept| kept.wire_id == model.wire_id) {
                kept.push(model);
            }
        }
        Self { models: kept }
    }

    /// Every model, in picker order.
    #[must_use]
    pub fn all(&self) -> &[RunnerModel] {
        &self.models
    }

    /// The runner model a routable picker id runs on, by its wire id.
    #[must_use]
    pub fn for_picker(&self, picker_id: &str) -> Option<&RunnerModel> {
        let wire = wire_id(resolve(picker_id))?;
        self.models.iter().find(|model| model.wire_id == wire)
    }

    /// The runner model opencode names `opencode_id`.
    #[must_use]
    pub fn for_opencode(&self, opencode_id: &str) -> Option<&RunnerModel> {
        self.models
            .iter()
            .find(|model| model.opencode_model() == opencode_id)
    }
}

/// The runner's whole opencode config, starting on `default_model` (a
/// picker id; the first model when it is not one of `models`).
#[must_use]
pub fn runner_config(models: &RunnerModels, default_model: &str) -> Value {
    let default = models
        .for_picker(default_model)
        .or_else(|| models.all().first())
        .map(RunnerModel::opencode_model);
    let mut entries = Map::new();
    let mut whitelist = Vec::new();
    for model in models.all() {
        let key = config_key(&model.wire_id);
        whitelist.push(Value::String(key.clone()));
        entries.insert(
            key,
            json!({
                "id": model.wire_id,
                "name": model.name,
                "limit": {
                    "context": model.context_window,
                    "input": model.prompt_window,
                    "output": model.max_output,
                },
            }),
        );
    }
    let mut permissions = vec![json!({"action": "*", "resource": "*", "effect": "deny"})];
    permissions.extend(
        ALLOWED_TOOLS
            .iter()
            .map(|tool| json!({"action": tool, "resource": "*", "effect": "allow"})),
    );
    let mut config = json!({
        "$schema": "https://opencode.ai/config.json",
        "enabled_providers": [PROVIDER],
        "provider": {
            PROVIDER: {
                "options": {"baseURL": "{env:ANTHROPIC_BASE_URL}"},
                "whitelist": whitelist,
                "models": entries,
            },
        },
        "instructions": [],
        "share": "disabled",
        "autoupdate": false,
        "snapshot": false,
        "lsp": false,
        "formatter": false,
        "permission": {"*": "allow", "external_directory": "deny"},
        "mcp": {
            "servers": {
                "macro_internal": direct_server("{env:EGRESS_URL}/mcp/internal"),
                "macro": direct_server("{env:EGRESS_URL}/mcp-macro"),
            },
        },
        "permissions": permissions,
        "agents": {"title": {"disabled": true}},
    });
    if let (Some(default), Some(object)) = (default, config.as_object_mut()) {
        object.insert("model".to_owned(), Value::String(default.clone()));
        object.insert("small_model".to_owned(), Value::String(default));
    }
    config
}
