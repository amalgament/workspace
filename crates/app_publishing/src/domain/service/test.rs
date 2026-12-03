use std::collections::{BTreeSet, HashMap};
use std::sync::Mutex;

use chrono::{DateTime, TimeZone, Utc};
use entity_access::domain::models::{
    AccessLevel, Entity, EntityAccessAuth, EntityPermission, EntityType,
};
use macro_user_id::user_id::MacroUserIdStr;
use models_databases::{CellValue, CellWrite, ColumnId};
use workspace_apps::domain::models::{
    App, AppAction, AppActionFixedCell, AppActionInput, AppActionKind, AppManifest, AppSource,
    DeclaredDatabase, NamedQuery, SampledColumn, TableSample,
};
use workspace_query::{QueryFilters, QueryKind, QuerySpec, RecordSource};

use super::*;
use crate::domain::models::{StoredCode, VersionAuthor};
use crate::domain::policy::{PersonalRight, PublishError, Refusal};
use crate::domain::visitor_reach::UnavailableCall;

const APP: Uuid = Uuid::from_u128(0xa1);
const LISTINGS_DB: Uuid = Uuid::from_u128(0xd1);
const LISTINGS: Uuid = Uuid::from_u128(0xd2);
const REQUESTS_DB: Uuid = Uuid::from_u128(0xd3);
const REQUESTS: Uuid = Uuid::from_u128(0xd4);
const NAME_COLUMN: Uuid = Uuid::from_u128(0xc1);
const STATUS_COLUMN: Uuid = Uuid::from_u128(0xc2);
const INVITED: &str = "guest@example.com";
const TEAMMATE: &str = "macro|teammate@example.com";
const NAMELESS: &str = "macro|nameless@example.com";

fn owner() -> MacroUserIdStr<'static> {
    MacroUserIdStr::try_from("macro|owner@test.com".to_owned()).expect("user id")
}

fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 11, 20, 12, 0, 0)
        .single()
        .expect("time")
}

fn manifest() -> AppManifest {
    AppManifest {
        reads: vec![DeclaredDatabase {
            database_id: LISTINGS_DB,
            table_ids: vec![LISTINGS],
            name: String::new(),
        }],
        writes: vec![DeclaredDatabase {
            database_id: REQUESTS_DB,
            table_ids: vec![REQUESTS],
            name: String::new(),
        }],
        ..AppManifest::default()
    }
}

fn version(manifest: AppManifest) -> AppVersion {
    AppVersion {
        version: 3,
        source: AppSource {
            html: "<p>hi</p>".to_owned(),
            css: String::new(),
            js: String::new(),
        },
        queries: vec![NamedQuery {
            name: "listings".to_owned(),
            query: QuerySpec {
                source: RecordSource::DatabaseRows { table_id: LISTINGS },
                filters: QueryFilters::default(),
                query: QueryKind::Count,
            },
        }],
        manifest,
        note: String::new(),
        created_by: owner().as_ref().to_owned(),
        created_at: now(),
    }
}

#[derive(Default)]
struct FakeRepo {
    publications: Mutex<HashMap<Uuid, Publication>>,
    codes: Mutex<HashMap<(Uuid, String), StoredCode>>,
    visitors: Mutex<HashMap<Vec<u8>, StoredVisitor>>,
    kept: Mutex<HashMap<Uuid, String>>,
}

impl PublicationRepo for FakeRepo {
    type Err = std::io::Error;

    async fn save(&self, publication: &Publication) -> Result<Publication, Self::Err> {
        self.publications
            .lock()
            .expect("lock")
            .insert(publication.app_id, publication.clone());
        self.kept
            .lock()
            .expect("lock")
            .entry(publication.app_id)
            .or_insert_with(|| publication.slug.clone());
        self.codes.lock().expect("lock").clear();
        self.visitors.lock().expect("lock").clear();
        Ok(publication.clone())
    }

    async fn by_app(&self, app_id: Uuid) -> Result<Option<Publication>, Self::Err> {
        Ok(self
            .publications
            .lock()
            .expect("lock")
            .get(&app_id)
            .cloned())
    }

    async fn by_slug(&self, slug: &str) -> Result<Option<Publication>, Self::Err> {
        Ok(self
            .publications
            .lock()
            .expect("lock")
            .values()
            .find(|publication| publication.slug == slug)
            .cloned())
    }

    async fn home_of(&self, team_id: Uuid) -> Result<Option<Publication>, Self::Err> {
        Ok(self
            .publications
            .lock()
            .expect("lock")
            .values()
            .find(|publication| publication.team_id == Some(team_id) && publication.home)
            .cloned())
    }

    async fn kept_slug(&self, app_id: Uuid) -> Result<Option<String>, Self::Err> {
        Ok(self.kept.lock().expect("lock").get(&app_id).cloned())
    }

    async fn delete(&self, app_id: Uuid) -> Result<bool, Self::Err> {
        Ok(self
            .publications
            .lock()
            .expect("lock")
            .remove(&app_id)
            .is_some())
    }

    async fn put_code(
        &self,
        publication_id: Uuid,
        email: &str,
        code_hash: &[u8],
        expires_at: DateTime<Utc>,
    ) -> Result<(), Self::Err> {
        self.codes.lock().expect("lock").insert(
            (publication_id, email.to_owned()),
            StoredCode {
                code_hash: code_hash.to_vec(),
                expires_at,
                tries: 0,
            },
        );
        Ok(())
    }

