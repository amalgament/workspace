//! [`ProviderRecords`] over the person's own connected DNS app: each call
//! goes through the connections provider's proxy with that account's
//! credentials (never ours), to the provider's own REST API.
//!
//! Only two kinds of request exist here: a read of the records at one name,
//! and a create of one record. No update or delete request is ever built.
//!
//! API shapes (provider docs, checked 2026-11-25):
//! - Cloudflare: `GET /zones?name=`, `GET /zones/{id}/dns_records?name=`,
//!   `POST /zones/{id}/dns_records` (`https://api.cloudflare.com/client/v4`).
//! - Vercel: `GET /v4/domains/{domain}/records`, `POST /v2/domains/{domain}/records`
//!   (`https://api.vercel.com`); names are relative to the domain.
//! - DigitalOcean: `GET /v2/domains/{domain}/records?name=`,
//!   `POST /v2/domains/{domain}/records` (`https://api.digitalocean.com`).
//! - Linode: `GET /v4/domains` with `X-Filter`, `GET /v4/domains/{id}/records`,
//!   `POST /v4/domains/{id}/records` (`https://api.linode.com`).

#[cfg(test)]
mod test;

use std::sync::Arc;

use http::{HeaderMap, HeaderValue, Method};
use macro_user_id::user_id::MacroUserIdStr;
use pipedream_mcp::domain::models::PipedreamConnection;
use pipedream_mcp::domain::ports::{ConnectedAppProxy, ConnectionStore, ProxyPurpose};
use serde_json::{Value, json};

use crate::domain::dns_hosts::DnsProvider;
use crate::domain::models::{DnsRecord, DnsRecordKind};
use crate::domain::ports::{
    ExistingRecord, ProviderRecords, ProviderRecordsError, UNKNOWN_RECORD_KIND,
};

const CLOUDFLARE: &str = "https://api.cloudflare.com/client/v4";
const VERCEL: &str = "https://api.vercel.com";
const DIGITALOCEAN: &str = "https://api.digitalocean.com";
const LINODE: &str = "https://api.linode.com";
/// Longest provider message passed on.
const MAX_REASON: usize = 200;
/// Most pages of records read for one name.
const MAX_PAGES: u16 = 20;
/// Seconds a new record is cached for, where the provider asks.
const TTL_SECONDS: u32 = 300;

/// [`ProviderRecords`] through a connection store and the connected-app
/// proxy. `proxy` is `None` where no connections provider is configured:
/// every call then answers not connected.
pub struct ConnectedDns<Store, Proxy> {
    store: Arc<Store>,
    proxy: Option<Arc<Proxy>>,
}

impl<Store, Proxy> ConnectedDns<Store, Proxy> {
    /// The adapter over the person's connections.
    pub fn new(store: Arc<Store>, proxy: Option<Arc<Proxy>>) -> Self {
        Self { store, proxy }
    }
}

fn internal(error: impl std::fmt::Debug) -> ProviderRecordsError {
    ProviderRecordsError::Internal(rootcause::report!("{error:?}").into_dynamic())
}

fn user_id(user: &str) -> Result<MacroUserIdStr<'static>, ProviderRecordsError> {
    MacroUserIdStr::try_from(user.to_owned()).map_err(internal)
}

fn kind_name(kind: DnsRecordKind) -> &'static str {
    match kind {
        DnsRecordKind::Cname => "CNAME",
        DnsRecordKind::Txt => "TXT",
    }
}

/// `name` relative to `zone`: `tools` for `tools.example.com` in
/// `example.com`. The apex is never asked about here.
fn relative(name: &str, zone: &str) -> String {
    name.strip_suffix(&format!(".{zone}"))
        .unwrap_or(name)
        .to_owned()
}

fn trimmed(text: &str) -> String {
    text.chars().take(MAX_REASON).collect()
}

/// The provider's own words from an error body, whatever its shape.
fn reason(body: &Value) -> Option<String> {
    let text = body
        .pointer("/errors/0/message")
        .or_else(|| body.pointer("/errors/0/reason"))
        .or_else(|| body.pointer("/error/message"))
        .or_else(|| body.get("message"))
        .and_then(Value::as_str)?;
    Some(trimmed(text))
}

