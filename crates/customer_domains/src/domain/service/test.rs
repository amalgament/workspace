use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;

use entity_access::domain::models::{Entity, EntityAccessAuth, EntityPermission, EntityType};
use macro_user_id::user_id::MacroUserIdStr;

use super::*;
use crate::domain::models::RouteTarget;

const TEAM: Uuid = Uuid::from_u128(0x7);
const OTHER_TEAM: Uuid = Uuid::from_u128(0x8);

#[derive(Default)]
struct FakeRepo(Mutex<BTreeMap<Hostname, DomainRecord>>);

impl DomainRepo for FakeRepo {
    type Err = std::io::Error;

    async fn claim(&self, record: &DomainRecord) -> Result<DomainRecord, Self::Err> {
        let mut all = self.0.lock().expect("lock");
        Ok(all
            .entry(record.hostname.clone())
            .or_insert_with(|| record.clone())
            .clone())
    }

    async fn get(&self, hostname: &Hostname) -> Result<Option<DomainRecord>, Self::Err> {
        Ok(self.0.lock().expect("lock").get(hostname).cloned())
    }

    async fn for_team(&self, team_id: Uuid) -> Result<Vec<DomainRecord>, Self::Err> {
        Ok(self
            .0
            .lock()
            .expect("lock")
            .values()
            .filter(|record| record.team_id == team_id)
            .cloned()
            .collect())
    }

    async fn pending(&self, _limit: i64) -> Result<Vec<DomainRecord>, Self::Err> {
        Ok(self
            .0
            .lock()
            .expect("lock")
            .values()
            .filter(|record| record.state == DomainState::Pending)
            .cloned()
            .collect())
    }

    async fn set_custom_hostname_id(&self, hostname: &Hostname, id: &str) -> Result<(), Self::Err> {
        if let Some(record) = self.0.lock().expect("lock").get_mut(hostname) {
            record.custom_hostname_id = Some(id.to_owned());
        }
        Ok(())
    }

    async fn set_state(&self, hostname: &Hostname, state: DomainState) -> Result<(), Self::Err> {
        if let Some(record) = self.0.lock().expect("lock").get_mut(hostname) {
            record.state = state;
        }
        Ok(())
    }

    async fn set_primary(&self, team_id: Uuid, hostname: &Hostname) -> Result<(), Self::Err> {
        for record in self.0.lock().expect("lock").values_mut() {
            if record.team_id == team_id {
                record.primary = &record.hostname == hostname;
            }
        }
        Ok(())
    }

    async fn remove(&self, hostname: &Hostname) -> Result<(), Self::Err> {
        self.0.lock().expect("lock").remove(hostname);
        Ok(())
    }
}

#[derive(Default)]
struct FakeEdge {
    /// Hostnames Cloudflare serves with a certificate.
    ready: Mutex<BTreeSet<String>>,
    routes: Mutex<BTreeMap<String, RouteRecord>>,
    listed: Mutex<BTreeSet<String>>,
    full: Mutex<bool>,
    deleted: Mutex<Vec<String>>,
    /// Cloudflare answers nothing about hostnames.
    down: Mutex<bool>,
}

impl Edge for FakeEdge {
    async fn create_hostname(
        &self,
        hostname: &Hostname,
    ) -> Result<EdgeHostname, rootcause::Report> {
        Ok(EdgeHostname {
            id: format!("ch-{hostname}"),
            status: "pending".to_owned(),
            ..EdgeHostname::default()
        })
    }

    async fn hostname(&self, id: &str) -> Result<Option<EdgeHostname>, rootcause::Report> {
        if *self.down.lock().expect("lock") {
            return Err(rootcause::report!("cloudflare is down").into_dynamic());
        }
        let host = id.trim_start_matches("ch-").to_owned();
        if self.deleted.lock().expect("lock").contains(&id.to_owned()) {
            return Ok(None);
        }
        let ready = self.ready.lock().expect("lock").contains(&host);
        Ok(Some(EdgeHostname {
            id: id.to_owned(),
            status: if ready { "active" } else { "pending" }.to_owned(),
            ssl_status: Some(
                if ready {
                    "active"
                } else {
                    "pending_validation"
                }
                .to_owned(),
            ),
            ssl_txt: Vec::new(),
            errors: Vec::new(),
        }))
    }

    async fn delete_hostname(&self, id: &str) -> Result<(), rootcause::Report> {
        self.deleted.lock().expect("lock").push(id.to_owned());
        Ok(())
    }