    async fn try_code(
        &self,
        publication_id: Uuid,
        email: &str,
    ) -> Result<Option<StoredCode>, Self::Err> {
        let mut codes = self.codes.lock().expect("lock");
        Ok(codes
            .get_mut(&(publication_id, email.to_owned()))
            .map(|code| {
                code.tries += 1;
                code.clone()
            }))
    }

    async fn delete_code(&self, publication_id: Uuid, email: &str) -> Result<(), Self::Err> {
        self.codes
            .lock()
            .expect("lock")
            .remove(&(publication_id, email.to_owned()));
        Ok(())
    }

    async fn put_visitor(
        &self,
        token_hash: &[u8],
        visitor: &StoredVisitor,
    ) -> Result<(), Self::Err> {
        self.visitors
            .lock()
            .expect("lock")
            .insert(token_hash.to_vec(), visitor.clone());
        Ok(())
    }

    async fn visitor(&self, token_hash: &[u8]) -> Result<Option<StoredVisitor>, Self::Err> {
        Ok(self.visitors.lock().expect("lock").get(token_hash).cloned())
    }

    async fn names(&self, user_ids: &[String]) -> Result<HashMap<String, String>, Self::Err> {
        // One teammate has a name; any other person has none.
        Ok(user_ids
            .iter()
            .filter(|user_id| user_id.as_str() == TEAMMATE)
            .map(|user_id| (user_id.clone(), "Ada Lovelace".to_owned()))
            .collect())
    }
}

struct FakeApps {
    manifest: Mutex<AppManifest>,
    /// Who saved the current version; the owner unless a test says.
    author: Mutex<Option<String>>,
    /// The rights the owner allowed, if any.
    consent: Mutex<Option<AppManifest>>,
    /// The current version's script, when a test sets one.
    js: Mutex<Option<String>>,
    /// Who saved versions 1 and 2, when not the owner.
    earlier_authors: Mutex<HashMap<i32, String>>,
}

impl PublishableApps for FakeApps {
    async fn app(&self, app_id: Uuid) -> Result<Option<App>, rootcause::Report> {
        Ok((app_id == APP).then(|| App {
            id: APP,
            name: "Listings".to_owned(),
            user_id: owner(),
            team_id: Some(TEAM),
            current_version: 3,
            created_at: now(),
            updated_at: now(),
        }))
    }

    async fn version(
        &self,
        app_id: Uuid,
        version_number: i32,
    ) -> Result<Option<AppVersion>, rootcause::Report> {
        Ok((app_id == APP && version_number == 3).then(|| {
            let mut stored = version(self.manifest.lock().expect("lock").clone());
            if let Some(author) = self.author.lock().expect("lock").clone() {
                stored.created_by = author;
            }
            if let Some(js) = self.js.lock().expect("lock").clone() {
                stored.source.js = js;
            }
            stored
        }))
    }

    async fn versions(&self, app_id: Uuid) -> Result<Vec<AppVersion>, rootcause::Report> {
        let mut versions = Vec::new();
        for number in [3, 2, 1] {
            let Some(mut stored) = self.version(app_id, 3).await? else {
                continue;
            };
            stored.version = number;
            if let Some(author) = self.earlier_authors.lock().expect("lock").get(&number) {
                stored.created_by = author.clone();
            }
            if number != 3
                && !self
                    .earlier_authors
                    .lock()
                    .expect("lock")
                    .contains_key(&number)
            {
                stored.created_by = owner().as_ref().to_owned();
            }
            versions.push(stored);
        }
        Ok(versions)
    }

    async fn consent(
        &self,
        app_id: Uuid,
        user: &MacroUserIdStr<'static>,
    ) -> Result<Option<AppManifest>, rootcause::Report> {
        Ok((app_id == APP && *user == owner())
            .then(|| self.consent.lock().expect("lock").clone())
            .flatten())
    }
}

#[derive(Default)]
struct FakeData {
    calls: Mutex<Vec<String>>,
}

impl PrincipalData for FakeData {
    async fn run_query(
        &self,
        principal: &Principal,
        query: &NamedQuery,
    ) -> Result<QueryResult, AppDataError> {
        assert_eq!(principal.owner_id, owner());
        self.calls
            .lock()
            .expect("lock")
            .push(format!("query {}", query.name));
        Err(AppDataError::Refused(format!("ran {}", query.name)))
    }

    async fn add_row(
        &self,
        principal: &Principal,
        _database_id: Uuid,
        table_id: Uuid,
        cells: Vec<CellWrite>,
    ) -> Result<Option<Uuid>, AppDataError> {
        assert_eq!(principal.app_id, APP);
        self.calls
            .lock()
            .expect("lock")
            .push(format!("add {table_id} {}", cells.len()));
        Ok(Some(Uuid::from_u128(0xf00)))
    }

    async fn table(
        &self,
        principal: &Principal,
        database_id: Uuid,
        table_id: Uuid,
        _labeled: bool,
    ) -> Result<Option<TableSample>, AppDataError> {
        assert_eq!(principal.owner_id, owner());
        let column = |id: Uuid, name: &str| SampledColumn {
            id,
            name: name.to_owned(),
            kind: "text".to_owned(),
            multi: false,
            options: Vec::new(),
        };
        Ok(Some(TableSample {
            database_id,
            table_id,
            sql_name: "Requests".to_owned(),
            columns: vec![column(NAME_COLUMN, "Name"), column(STATUS_COLUMN, "Status")],
            sample_row: None,
            error: None,
        }))
    }
}

