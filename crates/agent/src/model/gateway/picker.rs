//! The models a gateway route offers a model picker.
//!
//! The composition root that reads the gateway allowlist publishes it here
//! ([`set_gateway_models`]); pickers read it ([`gateway_models`]). The list
//! is empty unless Claude is routed through Vercel, so with the switch off a
//! picker is exactly as before. A listed model still runs only on a route the
//! installed [`super::GatewayRoutes`] allow, checked before sending.

use std::sync::{Arc, LazyLock, RwLock};

use super::{Gateway, VERCEL_METERED_PREFIX};
use crate::model::router::ModelRouter;

/// One model a picker may offer through the gateway.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GatewayModel {
    /// The id the picker sends and usage records (`vercel/openai/gpt-5.4`).
    pub id: String,
    /// The model's name (`GPT-5.4`).
    pub name: String,
    /// The vendor heading it is listed under (`OpenAI`).
    pub vendor: String,
}

/// The published models, in picker order.
#[derive(Debug, Default)]
pub struct GatewayModels {
    ids: &'static [&'static str],
    models: Vec<GatewayModel>,
    generation: u64,
}

impl GatewayModels {
    /// A list of `models` in picker order, keeping only
    /// `vercel/<vendor>/<model>` ids. Its ids live for the life of the
    /// process (pickers hold them as `&'static str`).
    #[must_use]
    pub fn new(models: Vec<GatewayModel>) -> Self {
        let models: Vec<GatewayModel> = models.into_iter().filter(offerable).collect();
        let ids: Vec<&'static str> = models
            .iter()
            .map(|model| &*Box::leak(model.id.clone().into_boxed_str()))
            .collect();
        Self {
            ids: Box::leak(ids.into_boxed_slice()),
            models,
            generation: 0,
        }
    }

    /// The ids, in picker order.
    #[must_use]
    pub fn ids(&self) -> &'static [&'static str] {
        self.ids
    }

    /// The models, in picker order.
    #[must_use]
    pub fn models(&self) -> &[GatewayModel] {
        &self.models
    }

    /// The model with `id`, if offered.
    #[must_use]
    pub fn get(&self, id: &str) -> Option<&GatewayModel> {
        self.models.iter().find(|model| model.id == id)
    }

    /// Changes each time a different list is published, so a reader can
    /// cache what it derives from one.
    #[must_use]
    pub fn generation(&self) -> u64 {
        self.generation
    }
}

/// Whether `model` has a `vercel/<vendor>/<model>` id.
fn offerable(model: &GatewayModel) -> bool {
    model
        .id
        .strip_prefix(VERCEL_METERED_PREFIX)
        .is_some_and(|rest| rest.contains('/'))
}

static PUBLISHED: LazyLock<RwLock<Arc<GatewayModels>>> = LazyLock::new(RwLock::default);
static OFF: LazyLock<Arc<GatewayModels>> = LazyLock::new(Arc::default);

/// Publish the gateway allowlist for pickers, in picker order. Ids outside
/// `vercel/<vendor>/<model>` are dropped. Returns whether the list changed.
///
/// Each changed list keeps its ids for the life of the process (pickers hold
/// them as `&'static str`); the allowlist is small and changes rarely.
pub fn set_gateway_models(models: Vec<GatewayModel>) -> bool {
    let Ok(mut published) = PUBLISHED.write() else {
        return false;
    };
    let models: Vec<GatewayModel> = models.into_iter().filter(offerable).collect();
    if published.models == models {
        return false;
    }
    let mut next = GatewayModels::new(models);
    next.generation = published.generation + 1;
    *published = Arc::new(next);
    true
}

/// The models a picker offers through the gateway: the published list while
/// Claude is routed through Vercel, else none.
#[must_use]
pub fn gateway_models() -> Arc<GatewayModels> {
    let vercel = ModelRouter::shared()
        .is_ok_and(|router| router.anthropic_gateway() == Some(Gateway::VercelAnthropic));
    if !vercel {
        return Arc::clone(&OFF);
    }
    published_models()
}

/// Whether a request may name `model`: any id outside `vercel/`, and a
/// `vercel/` id only while the gateway offers it ([`gateway_models`]). A
/// `vercel/` id otherwise would route nowhere (switch off) or to a model off
/// the allowlist, so it is refused where the request arrives.
#[must_use]
pub fn model_offered(model: &str) -> bool {
    !model.starts_with(VERCEL_METERED_PREFIX) || gateway_models().get(model).is_some()
}

/// The published list, whatever the switch.
pub(crate) fn published_models() -> Arc<GatewayModels> {
    PUBLISHED
        .read()
        .map(|published| Arc::clone(&published))
        .unwrap_or_else(|_| Arc::clone(&OFF))
}
