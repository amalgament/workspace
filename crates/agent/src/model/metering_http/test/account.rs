use super::*;
use tracing_subscriber::layer::SubscriberExt as _;

/// A provider that refuses every request the way Fireworks does for a
/// suspended account.
#[derive(Clone, Debug, Default)]
struct SuspendedProvider;

fn suspended() -> http_client::Error {
    http_client::Error::InvalidStatusCodeWithMessage(
        reqwest::StatusCode::PRECONDITION_FAILED,
        r#"{"error":{"object":"error","type":"invalid_request_error","message":"Account acct-example1 is suspended, possibly due to reaching the monthly spending limit or failure to pay past invoices."}}"#.to_owned(),
    )
}

impl HttpClientExt for SuspendedProvider {
    fn send<T, U>(
        &self,
        _: Request<T>,
    ) -> impl Future<Output = http_client::Result<Response<LazyBody<U>>>> + Send + 'static
    where
        T: Into<Bytes> + Send,
        U: From<Bytes> + Send + 'static,
    {
        std::future::ready(Err(suspended()))
    }

    fn send_multipart<U>(
        &self,
        _: Request<MultipartForm>,
    ) -> impl Future<Output = http_client::Result<Response<LazyBody<U>>>> + Send + 'static
    where
        U: From<Bytes> + Send + 'static,
    {
        std::future::ready(Err(suspended()))
    }

    async fn send_streaming<T>(&self, _: Request<T>) -> http_client::Result<StreamingResponse>
    where
        T: Into<Bytes> + Send,
    {
        Err(suspended())
    }
}

/// Every event's message and fields, as `name=value` pairs.
#[derive(Clone, Default)]
pub(super) struct Events(pub(super) Arc<Mutex<Vec<String>>>);

struct Fields(String);

impl tracing::field::Visit for Fields {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        self.0.push_str(&format!(" {}={value:?}", field.name()));
    }
}

impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for Events {
    fn on_event(&self, event: &tracing::Event<'_>, _: tracing_subscriber::layer::Context<'_, S>) {
        let mut fields = Fields(event.metadata().level().to_string());
        event.record(&mut fields);
        self.0.lock().unwrap().push(fields.0);
    }
}

#[tokio::test]
async fn suspended_macro_account_is_logged_on_every_send() {
    let events = Events::default();
    let _guard =
        tracing::subscriber::set_default(tracing_subscriber::registry().with(events.clone()));
    let client = MeteredHttpClient::new(
        SuspendedProvider,
        "fireworks",
        WireProtocol::ChatCompletions,
    );

    let sent = client.send::<_, Bytes>(request()).await;
    let streamed = client.send_streaming(request()).await;

    assert!(sent.is_err());
    assert!(streamed.is_err());
    assert_eq!(
        *events.0.lock().unwrap(),
        [
            r#"ERROR message=ai provider account unavailable provider="fireworks" http_status=412 reason="suspended""#,
            r#"ERROR message=ai provider account unavailable provider="fireworks" http_status=412 reason="suspended""#,
        ]
    );
}

#[tokio::test]
async fn suspended_agent_key_is_not_logged() {
    let events = Events::default();
    let _guard =
        tracing::subscriber::set_default(tracing_subscriber::registry().with(events.clone()));
    let client = MeteredHttpClient::new(SuspendedProvider, "openai", WireProtocol::Responses)
        .with_agent_api_key();

    let sent = client.send::<_, Bytes>(request()).await;

    assert!(sent.is_err());
    assert!(events.0.lock().unwrap().is_empty());
}

/// The AI gateway with its own balance spent: Vercel answers every call,
/// count and completion alike, with 402 `insufficient_funds`.
#[derive(Clone, Default)]
struct BrokeGateway {
    calls: Arc<AtomicUsize>,
}

fn insufficient_funds() -> http_client::Error {
    http_client::Error::InvalidStatusCodeWithMessage(
        reqwest::StatusCode::PAYMENT_REQUIRED,
        r#"{"error":{"message":"A positive credit balance is required to use this API.","type":"insufficient_funds"}}"#.to_owned(),
    )
}

impl HttpClientExt for BrokeGateway {
    fn send<T, U>(
        &self,
        _: Request<T>,
    ) -> impl Future<Output = http_client::Result<Response<LazyBody<U>>>> + Send + 'static
    where
        T: Into<Bytes> + Send,
        U: From<Bytes> + Send + 'static,
    {
        self.calls.fetch_add(1, Ordering::SeqCst);
        std::future::ready(Err(insufficient_funds()))
    }

    fn send_multipart<U>(
        &self,
        _: Request<MultipartForm>,
    ) -> impl Future<Output = http_client::Result<Response<LazyBody<U>>>> + Send + 'static
    where
        U: From<Bytes> + Send + 'static,
    {
        std::future::ready(Err(insufficient_funds()))
    }

    async fn send_streaming<T>(&self, _: Request<T>) -> http_client::Result<StreamingResponse>
    where
        T: Into<Bytes> + Send,
    {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Err(insufficient_funds())
    }
}