#[derive(Default)]
struct FakeLimits {
    refuse: Mutex<Option<Limit>>,
}

impl VisitorLimits for FakeLimits {
    async fn admit(&self, limit: Limit, _key: &str) -> Result<bool, rootcause::Report> {
        Ok(*self.refuse.lock().expect("lock") != Some(limit))
    }
}

#[derive(Default)]
struct FakeMailer {
    sent: Mutex<Vec<(String, String)>>,
}

impl CodeMailer for FakeMailer {
    async fn send_code(
        &self,
        to: &str,
        _app_name: &str,
        code: &str,
    ) -> Result<(), rootcause::Report> {
        self.sent
            .lock()
            .expect("lock")
            .push((to.to_owned(), code.to_owned()));
        Ok(())
    }
}

struct CountingRng(Mutex<u8>);

impl Randomness for CountingRng {
    fn bytes(&self, len: usize) -> Vec<u8> {
        let mut next = self.0.lock().expect("lock");
        (0..len)
            .map(|_| {
                *next = next.wrapping_add(37);
                *next
            })
            .collect()
    }
}

struct FixedClock(Mutex<DateTime<Utc>>);

impl Clock for FixedClock {
    fn now(&self) -> DateTime<Utc> {
        *self.0.lock().expect("lock")
    }
}

const TEAM: Uuid = Uuid::from_u128(0x7);
const HOST: &str = "tools.example.com";

/// The business serves on [`HOST`] unless told it has no domain.
#[derive(Default)]
struct FakeHosts {
    none: Mutex<bool>,
}

impl TeamHosts for FakeHosts {
    async fn primary_host(
        &self,
        team_id: Uuid,
    ) -> Result<Option<Hostname>, customer_domains::domain::models::DomainError> {
        Ok((team_id == TEAM && !*self.none.lock().expect("lock"))
            .then(|| Hostname::parse(HOST).expect("host")))
    }

    async fn serves(
        &self,
        team_id: Uuid,
        hostname: &Hostname,
    ) -> Result<bool, customer_domains::domain::models::DomainError> {
        Ok(team_id == TEAM && hostname.as_str() == HOST && !*self.none.lock().expect("lock"))
    }

    async fn team_of(
        &self,
        hostname: &Hostname,
    ) -> Result<Option<Uuid>, customer_domains::domain::models::DomainError> {
        Ok((hostname.as_str() == HOST && !*self.none.lock().expect("lock")).then_some(TEAM))
    }
}

type Service = Publishing<
    FakeRepo,
    FakeApps,
    FakeData,
    FakeLimits,
    FakeMailer,
    CountingRng,
    FixedClock,
    FakeHosts,
>;

fn service_with(enabled: bool) -> Service {
    Publishing::new(
        PublishingDeps {
            repo: FakeRepo::default(),
            hosts: FakeHosts::default(),
            apps: FakeApps {
                manifest: Mutex::new(manifest()),
                author: Mutex::new(None),
                consent: Mutex::new(None),
                js: Mutex::new(None),
                earlier_authors: Mutex::new(HashMap::new()),
            },
            data: FakeData::default(),
            limits: FakeLimits::default(),
            mailer: FakeMailer::default(),
            rng: CountingRng(Mutex::new(0)),
            clock: FixedClock(Mutex::new(now())),
        },
        PublishingConfig { enabled },
    )
}

fn service() -> Service {
    service_with(true)
}

fn receipt(level: AccessLevel) -> Result<EntityAccessReceipt<OwnerAccessLevel>, AccessError> {
    EntityAccessReceipt::try_new(
        EntityAccessAuth::Authenticated(owner()),
        Entity {
            entity_id: APP.to_string(),
            entity_type: EntityType::App,
        },
        EntityPermission::AccessLevel {
            access_level: level,
        },
    )
}

fn owner_receipt() -> EntityAccessReceipt<OwnerAccessLevel> {
    receipt(AccessLevel::Owner).expect("owner receipt")
}

fn grant(columns: &[Uuid]) -> InsertGrant {
    InsertGrant {
        database_id: REQUESTS_DB,
        table_id: REQUESTS,
        columns: columns.iter().map(Uuid::to_string).collect(),
    }
}

fn public_request() -> PublishApp {
    PublishApp {
        audience: Audience::Public,
        queries: BTreeSet::from(["listings".to_owned()]),
        inserts: vec![grant(&[NAME_COLUMN])],
        invites: Vec::new(),
        home: false,
        indexed: None,
    }
}

fn invite_request() -> PublishApp {
    PublishApp {
        audience: Audience::Invite,
        invites: vec![" Guest@Example.com ".to_owned()],
        ..public_request()
    }
}

/// An invite publication stored before apps went public only. Publishing
/// no longer makes one, so the test writes the row the way it was stored.
async fn stored_invite_publication(service: &Service) -> String {
    let slug = service
        .publish(owner_receipt(), public_request())
        .await
        .expect("published")
        .slug;
    let mut publications = service.deps.repo.publications.lock().expect("lock");
    let publication = publications.get_mut(&APP).expect("stored");
    publication.policy.audience = Audience::Invite;
    publication.invites = BTreeSet::from([INVITED.to_owned()]);
    slug
}

fn anonymous() -> VisitorContext {
    VisitorContext {
        host: HOST.to_owned(),
        ip: "203.0.113.9".to_owned(),
        visitor: None,
    }
}

