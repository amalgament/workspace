use super::*;
use crate::model::metering::{ProviderSupport, WireProtocol};
use ai_usage::financial::ProviderModel;
use bytes::Bytes;
use futures::StreamExt;
use rig_core::completion::{CompletionModel, CompletionRequest, Message, ToolDefinition};
use rig_core::http_client::{self, LazyBody, MultipartForm, Request, Response, StreamingResponse};
use serde_json::{Value, json};
use std::sync::Mutex;

/// Records the final serialized HTTP body, after Rig's provider conversion.
#[derive(Clone, Default)]
struct CaptureTransport(Arc<Mutex<Vec<Value>>>);

impl CaptureTransport {
    fn capture<T: Into<Bytes>>(&self, request: Request<T>) {
        let body = serde_json::from_slice(&request.into_body().into()).unwrap();
        self.0.lock().unwrap().push(body);
    }
}

impl HttpClientExt for CaptureTransport {
    fn send<T, U>(
        &self,
        request: Request<T>,
    ) -> impl Future<Output = http_client::Result<Response<LazyBody<U>>>> + Send + 'static
    where
        T: Into<Bytes> + Send,
        U: From<Bytes> + Send + 'static,
    {
        self.capture(request);
        std::future::ready(Err(http_client::Error::StreamEnded))
    }

    fn send_multipart<U>(
        &self,
        _: Request<MultipartForm>,
    ) -> impl Future<Output = http_client::Result<Response<LazyBody<U>>>> + Send + 'static
    where
        U: From<Bytes> + Send + 'static,
    {
        std::future::ready(Err(http_client::Error::StreamEnded))
    }

    async fn send_streaming<T>(&self, request: Request<T>) -> http_client::Result<StreamingResponse>
    where
        T: Into<Bytes> + Send,
    {
        self.capture(request);
        Err(http_client::Error::StreamEnded)
    }
}

async fn captured_wire_body(streaming: bool) -> Value {
    let transport = CaptureTransport::default();
    let client = anthropic::Client::builder()
        .api_key("test-anthropic-key")
        .http_client(transport.clone())
        .build()
        .unwrap();
    let model = AnthropicModel::new(
        Model::try_from("anthropic/claude-opus-4-8").unwrap(),
        Arc::new(client),
    );
    let request = CompletionRequest {
        model: None,
        preamble: Some("You are Macro.".into()),
        chat_history: rig_core::OneOrMany::many(vec![
            Message::user("Find my notes"),
            Message::assistant("Searching."),
            Message::user("Only from this week"),
        ])
        .unwrap(),
        documents: vec![],
        tools: vec![
            ToolDefinition {
                name: "Search".into(),
                description: "Search documents".into(),
                parameters: json!({"type": "object", "properties": {"query": {"type": "string"}}}),
            },
            ToolDefinition {
                name: "Read".into(),
                description: "Read a document".into(),
                parameters: json!({"type": "object", "properties": {"id": {"type": "string"}}}),
            },
        ],
        temperature: None,
        max_tokens: Some(512),
        tool_choice: None,
        additional_params: None,
        output_schema: None,
        record_telemetry_content: false,
    };
    if streaming {
        let mut response = model.completion().stream(request).await.unwrap();
        // Rig starts its HTTP request lazily on the first stream poll.
        let _ = response.next().await;
    } else {
        assert!(model.completion().completion(request).await.is_err());
    }
    let captured = transport.0.lock().unwrap();
    assert_eq!(captured.len(), 1, "request must reach the HTTP boundary");
    captured[0].clone()
}

