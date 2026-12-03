//! Model availability for chat, gated by the user's plan.
//!
//! Free (non-professional) users may use only [`FREE_MODEL`]; professional
//! users may use every model in [`CHAT_MODELS`].

/// The chat models offered to users, best-first.
///
/// The current Anthropic generation is Sonnet 5.5 and Opus 5.5. Haiku 4.5
/// stays as the fast model; older Sonnet, Opus, and Fable ids are absent.
pub const CHAT_MODELS: &[&str] = &[
    "anthropic/claude-sonnet-5-5",
    "anthropic/claude-opus-5-5",
    "anthropic/claude-haiku-4-5",
    "openai/gpt-6-astra",
    "openai/gpt-6.1-sol",
    "openai/gpt-5.6",
    "openai/gpt-5.6-mini",
    "openai/gpt-5.5",
    "openai/gpt-5-mini",
];

/// The default model for professional (paid) users: Haiku, the standard
/// model the platform's rate card prices at a flat 5 credits a message
/// (owner decision 2026-11-11). Every other model in [`CHAT_MODELS`] stays
/// selectable and is priced by its cost.
pub const PAID_DEFAULT_MODEL: &str = "anthropic/claude-haiku-4-5";

/// The only model available to free (non-professional) users.
///
/// Google models are never offered: Google's unpaid Gemini tier may train
/// on what it is sent, and Amalgament tells customers its AI providers do
/// not train on their data.
pub const FREE_MODEL: &str = "anthropic/claude-haiku-4-5";

/// OpenAPI schema publishing [`FREE_MODEL`] as a string enum, so the web
/// client generates its free-tier model list from this crate instead of
/// copying the id.
pub struct FreeTierModel;

impl utoipa::ToSchema for FreeTierModel {
    fn name() -> std::borrow::Cow<'static, str> {
        std::borrow::Cow::Borrowed("FreeTierModel")
    }
}

impl utoipa::PartialSchema for FreeTierModel {
    fn schema() -> utoipa::openapi::RefOr<utoipa::openapi::schema::Schema> {
        utoipa::openapi::schema::ObjectBuilder::new()
            .schema_type(utoipa::openapi::schema::Type::String)
            .enum_values(Some([FREE_MODEL]))
            .description(Some(
                "A `provider/model` id every user may request without professional features.",
            ))
            .into()
    }
}