fn row(columns: &[Uuid], turnstile: bool) -> VisitorRow {
    VisitorRow {
        database_id: REQUESTS_DB,
        table_id: REQUESTS,
        cells: columns
            .iter()
            .map(|column| CellWrite {
                column: ColumnId::from_uuid(*column),
                value: CellValue::Text("x".to_owned()),
            })
            .collect(),
        turnstile,
    }
}

use entity_access::domain::models::AccessError;

#[tokio::test]
async fn only_an_owner_receipt_exists_for_publishing() {
    assert!(receipt(AccessLevel::Edit).is_err());
    assert!(receipt(AccessLevel::View).is_err());
}

#[tokio::test]
async fn publishing_pins_the_current_version_and_keeps_the_link() {
    let service = service();
    let first = service
        .publish(owner_receipt(), public_request())
        .await
        .expect("published");
    assert_eq!(first.version, 3);
    assert!(is_slug(&first.slug), "{}", first.slug);
    assert_eq!(
        first.url,
        format!("https://tools.example.com/a/{}", first.slug)
    );
    let again = service
        .publish(owner_receipt(), public_request())
        .await
        .expect("published again");
    assert_eq!(again.slug, first.slug);
    assert!(service.unpublish(owner_receipt()).await.expect("down"));
    assert!(
        !service
            .unpublish(owner_receipt())
            .await
            .expect("already down")
    );
    assert!(matches!(
        service.page(&first.slug, &anonymous()).await,
        Err(PublishingError::NotPublished)
    ));
}

#[tokio::test]
async fn switched_off_nothing_publishes_or_opens() {
    let service = service_with(false);
    assert!(matches!(
        service.publish(owner_receipt(), public_request()).await,
        Err(PublishingError::Disabled)
    ));
    assert!(matches!(
        service.page("abcdefghijkl", &anonymous()).await,
        Err(PublishingError::NotPublished)
    ));
}

#[tokio::test]
async fn a_version_with_personal_records_does_not_publish() {
    let service = service();
    *service.deps.apps.manifest.lock().expect("lock") = AppManifest {
        contacts: true,
        ..manifest()
    };
    assert!(matches!(
        service.publish(owner_receipt(), public_request()).await,
        Err(PublishingError::Policy(PublishError::PersonalData(rights))) if rights == vec![PersonalRight::Contacts]
    ));
}

#[tokio::test]
async fn only_public_publishes_and_columns_are_checked() {
    let service = service();
    // Published apps are public only: an invite audience is refused, with
    // or without addresses, and nothing is stored.
    assert!(matches!(
        service.publish(owner_receipt(), invite_request()).await,
        Err(PublishingError::Invalid(_))
    ));
    let invite_without = PublishApp {
        invites: Vec::new(),
        ..invite_request()
    };
    assert!(matches!(
        service.publish(owner_receipt(), invite_without).await,
        Err(PublishingError::Invalid(_))
    ));
    assert!(
        service
            .publication(owner_receipt())
            .await
            .expect("read")
            .is_none()
    );
    let public_with_invites = PublishApp {
        invites: vec![INVITED.to_owned()],
        ..public_request()
    };
    assert!(matches!(
        service.publish(owner_receipt(), public_with_invites).await,
        Err(PublishingError::Invalid(_))
    ));
    let bad_column = PublishApp {
        inserts: vec![InsertGrant {
            columns: BTreeSet::from(["name".to_owned()]),
            ..grant(&[])
        }],
        ..public_request()
    };
    assert!(matches!(
        service.publish(owner_receipt(), bad_column).await,
        Err(PublishingError::Invalid(_))
    ));
}

#[tokio::test]
async fn a_public_page_opens_and_runs_only_ticked_queries() {
    let service = service();
    let slug = service
        .publish(owner_receipt(), public_request())
        .await
        .expect("published")
        .slug;
    let page = service.page(&slug, &anonymous()).await.expect("page");
    assert_eq!(page.name, "Listings");
    assert_eq!(page.queries, vec!["listings".to_owned()]);
    assert!(matches!(
        service.query(&slug, &anonymous(), "listings").await,
        Err(PublishingError::Data(message)) if message == "ran listings"
    ));
    assert!(matches!(
        service.query(&slug, &anonymous(), "other").await,
        Err(PublishingError::Refused(Refusal::NotPublished))
    ));
    assert_eq!(
        *service.deps.data.calls.lock().expect("lock"),
        vec!["query listings".to_owned()]
    );
}

#[tokio::test]
async fn a_bad_link_is_never_looked_up() {
    let service = service();
    for slug in ["", "ABCDEFGHIJKL", "abcdefghijk1", "abcdefghijklm"] {
        assert!(matches!(
            service.page(slug, &anonymous()).await,
            Err(PublishingError::NotPublished)
        ));
    }
}

#[tokio::test]
async fn rows_need_the_check_and_allowed_columns_only() {
    let service = service();
    let slug = service
        .publish(owner_receipt(), public_request())
        .await
        .expect("published")
        .slug;
    assert!(matches!(
        service
            .add_row(&slug, &anonymous(), row(&[NAME_COLUMN], false))
            .await,
        Err(PublishingError::Invalid(_))
    ));
    assert!(matches!(
        service
            .add_row(
                &slug,
                &anonymous(),
                row(&[NAME_COLUMN, STATUS_COLUMN], true)
            )
            .await,
        Err(PublishingError::Refused(Refusal::Column))
    ));
    assert!(matches!(
        service.add_row(&slug, &anonymous(), row(&[], true)).await,
        Err(PublishingError::Invalid(_))
    ));
    let other_table = VisitorRow {
        table_id: LISTINGS,
        ..row(&[NAME_COLUMN], true)
    };
    assert!(matches!(
        service.add_row(&slug, &anonymous(), other_table).await,
        Err(PublishingError::Refused(Refusal::NotPublished))
    ));
    assert_eq!(
        service
            .add_row(&slug, &anonymous(), row(&[NAME_COLUMN], true))
            .await
            .expect("added"),
        Some(Uuid::from_u128(0xf00))
    );
    assert_eq!(service.deps.data.calls.lock().expect("lock").len(), 1);
}

