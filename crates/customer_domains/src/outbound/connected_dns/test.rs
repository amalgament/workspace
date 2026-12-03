use std::sync::Mutex;

use pipedream_mcp::domain::models::ConnectionProvider;
use pipedream_mcp::domain::ports::ProxyResponse;

use super::*;

const PERSON: &str = "macro|admin@example.com";

/// The person's connections: one row per app slug.
struct Store(Vec<&'static str>);

impl ConnectionStore for Store {
    type Err = std::io::Error;

    async fn save(&self, _: &PipedreamConnection) -> Result<(), Self::Err> {
        Ok(())
    }

    async fn load(
        &self,
        user: &MacroUserIdStr<'static>,
        app_slug: &str,
    ) -> Result<Option<PipedreamConnection>, Self::Err> {
        Ok(self
            .list(user)
            .await?
            .into_iter()
            .find(|connection| connection.app_slug == app_slug))
    }

    async fn delete(&self, _: &MacroUserIdStr<'static>, _: &str) -> Result<(), Self::Err> {
        Ok(())
    }

    async fn list(
        &self,
        user: &MacroUserIdStr<'static>,
    ) -> Result<Vec<PipedreamConnection>, Self::Err> {
        Ok(self
            .0
            .iter()
            .map(|slug| PipedreamConnection {
                user_id: user.clone(),
                app_slug: (*slug).to_owned(),
                server_name: (*slug).to_owned(),
                account_id: format!("ca_{slug}"),
                enabled: true,
                provider: ConnectionProvider::Pipedream,
            })
            .collect())
    }
}

/// One request the adapter sent.
#[derive(Debug, Clone)]
struct Sent {
    method: Method,
    url: String,
    body: Option<Value>,
    account: String,
}

/// Answers each request with the first canned answer whose URL part it
/// contains, and records it.
struct Proxy {
    answers: Vec<(Method, &'static str, u16, Value)>,
    sent: Mutex<Vec<Sent>>,
}

impl Proxy {
    fn new(answers: Vec<(Method, &'static str, u16, Value)>) -> Self {
        Self {
            answers,
            sent: Mutex::new(Vec::new()),
        }
    }

    fn sent(&self) -> Vec<Sent> {
        self.sent.lock().expect("lock").clone()
    }
}

impl ConnectedAppProxy for Proxy {
    async fn proxy(
        &self,
        connection: &PipedreamConnection,
        method: Method,
        url: &str,
        _: &HeaderMap,
        body: Option<&Value>,
        _: Option<ProxyPurpose>,
    ) -> anyhow::Result<ProxyResponse> {
        self.sent.lock().expect("lock").push(Sent {
            method: method.clone(),
            url: url.to_owned(),
            body: body.cloned(),
            account: connection.account_id.clone(),
        });
        let (status, answer) = self
            .answers
            .iter()
            .find(|(wanted, part, _, _)| *wanted == method && url.contains(part))
            .map(|(_, _, status, answer)| (*status, answer.clone()))
            .unwrap_or((404, Value::Null));
        Ok(ProxyResponse {
            status: http::StatusCode::from_u16(status)?,
            headers: HeaderMap::new(),
            body: answer.to_string(),
        })
    }
}

fn adapter(slugs: Vec<&'static str>, proxy: Proxy) -> (ConnectedDns<Store, Proxy>, Arc<Proxy>) {
    let proxy = Arc::new(proxy);
    (
        ConnectedDns::new(Arc::new(Store(slugs)), Some(proxy.clone())),
        proxy,
    )
}

fn cname() -> DnsRecord {
    DnsRecord {
        kind: DnsRecordKind::Cname,
        name: "tools.example.com".to_owned(),
        value: "sites.amalgament.com".to_owned(),
    }
}

#[tokio::test]
async fn only_dns_apps_count_as_connected_providers() {
    let (dns, _) = adapter(
        vec!["hubspot", "cloudflare_api_key", "digital_ocean"],
        Proxy::new(Vec::new()),
    );
    assert_eq!(
        dns.connected(PERSON).await.expect("listed"),
        vec![DnsProvider::Cloudflare, DnsProvider::DigitalOcean]
    );
    let off: ConnectedDns<Store, Proxy> =
        ConnectedDns::new(Arc::new(Store(vec!["cloudflare_api_key"])), None);
    assert!(off.connected(PERSON).await.expect("listed").is_empty());
}

#[tokio::test]
async fn cloudflare_reads_and_creates_through_the_persons_account() {
    let (dns, proxy) = adapter(
        vec!["cloudflare_api_key"],
        Proxy::new(vec![
            (
                Method::GET,
                "/zones?name=example.com",
                200,
                json!({"success": true, "result": [{"id": "0123456789abcdef0123456789abcdef", "name": "example.com"}]}),
            ),
            (
                Method::GET,
                "/zones/0123456789abcdef0123456789abcdef/dns_records?name=",
                200,
                json!({"success": true, "result": [
                    {"type": "A", "name": "tools.example.com", "content": "203.0.113.7"},
                    {"type": "TXT", "name": "other.example.com", "content": "x"}
                ]}),
            ),
            (
                Method::POST,
                "/zones/0123456789abcdef0123456789abcdef/dns_records",
                200,
                json!({"success": true, "result": {"id": "r1"}}),
            ),
        ]),
    );
    let found = dns
        .records_at(
            PERSON,
            DnsProvider::Cloudflare,
            "example.com",
            "tools.example.com",
        )
        .await
        .expect("read");
    assert_eq!(
        found,
        vec![ExistingRecord {
            kind: "A".to_owned(),
            value: "203.0.113.7".to_owned()
        }]
    );

    dns.create(PERSON, DnsProvider::Cloudflare, "example.com", &cname())
        .await
        .expect("created");
    let sent = proxy.sent();
    let post = sent.last().expect("a post");
    assert_eq!(post.method, Method::POST);
    assert_eq!(
        post.url,
        "https://api.cloudflare.com/client/v4/zones/0123456789abcdef0123456789abcdef/dns_records"
    );
    assert_eq!(post.account, "ca_cloudflare_api_key");
    assert_eq!(
        post.body,
        Some(
            json!({"type": "CNAME", "name": "tools.example.com", "content": "sites.amalgament.com", "ttl": 1, "proxied": false})
        )
    );
    // Only reads and one create: never a PUT, PATCH or DELETE.
    assert!(
        sent.iter()
            .all(|request| request.method == Method::GET || request.method == Method::POST)
    );
}

#[tokio::test]
async fn vercel_and_digitalocean_use_names_relative_to_the_zone() {
    let (dns, proxy) = adapter(
        vec!["vercel", "digital_ocean"],
        Proxy::new(vec![
            (
                Method::GET,
                "api.vercel.com/v4/domains/example.com/records",
                200,
                json!({"records": [
                    {"name": "tools", "type": "CNAME", "value": "sites.amalgament.com"},
                    {"name": "", "type": "MX", "value": "mail.example.com"}
                ]}),
            ),
            (
                Method::POST,
                "api.vercel.com/v2/domains/example.com/records",
                200,
                json!({"uid": "rec_1"}),
            ),
            (
                Method::POST,
                "api.digitalocean.com/v2/domains/example.com/records",
                201,
                json!({"domain_record": {"id": 1}}),
            ),
        ]),
    );
    let found = dns
        .records_at(
            PERSON,
            DnsProvider::Vercel,
            "example.com",
            "tools.example.com",
        )
        .await
        .expect("read");
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].kind, "CNAME");

    dns.create(PERSON, DnsProvider::Vercel, "example.com", &cname())
        .await
        .expect("vercel");
    dns.create(PERSON, DnsProvider::DigitalOcean, "example.com", &cname())
        .await
        .expect("digitalocean");
    let sent = proxy.sent();
    let bodies: Vec<Value> = sent
        .iter()
        .filter_map(|request| request.body.clone())
        .collect();
    assert_eq!(bodies[0]["name"], "tools");
    assert_eq!(bodies[1]["name"], "tools");
    assert_eq!(bodies[1]["data"], "sites.amalgament.com.");
}

#[tokio::test]
async fn refusals_and_missing_zones_are_named() {
    let (dns, _) = adapter(
        vec!["cloudflare_api_key", "digital_ocean"],
        Proxy::new(vec![
            (
                Method::GET,
                "/zones?name=example.com",
                403,
                json!({"success": false, "errors": [{"message": "Authentication error"}]}),
            ),
            (
                Method::GET,
                "api.digitalocean.com",
                404,
                json!({"id": "not_found", "message": "The resource you were accessing could not be found."}),
            ),
        ]),
    );
    let refused = dns
        .records_at(
            PERSON,
            DnsProvider::Cloudflare,
            "example.com",
            "tools.example.com",
        )
        .await
        .expect_err("refused");
    assert!(
        matches!(&refused, ProviderRecordsError::Refused(text) if text.contains("permission to edit DNS")),
        "{refused}"
    );
    assert!(matches!(
        dns.records_at(
            PERSON,
            DnsProvider::DigitalOcean,
            "example.com",
            "tools.example.com"
        )
        .await,
        Err(ProviderRecordsError::NoZone(_))
    ));
    assert!(matches!(
        dns.records_at(
            PERSON,
            DnsProvider::Linode,
            "example.com",
            "tools.example.com"
        )
        .await,
        Err(ProviderRecordsError::NotConnected)
    ));
}

#[tokio::test]
async fn linode_finds_the_domain_by_filter() {
    let (dns, proxy) = adapter(
        vec!["linode"],
        Proxy::new(vec![
            (
                Method::GET,
                "/v4/domains/9/records",
                200,
                json!({"data": [{"name": "tools", "type": "TXT", "target": "abc"}]}),
            ),
            (
                Method::GET,
                "/v4/domains",
                200,
                json!({"data": [{"id": 9, "domain": "example.com"}]}),
            ),
        ]),
    );
    let found = dns
        .records_at(
            PERSON,
            DnsProvider::Linode,
            "example.com",
            "tools.example.com",
        )
        .await
        .expect("read");
    assert_eq!(found[0].value, "abc");
    assert!(proxy.sent().iter().any(|request| {
        request
            .url
            .ends_with("/v4/domains/9/records?page_size=500&page=1")
    }));
}

const ZONE_ID: &str = "0123456789abcdef0123456789abcdef";

fn cloudflare_zone() -> (Method, &'static str, u16, Value) {
    (
        Method::GET,
        "/zones?name=example.com",
        200,
        json!({"success": true, "result": [{"id": ZONE_ID, "name": "example.com"}]}),
    )
}

/// A record on a later page of the listing is still found, on every
/// provider that pages.
#[tokio::test]
async fn a_record_on_a_later_page_is_found() {
    let (dns, _) = adapter(
        vec!["cloudflare_api_key", "vercel", "linode"],
        Proxy::new(vec![
            cloudflare_zone(),
            (
                Method::GET,
                "&page=1",
                200,
                json!({"success": true, "result": [], "result_info": {"page": 1, "total_pages": 2}}),
            ),
            (
                Method::GET,
                "&page=2",
                200,
                json!({"success": true, "result": [{"type": "A", "name": "tools.example.com", "content": "203.0.113.7"}], "result_info": {"page": 2, "total_pages": 2}}),
            ),
            (
                Method::GET,
                "records?limit=100&until=1700000000000",
                200,
                json!({"records": [{"name": "tools", "type": "A", "value": "203.0.113.8"}], "pagination": {"next": null}}),
            ),
            (
                Method::GET,
                "api.vercel.com/v4/domains/example.com/records?limit=100",
                200,
                json!({"records": [], "pagination": {"next": 1700000000000_i64}}),
            ),
        ]),
    );
    let cloudflare = dns
        .records_at(
            PERSON,
            DnsProvider::Cloudflare,
            "example.com",
            "tools.example.com",
        )
        .await
        .expect("read");
    assert_eq!(cloudflare.len(), 1, "{cloudflare:?}");
    let vercel = dns
        .records_at(
            PERSON,
            DnsProvider::Vercel,
            "example.com",
            "tools.example.com",
        )
        .await
        .expect("read");
    assert_eq!(vercel.len(), 1, "{vercel:?}");
}

#[tokio::test]
async fn linode_filters_by_name_and_follows_pages() {
    let (dns, proxy) = adapter(
        vec!["linode"],
        Proxy::new(vec![
            (
                Method::GET,
                "/v4/domains/9/records?page_size=500&page=2",
                200,
                json!({"data": [{"name": "tools", "type": "CNAME", "target": "old.example.net"}], "page": 2, "pages": 2}),
            ),
            (
                Method::GET,
                "/v4/domains/9/records?page_size=500&page=1",
                200,
                json!({"data": [], "page": 1, "pages": 2}),
            ),
            (
                Method::GET,
                "/v4/domains",
                200,
                json!({"data": [{"id": 9, "domain": "example.com"}]}),
            ),
        ]),
    );
    let found = dns
        .records_at(
            PERSON,
            DnsProvider::Linode,
            "example.com",
            "tools.example.com",
        )
        .await
        .expect("read");
    assert_eq!(found[0].value, "old.example.net");
    assert_eq!(proxy.sent().len(), 3);
}

/// An answer without its list, or one that pages past what is read, is
/// refused: never read as "nothing there".
#[tokio::test]
async fn an_incomplete_listing_is_refused() {
    let (dns, _) = adapter(
        vec!["cloudflare_api_key", "vercel"],
        Proxy::new(vec![
            cloudflare_zone(),
            (
                Method::GET,
                "/dns_records?name=",
                200,
                json!({"success": true, "result_info": {"total_pages": 1}}),
            ),
            (
                Method::GET,
                "api.vercel.com",
                200,
                json!({"records": [], "pagination": {"next": 1}}),
            ),
        ]),
    );
    assert!(matches!(
        dns.records_at(PERSON, DnsProvider::Cloudflare, "example.com", "tools.example.com")
            .await,
        Err(ProviderRecordsError::Refused(text)) if text.contains("completely")
    ));
    // Every page answers "more": more pages than are read.
    assert!(matches!(
        dns.records_at(
            PERSON,
            DnsProvider::Vercel,
            "example.com",
            "tools.example.com"
        )
        .await,
        Err(ProviderRecordsError::Refused(_))
    ));
}

/// A record at the name whose type or value isn't text is kept, so it still
/// counts as something already there.
#[tokio::test]
async fn a_record_with_an_unreadable_type_or_value_is_kept() {
    let (dns, _) = adapter(
        vec!["digital_ocean"],
        Proxy::new(vec![(
            Method::GET,
            "api.digitalocean.com",
            200,
            json!({"domain_records": [
                {"name": "tools", "type": "MX", "data": null},
                {"name": "tools", "data": "x"},
                {"name": "other", "type": "A", "data": "203.0.113.7"}
            ]}),
        )]),
    );
    let found = dns
        .records_at(
            PERSON,
            DnsProvider::DigitalOcean,
            "example.com",
            "tools.example.com",
        )
        .await
        .expect("read");
    assert_eq!(
        found,
        vec![
            ExistingRecord {
                kind: "MX".to_owned(),
                value: "null".to_owned()
            },
            ExistingRecord {
                kind: UNKNOWN_RECORD_KIND.to_owned(),
                value: "x".to_owned()
            },
        ]
    );
}

#[tokio::test]
async fn a_zone_id_that_is_not_hex_is_never_put_in_a_path() {
    let (dns, proxy) = adapter(
        vec!["cloudflare_api_key"],
        Proxy::new(vec![(
            Method::GET,
            "/zones?name=example.com",
            200,
            json!({"success": true, "result": [{"id": "../../accounts", "name": "example.com"}]}),
        )]),
    );
    assert!(matches!(
        dns.records_at(
            PERSON,
            DnsProvider::Cloudflare,
            "example.com",
            "tools.example.com"
        )
        .await,
        Err(ProviderRecordsError::Refused(_))
    ));
    assert_eq!(proxy.sent().len(), 1);
}
