//! Cloudflare's API: custom hostnames on our SaaS zone, the dispatcher's
//! routing table in Workers KV, and the Turnstile widget's hostname list.
//! One client with a timeout, built once.

#[cfg(test)]
mod test;

use std::time::Duration;

use serde::Deserialize;
use serde_json::json;

use crate::domain::models::{
    ChallengeHost, DomainsConfig, EdgeHostname, Hostname, RouteRecord, RouteTarget,
};
use crate::domain::ports::Edge;

/// Cloudflare's API.
pub const CLOUDFLARE_API: &str = "https://api.cloudflare.com/client/v4";
/// Most hostnames one Turnstile widget takes on the free plan.
pub const MAX_WIDGET_HOSTNAMES: usize = 10;
const TIMEOUT: Duration = Duration::from_secs(15);

/// Where the adapter acts. The token is scoped to exactly these: custom
/// hostnames on the SaaS zone, the routes namespace, and the widget.
#[derive(Clone)]
pub struct CloudflareSettings {
    /// The API base, [`CLOUDFLARE_API`] outside tests.
    pub api: String,
    /// The API token.
    pub token: String,
    /// The account.
    pub account_id: String,
    /// The SaaS zone the custom hostnames live on.
    pub zone_id: String,
    /// The dispatcher's routing namespace.
    pub routes_namespace_id: String,
    /// The Turnstile widget's site key.
    pub turnstile_site_key: String,
}

impl std::fmt::Debug for CloudflareSettings {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("CloudflareSettings")
            .field("api", &self.api)
            .field("token", &"<redacted>")
            .field("account_id", &self.account_id)
            .field("zone_id", &self.zone_id)
            .field("routes_namespace_id", &self.routes_namespace_id)
            .finish_non_exhaustive()
    }
}

