#![deny(missing_docs)]

//! Agent crate — agentic loop

mod accumulator;
mod agent_loop;
mod completion;
mod convert;
mod error;
mod funded_run;
mod hook;
mod model;
pub mod prompt_budget;
mod stream;
/// Structured output via prompted JSON generation.
pub mod structured_output;
mod system_prompt;
mod telemetry;
mod tool_adapter;
mod tool_media;
mod tool_result_limit;
mod turn_analytics;
mod turn_failure;

#[cfg(test)]
mod test;
pub mod types;

pub use accumulator::StreamAccumulator;
pub use agent_loop::{AgentLoop, Session};
pub use completion::{
    complete, complete_about_image, complete_capped, complete_with_history,
    complete_with_history_and_params,
};
pub use convert::{merge_consecutive_parts, to_rig_messages, to_rig_messages_limited};
pub use error::AgentError;
pub use funded_run::{CloseFuture, ClosedFuture, FundedRuns, run_funded, run_funded_job};
pub use hook::{FinishedUserTool, PendingUserTool, UserToolFinisher};
pub use model::gateway::{
    GatewayModel, GatewayModels, GatewayRoute, GatewayRoutes, RouteFuture, gateway_models,
    model_offered, set_gateway_models, set_gateway_routes, vercel_route_limits,
};
pub use model::generation_analytics::{
    GenerationObserver, GenerationRecord, install_generation_observer,
};
pub use model::metering::{
    COUNT_ABOVE_TOKENS, MeteringContext, MeteringError, ModelLimits, OUTPUT_HOLD_TOKENS,
    PromptCount, ProviderSupport, WireProtocol,
};
pub use model::metering_proxy::{MeteredModelProxy, MeteredProxyError, MeteredReply, ReplyStream};
pub use model::{ModelSpeed, PredefinedModel, ReasoningEffort};
pub use stream::{
    ChatCompletionStream, McpInfo, StreamPart, ToolCall, ToolCallStart, ToolResponse, Usage,
};
pub use system_prompt::{PromptSection, SystemPrompt};
pub use tool_adapter::{DynToolSetAdapter, ToolsetToolAdapter, normalize_request_schema};
pub use tool_result_limit::{ReadToolResult, ToolResultLimit};
pub use turn_analytics::{
    TurnFailureReason, TurnObserver, TurnOutcome, TurnRecord, install_turn_observer, observe_turn,
};
pub use turn_failure::{TurnFailureHint, is_funding_refusal, turn_failure_hint};

pub use rig_core::completion::CompletionError;
pub use rig_core::message::Message;
