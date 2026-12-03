use super::*;
use crate::domain::models::CHAT_MODELS;

const SONNET_5_5: &str = "anthropic/claude-sonnet-5-5";
const OPUS_5_5: &str = "anthropic/claude-opus-5-5";
const GEMINI_FLASH: &str = "google/gemini-3.8-flash";
const HAIKU_4_5: &str = "anthropic/claude-haiku-4-5";
const SONNET_5: &str = "anthropic/claude-sonnet-5";
const OPUS_5: &str = "anthropic/claude-opus-5";
const FABLE_5_1: &str = "anthropic/claude-fable-5-1";
const GPT_5_5: &str = "openai/gpt-5.5";
const GPT_5_MINI: &str = "openai/gpt-5-mini";

#[test]
fn free_user_only_has_the_free_model() {
    let svc = ModelAccessServiceImpl;
    assert_eq!(svc.best_model(false), FREE_MODEL);
    assert!(svc.has_access(false, FREE_MODEL));
    assert_eq!(FREE_MODEL, HAIKU_4_5);
    assert!(svc.has_access(false, HAIKU_4_5));
    assert!(!svc.has_access(false, GEMINI_FLASH));
    assert!(!svc.has_access(false, GPT_5_MINI));
    assert!(!svc.has_access(false, "unknown/model"));
    assert!(!svc.has_access(false, OPUS_5_5));
    assert!(!svc.has_access(false, SONNET_5_5));
    assert!(!svc.has_access(false, GPT_5_5));
}

#[test]
fn professional_user_has_everything() {
    let svc = ModelAccessServiceImpl;
    assert_eq!(svc.best_model(true), HAIKU_4_5);
    assert!(svc.has_access(true, SONNET_5_5));
    assert!(svc.has_access(true, OPUS_5_5));
    assert!(svc.has_access(true, HAIKU_4_5));
    assert!(svc.has_access(true, GPT_5_5));
    assert!(svc.has_access(true, GPT_5_MINI));
}

#[test]
fn only_the_current_anthropic_generation_is_offered() {
    let anthropic: Vec<&str> = CHAT_MODELS
        .iter()
        .copied()
        .filter(|model| model.starts_with("anthropic/"))
        .collect();
    assert_eq!(anthropic, [SONNET_5_5, OPUS_5_5, HAIKU_4_5]);
    for retired in [SONNET_5, OPUS_5, FABLE_5_1] {
        assert!(!CHAT_MODELS.contains(&retired), "{retired} is retired");
    }
    assert!(CHAT_MODELS.contains(&PAID_DEFAULT_MODEL));
    assert!(CHAT_MODELS.contains(&FREE_MODEL));
}

/// Google's unpaid Gemini tier may train on what it is sent, so no chat model
/// may be a Google one.
#[test]
fn no_chat_model_is_a_google_model() {
    assert!(!FREE_MODEL.starts_with("google/"), "{FREE_MODEL}");
    assert!(!PAID_DEFAULT_MODEL.starts_with("google/"));
    for model in CHAT_MODELS {
        assert!(!model.starts_with("google/"), "{model}");
        assert!(!model.contains("gemini"), "{model}");
    }
}

/// With the gateway route off (as in tests) no `vercel/` id is allowed, even
/// for a professional user: it would route nowhere.
#[test]
fn gateway_ids_need_the_gateway_to_offer_them() {
    let svc = ModelAccessServiceImpl;
    for model in [
        "vercel/anthropic/claude-haiku-4.5",
        "vercel/openai/gpt-5.4",
        "vercel/google/gemini-3.5-flash",
    ] {
        assert!(!svc.has_access(true, model), "{model}");
        assert!(!svc.has_access(false, model), "{model}");
    }
    assert!(svc.has_access(true, SONNET_5_5));
}

/// A saved gateway model taken off the allowlist (here: none is offered, as
/// with the route off) runs on the user's default model instead of failing
/// the turn; a model the plan does not allow is still refused, and an
/// allowed one runs as asked.
#[test]
fn a_gateway_model_no_longer_offered_falls_back_to_the_default() {
    let svc = ModelAccessServiceImpl;
    for professional in [true, false] {
        for model in ["vercel/openai/gpt-5.4", "vercel/openai/o3"] {
            assert_eq!(
                svc.model_for(professional, model),
                Some(svc.best_model(professional)),
                "{model}"
            );
        }
    }
    assert_eq!(svc.model_for(false, SONNET_5_5), None);
    assert_eq!(svc.model_for(false, "unknown/model"), None);
    assert_eq!(svc.model_for(true, SONNET_5_5), Some(SONNET_5_5));
    assert_eq!(svc.model_for(false, FREE_MODEL), Some(FREE_MODEL));
}