    async fn put_route(
        &self,
        hostname: &Hostname,
        route: &RouteRecord,
    ) -> Result<(), rootcause::Report> {
        self.routes
            .lock()
            .expect("lock")
            .insert(hostname.to_string(), route.clone());
        Ok(())
    }

    async fn delete_route(&self, hostname: &Hostname) -> Result<(), rootcause::Report> {
        self.routes.lock().expect("lock").remove(hostname.as_str());
        Ok(())
    }

    async fn list_challenge_host(
        &self,
        hostname: &Hostname,
    ) -> Result<ChallengeHost, rootcause::Report> {
        if *self.full.lock().expect("lock") {
            return Ok(ChallengeHost::Full);
        }
        self.listed
            .lock()
            .expect("lock")
            .insert(hostname.to_string());
        Ok(ChallengeHost::Listed)
    }

    async fn unlist_challenge_host(&self, hostname: &Hostname) -> Result<(), rootcause::Report> {
        self.listed.lock().expect("lock").remove(hostname.as_str());
        Ok(())
    }
}

#[derive(Default)]
struct FakeDns {
    cnames: Mutex<BTreeMap<String, Vec<String>>>,
    txt: Mutex<BTreeMap<String, Vec<String>>>,
    ns: Mutex<BTreeMap<String, Vec<String>>>,
}

impl Dns for FakeDns {
    async fn cname_chain(&self, hostname: &Hostname) -> Result<Vec<String>, rootcause::Report> {
        Ok(self
            .cnames
            .lock()
            .expect("lock")
            .get(hostname.as_str())
            .cloned()
            .unwrap_or_default())
    }

    async fn txt(&self, name: &str) -> Result<Vec<String>, rootcause::Report> {
        Ok(self
            .txt
            .lock()
            .expect("lock")
            .get(name)
            .cloned()
            .unwrap_or_default())
    }

    async fn nameservers(&self, name: &str) -> Result<Vec<String>, rootcause::Report> {
        Ok(self
            .ns
            .lock()
            .expect("lock")
            .get(name)
            .cloned()
            .unwrap_or_default())
    }
}

type Service = Domains<FakeRepo, FakeEdge, FakeDns>;

fn service_with(enabled: bool) -> Service {
    Domains::new(
        FakeRepo::default(),
        FakeEdge::default(),
        FakeDns::default(),
        DomainsConfig {
            enabled,
            cname_target: "sites.amalgament.com".to_owned(),
            protected_suffixes: vec!["amalgament.com".to_owned()],
            route: RouteTarget {
                script: "p-published-apps".to_owned(),
                project: "published-apps".to_owned(),
                env: "prod".to_owned(),
                deployment: "0".repeat(32),
                allow: Vec::new(),
            },
        },
    )
}

fn service() -> Service {
    service_with(true)
}

fn admin(team: Uuid) -> EntityAccessReceipt<AdminTeamRole> {
    EntityAccessReceipt::try_new(
        EntityAccessAuth::Authenticated(
            MacroUserIdStr::try_from("macro|admin@test.com".to_owned()).expect("user"),
        ),
        Entity {
            entity_id: team.to_string(),
            entity_type: EntityType::Team,
        },
        EntityPermission::TeamRole {
            role: entity_access::domain::models::TeamRole::Admin,
        },
    )
    .expect("admin receipt")
}

fn make_ready(service: &Service, host: &str) {
    service
        .edge
        .ready
        .lock()
        .expect("lock")
        .insert(host.to_owned());
}

#[test]
fn hostnames_are_normalized_and_checked() {
    assert_eq!(
        Hostname::parse(" Tools.Example.COM. ").map(String::from),
        Some("tools.example.com".to_owned())
    );
    for bad in [
        "localhost",
        "10.0.0.1",
        "*.example.com",
        "a_b.example.com",
        "https://x.com",
        "ex ample.com",
        "-a.example.com",
    ] {
        assert_eq!(Hostname::parse(bad), None, "{bad}");
    }
    let host = Hostname::parse("app.amalgament.com").expect("host");
    assert!(host.is_under("amalgament.com"));
    assert!(
        !Hostname::parse("notamalgament.com")
            .expect("host")
            .is_under("amalgament.com")
    );
}

