//! ACP session configuration advertised by the in-memory agent.

use agent::{GatewayModels, ModelSpeed, ReasoningEffort};
use agent_client_protocol::schema::v1::{
    SessionConfigGroupId, SessionConfigId, SessionConfigKind, SessionConfigOption,
    SessionConfigOptionCategory, SessionConfigSelect, SessionConfigSelectGroup,
    SessionConfigSelectOption, SessionConfigSelectOptions, SessionConfigValueId,
};
use agent_runtime_protocol::domain::action::MODEL_CONFIG_ID;

/// Build session configuration from the actual turn engine catalog and state.
#[must_use]
pub fn session_config_options(
    current_model: &str,
    models: &[&str],
    current_effort: ReasoningEffort,
    current_speed: ModelSpeed,
) -> Vec<SessionConfigOption> {
    session_config_options_with(
        current_model,
        models,
        current_effort,
        current_speed,
        &agent::gateway_models(),
    )
}

fn select_option(model: &str, name: String) -> SessionConfigSelectOption {
    SessionConfigSelectOption::new(SessionConfigValueId::new(model.to_owned()), name)
        .meta(super::models::supports_images(model).map(|supported| {
            serde_json::Map::from_iter([(
                "macro.supportsImages".to_owned(),
                serde_json::Value::Bool(supported),
            )])
        }))
        .description(
            (super::models::supports_images(model) == Some(false))
                .then(|| "Text only — image attachments are not supported".to_owned()),
        )
}

/// The model select. While the gateway offers models (Claude routed through
/// Vercel), it lists Auto and then the gateway's allowlisted models the
/// session may run, under their vendor headings in the allowlist's order
/// (Anthropic first); `models` outside the gateway stay runnable but are not
/// listed. Otherwise it is the flat list of `models`, exactly as before.
fn model_select(
    current_model: &str,
    models: &[&str],
    gateway: &GatewayModels,
) -> SessionConfigOption {
    let current = SessionConfigValueId::new(current_model.to_owned());
    if gateway.ids().is_empty() {
        let options: Vec<_> = models
            .iter()
            .map(|model| select_option(model, super::models::display_name(model)))
            .collect();
        return SessionConfigOption::select(MODEL_CONFIG_ID, "Model", current, options)
            .category(SessionConfigOptionCategory::Model);
    }
    let mut groups: Vec<SessionConfigSelectGroup> = Vec::new();
    if models.contains(&super::models::AUTO_MODEL) {
        groups.push(SessionConfigSelectGroup::new(
            SessionConfigGroupId::new(super::models::AUTO_MODEL),
            super::models::display_name(super::models::AUTO_MODEL),
            vec![select_option(
                super::models::AUTO_MODEL,
                super::models::display_name(super::models::AUTO_MODEL),
            )],
        ));
    }
    for model in gateway.models() {
        if !models.contains(&model.id.as_str()) {
            continue;
        }
        let option = select_option(&model.id, model.name.clone());
        match groups.last_mut() {
            Some(group) if group.name == model.vendor => group.options.push(option),
            _ => groups.push(SessionConfigSelectGroup::new(
                SessionConfigGroupId::new(model.vendor.to_lowercase()),
                model.vendor.clone(),
                vec![option],
            )),
        }
    }
    SessionConfigOption::new(
        SessionConfigId::new(MODEL_CONFIG_ID),
        "Model",
        SessionConfigKind::Select(SessionConfigSelect::new(
            current,
            SessionConfigSelectOptions::Grouped(groups),
        )),
    )
    .category(SessionConfigOptionCategory::Model)
}

/// [`session_config_options`] against an explicit gateway list.
pub(crate) fn session_config_options_with(
    current_model: &str,
    models: &[&str],
    current_effort: ReasoningEffort,
    current_speed: ModelSpeed,
    gateway: &GatewayModels,
) -> Vec<SessionConfigOption> {
    let mut config = vec![model_select(current_model, models, gateway)];
    if !ReasoningEffort::supported(current_model).is_empty() {
        config.push(reasoning_effort_config_option(
            current_model,
            current_effort,
        ));
    }
    if let Some(speed) = speed_config_option(current_model, current_speed) {
        config.push(speed);
    }
    config
}

/// ACP option for the processing tier, offered only when the native model has
/// a tier beyond standard. The option id stays `speed` for existing clients.
pub fn speed_config_option(model: &str, current: ModelSpeed) -> Option<SessionConfigOption> {
    static PREPAID_REQUIRED: std::sync::LazyLock<bool> =
        std::sync::LazyLock::new(ai_usage::config::requires_prepaid_financial_scope);
    speed_config_option_for(model, current, *PREPAID_REQUIRED)
}

/// [`speed_config_option`] for a deployment where AI is prepaid or not.
///
/// Amalgament: a prepaid deployment does not offer the priority tier. Its
/// calls go out under gateway model ids whose priority price has no row, so
/// choosing it could only end in a refusal.
fn speed_config_option_for(
    model: &str,
    current: ModelSpeed,
    prepaid_required: bool,
) -> Option<SessionConfigOption> {
    let offered: Vec<ModelSpeed> = ModelSpeed::offered(model)
        .into_iter()
        .filter(|speed| !(prepaid_required && *speed == ModelSpeed::Priority))
        .collect();
    if offered.len() < 2 {
        return None;
    }
    Some(SessionConfigOption::select(
        SPEED_CONFIG_ID,
        "Priority tier",
        SessionConfigValueId::new(current.as_str()),
        offered
            .into_iter()
            .map(|speed| SessionConfigSelectOption::new(speed.as_str(), speed_label(speed)))
            .collect::<Vec<_>>(),
    ))
}

/// ACP id for the processing tier selector.
pub const SPEED_CONFIG_ID: &str = "speed";

/// The tier's name and its usage multiplier against standard pricing.
fn speed_label(speed: ModelSpeed) -> &'static str {
    match speed {
        ModelSpeed::Standard => "Standard",
        ModelSpeed::Priority => "Priority · 2× usage",
        ModelSpeed::Fast => "Fast · 2× usage",
        ModelSpeed::Ultrafast => "Ultrafast · 6× usage",
    }
}

/// ACP id for Macro's portable reasoning-effort selector.
pub const REASONING_EFFORT_CONFIG_ID: &str = "reasoning_effort";

/// Build the effort option at its current value.
#[must_use]
pub fn reasoning_effort_config_option(
    model: &str,
    current: ReasoningEffort,
) -> SessionConfigOption {
    SessionConfigOption::select(
        REASONING_EFFORT_CONFIG_ID,
        "Reasoning effort",
        SessionConfigValueId::new(current.to_string()),
        ReasoningEffort::supported(model)
            .iter()
            .map(|effort| {
                SessionConfigSelectOption::new(
                    SessionConfigValueId::new(effort.to_string()),
                    effort.display_name(),
                )
            })
            .collect::<Vec<_>>(),
    )
    .category(SessionConfigOptionCategory::ThoughtLevel)
}

/// Model discovery uses the same default session configuration as session/new.
#[must_use]
pub fn model_config_options(current: &str, models: &[&str]) -> Vec<SessionConfigOption> {
    session_config_options(
        current,
        models,
        ReasoningEffort::default(),
        ModelSpeed::Standard,
    )
}

#[cfg(test)]
mod test;