#[tokio::test]
async fn limits_stop_calls_before_any_data() {
    let service = service();
    let slug = service
        .publish(owner_receipt(), public_request())
        .await
        .expect("published")
        .slug;
    *service.deps.limits.refuse.lock().expect("lock") = Some(Limit::QueriesPerIp);
    assert!(matches!(
        service.query(&slug, &anonymous(), "listings").await,
        Err(PublishingError::SlowDown)
    ));
    *service.deps.limits.refuse.lock().expect("lock") = Some(Limit::RowsPerPublicationDaily);
    assert!(matches!(
        service
            .add_row(&slug, &anonymous(), row(&[NAME_COLUMN], true))
            .await,
        Err(PublishingError::SlowDown)
    ));
    assert!(service.deps.data.calls.lock().expect("lock").is_empty());
}

#[tokio::test]
async fn a_stored_invite_page_still_needs_a_signed_in_invited_visitor() {
    let service = service();
    let slug = stored_invite_publication(&service).await;
    assert!(matches!(
        service.page(&slug, &anonymous()).await,
        Err(PublishingError::SignIn)
    ));
    // An address that is not invited gets the same answer and no email.
    service
        .start_sign_in(&slug, &anonymous(), "stranger@example.com", true)
        .await
        .expect("same answer");
    assert!(service.deps.mailer.sent.lock().expect("lock").is_empty());
    // The check is required.
    assert!(matches!(
        service
            .start_sign_in(&slug, &anonymous(), INVITED, false)
            .await,
        Err(PublishingError::Invalid(_))
    ));
    service
        .start_sign_in(&slug, &anonymous(), "GUEST@example.com", true)
        .await
        .expect("sent");
    let (to, code) = service.deps.mailer.sent.lock().expect("lock")[0].clone();
    assert_eq!(to, INVITED);
    assert_eq!(code.len(), 6);
    let wrong = if code == "000000" { "111111" } else { "000000" };
    assert!(matches!(
        service
            .finish_sign_in(&slug, &anonymous(), INVITED, wrong)
            .await,
        Err(PublishingError::SignIn)
    ));
    let session = service
        .finish_sign_in(&slug, &anonymous(), INVITED, &code)
        .await
        .expect("signed in");
    // A code works once.
    assert!(matches!(
        service
            .finish_sign_in(&slug, &anonymous(), INVITED, &code)
            .await,
        Err(PublishingError::SignIn)
    ));
    let visitor = VisitorContext {
        visitor: Some(session.visitor.clone()),
        ..anonymous()
    };
    assert_eq!(
        service.page(&slug, &visitor).await.expect("page").name,
        "Listings"
    );
    // Sessions end.
    *service.deps.clock.0.lock().expect("lock") = session.expires_at;
    assert!(matches!(
        service.page(&slug, &visitor).await,
        Err(PublishingError::SignIn)
    ));
}

#[tokio::test]
async fn a_code_stops_after_its_tries() {
    let service = service();
    let slug = stored_invite_publication(&service).await;
    service
        .start_sign_in(&slug, &anonymous(), INVITED, true)
        .await
        .expect("sent");
    let code = service.deps.mailer.sent.lock().expect("lock")[0].1.clone();
    let wrong = if code == "000000" { "111111" } else { "000000" };
    for _ in 0..MAX_CODE_TRIES {
        assert!(
            service
                .finish_sign_in(&slug, &anonymous(), INVITED, wrong)
                .await
                .is_err()
        );
    }
    assert!(matches!(
        service
            .finish_sign_in(&slug, &anonymous(), INVITED, &code)
            .await,
        Err(PublishingError::SignIn)
    ));
}

#[tokio::test]
async fn republishing_an_invite_publication_makes_it_public() {
    let service = service();
    let slug = stored_invite_publication(&service).await;
    service
        .start_sign_in(&slug, &anonymous(), INVITED, true)
        .await
        .expect("sent");
    let code = service.deps.mailer.sent.lock().expect("lock")[0].1.clone();
    service
        .finish_sign_in(&slug, &anonymous(), INVITED, &code)
        .await
        .expect("signed in");
    assert!(!service.deps.repo.visitors.lock().expect("lock").is_empty());
    // Republishing a stored invite publication makes it public, keeps the
    // link and ends every session.
    let again = service
        .publish(owner_receipt(), public_request())
        .await
        .expect("published again");
    assert_eq!(again.slug, slug);
    assert_eq!(again.audience, Audience::Public);
    assert!(again.invites.is_empty());
    assert!(service.deps.repo.visitors.lock().expect("lock").is_empty());
    assert_eq!(
        service
            .page(&slug, &anonymous())
            .await
            .expect("page")
            .audience,
        Audience::Public
    );
}

#[tokio::test]
async fn a_public_app_has_no_sign_in() {
    let service = service();
    let slug = service
        .publish(owner_receipt(), public_request())
        .await
        .expect("published")
        .slug;
    assert!(matches!(
        service
            .start_sign_in(&slug, &anonymous(), INVITED, true)
            .await,
        Err(PublishingError::Invalid(_))
    ));
}