#[tokio::test]
async fn connecting_answers_the_record_and_goes_live_once_proven() {
    let service = service();
    let view = service
        .connect(admin(TEAM), "Tools.Example.com")
        .await
        .expect("connected");
    assert_eq!(view.state, DomainState::Pending);
    assert!(view.primary);
    assert!(!view.ready);
    assert_eq!(
        view.records,
        vec![DnsRecord {
            kind: DnsRecordKind::Cname,
            name: "tools.example.com".to_owned(),
            value: "sites.amalgament.com".to_owned(),
        }]
    );
    assert!(service.edge.routes.lock().expect("lock").is_empty());
    assert_eq!(
        primary_host_in(&service.repo, TEAM).await.expect("primary"),
        None,
        "a pending hostname serves nothing"
    );

    make_ready(&service, "tools.example.com");
    assert_eq!(service.refresh_pending().await.expect("refreshed"), 1);
    let route = service.edge.routes.lock().expect("lock")["tools.example.com"].clone();
    assert_eq!(route.team, TEAM.to_string());
    assert_eq!(route.script, "p-published-apps");
    assert!(
        service
            .edge
            .listed
            .lock()
            .expect("lock")
            .contains("tools.example.com")
    );
    let host = Hostname::parse("tools.example.com").expect("host");
    assert!(serves_in(&service.repo, TEAM, &host).await.expect("serves"));
    assert!(
        !serves_in(&service.repo, OTHER_TEAM, &host)
            .await
            .expect("serves")
    );
    assert_eq!(
        primary_host_in(&service.repo, TEAM).await.expect("primary"),
        Some(host)
    );
}

#[tokio::test]
async fn our_own_and_platform_names_are_refused() {
    let service = service();
    for host in [
        "app.amalgament.com",
        "x.sites.amalgament.com",
        "me.workers.dev",
    ] {
        assert!(matches!(
            service.connect(admin(TEAM), host).await,
            Err(DomainError::NotAllowed)
        ));
    }
    assert!(matches!(
        service.connect(admin(TEAM), "not a host").await,
        Err(DomainError::Invalid)
    ));
    assert!(matches!(
        service_with(false)
            .connect(admin(TEAM), "tools.example.com")
            .await,
        Err(DomainError::Disabled)
    ));
}

#[tokio::test]
async fn another_business_cannot_take_or_see_a_hostname() {
    let service = service();
    service
        .connect(admin(TEAM), "tools.example.com")
        .await
        .expect("connected");
    assert!(matches!(
        service
            .connect(admin(OTHER_TEAM), "tools.example.com")
            .await,
        Err(DomainError::Taken)
    ));
    assert!(matches!(
        service.status(admin(OTHER_TEAM), "tools.example.com").await,
        Err(DomainError::NotConnected)
    ));
    assert!(matches!(
        service.remove(admin(OTHER_TEAM), "tools.example.com").await,
        Err(DomainError::NotConnected)
    ));
}

#[tokio::test]
async fn an_unproven_claim_lapses() {
    let service = service();
    service
        .connect(admin(TEAM), "tools.example.com")
        .await
        .expect("connected");
    let host = Hostname::parse("tools.example.com").expect("host");
    service
        .repo
        .0
        .lock()
        .expect("lock")
        .get_mut(&host)
        .expect("held")
        .added_at = Utc::now() - Duration::hours(PENDING_CLAIM_HOURS + 1);
    let view = service
        .connect(admin(OTHER_TEAM), "tools.example.com")
        .await
        .expect("taken over");
    assert_eq!(view.state, DomainState::Pending);
    assert_eq!(
        service
            .repo
            .get(&host)
            .await
            .expect("get")
            .map(|record| record.team_id),
        Some(OTHER_TEAM)
    );
}

#[tokio::test]
async fn a_hostname_already_pointing_at_us_needs_our_txt_record() {
    let service = service();
    service.dns.cnames.lock().expect("lock").insert(
        "tools.example.com".to_owned(),
        vec!["sites.amalgament.com".to_owned()],
    );
    let view = service
        .connect(admin(TEAM), "tools.example.com")
        .await
        .expect("connected");
    let challenge = view
        .records
        .iter()
        .find(|record| record.kind == DnsRecordKind::Txt)
        .cloned()
        .expect("challenge record");
    assert_eq!(challenge.name, "_amalgament-challenge.tools.example.com");
    make_ready(&service, "tools.example.com");
    assert!(
        !service
            .status(admin(TEAM), "tools.example.com")
            .await
            .expect("status")
            .ready
    );
    service
        .dns
        .txt
        .lock()
        .expect("lock")
        .insert(challenge.name.clone(), vec![challenge.value.clone()]);
    assert!(
        service
            .status(admin(TEAM), "tools.example.com")
            .await
            .expect("status")
            .ready
    );
}