impl<Store, Proxy> ConnectedDns<Store, Proxy>
where
    Store: ConnectionStore,
    Proxy: ConnectedAppProxy,
{
    async fn connection(
        &self,
        user: &str,
        provider: DnsProvider,
    ) -> Result<(PipedreamConnection, &Proxy), ProviderRecordsError> {
        let proxy = self
            .proxy
            .as_deref()
            .ok_or(ProviderRecordsError::NotConnected)?;
        let connection = self
            .store
            .load(&user_id(user)?, provider.app_slug())
            .await
            .map_err(internal)?
            .filter(|connection| connection.enabled)
            .ok_or(ProviderRecordsError::NotConnected)?;
        Ok((connection, proxy))
    }

    /// One request; answers the JSON body of a success, or the provider's
    /// refusal. A 404 is [`ProviderRecordsError::NoZone`].
    async fn call(
        &self,
        user: &str,
        provider: DnsProvider,
        zone: &str,
        method: Method,
        url: &str,
        headers: &HeaderMap,
        body: Option<&Value>,
    ) -> Result<Value, ProviderRecordsError> {
        let (connection, proxy) = self.connection(user, provider).await?;
        let purpose = if method == Method::GET {
            ProxyPurpose::Metadata
        } else {
            ProxyPurpose::Write
        };
        let response = proxy
            .proxy(&connection, method, url, headers, body, Some(purpose))
            .await
            .map_err(|error| {
                ProviderRecordsError::Internal(rootcause::report!("{error:?}").into_dynamic())
            })?;
        let parsed: Value = serde_json::from_str(&response.body).unwrap_or(Value::Null);
        match response.status.as_u16() {
            200..=299 => Ok(parsed),
            401 | 403 => Err(ProviderRecordsError::Refused(format!(
                "{} did not accept the connected token for this (it needs permission to edit DNS records). Reconnect {} with a token that can edit DNS",
                provider.name(),
                provider.name()
            ))),
            404 => Err(ProviderRecordsError::NoZone(zone.to_owned())),
            status => Err(ProviderRecordsError::Refused(
                reason(&parsed).unwrap_or_else(|| format!("it answered {status}")),
            )),
        }
    }

    async fn get(
        &self,
        user: &str,
        provider: DnsProvider,
        zone: &str,
        url: &str,
        headers: &HeaderMap,
    ) -> Result<Value, ProviderRecordsError> {
        self.call(user, provider, zone, Method::GET, url, headers, None)
            .await
    }

    async fn cloudflare_zone(
        &self,
        user: &str,
        zone: &str,
    ) -> Result<String, ProviderRecordsError> {
        let url = format!("{CLOUDFLARE}/zones?name={zone}");
        let body = self
            .call(
                user,
                DnsProvider::Cloudflare,
                zone,
                Method::GET,
                &url,
                &HeaderMap::new(),
                None,
            )
            .await?;
        let id = body
            .pointer("/result/0/id")
            .and_then(Value::as_str)
            .ok_or_else(|| ProviderRecordsError::NoZone(zone.to_owned()))?;
        // The id goes into a path: only Cloudflare's own 32 hex digits do.
        if id.len() == 32 && id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            Ok(id.to_owned())
        } else {
            Err(ProviderRecordsError::Refused(
                "it answered a zone id that is not one".to_owned(),
            ))
        }
    }

    async fn linode_domain(&self, user: &str, zone: &str) -> Result<i64, ProviderRecordsError> {
        let mut headers = HeaderMap::new();
        let filter = json!({ "domain": zone }).to_string();
        headers.insert(
            "x-filter",
            HeaderValue::from_str(&filter).map_err(internal)?,
        );
        let url = format!("{LINODE}/v4/domains");
        let body = self
            .call(
                user,
                DnsProvider::Linode,
                zone,
                Method::GET,
                &url,
                &headers,
                None,
            )
            .await?;
        body.get("data")
            .and_then(Value::as_array)
            .and_then(|domains| {
                domains.iter().find(|domain| {
                    domain
                        .get("domain")
                        .and_then(Value::as_str)
                        .is_some_and(|name| name.eq_ignore_ascii_case(zone))
                })
            })
            .and_then(|domain| domain.get("id"))
            .and_then(Value::as_i64)
            .ok_or_else(|| ProviderRecordsError::NoZone(zone.to_owned()))
    }
}