async fn assert_cached_wire_body(streaming: bool) {
    let mut body = captured_wire_body(streaming).await;

    // Tools and system are fixed per agent, so each gets its own breakpoint
    // and is read back by every session that shares them. The top-level
    // marker lets Anthropic move the conversation breakpoint each turn.
    let ephemeral = json!({"type": "ephemeral"});
    assert_eq!(body["tools"][0].get("cache_control"), None);
    assert_eq!(body["tools"][1]["cache_control"], ephemeral);
    assert_eq!(body["system"][0]["text"], "You are Macro.");
    assert_eq!(body["system"][0]["cache_control"], ephemeral);
    assert_eq!(body["cache_control"], ephemeral);
    assert!(
        !body["messages"].to_string().contains("cache_control"),
        "the automatic breakpoint owns the conversation tail"
    );

    let support = ProviderSupport {
        model: ProviderModel::new("anthropic", "claude-opus-4-8").unwrap(),
        protocol: WireProtocol::Anthropic,
        input_token_ceiling: 1_000_000,
        output_token_ceiling: 128_000,
        zero_usage_is_missing: false,
        counted_on_gateway: false,
        long_tier_threshold: None,
    };
    assert!(
        support.constrain(&mut body).is_ok(),
        "metering must admit the cached request"
    );
}

#[tokio::test]
async fn completion_caches_tools_system_and_conversation() {
    assert_cached_wire_body(false).await;
}

#[tokio::test]
async fn stream_caches_tools_system_and_conversation() {
    assert_cached_wire_body(true).await;
}

#[test]
fn only_probed_models_load_tools_by_reference() {
    let client = Arc::new(
        anthropic::Client::builder()
            .api_key("test-anthropic-key")
            .build()
            .unwrap(),
    );
    let loads_by_reference = |id: &str| {
        AnthropicModel::new(Model::try_from(id).unwrap(), client.clone()).loads_tools_by_reference()
    };
    for id in [
        "anthropic/claude-haiku-4-5",
        "anthropic/claude-opus-4-7",
        "anthropic/claude-opus-4-8",
        "anthropic/claude-opus-5",
        "anthropic/claude-opus-5-5",
        "anthropic/claude-sonnet-4-6",
        "anthropic/claude-sonnet-5",
        "anthropic/claude-sonnet-5-5",
    ] {
        assert!(loads_by_reference(id), "{id}");
    }
    for id in [
        "anthropic/claude-fable-5",
        "anthropic/claude-fable-5-1",
        "anthropic/claude-opus-4-6",
        "anthropic/claude-opus-4-8-unreleased",
    ] {
        assert!(!loads_by_reference(id), "{id}");
    }
}

/// A Claude model picked by its Vercel id loads tools as its direct id does.
/// Another vendor's model through Vercel, and a Claude model not on the
/// probed list, do not.
#[test]
fn a_vercel_claude_id_loads_tools_like_its_direct_id() {
    let client = Arc::new(
        anthropic::Client::builder()
            .api_key("test-anthropic-key")
            .build()
            .unwrap(),
    );
    let loads_by_reference = |id: &str| {
        AnthropicModel::new(Model::try_from(id).unwrap(), client.clone()).loads_tools_by_reference()
    };
    for id in [
        "vercel/anthropic/claude-haiku-4.5",
        "vercel/anthropic/claude-haiku-5.5",
        "vercel/anthropic/claude-opus-4.8",
        "vercel/anthropic/claude-opus-5",
        "vercel/anthropic/claude-opus-5.5",
        "vercel/anthropic/claude-sonnet-4.6",
        "vercel/anthropic/claude-sonnet-5.5",
    ] {
        assert!(loads_by_reference(id), "{id}");
    }
    for id in [
        "vercel/openai/gpt-5.5",
        "vercel/google/gemini-3.8-flash",
        "vercel/anthropic/claude-fable-5.1",
        "vercel/anthropic/claude-opus-4.6",
        // Not Vercel's form of the id, and not the Vercel route.
        "vercel/anthropic/claude-haiku-4-5",
        "openrouter/anthropic/claude-haiku-4.5",
    ] {
        assert!(!loads_by_reference(id), "{id}");
    }
}

