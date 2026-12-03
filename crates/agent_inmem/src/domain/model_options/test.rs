use super::model_config_options;
use agent_fold::domain::model_selection::model_selection;

#[test]
fn routed_options_use_house_names() {
    let options = model_config_options(
        "fireworks/kimi-k3",
        &["fireworks/kimi-k3", "anthropic/claude-sonnet-5-5"],
    );
    let selection = model_selection(&options).expect("a model select");
    assert_eq!(selection.current, "fireworks/kimi-k3");
    assert_eq!(
        selection
            .options
            .iter()
            .map(|model| (model.id.as_str(), model.name.as_str()))
            .collect::<Vec<_>>(),
        vec![
            ("fireworks/kimi-k3", "Kimi K3"),
            ("anthropic/claude-sonnet-5-5", "anthropic/claude-sonnet-5-5"),
        ]
    );
}

#[test]
fn model_image_capability_survives_acp_projection() {
    let options = model_config_options(
        "fireworks/glm-5p3",
        &[
            "fireworks/glm-5p3",
            "fireworks/kimi-k3",
            "cerebras/gpt-oss-120b",
            "custom/model",
        ],
    );
    let models = model_selection(&options).unwrap().options;
    assert_eq!(
        models
            .iter()
            .map(|model| model.supports_images)
            .collect::<Vec<_>>(),
        vec![Some(false), Some(true), Some(false), None]
    );
    assert!(
        models[0]
            .description
            .as_deref()
            .unwrap()
            .contains("Text only")
    );
}

#[test]
fn speed_is_advertised_only_for_supported_models_with_current_value() {
    use agent::{ModelSpeed, ReasoningEffort};
    use agent_client_protocol::schema::v1::{SessionConfigKind, SessionConfigSelectOptions};
    for (model, speed) in [
        ("openai/gpt-6-astra", ModelSpeed::Ultrafast),
        ("openai/gpt-6.1-sol", ModelSpeed::Ultrafast),
    ] {
        let options =
            super::session_config_options(model, &[model], ReasoningEffort::Default, speed);
        let option = options
            .iter()
            .find(|option| option.id.to_string() == "speed")
            .unwrap();
        let SessionConfigKind::Select(select) = &option.kind else {
            panic!("speed must be selectable")
        };
        assert_eq!(select.current_value.to_string(), speed.as_str());
        let SessionConfigSelectOptions::Ungrouped(choices) = &select.options else {
            panic!("speed choices are flat")
        };
        assert_eq!(
            choices
                .iter()
                .map(|choice| choice.value.to_string())
                .collect::<Vec<_>>(),
            ["standard", "priority", "ultrafast"]
        );
    }
    assert!(super::speed_config_option("anthropic/claude-opus-5-5", ModelSpeed::Fast).is_none());
    assert!(
        super::speed_config_option("anthropic/claude-sonnet-5-5", ModelSpeed::Standard).is_none()
    );
}

fn gateway() -> agent::GatewayModels {
    let model = |id: &str, name: &str, vendor: &str| agent::GatewayModel {
        id: id.to_owned(),
        name: name.to_owned(),
        vendor: vendor.to_owned(),
    };
    agent::GatewayModels::new(vec![
        model(
            "vercel/anthropic/claude-haiku-4.5",
            "Claude Haiku 4.5",
            "Anthropic",
        ),
        model(
            "vercel/anthropic/claude-opus-5.5",
            "Claude Opus 5.5",
            "Anthropic",
        ),
        model(
            "vercel/google/gemini-3.5-flash",
            "Gemini 3.5 Flash",
            "Google",
        ),
        model("vercel/openai/gpt-5.4", "GPT-5.4", "OpenAI"),
        model("vercel/openai/gpt-5.4-mini", "GPT-5.4 mini", "OpenAI"),
    ])
}

/// While the gateway offers models, the picker lists Auto and then the
/// gateway's allowlisted models under vendor headings, Anthropic first, by
/// their catalog names; the direct ids stay runnable but are not listed.
#[test]
fn gateway_models_are_listed_by_vendor() {
    let gateway = gateway();
    let mut models = vec![
        super::super::models::AUTO_MODEL,
        "anthropic/claude-haiku-4-5",
        "fireworks/kimi-k3",
    ];
    models.extend(gateway.ids().iter().filter(|id| !id.ends_with("mini")));
    let options = super::session_config_options_with(
        "vercel/openai/gpt-5.4",
        &models,
        agent::ReasoningEffort::default(),
        agent::ModelSpeed::Standard,
        &gateway,
    );
    let selection = model_selection(&options).expect("a model select");
    assert_eq!(selection.current, "vercel/openai/gpt-5.4");
    assert_eq!(
        selection
            .options
            .iter()
            .map(|model| (
                model.id.as_str(),
                model.name.as_str(),
                model.group.as_deref()
            ))
            .collect::<Vec<_>>(),
        vec![
            ("auto", "Auto", Some("Auto")),
            (
                "vercel/anthropic/claude-haiku-4.5",
                "Claude Haiku 4.5",
                Some("Anthropic")
            ),
            (
                "vercel/anthropic/claude-opus-5.5",
                "Claude Opus 5.5",
                Some("Anthropic")
            ),
            (
                "vercel/google/gemini-3.5-flash",
                "Gemini 3.5 Flash",
                Some("Google")
            ),
            ("vercel/openai/gpt-5.4", "GPT-5.4", Some("OpenAI")),
        ]
    );
    // No price, fee or margin is in what the picker shows.
    for model in &selection.options {
        let shown = format!("{} {:?}", model.name, model.description);
        for word in ["$", "credit", "price", "fee", "margin", "Mtok"] {
            assert!(!shown.contains(word), "{shown}");
        }
    }
    // Gateway models carry no effort or speed controls.
    assert_eq!(options.len(), 1);
}

/// With no gateway models (the switch off) the picker is the flat list it
/// always was.
#[test]
fn without_gateway_models_the_picker_is_unchanged() {
    let empty = agent::GatewayModels::new(Vec::new());
    let models = ["anthropic/claude-haiku-4-5", "fireworks/kimi-k3"];
    let with_empty = super::session_config_options_with(
        "anthropic/claude-haiku-4-5",
        &models,
        agent::ReasoningEffort::default(),
        agent::ModelSpeed::Standard,
        &empty,
    );
    assert_eq!(
        with_empty,
        model_config_options("anthropic/claude-haiku-4-5", &models)
    );
    let selection = model_selection(&with_empty).unwrap();
    assert!(selection.options.iter().all(|model| model.group.is_none()));
}

/// A prepaid deployment has no price for the priority tier, so it is not
/// offered there; every other tier is, and elsewhere the list is upstream's.
#[test]
fn a_prepaid_deployment_does_not_offer_the_priority_tier() {
    use agent::ModelSpeed;
    use agent_client_protocol::schema::v1::{SessionConfigKind, SessionConfigSelectOptions};
    let choices = |prepaid| {
        let option =
            super::speed_config_option_for("openai/gpt-6-astra", ModelSpeed::Standard, prepaid)
                .expect("the model has tiers beyond standard");
        let SessionConfigKind::Select(select) = option.kind else {
            panic!("speed must be selectable")
        };
        let SessionConfigSelectOptions::Ungrouped(choices) = select.options else {
            panic!("speed choices are flat")
        };
        choices
            .iter()
            .map(|choice| choice.value.to_string())
            .collect::<Vec<_>>()
    };

    assert_eq!(choices(true), ["standard", "ultrafast"]);
    assert_eq!(choices(false), ["standard", "priority", "ultrafast"]);
}
