//! The egress service's metered models: sandbox model calls through the
//! agent crate's [`agent::MeteredModelProxy`], each one a funded run charged
//! to the session's owner, exactly as that owner's own agent-session turns
//! are (`AiFeature::AgentSession`, funded from the owner's organization).

use std::sync::Arc;

use agent::{FundedRuns, MeteredModelProxy, MeteredProxyError, MeteredReply};
use agent_egress::domain::error::EgressError;
use agent_egress::domain::model::{BoxError, ModelPayer, ProxyBody, ProxyResponse};
use agent_egress::domain::model_error;
use agent_egress::domain::ports::MeteredModels;
use axum::body::{Body, Bytes};
use http::{HeaderValue, StatusCode, header::CONTENT_TYPE};
use http_body_util::{BodyExt, Full};

#[cfg(test)]
mod test;

/// [`MeteredModels`] over the agent crate's metered gateway proxy.
pub(crate) struct SandboxModels {
    proxy: MeteredModelProxy,
}

/// The egress service's sandbox model calls: `None` unless
/// `SANDBOX_MODEL_PROXY_ENABLED` is on. On, startup fails unless every call
/// can be funded and charged: prepaid enforcement for every feature, the
/// authentication service client the funded runs settle through, and
/// `AI_GATEWAY_API_KEY`.
pub(crate) fn from_config(
    enabled: bool,
    prepaid_every_feature: bool,
    auth: Option<Arc<authentication_service_client::AuthServiceClient>>,
    pool: &sqlx::PgPool,
) -> anyhow::Result<Option<Arc<dyn MeteredModels>>> {
    if !enabled {
        return Ok(None);
    }
    anyhow::ensure!(
        prepaid_every_feature,
        "SANDBOX_MODEL_PROXY_ENABLED needs ENABLE_AI_USAGE_ENFORCEMENT=every_feature: \
         sandbox model calls are served only as funded runs"
    );
    let auth = auth.ok_or_else(|| {
        anyhow::anyhow!("SANDBOX_MODEL_PROXY_ENABLED needs the authentication service client")
    })?;
    let funding: Arc<dyn FundedRuns> = Arc::new(
        ai_billing::outbound::prepaid_run::PrepaidRun::new(pool.clone(), auth),
    );
    let proxy = MeteredModelProxy::from_env(funding)
        .map_err(|error| anyhow::anyhow!("sandbox model proxy: {error}"))?
        .ok_or_else(|| {
            anyhow::anyhow!("SANDBOX_MODEL_PROXY_ENABLED is true but AI_GATEWAY_API_KEY is not set")
        })?;
    tracing::info!("sandbox model proxy on: /model/v1/messages is served");
    Ok(Some(Arc::new(SandboxModels { proxy })))
}

#[async_trait::async_trait]
impl MeteredModels for SandboxModels {
    fn offers(&self, model: &str) -> bool {
        self.proxy.offers(model)
    }

    async fn forward(&self, payer: &ModelPayer, body: Bytes) -> Result<ProxyResponse, EgressError> {
        let usage =
            ai_usage::UsageContext::new(ai_usage::AiFeature::AgentSession, payer.owner.clone())
                .with_agent_session(Some(payer.session.as_uuid()))
                .with_agent_turn(payer.turn.map(|turn| turn.as_uuid()));
        match self.proxy.forward(usage, body).await {
            Ok(MeteredReply::Whole(bytes)) => Ok(response(
                StatusCode::OK,
                "application/json",
                Full::new(bytes)
                    .map_err(|never| match never {})
                    .boxed_unsync(),
            )),
            Ok(MeteredReply::Stream(stream)) => Ok(response(
                StatusCode::OK,
                "text/event-stream",
                Body::from_stream(stream)
                    .map_err(|error| Box::new(error) as BoxError)
                    .boxed_unsync(),
            )),
            Err(error) => refusal(error),
        }
    }
}

fn response(status: StatusCode, content_type: &'static str, body: ProxyBody) -> ProxyResponse {
    let mut response = http::Response::new(body);
    *response.status_mut() = status;
    response
        .headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static(content_type));
    response
}

/// A refused or failed call, as the egress answers it. A gateway error
/// keeps the status the agent acts on (it backs off on 429 and 5xx, compacts
/// on a context overflow, stops on 400) but never its body: it becomes our
/// Anthropic error envelope (`agent_egress::domain::model_error`), with a
/// plain message. Everything else is one of the egress's fixed answers,
/// which the model route answers in the same envelope.
fn refusal(error: MeteredProxyError) -> Result<ProxyResponse, EgressError> {
    match error {
        MeteredProxyError::NotOffered => Err(EgressError::ModelNotOffered(String::new())),
        MeteredProxyError::Malformed => Err(EgressError::ModelRequestRefused(
            "the body is not an Anthropic Messages request",
        )),
        MeteredProxyError::Unsupported => Err(EgressError::ModelRequestRefused(
            "it uses something prepaid AI cannot meter (images, files, fast mode, or no max_tokens)",
        )),
        // A context overflow the agent recovers from by compacting.
        MeteredProxyError::TooLarge => Err(EgressError::ModelPromptTooLong),
        MeteredProxyError::Unfunded => Err(EgressError::ModelUnfunded),
        MeteredProxyError::Upstream { status, body } => {
            let answer = model_error::from_upstream(status, &body);
            tracing::warn!(
                upstream_status = status,
                code = answer.code.as_str(),
                "sandbox model call failed upstream"
            );
            let status = StatusCode::from_u16(answer.status).unwrap_or(StatusCode::BAD_GATEWAY);
            Ok(response(
                status,
                "application/json",
                Full::new(Bytes::from(answer.body))
                    .map_err(|never| match never {})
                    .boxed_unsync(),
            ))
        }
        MeteredProxyError::Failed(reason) => Err(EgressError::Upstream(rootcause::report!(
            "sandbox model call failed: {reason}"
        ))),
    }
}