/// A Vercel Claude id has its direct id's output cap, not the default.
#[test]
fn a_vercel_claude_id_has_its_direct_ids_output_cap() {
    let client = Arc::new(
        anthropic::Client::builder()
            .api_key("test-anthropic-key")
            .build()
            .unwrap(),
    );
    let cap = |id: &str| {
        AnthropicModel::new(Model::try_from(id).unwrap(), client.clone()).max_output_tokens()
    };
    assert_eq!(cap("vercel/anthropic/claude-haiku-4.5"), 64_000);
    assert_eq!(cap("vercel/anthropic/claude-sonnet-4.5"), 64_000);
    assert_eq!(cap("vercel/anthropic/claude-opus-4.1"), 32_000);
    assert_eq!(cap("vercel/anthropic/claude-sonnet-5.5"), 128_000);
    assert_eq!(cap("vercel/anthropic/claude-haiku-5.5"), 128_000);
    assert_eq!(cap("vercel/openai/gpt-5.5"), 16_000);
}

#[test]
fn max_output_tokens_is_each_models_cap() {
    let client = Arc::new(
        anthropic::Client::builder()
            .api_key("test-anthropic-key")
            .build()
            .unwrap(),
    );
    let cap = |id: &str| {
        AnthropicModel::new(Model::try_from(id).unwrap(), client.clone()).max_output_tokens()
    };
    for id in [
        "anthropic/claude-opus-5-5",
        "anthropic/claude-opus-4-8",
        "anthropic/claude-sonnet-5",
        "anthropic/claude-sonnet-4-6",
        "anthropic/claude-haiku-5-5",
        "anthropic/claude-fable-5-1",
    ] {
        assert_eq!(cap(id), 128_000, "{id}");
    }
    for id in [
        "anthropic/claude-haiku-4-5",
        "anthropic/claude-opus-4-5",
        "anthropic/claude-sonnet-4-5",
        "anthropic/claude-sonnet-4-0",
        "anthropic/claude-sonnet-4-20250514",
    ] {
        assert_eq!(cap(id), 64_000, "{id}");
    }
    for id in [
        "anthropic/claude-opus-4-1",
        "anthropic/claude-opus-4-0",
        "anthropic/claude-opus-4-20250514",
    ] {
        assert_eq!(cap(id), 32_000, "{id}");
    }
}

/// Haiku 4.x's fixed 10,000-token thinking budget is fitted under a short
/// `max_tokens`: halved when that is still a valid budget, dropped below
/// that, left alone when it already fits. The fitted bodies pass metering,
/// which refuses a budget at or over the limit unsent.
#[test]
fn a_thinking_budget_is_fitted_under_a_short_max_tokens() {
    let support = ProviderSupport {
        model: ProviderModel::new("vercel", "anthropic/claude-haiku-4.5").unwrap(),
        protocol: WireProtocol::Anthropic,
        input_token_ceiling: 200_000,
        output_token_ceiling: 64_000,
        zero_usage_is_missing: false,
        counted_on_gateway: false,
        long_tier_threshold: None,
    };
    let budgeted = || json!({ "thinking": { "type": "enabled", "budget_tokens": 10_000 } });
    let body = |max_tokens: u64, params: &Value| {
        let mut body = json!({ "max_tokens": max_tokens, "messages": [] });
        for (key, value) in params.as_object().unwrap() {
            body[key] = value.clone();
        }
        body
    };

    // The 5.2 opening line: 64 tokens could not hold the budget.
    assert!(support.constrain(&mut body(64, &budgeted())).is_err());

    let mut opener = budgeted();
    fit_thinking_budget(&mut opener, Some(64));
    assert!(opener.get("thinking").is_none());
    assert!(support.constrain(&mut body(64, &opener)).is_ok());

    let mut answer = budgeted();
    fit_thinking_budget(&mut answer, Some(4_096));
    assert_eq!(answer["thinking"]["budget_tokens"], 2_048);
    assert!(support.constrain(&mut body(4_096, &answer)).is_ok());

    let mut turn = budgeted();
    fit_thinking_budget(&mut turn, Some(64_000));
    assert_eq!(turn, budgeted());

    let mut adaptive = json!({ "thinking": { "type": "adaptive" } });
    fit_thinking_budget(&mut adaptive, Some(64));
    assert_eq!(adaptive["thinking"]["type"], "adaptive");
}
