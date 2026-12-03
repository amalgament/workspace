use std::collections::BTreeMap;
use std::sync::Mutex;

use entity_access::domain::models::{Entity, EntityAccessAuth, EntityPermission, EntityType};
use macro_user_id::user_id::MacroUserIdStr;
use uuid::Uuid;

use super::*;
use crate::domain::models::DomainState;

const PERSON: &str = "macro|admin@example.com";
const HOST: &str = "tools.example.com";
const TARGET: &str = "sites.amalgament.com";

fn admin() -> EntityAccessReceipt<AdminTeamRole> {
    EntityAccessReceipt::try_new(
        EntityAccessAuth::Authenticated(MacroUserIdStr::try_from(PERSON.to_owned()).expect("user")),
        Entity {
            entity_id: Uuid::from_u128(7).to_string(),
            entity_type: EntityType::Team,
        },
        EntityPermission::TeamRole {
            role: entity_access::domain::models::TeamRole::Admin,
        },
    )
    .expect("admin receipt")
}

fn cname(name: &str, value: &str) -> DnsRecord {
    DnsRecord {
        kind: DnsRecordKind::Cname,
        name: name.to_owned(),
        value: value.to_owned(),
    }
}

fn txt(name: &str, value: &str) -> DnsRecord {
    DnsRecord {
        kind: DnsRecordKind::Txt,
        name: name.to_owned(),
        value: value.to_owned(),
    }
}

/// A domain service that answers one hostname's view and DNS host.
struct FakeDomains {
    view: Mutex<DomainView>,
    zone: Option<String>,
    nameservers: Vec<String>,
}

impl FakeDomains {
    fn new(records: Vec<DnsRecord>) -> Self {
        Self {
            view: Mutex::new(DomainView {
                hostname: HOST.to_owned(),
                state: DomainState::Pending,
                primary: true,
                ready: false,
                records,
                lines: Vec::new(),
            }),
            zone: Some("example.com".to_owned()),
            nameservers: vec!["ada.ns.cloudflare.com".to_owned()],
        }
    }

    fn at(mut self, zone: &str, nameservers: &[&str]) -> Self {
        self.zone = Some(zone.to_owned());
        self.nameservers = nameservers.iter().map(|ns| (*ns).to_owned()).collect();
        self
    }
}

impl DomainService for FakeDomains {
    async fn list(
        &self,
        _: EntityAccessReceipt<AdminTeamRole>,
    ) -> Result<Vec<DomainView>, DomainError> {
        Err(DomainError::Disabled)
    }
    async fn connect(
        &self,
        _: EntityAccessReceipt<AdminTeamRole>,
        _: &str,
    ) -> Result<DomainView, DomainError> {
        Err(DomainError::Disabled)
    }
    async fn status(
        &self,
        _: EntityAccessReceipt<AdminTeamRole>,
        hostname: &str,
    ) -> Result<DomainView, DomainError> {
        let view = self.view.lock().expect("lock").clone();
        if hostname == view.hostname {
            Ok(view)
        } else {
            Err(DomainError::NotConnected)
        }
    }
    async fn set_primary(
        &self,
        _: EntityAccessReceipt<AdminTeamRole>,
        _: &str,
    ) -> Result<DomainView, DomainError> {
        Err(DomainError::Disabled)
    }
    async fn remove(
        &self,
        _: EntityAccessReceipt<AdminTeamRole>,
        _: &str,
    ) -> Result<(), DomainError> {
        Err(DomainError::Disabled)
    }
    async fn dns_host(
        &self,
        _: EntityAccessReceipt<AdminTeamRole>,
        hostname: &str,
    ) -> Result<DnsHostView, DomainError> {
        Ok(DnsHostView::new(
            &Hostname::parse(hostname).ok_or(DomainError::Invalid)?,
            self.zone.clone(),
            self.nameservers.clone(),
        ))
    }
    async fn refresh_pending(&self) -> Result<usize, DomainError> {
        Ok(0)
    }
}

/// A provider account: records by name, and every write it was asked for.
#[derive(Default)]
struct FakeRecords {
    connected: Vec<DnsProvider>,
    existing: BTreeMap<String, Vec<ExistingRecord>>,
    created: Mutex<Vec<(DnsProvider, String, DnsRecord)>>,
    no_zone: bool,
}

impl FakeRecords {
    fn connected(providers: &[DnsProvider]) -> Self {
        Self {
            connected: providers.to_vec(),
            ..Self::default()
        }
    }

    fn with(mut self, name: &str, kind: &str, value: &str) -> Self {
        self.existing
            .entry(name.to_owned())
            .or_default()
            .push(ExistingRecord {
                kind: kind.to_owned(),
                value: value.to_owned(),
            });
        self
    }