/// A funded Vercel call on a gateway out of its own credit fails as
/// `GatewayUnavailable` (AI briefly unavailable, never too long, never the
/// person's credit), on the count call of a large prompt and on the
/// completion of a small one, and each logs `ai gateway out of credit`.
#[tokio::test]
async fn a_gateway_out_of_credit_is_unavailable_and_logged() {
    let events = Events::default();
    let _guard =
        tracing::subscriber::set_default(tracing_subscriber::registry().with(events.clone()));
    for (bytes, call, calls) in [(10, "completion", 1), (30_000, "count", 1)] {
        let gateway = BrokeGateway::default();
        let client = MeteredHttpClient::new(gateway.clone(), "anthropic", WireProtocol::Anthropic)
            .with_gateway(crate::model::gateway::Gateway::VercelAnthropic)
            .with_gateway_routes(Arc::new(speed_routes()));
        let journal = Arc::new(Journal::default());
        let scope = context(
            journal.clone(),
            WireProtocol::Anthropic,
            "vercel",
            ProviderSupport::ANY_MODEL,
        );
        let request = vercel_request(json!({
            "model": "claude-haiku-4-5",
            "max_tokens": 50,
            "messages": [{"role": "user", "content": "x".repeat(bytes)}],
        }));
        let Err(error) = scope.scope(client.send::<_, Bytes>(request)).await else {
            panic!("a gateway out of credit refuses");
        };
        let error = format!("{error:?}");
        assert!(error.contains("GatewayUnavailable"), "{bytes}: {error}");
        assert_eq!(gateway.calls.load(Ordering::SeqCst), calls, "{bytes}");
        let logged = events.0.lock().unwrap();
        assert!(
            logged.iter().any(|event| event
                == &format!(
                    r#"ERROR message=ai gateway out of credit provider="anthropic" call="{call}""#
                )),
            "{logged:?}"
        );
        drop(logged);
        events.0.lock().unwrap().clear();
        // A count refused for the gateway's balance holds nothing.
        if call == "count" {
            assert!(journal.begins.lock().unwrap().is_empty());
        }
    }
}

/// Vercel's answer when a catalog row pins only providers it no longer
/// serves the model from (Claude Sonnet 4.5 pinned to `anthropic`,
/// 2026-11-25).
fn no_pinned_provider() -> http_client::Error {
    http_client::Error::InvalidStatusCodeWithMessage(
        reqwest::StatusCode::BAD_REQUEST,
        r#"{"error":{"message":"No available providers match the 'only' filter: anthropic. Available providers are: bedrock, vertexAnthropic","type":"invalid_request_error"}}"#.to_owned(),
    )
}

/// A gateway that serves the model from none of the route's providers.
#[derive(Clone, Default)]
struct UnservedGateway;

impl HttpClientExt for UnservedGateway {
    fn send<T, U>(
        &self,
        _: Request<T>,
    ) -> impl Future<Output = http_client::Result<Response<LazyBody<U>>>> + Send + 'static
    where
        T: Into<Bytes> + Send,
        U: From<Bytes> + Send + 'static,
    {
        std::future::ready(Err(no_pinned_provider()))
    }

    fn send_multipart<U>(
        &self,
        _: Request<MultipartForm>,
    ) -> impl Future<Output = http_client::Result<Response<LazyBody<U>>>> + Send + 'static
    where
        U: From<Bytes> + Send + 'static,
    {
        std::future::ready(Err(no_pinned_provider()))
    }

    async fn send_streaming<T>(&self, _: Request<T>) -> http_client::Result<StreamingResponse>
    where
        T: Into<Bytes> + Send,
    {
        Err(no_pinned_provider())
    }
}

/// A stale route (the gateway serves the model from none of its pinned
/// providers) fails as `GatewayRouteUnserved`, whose text tells the person
/// to pick another model, never the gateway's raw answer, and logs the
/// gateway's text (which names the providers it does serve) at error.
#[tokio::test]
async fn a_route_with_no_serving_provider_fails_clearly_and_is_logged() {
    let events = Events::default();
    let _guard =
        tracing::subscriber::set_default(tracing_subscriber::registry().with(events.clone()));
    let client = MeteredHttpClient::new(UnservedGateway, "anthropic", WireProtocol::Anthropic)
        .with_gateway(crate::model::gateway::Gateway::VercelAnthropic)
        .with_gateway_routes(Arc::new(speed_routes()));
    let scope = context(
        Arc::new(Journal::default()),
        WireProtocol::Anthropic,
        "vercel",
        ProviderSupport::ANY_MODEL,
    );
    let request = vercel_request(json!({
        "model": "claude-haiku-4-5",
        "max_tokens": 50,
        "messages": [{"role": "user", "content": "hi"}],
    }));
    let Err(error) = scope.scope(client.send::<_, Bytes>(request)).await else {
        panic!("a route with no serving provider fails");
    };
    let shown = error.to_string();
    assert!(
        format!("{error:?}").contains("GatewayRouteUnserved"),
        "{error:?}"
    );
    assert!(!shown.contains("only' filter"), "{shown}");
    assert_eq!(
        crate::turn_failure::turn_failure_hint(&shown),
        Some(crate::turn_failure::TurnFailureHint::ModelUnsupported),
        "{shown}"
    );
    let logged = events.0.lock().unwrap();
    assert!(
        logged.iter().any(|event| event
            .starts_with("ERROR message=ai gateway route has no serving provider")
            && event.contains("Available providers are: bedrock, vertexAnthropic")),
        "{logged:?}"
    );
}
