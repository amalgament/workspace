//! PostHog's `/batch/` capture endpoint: many events in one request.

#[cfg(test)]
mod test;

use std::time::Duration;

/// Longest one batch request may take. Batches are sent off the request path,
/// but a slow PostHog must still not hold a socket open for long.
const BATCH_TIMEOUT: Duration = Duration::from_secs(10);

/// Sends finished events to PostHog's batch endpoint.
#[derive(Clone)]
pub struct PostHogBatchSender {
    client: reqwest::Client,
    url: String,
    api_key: String,
}

impl PostHogBatchSender {
    /// A sender for the project `api_key` at the ingestion origin `host`
    /// (for example `https://us.i.posthog.com`). Redirects are not followed.
    pub fn new(api_key: String, host: &str) -> Self {
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(BATCH_TIMEOUT)
            .build()
            .unwrap_or_default();
        Self {
            client,
            url: batch_url(host),
            api_key,
        }
    }

    /// Posts `events` (each a full PostHog event object with `event`,
    /// `distinct_id` and `properties`) in one request.
    pub async fn send(&self, events: Vec<serde_json::Value>) -> Result<(), reqwest::Error> {
        self.client
            .post(&self.url)
            .json(&batch_body(&self.api_key, events))
            .send()
            .await?
            .error_for_status()?;
        Ok(())
    }
}

fn batch_url(host: &str) -> String {
    format!("{}/batch/", host.trim_end_matches('/'))
}

fn batch_body(api_key: &str, events: Vec<serde_json::Value>) -> serde_json::Value {
    serde_json::json!({
        "api_key": api_key,
        "batch": events,
    })
}