    fn created(&self) -> Vec<(DnsProvider, String, DnsRecord)> {
        self.created.lock().expect("lock").clone()
    }
}

impl ProviderRecords for FakeRecords {
    async fn connected(&self, user: &str) -> Result<Vec<DnsProvider>, ProviderRecordsError> {
        assert_eq!(user, PERSON, "the person's own connection is used");
        Ok(self.connected.clone())
    }

    async fn records_at(
        &self,
        _: &str,
        _: DnsProvider,
        zone: &str,
        name: &str,
    ) -> Result<Vec<ExistingRecord>, ProviderRecordsError> {
        if self.no_zone {
            return Err(ProviderRecordsError::NoZone(zone.to_owned()));
        }
        Ok(self.existing.get(name).cloned().unwrap_or_default())
    }

    async fn create(
        &self,
        _: &str,
        provider: DnsProvider,
        zone: &str,
        record: &DnsRecord,
    ) -> Result<(), ProviderRecordsError> {
        self.created
            .lock()
            .expect("lock")
            .push((provider, zone.to_owned(), record.clone()));
        Ok(())
    }
}

#[tokio::test]
async fn the_needed_records_are_added_at_the_connected_provider() {
    let needed = vec![
        cname(HOST, TARGET),
        txt("_amalgament-challenge.tools.example.com", "abc123"),
    ];
    let domains = FakeDomains::new(needed.clone());
    let records = FakeRecords::connected(&[DnsProvider::Cloudflare]);

    let added = add_records(&domains, &records, admin(), HOST, &needed)
        .await
        .expect("added");

    assert_eq!(added.provider, "Cloudflare");
    assert_eq!(added.added.len(), 2);
    assert!(added.already_there.is_empty());
    let created = records.created();
    assert_eq!(created.len(), 2);
    assert!(
        created.iter().all(
            |(provider, zone, _)| *provider == DnsProvider::Cloudflare && zone == "example.com"
        )
    );
}

#[tokio::test]
async fn only_the_exact_records_the_hostname_needs_are_written() {
    let needed = vec![cname(HOST, TARGET)];
    let domains = FakeDomains::new(needed);
    let records = FakeRecords::connected(&[DnsProvider::Cloudflare]);

    // A different value, an extra record, or a missing one: nothing written.
    for asked in [
        vec![cname(HOST, "evil.example.net")],
        vec![cname(HOST, TARGET), txt("example.com", "v=spf1 -all")],
        vec![],
    ] {
        let error = add_records(&domains, &records, admin(), HOST, &asked)
            .await
            .expect_err("refused");
        assert!(
            matches!(&error, DnsSetupError::NotTheNeededRecords { needed, .. } if needed.len() == 1),
            "{error}"
        );
        assert!(
            error
                .to_string()
                .contains("CNAME tools.example.com = sites.amalgament.com")
        );
    }
    assert!(records.created().is_empty());

    // Case and a trailing dot don't make a record different.
    add_records(
        &domains,
        &records,
        admin(),
        HOST,
        &[cname("Tools.Example.com.", "SITES.amalgament.com.")],
    )
    .await
    .expect("same record");
    assert_eq!(records.created().len(), 1);
}

#[tokio::test]
async fn the_apex_and_names_outside_the_hostname_are_never_written() {
    // The hostname is its zone's apex: the main site and email live there.
    let apex = FakeDomains::new(vec![cname("example.com", TARGET)])
        .at("example.com", &["ada.ns.cloudflare.com"]);
    {
        let mut view = apex.view.lock().expect("lock");
        view.hostname = "example.com".to_owned();
    }
    let records = FakeRecords::connected(&[DnsProvider::Cloudflare]);
    let error = add_records(
        &apex,
        &records,
        admin(),
        "example.com",
        &[cname("example.com", TARGET)],
    )
    .await
    .expect_err("apex refused");
    assert!(matches!(error, DnsSetupError::ApexRefused(_)), "{error}");

    // A TXT the service asked for at another name (never expected, but the
    // rule holds on its own).
    let stray = vec![cname(HOST, TARGET), txt("_dmarc.example.com", "v=DMARC1")];
    let domains = FakeDomains::new(stray.clone());
    let error = add_records(&domains, &records, admin(), HOST, &stray)
        .await
        .expect_err("outside refused");
    assert!(
        matches!(error, DnsSetupError::OutsideTheHostname(_)),
        "{error}"
    );

    // A nested name under the hostname is not one of its own either.
    let nested = vec![txt("_a._b.tools.example.com", "x")];
    let domains = FakeDomains::new(nested.clone());
    assert!(matches!(
        add_records(&domains, &records, admin(), HOST, &nested).await,
        Err(DnsSetupError::OutsideTheHostname(_))
    ));
    assert!(records.created().is_empty());
}