/// A listing that can't be read whole: refused rather than trusted.
fn incomplete() -> ProviderRecordsError {
    ProviderRecordsError::Refused(
        "its list of records could not be read completely, so nothing was added".to_owned(),
    )
}

/// The array under `field`, or a refusal when the answer has none.
fn listed<'a>(body: &'a Value, field: &str) -> Result<&'a Value, ProviderRecordsError> {
    body.get(field)
        .filter(|items| items.is_array())
        .ok_or_else(incomplete)
}

/// Records in `items` whose name (read from `name_field`, absolute or
/// relative as the provider gives it) is `name`. A record at the name whose
/// type or value is missing or not text is kept (type `UNKNOWN`, value as
/// JSON), so it still counts as something already there.
fn records_named(
    items: &Value,
    name: &str,
    zone: &str,
    fields: (&str, &str, &str),
) -> Vec<ExistingRecord> {
    let (name_field, kind_field, value_field) = fields;
    let wanted = relative(name, zone);
    items
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter(|item| {
                    item.get(name_field)
                        .and_then(Value::as_str)
                        .is_some_and(|found| {
                            let found = found.trim_end_matches('.').to_ascii_lowercase();
                            found == name || found == wanted
                        })
                })
                .map(|item| ExistingRecord {
                    kind: item
                        .get(kind_field)
                        .and_then(Value::as_str)
                        .map_or_else(|| UNKNOWN_RECORD_KIND.to_owned(), str::to_ascii_uppercase),
                    value: match item.get(value_field) {
                        Some(Value::String(value)) => value.clone(),
                        Some(other) => other.to_string(),
                        None => String::new(),
                    },
                })
                .collect()
        })
        .unwrap_or_default()
}