#[tokio::test]
async fn a_hostname_that_stops_being_proven_stops_being_served() {
    let service = service();
    service
        .connect(admin(TEAM), "tools.example.com")
        .await
        .expect("connected");
    make_ready(&service, "tools.example.com");
    assert!(
        service
            .status(admin(TEAM), "tools.example.com")
            .await
            .expect("status")
            .ready
    );
    service.edge.ready.lock().expect("lock").clear();
    let view = service
        .status(admin(TEAM), "tools.example.com")
        .await
        .expect("status");
    assert_eq!(view.state, DomainState::Pending);
    assert!(service.edge.routes.lock().expect("lock").is_empty());
}

#[tokio::test]
async fn a_full_visitor_check_keeps_the_hostname_off_the_air() {
    let service = service();
    service
        .connect(admin(TEAM), "tools.example.com")
        .await
        .expect("connected");
    make_ready(&service, "tools.example.com");
    *service.edge.full.lock().expect("lock") = true;
    let view = service
        .status(admin(TEAM), "tools.example.com")
        .await
        .expect("status");
    assert!(!view.ready);
    assert_eq!(view.state, DomainState::Pending);
    assert!(service.edge.routes.lock().expect("lock").is_empty());
}

#[tokio::test]
async fn only_a_live_hostname_is_primary_and_removing_it_moves_primary() {
    let service = service();
    service
        .connect(admin(TEAM), "a.example.com")
        .await
        .expect("connected");
    service
        .connect(admin(TEAM), "b.example.com")
        .await
        .expect("connected");
    assert!(matches!(
        service.set_primary(admin(TEAM), "b.example.com").await,
        Err(DomainError::NotReady)
    ));
    make_ready(&service, "b.example.com");
    service
        .status(admin(TEAM), "b.example.com")
        .await
        .expect("status");
    assert!(
        service
            .set_primary(admin(TEAM), "b.example.com")
            .await
            .expect("primary")
            .primary
    );
    service
        .remove(admin(TEAM), "b.example.com")
        .await
        .expect("removed");
    assert!(
        !service
            .edge
            .routes
            .lock()
            .expect("lock")
            .contains_key("b.example.com")
    );
    assert!(
        service
            .edge
            .deleted
            .lock()
            .expect("lock")
            .contains(&"ch-b.example.com".to_owned())
    );
    let left = service.list(admin(TEAM)).await.expect("list");
    assert_eq!(left.len(), 1);
    assert!(left[0].primary);
}

#[tokio::test]
async fn the_list_loads_when_cloudflare_cannot_answer() {
    let service = service();
    service
        .connect(admin(TEAM), "tools.example.com")
        .await
        .expect("connected");
    make_ready(&service, "tools.example.com");
    assert_eq!(service.refresh_pending().await.expect("refreshed"), 1);
    service
        .connect(admin(TEAM), "docs.example.com")
        .await
        .expect("connected");

    *service.edge.down.lock().expect("lock") = true;
    let listed = service
        .list(admin(TEAM))
        .await
        .expect("the list still loads");

    assert_eq!(listed.len(), 2);
    let live = listed
        .iter()
        .find(|view| view.hostname == "tools.example.com")
        .expect("live hostname");
    assert!(live.ready && live.records.is_empty());
    let pending = listed
        .iter()
        .find(|view| view.hostname == "docs.example.com")
        .expect("pending hostname");
    assert!(!pending.ready);
    assert_eq!(pending.records[0].value, "sites.amalgament.com");
    // Nothing goes off the air because a check failed.
    assert!(
        service
            .edge
            .routes
            .lock()
            .expect("lock")
            .contains_key("tools.example.com")
    );
}

#[tokio::test]
async fn the_dns_host_comes_from_the_nearest_zone_with_nameservers() {
    let service = service();
    service.dns.ns.lock().expect("lock").insert(
        "example.com".to_owned(),
        vec!["ada.ns.cloudflare.com".to_owned()],
    );

    let view = service
        .dns_host(admin(TEAM), "a.tools.example.com")
        .await
        .expect("dns host");
    assert_eq!(view.zone.as_deref(), Some("example.com"));
    assert_eq!(view.host_name.as_deref(), Some("Cloudflare"));
    assert!(view.provider.is_some());

    let unknown = service
        .dns_host(admin(TEAM), "tools.example.org")
        .await
        .expect("dns host");
    assert_eq!(unknown.zone, None);
    assert_eq!(unknown.provider, None);

    assert!(matches!(
        service.dns_host(admin(TEAM), "apps.amalgament.com").await,
        Err(DomainError::NotAllowed)
    ));
}
