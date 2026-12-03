//! The chat agent on opencode: what this runtime keeps doing when a session's
//! turns run in an opencode runner instead of in process.
//!
//! The session stays the in-process Macro agent's (`AgentKind::InMemory`):
//! its row, its log, its billing and its approvals are unchanged. Only the
//! loop moves. opencode runs behind the ACP sidecar in a per-conversation
//! runner and reaches the workspace through the egress (`/mcp-macro`, Code
//! Mode) and the models through the metered `/model/v1`. What `agent_inmem`
//! does itself around its loop is done here, on the ACP traffic, by
//! [`bridge::OpencodeBridge`]:
//!
//! - the session's identity, instructions and the owner's memory (with the
//!   team's business memory) ride in each prompt, since opencode's system
//!   prompt is its own (`runner/RUNNER.md`);
//! - the session's model is set over `session/set_config_option` before a
//!   prompt, Auto resolved per turn the way `agent_inmem` resolves it;
//! - the model option the session advertises is ours, never opencode's
//!   bundled catalog;
//! - opencode's own MCP wiring is refused (it declares the `macro` server in
//!   its config, with Code Mode off), and its coding modes and commands are
//!   not offered.
//!
//! [`runner_config`] generates the runner's opencode config from the model
//! catalog: one entry for every picker model the metered proxy can serve,
//! limited to the same funded window `agent_inmem` compacts against.

pub mod bridge;
pub mod model_ids;
pub mod runner_config;