impl<Store, Proxy> ProviderRecords for ConnectedDns<Store, Proxy>
where
    Store: ConnectionStore,
    Proxy: ConnectedAppProxy,
{
    async fn connected(&self, user: &str) -> Result<Vec<DnsProvider>, ProviderRecordsError> {
        if self.proxy.is_none() {
            return Ok(Vec::new());
        }
        Ok(self
            .store
            .list(&user_id(user)?)
            .await
            .map_err(internal)?
            .into_iter()
            .filter(|connection| connection.enabled)
            .filter_map(|connection| DnsProvider::from_app_slug(&connection.app_slug))
            .collect())
    }

    #[tracing::instrument(name = "customer_domains.provider_records_at", skip(self, user), fields(provider = provider.app_slug()), err)]
    async fn records_at(
        &self,
        user: &str,
        provider: DnsProvider,
        zone: &str,
        name: &str,
    ) -> Result<Vec<ExistingRecord>, ProviderRecordsError> {
        // Every page is read before anything is decided: a record on a page
        // left unread would be a taken name we never saw.
        let mut found = Vec::new();
        match provider {
            DnsProvider::Cloudflare => {
                let id = self.cloudflare_zone(user, zone).await?;
                for page in 1..=MAX_PAGES {
                    let url = format!(
                        "{CLOUDFLARE}/zones/{id}/dns_records?name={name}&per_page=100&page={page}"
                    );
                    let body = self
                        .get(user, provider, zone, &url, &HeaderMap::new())
                        .await?;
                    found.extend(records_named(
                        listed(&body, "result")?,
                        name,
                        zone,
                        ("name", "type", "content"),
                    ));
                    let pages = body
                        .pointer("/result_info/total_pages")
                        .and_then(Value::as_u64)
                        .unwrap_or(1);
                    if u64::from(page) >= pages {
                        return Ok(found);
                    }
                }
            }
            DnsProvider::Vercel => {
                let mut until: Option<i64> = None;
                for _ in 0..MAX_PAGES {
                    let url = match until {
                        Some(until) => {
                            format!("{VERCEL}/v4/domains/{zone}/records?limit=100&until={until}")
                        }
                        None => format!("{VERCEL}/v4/domains/{zone}/records?limit=100"),
                    };
                    let body = self
                        .get(user, provider, zone, &url, &HeaderMap::new())
                        .await?;
                    found.extend(records_named(
                        listed(&body, "records")?,
                        name,
                        zone,
                        ("name", "type", "value"),
                    ));
                    match body.pointer("/pagination/next") {
                        None | Some(Value::Null) => return Ok(found),
                        Some(next) => {
                            until = Some(next.as_i64().ok_or_else(incomplete)?);
                        }
                    }
                }
            }
            DnsProvider::DigitalOcean => {
                // Filtered to the one name on the server; any further page
                // is followed too.
                let mut url =
                    format!("{DIGITALOCEAN}/v2/domains/{zone}/records?name={name}&per_page=200");
                for _ in 0..MAX_PAGES {
                    let body = self
                        .get(user, provider, zone, &url, &HeaderMap::new())
                        .await?;
                    found.extend(records_named(
                        listed(&body, "domain_records")?,
                        name,
                        zone,
                        ("name", "type", "data"),
                    ));
                    match body.pointer("/links/pages/next") {
                        None | Some(Value::Null) => return Ok(found),
                        Some(next) => {
                            let next = next.as_str().ok_or_else(incomplete)?;
                            if !next.starts_with(&format!("{DIGITALOCEAN}/")) {
                                return Err(incomplete());
                            }
                            next.clone_into(&mut url);
                        }
                    }
                }
            }
            DnsProvider::Linode => {
                let id = self.linode_domain(user, zone).await?;
                // Filtered to the one name on the server, and paged.
                let mut headers = HeaderMap::new();
                let filter = json!({ "name": relative(name, zone) }).to_string();
                headers.insert(
                    "x-filter",
                    HeaderValue::from_str(&filter).map_err(internal)?,
                );
                for page in 1..=MAX_PAGES {
                    let url = format!("{LINODE}/v4/domains/{id}/records?page_size=500&page={page}");
                    let body = self.get(user, provider, zone, &url, &headers).await?;
                    found.extend(records_named(
                        listed(&body, "data")?,
                        name,
                        zone,
                        ("name", "type", "target"),
                    ));
                    let pages = body.get("pages").and_then(Value::as_u64).unwrap_or(1);
                    if u64::from(page) >= pages {
                        return Ok(found);
                    }
                }
            }
        }
        // More pages than we read: the listing is not complete.
        Err(incomplete())
    }

    #[tracing::instrument(name = "customer_domains.provider_create_record", skip(self, user, record), fields(provider = provider.app_slug()), err)]
    async fn create(
        &self,
        user: &str,
        provider: DnsProvider,
        zone: &str,
        record: &DnsRecord,
    ) -> Result<(), ProviderRecordsError> {
        let none = HeaderMap::new();
        let kind = kind_name(record.kind);
        let name = relative(&record.name, zone);
        let (url, body) = match provider {
            DnsProvider::Cloudflare => {
                let id = self.cloudflare_zone(user, zone).await?;
                let mut body = json!({
                    "type": kind,
                    "name": record.name,
                    "content": record.value,
                    "ttl": 1,
                });
                if record.kind == DnsRecordKind::Cname {
                    // DNS only: the hostname is served by our edge, not proxied twice.
                    body["proxied"] = Value::Bool(false);
                }
                (format!("{CLOUDFLARE}/zones/{id}/dns_records"), body)
            }
            DnsProvider::Vercel => (
                format!("{VERCEL}/v2/domains/{zone}/records"),
                json!({ "name": name, "type": kind, "value": record.value, "ttl": TTL_SECONDS }),
            ),
            DnsProvider::DigitalOcean => {
                // DigitalOcean takes a CNAME's target as a full name with its dot.
                let data = match record.kind {
                    DnsRecordKind::Cname => format!("{}.", record.value.trim_end_matches('.')),
                    DnsRecordKind::Txt => record.value.clone(),
                };
                (
                    format!("{DIGITALOCEAN}/v2/domains/{zone}/records"),
                    json!({ "type": kind, "name": name, "data": data, "ttl": TTL_SECONDS }),
                )
            }
            DnsProvider::Linode => {
                let id = self.linode_domain(user, zone).await?;
                (
                    format!("{LINODE}/v4/domains/{id}/records"),
                    json!({ "type": kind, "name": name, "target": record.value, "ttl_sec": TTL_SECONDS }),
                )
            }
        };
        let answer = self
            .call(user, provider, zone, Method::POST, &url, &none, Some(&body))
            .await?;
        // Cloudflare answers 200 with `success: false` for some refusals.
        if answer.get("success").and_then(Value::as_bool) == Some(false) {
            return Err(ProviderRecordsError::Refused(
                reason(&answer).unwrap_or_else(|| "it gave no reason".to_owned()),
            ));
        }
        Ok(())
    }
}
