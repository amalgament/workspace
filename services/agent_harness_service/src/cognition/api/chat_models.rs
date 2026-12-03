//! `GET /chat/models`: the gateway models chat may offer.
//!
//! While Claude is routed through Vercel AI Gateway this is the reviewed
//! allowlist (allowed `ai_gateway_catalog` rows, Anthropic first, by vendor),
//! and the web chat picker lists it instead of its own models. With the
//! switch off it is empty and the picker keeps its own list. No price is
//! served: what a model costs is the platform's business, not the picker's.

use axum::Json;
use serde::Serialize;
use utoipa::ToSchema;

use crate::cognition::api::context::DcsChatModelAccess;

#[cfg(test)]
mod test;

/// The models chat may offer through the gateway, in picker order.
#[derive(Debug, Serialize, ToSchema, PartialEq, Eq)]
pub struct ChatModelsResponse {
    /// Empty while the gateway route is off.
    pub models: Vec<ChatModelEntry>,
}

/// One model chat may offer through the gateway.
#[derive(Debug, Serialize, ToSchema, PartialEq, Eq)]
pub struct ChatModelEntry {
    /// The id to send as the chat message's model (`vercel/openai/gpt-5.4`).
    pub id: String,
    /// The model's name (`GPT-5.4`).
    pub name: String,
    /// The vendor heading to list it under (`OpenAI`).
    pub vendor: String,
}

/// The gateway models chat may offer, in picker order.
#[utoipa::path(
    get,
    path = "/chat/models",
    responses(
        (status = 200, description = "Gateway models chat may offer; empty while the gateway route is off", body = ChatModelsResponse),
        (status = 401, description = "Unauthorized"),
    )
)]
pub async fn chat_models(_access: DcsChatModelAccess) -> Json<ChatModelsResponse> {
    Json(response(&agent::gateway_models()))
}

fn response(models: &agent::GatewayModels) -> ChatModelsResponse {
    ChatModelsResponse {
        models: models
            .models()
            .iter()
            .map(|model| ChatModelEntry {
                id: model.id.clone(),
                name: model.name.clone(),
                vendor: model.vendor.clone(),
            })
            .collect(),
    }
}