#[tokio::test]
async fn a_teammates_version_publishes_only_once_the_owner_allows_it() {
    let service = service();
    *service.deps.apps.author.lock().expect("lock") = Some(TEAMMATE.to_owned());
    assert!(matches!(
        service.publish(owner_receipt(), public_request()).await,
        Err(PublishingError::NotApproved)
    ));

    // Allowing different rights is not allowing this version.
    *service.deps.apps.consent.lock().expect("lock") = Some(AppManifest::default());
    assert!(matches!(
        service.publish(owner_receipt(), public_request()).await,
        Err(PublishingError::NotApproved)
    ));

    *service.deps.apps.consent.lock().expect("lock") = Some(manifest().rights());
    let published = service
        .publish(owner_receipt(), public_request())
        .await
        .expect("published once allowed");
    assert_eq!(published.version, 3);
}

#[tokio::test]
async fn publishing_needs_a_live_business_domain() {
    let service = service();
    *service.deps.hosts.none.lock().expect("lock") = true;
    assert!(matches!(
        service.publish(owner_receipt(), public_request()).await,
        Err(PublishingError::NoDomain)
    ));
}

#[tokio::test]
async fn a_link_opened_on_another_hostname_is_not_published() {
    let service = service();
    let slug = service
        .publish(owner_receipt(), public_request())
        .await
        .expect("published")
        .slug;
    let elsewhere = VisitorContext {
        host: "other.example.net".to_owned(),
        ..anonymous()
    };
    assert!(matches!(
        service.page(&slug, &elsewhere).await,
        Err(PublishingError::NotPublished)
    ));
    assert!(matches!(
        service.query(&slug, &elsewhere, "listings").await,
        Err(PublishingError::NotPublished)
    ));
    // The business's domain going away takes every link down.
    *service.deps.hosts.none.lock().expect("lock") = true;
    assert!(matches!(
        service.page(&slug, &anonymous()).await,
        Err(PublishingError::NotPublished)
    ));
}

#[tokio::test]
async fn the_owner_hears_what_visitors_of_a_read_rows_app_will_miss() {
    let service = service();
    // A guestbook that adds a row, then reloads its list with readRows.
    *service.deps.apps.js.lock().expect("lock") = Some(
        "async function load() { await workspace.readRows({ databaseId: DB, sql: 'SELECT 1' }); }\n\
         await workspace.addRow(row); load(); await workspace.runQuery('listings');"
            .to_owned(),
    );
    let without_query = PublishApp {
        queries: BTreeSet::new(),
        ..public_request()
    };
    let published = service
        .publish(owner_receipt(), without_query)
        .await
        .expect("published");
    assert_eq!(
        published.visitor_gaps.calls,
        vec![UnavailableCall::ReadRows]
    );
    assert_eq!(
        published.visitor_gaps.queries_not_chosen,
        vec!["listings".to_owned()]
    );

    // Choosing the query leaves only the call visitors can never make, and
    // the owner's read says the same.
    service
        .publish(owner_receipt(), public_request())
        .await
        .expect("published again");
    let read = service
        .publication(owner_receipt())
        .await
        .expect("read")
        .expect("published");
    assert_eq!(read.visitor_gaps.calls, vec![UnavailableCall::ReadRows]);
    assert!(read.visitor_gaps.queries_not_chosen.is_empty());
}

#[tokio::test]
async fn the_owner_hears_who_else_changed_each_version_since_the_last_publish() {
    let service = service();
    // Versions 1 and 3 by teammates (one with no name), 2 by the owner.
    service
        .deps
        .apps
        .earlier_authors
        .lock()
        .expect("lock")
        .insert(1, NAMELESS.to_owned());
    *service.deps.apps.author.lock().expect("lock") = Some(TEAMMATE.to_owned());
    *service.deps.apps.consent.lock().expect("lock") = Some(manifest().rights());

    // A first publish names every version someone else saved.
    let first = service
        .publish(owner_receipt(), public_request())
        .await
        .expect("a notice, not a block");
    assert_eq!(
        first.changed_by,
        vec![
            VersionAuthor {
                version: 1,
                name: None
            },
            VersionAuthor {
                version: 3,
                name: Some("Ada Lovelace".to_owned())
            },
        ]
    );

    // Publishing the same version again puts nothing new live, and the
    // owner's read has nothing after the live version.
    let again = service
        .publish(owner_receipt(), public_request())
        .await
        .expect("published again");
    assert!(again.changed_by.is_empty());
    let read = service
        .publication(owner_receipt())
        .await
        .expect("read")
        .expect("published");
    assert!(read.changed_by.is_empty());
}

#[tokio::test]
async fn the_owners_read_names_teammate_versions_publishing_again_would_put_live() {
    let service = service();
    // The owner published version 3; the store now holds that publication
    // pinned at version 1, as if versions 2 and 3 came after it.
    service
        .publish(owner_receipt(), public_request())
        .await
        .expect("published");
    service
        .deps
        .repo
        .publications
        .lock()
        .expect("lock")
        .get_mut(&APP)
        .expect("stored")
        .version = 1;
    service
        .deps
        .apps
        .earlier_authors
        .lock()
        .expect("lock")
        .insert(2, TEAMMATE.to_owned());
    let read = service
        .publication(owner_receipt())
        .await
        .expect("read")
        .expect("published");
    assert_eq!(
        read.changed_by,
        vec![VersionAuthor {
            version: 2,
            name: Some("Ada Lovelace".to_owned())
        }]
    );
}