#[tokio::test]
async fn a_name_that_holds_something_else_is_left_alone() {
    let needed = vec![cname(HOST, TARGET)];
    let domains = FakeDomains::new(needed.clone());
    let records = FakeRecords::connected(&[DnsProvider::Cloudflare]).with(HOST, "A", "203.0.113.7");

    let error = add_records(&domains, &records, admin(), HOST, &needed)
        .await
        .expect_err("taken");
    assert!(
        matches!(&error, DnsSetupError::NameTaken { kinds, .. } if kinds == "A"),
        "{error}"
    );
    assert!(error.to_string().contains("Nothing was changed or deleted"));
    assert!(records.created().is_empty());

    // An old CNAME pointing elsewhere is not replaced either.
    let records = FakeRecords::connected(&[DnsProvider::Cloudflare]).with(
        HOST,
        "CNAME",
        "old-site.example.net",
    );
    assert!(matches!(
        add_records(&domains, &records, admin(), HOST, &needed).await,
        Err(DnsSetupError::NameTaken { .. })
    ));
    assert!(records.created().is_empty());
}

#[tokio::test]
async fn a_record_already_in_place_is_not_written_twice() {
    let needed = vec![
        cname(HOST, TARGET),
        txt("_amalgament-challenge.tools.example.com", "abc123"),
    ];
    let domains = FakeDomains::new(needed.clone());
    let records = FakeRecords::connected(&[DnsProvider::Cloudflare])
        .with(HOST, "cname", "sites.amalgament.com.")
        // Another TXT at the challenge name does not block ours.
        .with("_amalgament-challenge.tools.example.com", "TXT", "other");

    let added = add_records(&domains, &records, admin(), HOST, &needed)
        .await
        .expect("added");
    assert_eq!(added.already_there, vec![cname(HOST, TARGET)]);
    assert_eq!(added.added.len(), 1);
    assert_eq!(records.created().len(), 1);
}

#[tokio::test]
async fn no_connection_asks_for_one_and_an_unsupported_host_gets_the_records() {
    let needed = vec![cname(HOST, TARGET)];
    let domains = FakeDomains::new(needed.clone());
    let none = FakeRecords::connected(&[DnsProvider::Vercel]);
    let error = add_records(&domains, &none, admin(), HOST, &needed)
        .await
        .expect_err("not connected");
    assert!(matches!(
        error,
        DnsSetupError::NotConnected(DnsProvider::Cloudflare)
    ));
    let text = error.to_string();
    assert!(
        text.contains("StartConnection with app cloudflare_api_key"),
        "{text}"
    );

    let godaddy = FakeDomains::new(needed.clone()).at("example.com", &["ns51.domaincontrol.com"]);
    let error = add_records(&godaddy, &none, admin(), HOST, &needed)
        .await
        .expect_err("unsupported");
    let text = error.to_string();
    assert!(matches!(error, DnsSetupError::Unsupported { .. }));
    assert!(text.contains("GoDaddy") && text.contains(TARGET), "{text}");
    assert!(none.created().is_empty());
}

#[tokio::test]
async fn a_live_hostname_or_a_missing_zone_writes_nothing() {
    let needed = vec![cname(HOST, TARGET)];
    let domains = FakeDomains::new(needed.clone());
    domains.view.lock().expect("lock").ready = true;
    let records = FakeRecords::connected(&[DnsProvider::Cloudflare]);
    assert!(matches!(
        add_records(&domains, &records, admin(), HOST, &needed).await,
        Err(DnsSetupError::AlreadyLive(_))
    ));

    let domains = FakeDomains::new(needed.clone());
    let records = FakeRecords {
        no_zone: true,
        ..FakeRecords::connected(&[DnsProvider::Cloudflare])
    };
    assert!(matches!(
        add_records(&domains, &records, admin(), HOST, &needed).await,
        Err(DnsSetupError::NoZone { .. })
    ));

    assert!(matches!(
        add_records(&domains, &records, admin(), "other.example.com", &needed).await,
        Err(DnsSetupError::Domain(DomainError::NotConnected))
    ));
    assert!(records.created().is_empty());
}

#[test]
fn messages_have_no_em_dashes() {
    let errors = [
        DnsSetupError::NotConnected(DnsProvider::Vercel).to_string(),
        DnsSetupError::ApexRefused("example.com".to_owned()).to_string(),
        DnsSetupError::Unsupported {
            hostname: HOST.to_owned(),
            host: "Hover".to_owned(),
            records: vec![cname(HOST, TARGET)],
        }
        .to_string(),
    ];
    for text in errors {
        assert!(!text.contains('\u{2014}'), "{text}");
    }
}