/// A Cloudflare call that failed.
#[derive(Debug, thiserror::Error)]
pub enum CloudflareError {
    /// The request did not complete.
    #[error("cloudflare {0} failed to send")]
    Send(&'static str, #[source] reqwest::Error),
    /// Cloudflare answered with an error.
    #[error("cloudflare {what} answered {status}: {message}")]
    Refused {
        /// The call.
        what: &'static str,
        /// The status.
        status: u16,
        /// Cloudflare's first error message.
        message: String,
    },
    /// The answer did not read.
    #[error("cloudflare {0} answer did not read")]
    Read(&'static str, #[source] reqwest::Error),
    /// The client could not be built.
    #[error("cloudflare client could not be built")]
    Client(#[source] reqwest::Error),
}

fn report(error: CloudflareError) -> rootcause::Report {
    rootcause::Report::new(error).into_dynamic()
}

/// [`Edge`] over Cloudflare's API.
#[derive(Debug, Clone)]
pub struct CloudflareEdge {
    client: reqwest::Client,
    settings: CloudflareSettings,
}

impl CloudflareEdge {
    /// The adapter, with its one client.
    pub fn new(settings: CloudflareSettings) -> Result<Self, CloudflareError> {
        let client = reqwest::Client::builder()
            .timeout(TIMEOUT)
            .build()
            .map_err(CloudflareError::Client)?;
        Ok(Self { client, settings })
    }

    async fn call<T: for<'de> Deserialize<'de>>(
        &self,
        what: &'static str,
        request: reqwest::RequestBuilder,
        allow_404: bool,
    ) -> Result<Option<T>, CloudflareError> {
        let response = request
            .bearer_auth(&self.settings.token)
            .send()
            .await
            .map_err(|error| CloudflareError::Send(what, error))?;
        let status = response.status();
        if allow_404 && status == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        let body: Envelope<T> = response
            .json()
            .await
            .map_err(|error| CloudflareError::Read(what, error))?;
        if !status.is_success() || !body.success {
            return Err(CloudflareError::Refused {
                what,
                status: status.as_u16(),
                message: body
                    .errors
                    .first()
                    .map(|error| error.message.chars().take(300).collect())
                    .unwrap_or_default(),
            });
        }
        Ok(body.result)
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.settings.api)
    }
}

#[derive(Deserialize)]
struct Envelope<T> {
    #[serde(default)]
    success: bool,
    #[serde(default)]
    errors: Vec<ApiMessage>,
    result: Option<T>,
}

#[derive(Deserialize)]
struct ApiMessage {
    #[serde(default)]
    message: String,
}

#[derive(Deserialize)]
struct CustomHostname {
    id: String,
    #[serde(default)]
    status: String,
    #[serde(default)]
    ssl: Option<Ssl>,
    #[serde(default)]
    verification_errors: Vec<String>,
}

#[derive(Deserialize)]
struct Ssl {
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    validation_records: Vec<ValidationRecord>,
    #[serde(default)]
    validation_errors: Vec<ApiMessage>,
}

#[derive(Deserialize)]
struct ValidationRecord {
    txt_name: Option<String>,
    txt_value: Option<String>,
}

impl From<CustomHostname> for EdgeHostname {
    fn from(hostname: CustomHostname) -> Self {
        let (ssl_status, ssl_txt, ssl_errors) = match hostname.ssl {
            Some(ssl) => (
                ssl.status,
                ssl.validation_records
                    .into_iter()
                    .filter_map(|record| Some((record.txt_name?, record.txt_value?)))
                    .collect(),
                ssl.validation_errors
                    .into_iter()
                    .map(|error| error.message)
                    .collect::<Vec<_>>(),
            ),
            None => (None, Vec::new(), Vec::new()),
        };
        Self {
            id: hostname.id,
            status: hostname.status,
            ssl_status,
            ssl_txt,
            errors: hostname
                .verification_errors
                .into_iter()
                .chain(ssl_errors)
                .filter(|error| !error.is_empty())
                .collect(),
        }
    }
}

#[derive(Deserialize)]
struct Widget {
    #[serde(default)]
    domains: Vec<String>,
    name: String,
    mode: String,
}

/// The widget's hostnames with `hostname` added, or `None` when it is full.
pub fn with_host(domains: &[String], hostname: &str) -> Option<Vec<String>> {
    if domains.iter().any(|domain| domain == hostname) {
        return Some(domains.to_vec());
    }
    if domains.len() >= MAX_WIDGET_HOSTNAMES {
        return None;
    }
    let mut domains = domains.to_vec();
    domains.push(hostname.to_owned());
    Some(domains)
}

impl CloudflareEdge {
    fn widget_url(&self) -> String {
        self.url(&format!(
            "/accounts/{}/challenges/widgets/{}",
            self.settings.account_id, self.settings.turnstile_site_key
        ))
    }

    async fn widget(&self) -> Result<Widget, CloudflareError> {
        self.call::<Widget>(
            "read turnstile widget",
            self.client.get(self.widget_url()),
            false,
        )
        .await?
        .ok_or(CloudflareError::Refused {
            what: "read turnstile widget",
            status: 200,
            message: "no widget in the answer".to_owned(),
        })
    }

    async fn put_widget(
        &self,
        widget: &Widget,
        domains: Vec<String>,
    ) -> Result<(), CloudflareError> {
        self.call::<serde_json::Value>(
            "update turnstile widget",
            self.client.put(self.widget_url()).json(&json!({
                "name": widget.name,
                "mode": widget.mode,
                "domains": domains,
            })),
            false,
        )
        .await?;
        Ok(())
    }
}

impl Edge for CloudflareEdge {
    async fn create_hostname(
        &self,
        hostname: &Hostname,
    ) -> Result<EdgeHostname, rootcause::Report> {
        self.call::<CustomHostname>(
            "create custom hostname",
            self.client
                .post(self.url(&format!(
                    "/zones/{}/custom_hostnames",
                    self.settings.zone_id
                )))
                .json(&json!({
                    "hostname": hostname.as_str(),
                    "ssl": { "method": "http", "type": "dv" },
                })),
            false,
        )
        .await
        .map_err(report)?
        .map(EdgeHostname::from)
        .ok_or_else(|| {
            report(CloudflareError::Refused {
                what: "create custom hostname",
                status: 200,
                message: "no hostname in the answer".to_owned(),
            })
        })
    }

    async fn hostname(&self, id: &str) -> Result<Option<EdgeHostname>, rootcause::Report> {
        Ok(self
            .call::<CustomHostname>(
                "read custom hostname",
                self.client.get(self.url(&format!(
                    "/zones/{}/custom_hostnames/{id}",
                    self.settings.zone_id
                ))),
                true,
            )
            .await
            .map_err(report)?
            .map(EdgeHostname::from))
    }

    async fn delete_hostname(&self, id: &str) -> Result<(), rootcause::Report> {
        self.call::<serde_json::Value>(
            "delete custom hostname",
            self.client.delete(self.url(&format!(
                "/zones/{}/custom_hostnames/{id}",
                self.settings.zone_id
            ))),
            true,
        )
        .await
        .map_err(report)?;
        Ok(())
    }

    async fn put_route(
        &self,
        hostname: &Hostname,
        route: &RouteRecord,
    ) -> Result<(), rootcause::Report> {
        let value = serde_json::to_string(route)
            .map_err(|error| rootcause::Report::new(error).into_dynamic())?;
        // The bulk write is the JSON form that carries metadata.
        self.call::<serde_json::Value>(
            "write route",
            self.client
                .put(self.url(&format!(
                    "/accounts/{}/storage/kv/namespaces/{}/bulk",
                    self.settings.account_id, self.settings.routes_namespace_id
                )))
                .json(&json!([{
                    "key": format!("host:{hostname}"),
                    "value": value,
                    "metadata": { "team": route.team, "project": route.project },
                }])),
            false,
        )
        .await
        .map_err(report)?;
        Ok(())
    }

    async fn delete_route(&self, hostname: &Hostname) -> Result<(), rootcause::Report> {
        self.call::<serde_json::Value>(
            "delete route",
            self.client.delete(self.url(&format!(
                "/accounts/{}/storage/kv/namespaces/{}/values/host:{hostname}",
                self.settings.account_id, self.settings.routes_namespace_id
            ))),
            true,
        )
        .await
        .map_err(report)?;
        Ok(())
    }

    async fn list_challenge_host(
        &self,
        hostname: &Hostname,
    ) -> Result<ChallengeHost, rootcause::Report> {
        let widget = self.widget().await.map_err(report)?;
        let Some(domains) = with_host(&widget.domains, hostname.as_str()) else {
            return Ok(ChallengeHost::Full);
        };
        if domains.len() != widget.domains.len() {
            self.put_widget(&widget, domains).await.map_err(report)?;
        }
        Ok(ChallengeHost::Listed)
    }

    async fn unlist_challenge_host(&self, hostname: &Hostname) -> Result<(), rootcause::Report> {
        let widget = self.widget().await.map_err(report)?;
        if !widget
            .domains
            .iter()
            .any(|domain| domain == hostname.as_str())
        {
            return Ok(());
        }
        let domains = widget
            .domains
            .iter()
            .filter(|domain| *domain != hostname.as_str())
            .cloned()
            .collect();
        self.put_widget(&widget, domains).await.map_err(report)
    }
}

/// The runtime script every business hostname routes to.
pub const PUBLISHED_APPS_SCRIPT: &str = "p-published-apps";
/// Its project.
pub const PUBLISHED_APPS_PROJECT: &str = "published-apps";

fn setting(name: &'static str) -> Option<String> {
    macro_env_var::maybe_read_env(name)
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

/// The adapter and the service settings from the process settings, the one
/// source for every host. Connecting is on only when every one is present:
/// `CUSTOMER_DOMAINS_CLOUDFLARE_TOKEN`, `CUSTOMER_DOMAINS_ACCOUNT_ID`,
/// `CUSTOMER_DOMAINS_ZONE_ID`, `CUSTOMER_DOMAINS_ROUTES_NAMESPACE_ID`,
/// `CUSTOMER_DOMAINS_TURNSTILE_SITE_KEY`, `CUSTOMER_DOMAINS_CNAME_TARGET`,
/// `CUSTOMER_DOMAINS_PROTECTED_SUFFIXES` (comma separated) and
/// `PUBLISHED_APPS_DEPLOYMENT`.
pub fn from_env() -> Result<(CloudflareEdge, DomainsConfig), CloudflareError> {
    let token = setting("CUSTOMER_DOMAINS_CLOUDFLARE_TOKEN");
    let account_id = setting("CUSTOMER_DOMAINS_ACCOUNT_ID");
    let zone_id = setting("CUSTOMER_DOMAINS_ZONE_ID");
    let routes_namespace_id = setting("CUSTOMER_DOMAINS_ROUTES_NAMESPACE_ID");
    let turnstile_site_key = setting("CUSTOMER_DOMAINS_TURNSTILE_SITE_KEY");
    let cname_target = setting("CUSTOMER_DOMAINS_CNAME_TARGET");
    let protected = setting("CUSTOMER_DOMAINS_PROTECTED_SUFFIXES");
    let deployment = setting("PUBLISHED_APPS_DEPLOYMENT");
    let enabled = [
        &token,
        &account_id,
        &zone_id,
        &routes_namespace_id,
        &turnstile_site_key,
        &cname_target,
        &protected,
        &deployment,
    ]
    .iter()
    .all(|value| value.is_some());
    let edge = CloudflareEdge::new(CloudflareSettings {
        api: CLOUDFLARE_API.to_owned(),
        token: token.unwrap_or_default(),
        account_id: account_id.unwrap_or_default(),
        zone_id: zone_id.unwrap_or_default(),
        routes_namespace_id: routes_namespace_id.unwrap_or_default(),
        turnstile_site_key: turnstile_site_key.unwrap_or_default(),
    })?;
    let config = DomainsConfig {
        enabled,
        cname_target: cname_target.unwrap_or_default(),
        protected_suffixes: protected
            .unwrap_or_default()
            .split(',')
            .map(|suffix| suffix.trim().to_lowercase())
            .filter(|suffix| !suffix.is_empty())
            .collect(),
        route: RouteTarget {
            script: PUBLISHED_APPS_SCRIPT.to_owned(),
            project: PUBLISHED_APPS_PROJECT.to_owned(),
            env: "prod".to_owned(),
            deployment: deployment.unwrap_or_default(),
            allow: Vec::new(),
        },
    };
    Ok((edge, config))
}