#[tokio::test]
async fn a_page_carries_exactly_the_image_hosts_its_version_declares() {
    let service = service();
    *service.deps.apps.manifest.lock().expect("lock") = AppManifest {
        // The second could never be saved; the page drops it again.
        image_hosts: vec!["images.example.com".to_owned(), "*.example.com".to_owned()],
        ..manifest()
    };
    let slug = service
        .publish(owner_receipt(), public_request())
        .await
        .expect("published")
        .slug;
    let page = service.page(&slug, &anonymous()).await.expect("page");
    assert_eq!(page.image_hosts, vec!["images.example.com".to_owned()]);
}

#[tokio::test]
async fn a_static_app_publishes_with_no_data_and_keeps_its_image_hosts() {
    let service = service();
    *service.deps.apps.manifest.lock().expect("lock") = AppManifest {
        image_hosts: vec!["images.example.com".to_owned()],
        ..AppManifest::default()
    };
    let slug = service
        .publish(
            owner_receipt(),
            PublishApp {
                queries: BTreeSet::new(),
                inserts: Vec::new(),
                ..public_request()
            },
        )
        .await
        .expect("a static app publishes")
        .slug;
    let page = service.page(&slug, &anonymous()).await.expect("page");
    assert!(page.queries.is_empty() && page.inserts.is_empty());
    assert_eq!(page.image_hosts, vec!["images.example.com".to_owned()]);
}

#[tokio::test]
async fn a_visitor_asking_who_they_are_gets_no_one() {
    use axum::body::Bytes;
    use axum::extract::State;
    use axum::http::{HeaderMap, HeaderValue};

    use webhook_signature::{SIGNATURE_HEADER, TIMESTAMP_HEADER};

    use crate::inbound::bridge::{BridgeState, bridge_handler};

    let service = std::sync::Arc::new(service());
    let slug = service
        .publish(owner_receipt(), public_request())
        .await
        .expect("published")
        .slug;
    let body = serde_json::json!({
        "action": "me", "slug": slug, "host": HOST, "ip": "203.0.113.9", "visitor": null,
    })
    .to_string();
    let timestamp = chrono::Utc::now().timestamp().to_string();
    let signature = webhook_signature::sign("bridge-secret", &timestamp, body.as_bytes())
        .expect("signature");
    let mut headers = HeaderMap::new();
    headers.insert(TIMESTAMP_HEADER, HeaderValue::from_str(&timestamp).expect("header"));
    headers.insert(SIGNATURE_HEADER, HeaderValue::from_str(&signature).expect("header"));
    let response = bridge_handler(
        State(BridgeState::new(service, "bridge-secret")),
        headers,
        Bytes::from(body),
    )
    .await;
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("body");
    let answer: serde_json::Value = serde_json::from_slice(&bytes).expect("json");
    assert_eq!(answer, serde_json::json!({ "me": null }));
}

fn request_action(name: &str, kind: AppActionKind, fixed: Option<serde_json::Value>) -> AppAction {
    AppAction {
        name: name.to_owned(),
        label: "Send".to_owned(),
        description: String::new(),
        kind,
        database_id: Some(REQUESTS_DB),
        table_id: Some(REQUESTS),
        inputs: vec![AppActionInput {
            name: "name".to_owned(),
            column_id: Some(NAME_COLUMN),
            field: None,
            required: true,
            description: String::new(),
        }],
        fixed: fixed
            .map(|value| AppActionFixedCell {
                column_id: Some(STATUS_COLUMN),
                field: None,
                value,
            })
            .into_iter()
            .collect(),
    }
}

fn input(values: serde_json::Value, turnstile: bool) -> VisitorInput {
    let serde_json::Value::Object(values) = values else {
        panic!("an object");
    };
    VisitorInput { values, turnstile }
}

#[tokio::test]
async fn a_visitor_runs_a_row_add_action_within_the_grant_and_nothing_else() {
    let service = service();
    service.deps.apps.manifest.lock().expect("lock").actions = vec![
        request_action("sendMessage", AppActionKind::AddRow, None),
        request_action("markDone", AppActionKind::UpdateRow, None),
        request_action("sendTagged", AppActionKind::AddRow, Some(serde_json::json!("New"))),
        request_action(
            "sendAsMe",
            AppActionKind::AddRow,
            Some(serde_json::json!({ "viewer": "name" })),
        ),
    ];
    let slug = service
        .publish(owner_receipt(), public_request())
        .await
        .expect("published")
        .slug;

    // The page hears which actions it may run.
    let page = service.page(&slug, &anonymous()).await.expect("page");
    assert_eq!(page.actions, vec!["sendMessage".to_owned()]);

    // The granted add runs, through the same check and write as addRow.
    assert!(matches!(
        service
            .run_action(&slug, &anonymous(), "sendMessage", input(serde_json::json!({ "name": "Ada" }), false))
            .await,
        Err(PublishingError::Invalid(_))
    ));
    assert_eq!(
        service
            .run_action(&slug, &anonymous(), "sendMessage", input(serde_json::json!({ "name": "Ada" }), true))
            .await
            .expect("ran"),
        Some(Uuid::from_u128(0xf00))
    );
    assert_eq!(
        service.deps.data.calls.lock().expect("lock").clone(),
        vec![format!("add {REQUESTS} 1")]
    );

    // An update, an ungranted column, a viewer value and an unknown name
    // are not available, and write nothing.
    for name in ["markDone", "sendTagged", "sendAsMe", "nothing"] {
        assert!(
            matches!(
                service
                    .run_action(&slug, &anonymous(), name, input(serde_json::json!({ "name": "Ada" }), true))
                    .await,
                Err(PublishingError::NotAvailable)
            ),
            "{name}"
        );
    }
    assert_eq!(service.deps.data.calls.lock().expect("lock").len(), 1);

    // The visitor limits count actions like adds.
    *service.deps.limits.refuse.lock().expect("lock") = Some(Limit::RowsPerIp);
    assert!(matches!(
        service
            .run_action(&slug, &anonymous(), "sendMessage", input(serde_json::json!({ "name": "Ada" }), true))
            .await,
        Err(PublishingError::SlowDown)
    ));
}

