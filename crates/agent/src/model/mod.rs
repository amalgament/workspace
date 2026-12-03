//! Models are strings
//! AgentModel exists to help the backend use AI
//! Model routing takes a string and returns the appropriate client
mod predefined_model;
mod reasoning_effort;
mod speed;
pub(crate) mod types;
pub use predefined_model::*;
pub use reasoning_effort::*;
pub use speed::*;
pub(crate) mod anthropic;
pub mod anthropic_prompt_layout;
pub mod gateway;
mod gemini;
pub mod generation_analytics;
pub mod metering;
pub mod metering_http;
pub mod metering_proxy;
mod openai;
pub(crate) mod prompt_count;
pub mod router;
pub(crate) mod usage_amount;