#[tokio::test]
async fn publishing_again_after_taking_it_down_keeps_the_link() {
    let service = service();
    let first = service
        .publish(owner_receipt(), public_request())
        .await
        .expect("published");
    assert!(service.unpublish(owner_receipt()).await.expect("taken down"));
    assert!(matches!(
        service.page(&first.slug, &anonymous()).await,
        Err(PublishingError::NotPublished)
    ));

    let again = service
        .publish(owner_receipt(), public_request())
        .await
        .expect("published again");
    assert_eq!(again.slug, first.slug);
    assert_eq!(again.url, first.url);
    assert!(service.page(&first.slug, &anonymous()).await.is_ok());
}

#[tokio::test]
async fn a_business_site_is_served_at_its_domain_root_with_each_page_title() {
    let service = service();
    service.deps.apps.manifest.lock().expect("lock").pages = vec![
        workspace_apps::domain::models::AppPage {
            path: "/".to_owned(),
            title: "Roofing in Denver".to_owned(),
            description: String::new(),
        },
        workspace_apps::domain::models::AppPage {
            path: "/contact".to_owned(),
            title: "Contact us".to_owned(),
            description: String::new(),
        },
    ];
    // Not the site yet: the root of the domain is not published, the link is.
    let linked = service
        .publish(owner_receipt(), public_request())
        .await
        .expect("published");
    assert!(matches!(
        service.site(HOST, None, "/").await,
        Err(PublishingError::NotPublished)
    ));
    let contact = service
        .site(HOST, Some(&linked.slug), "/contact")
        .await
        .expect("a page under the link");
    assert_eq!(contact.title, "Contact us");
    assert!(contact.known);

    // As the site, its root and pages are served on the domain.
    let site = PublishApp {
        home: true,
        ..public_request()
    };
    let published = service.publish(owner_receipt(), site).await.expect("the site");
    assert!(published.home);
    assert_eq!(published.url, "https://tools.example.com/");
    let home = service.site(HOST, None, "/").await.expect("the root");
    assert_eq!(home.slug, linked.slug);
    assert_eq!(home.title, "Roofing in Denver");
    let other = service.site(HOST, None, "/pricing").await.expect("any path opens the app");
    assert!(!other.known);
    assert_eq!(other.title, "Listings");
    assert!(matches!(
        service.site(HOST, None, "/../secret").await,
        Err(PublishingError::NotPublished)
    ));
    assert!(matches!(
        service.site("elsewhere.example.com", None, "/").await,
        Err(PublishingError::NotPublished)
    ));

    // The page answer carries the pages, so the runtime titles each one.
    let page = service.page(&linked.slug, &anonymous()).await.expect("page");
    assert_eq!(page.pages.len(), 2);
}

#[tokio::test]
async fn search_engines_index_a_site_by_default_and_a_tool_only_when_chosen() {
    let service = service();
    service.deps.apps.manifest.lock().expect("lock").pages = vec![
        workspace_apps::domain::models::AppPage {
            path: "/contact".to_owned(),
            title: "Contact us".to_owned(),
            description: "Write to the roofers.".to_owned(),
        },
    ];
    // A tool under its link: not indexed unless chosen.
    let tool = service
        .publish(owner_receipt(), public_request())
        .await
        .expect("published");
    assert!(!tool.indexed);
    let page = service
        .site(HOST, Some(&tool.slug), "/contact")
        .await
        .expect("page");
    assert!(!page.indexed);
    assert!(page.sitemap.is_empty());
    assert_eq!(
        page.canonical,
        format!("https://tools.example.com/a/{}/contact", tool.slug)
    );

    // The business's site: indexed by default, at the root.
    let site = PublishApp {
        home: true,
        ..public_request()
    };
    assert!(service.publish(owner_receipt(), site).await.expect("site").indexed);
    let contact = service.site(HOST, None, "/contact").await.expect("page");
    assert!(contact.indexed);
    assert_eq!(contact.description, "Write to the roofers.");
    assert_eq!(contact.canonical, "https://tools.example.com/contact");
    assert_eq!(
        contact.sitemap,
        vec![
            "https://tools.example.com/".to_owned(),
            "https://tools.example.com/contact".to_owned(),
        ]
    );
    // A path the app does not declare is never indexed.
    assert!(!service.site(HOST, None, "/other").await.expect("page").indexed);

    // The owner can keep their site out of search engines.
    let hidden = PublishApp {
        home: true,
        indexed: Some(false),
        ..public_request()
    };
    assert!(!service.publish(owner_receipt(), hidden).await.expect("site").indexed);
    assert!(!service.site(HOST, None, "/contact").await.expect("page").indexed);
}
