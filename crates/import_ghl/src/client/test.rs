//! Reads against `fixtures/snapshot.json`: synthetic responses written from
//! HighLevel's documented API v2 shapes, answered by a fake tool executor
//! in the order the snapshot runs the `highlevel_mcp` tools.

use super::*;
use http::{HeaderMap, Method};
use macro_user_id::cowlike::CowLike;
use pipedream_mcp::domain::models::PipedreamConnection;
use pipedream_mcp::domain::ports::{AppToolAnswer, ProxyPurpose, ProxyResponse};
use serde_json::json;
use std::collections::{HashSet, VecDeque};
use std::sync::Mutex;
use std::time::Duration;

/// A connection to `highlevel_mcp`, with `location` recorded for it.
struct Store {
    location: Option<&'static str>,
}

impl ConnectionStore for Store {
    type Err = std::convert::Infallible;

    async fn load(
        &self,
        user: &MacroUserIdStr<'static>,
        slug: &str,
    ) -> Result<Option<PipedreamConnection>, Self::Err> {
        Ok(Some(PipedreamConnection {
            user_id: user.clone(),
            app_slug: slug.into(),
            server_name: "GoHighLevel".into(),
            account_id: "ca_test".into(),
            enabled: true,
            provider: Default::default(),
        }))
    }

    async fn save(&self, _: &PipedreamConnection) -> Result<(), Self::Err> {
        unreachable!()
    }

    async fn delete(&self, _: &MacroUserIdStr<'static>, _: &str) -> Result<(), Self::Err> {
        unreachable!()
    }

    async fn list(
        &self,
        _: &MacroUserIdStr<'static>,
    ) -> Result<Vec<PipedreamConnection>, Self::Err> {
        unreachable!()
    }
}

impl ProviderAccounts for Store {
    async fn provider_account(
        &self,
        _: &MacroUserIdStr<'static>,
        app_slug: &str,
        account_id: &str,
    ) -> anyhow::Result<Option<String>> {
        assert_eq!((app_slug, account_id), (APP_SLUG, "ca_test"));
        Ok(self.location.map(str::to_owned))
    }

    async fn save_with_provider_account(
        &self,
        _: &PipedreamConnection,
        _: Option<&str>,
    ) -> anyhow::Result<()> {
        unreachable!()
    }
}

/// Runs `highlevel_mcp` tools from a script of answers, recording each call.
/// The proxy is never used: Composio's proxy cannot reach HighLevel's host.
#[derive(Default)]
struct Proxy {
    answers: Mutex<VecDeque<AppToolAnswer>>,
    calls: Mutex<Vec<(String, Value)>>,
}

impl Proxy {
    /// Each body answered by a successful tool, as its `data`.
    fn new(bodies: Vec<Value>) -> Self {
        let proxy = Self::default();
        for body in bodies {
            proxy.answer(body);
        }
        proxy
    }

    fn answer(&self, data: Value) {
        self.push(AppToolAnswer {
            successful: true,
            data,
            error: None,
        });
    }

    fn fail(&self, error: &str) {
        self.push(AppToolAnswer {
            successful: false,
            data: Value::Null,
            error: Some(error.to_owned()),
        });
    }

    fn push(&self, answer: AppToolAnswer) {
        self.answers.lock().unwrap().push_back(answer);
    }

    /// The tools run, in order.
    fn tools(&self) -> Vec<String> {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .map(|(tool, _)| tool.clone())
            .collect()
    }

    fn calls(&self) -> Vec<(String, Value)> {
        self.calls.lock().unwrap().clone()
    }
}

impl ConnectedAppProxy for Proxy {
    async fn proxy(
        &self,
        _: &PipedreamConnection,
        _: Method,
        url: &str,
        _: &HeaderMap,
        _: Option<&Value>,
        _: Option<ProxyPurpose>,
    ) -> anyhow::Result<ProxyResponse> {
        panic!("no HighLevel read goes through the proxy: {url}");
    }

    async fn execute_tool(
        &self,
        connection: &PipedreamConnection,
        tool: &str,
        arguments: &Value,
        purpose: ProxyPurpose,
    ) -> anyhow::Result<AppToolAnswer> {
        assert_eq!(
            purpose,
            ProxyPurpose::Import,
            "every read is counted as an import"
        );
        assert_eq!(connection.app_slug, APP_SLUG);
        self.calls
            .lock()
            .unwrap()
            .push((tool.to_owned(), arguments.clone()));
        Ok(self
            .answers
            .lock()
            .unwrap()
            .pop_front()
            .expect("unexpected tool call"))
    }
}

/// Pages kept between attempts, for one user and location. Each start
/// takes over; a read that has been taken over keeps nothing.
#[derive(Default)]
struct Checkpoints {
    pages: Mutex<Vec<CheckpointPage>>,
    current: Mutex<Option<ReadId>>,
}

impl Checkpoints {
    fn kept(&self) -> Vec<CheckpointPage> {
        self.pages.lock().unwrap().clone()
    }
}

#[async_trait]
impl ReadCheckpoints for Checkpoints {
    async fn start(
        &self,
        _: &MacroUserIdStr<'static>,
        app: &str,
        account: &str,
    ) -> anyhow::Result<import_crm::checkpoint::StartedRead> {
        assert_eq!((app, account), ("highlevel_mcp", "loc_test1"));
        let id = ReadId(uuid::Uuid::now_v7());
        *self.current.lock().unwrap() = Some(id);
        Ok(import_crm::checkpoint::StartedRead {
            id,
            pages: self.kept(),
        })
    }

    async fn add(&self, read: ReadId, page: &CheckpointPage) -> anyhow::Result<bool> {
        if *self.current.lock().unwrap() != Some(read) {
            return Ok(false);
        }
        self.pages.lock().unwrap().push(page.clone());
        Ok(true)
    }

    async fn finish(&self, read: ReadId) -> anyhow::Result<()> {
        if *self.current.lock().unwrap() == Some(read) {
            self.pages.lock().unwrap().clear();
        }
        Ok(())
    }

    async fn forget_app(&self, _: &MacroUserIdStr<'static>, _: &str) -> anyhow::Result<()> {
        unreachable!()
    }

    async fn sweep_expired(&self) -> anyhow::Result<u64> {
        unreachable!()
    }
}

/// What a test reads with: the deployment's pace and this read's choices.
#[derive(Clone)]
struct Setup {
    interval: Duration,
    custom_fields: HashSet<String>,
    notes_and_tasks: bool,
}

/// A reader and the choices one import made, read the way the engine reads.
struct Read {
    connections: GhlConnections<Store, Proxy>,
    options: ReadOptions,
}

impl std::ops::Deref for Read {
    type Target = GhlConnections<Store, Proxy>;
    fn deref(&self) -> &Self::Target {
        &self.connections
    }
}

impl Read {
    async fn snapshot(
        &self,
        user: &MacroUserIdStr<'static>,
        progress: &(dyn Fn(usize, usize) + Send + Sync),
    ) -> Result<Snapshot, CrmError> {
        self.connections
            .snapshot(user, &self.options, progress)
            .await
    }
}

/// Everything on: both fixture custom fields, notes and tasks.
fn full_read() -> Setup {
    Setup {
        interval: Duration::ZERO,
        custom_fields: HashSet::from(["contact.loan_amount".to_owned(), "cf_rate1".to_owned()]),
        notes_and_tasks: true,
    }
}

/// An import that chose nothing extra, unpaced for tests.
fn safe() -> Setup {
    Setup {
        interval: Duration::ZERO,
        custom_fields: HashSet::new(),
        notes_and_tasks: false,
    }
}

fn read_with(
    store: Store,
    proxy: &Arc<Proxy>,
    checkpoints: Arc<Checkpoints>,
    setup: Setup,
) -> Read {
    Read {
        connections: GhlConnections::new(
            Arc::new(store),
            Some(proxy.clone()),
            checkpoints,
            GhlSettings {
                interval: setup.interval,
            },
        ),
        options: ReadOptions {
            custom_fields: setup.custom_fields.into_iter().collect(),
            notes_and_tasks: setup.notes_and_tasks,
        },
    }
}

fn connections_with(proxy: &Arc<Proxy>, checkpoints: Arc<Checkpoints>, setup: Setup) -> Read {
    read_with(
        Store {
            location: Some("loc_test1"),
        },
        proxy,
        checkpoints,
        setup,
    )
}

fn connections_keeping(
    proxy: &Arc<Proxy>,
    location: Option<&'static str>,
    checkpoints: Arc<Checkpoints>,
) -> Read {
    read_with(Store { location }, proxy, checkpoints, full_read())
}

fn connections(proxy: &Arc<Proxy>, location: Option<&'static str>) -> Read {
    connections_keeping(proxy, location, Arc::default())
}

async fn client<'a>(
    connections: &'a GhlConnections<Store, Proxy>,
    user: &'a MacroUserIdStr<'static>,
) -> Client<'a, Proxy> {
    Client {
        reader: Reader::new(
            connections.connections.open(user).await.unwrap(),
            "GoHighLevel",
        ),
        location: "loc_test1".into(),
        checkpoints: connections.checkpoints.as_ref(),
        read: std::sync::Mutex::new(None),
    }
}

fn user() -> MacroUserIdStr<'static> {
    MacroUserIdStr::try_from_email("owner@example.com")
        .unwrap()
        .into_owned()
}

/// The fixture's answers for the reads that have a tool, in the order a
/// snapshot runs them: custom fields, pipelines, two contacts pages,
/// opportunities, then each contact's tasks. Users, businesses and notes
/// have no tool and are never asked for.
fn fixture() -> Vec<Value> {
    let all: Vec<Value> =
        serde_json::from_str(include_str!("../../fixtures/snapshot.json")).unwrap();
    all.into_iter()
        .filter(|body| {
            !["users", "businesses", "notes"]
                .iter()
                .any(|key| body.get(*key).is_some())
        })
        .collect()
}

const CUSTOM_FIELDS: usize = 0;
const PIPELINES: usize = 1;
const CONTACTS_1: usize = 2;
const OPPORTUNITIES: usize = 4;
const WILE_TASKS: usize = 5;

fn contacts_after_wile() -> Value {
    json!({
        "query_limit": 100,
        "query_startAfter": 1740821490255_u64,
        "query_startAfterId": "con_wile1",
    })
}

fn opportunities_first() -> Value {
    json!({
        "query_limit": 100,
        "query_status": "all",
        "query_getNotes": false,
        "query_getTasks": false,
    })
}

#[tokio::test(start_paused = true)]
async fn a_snapshot_reads_every_page_of_one_location_and_maps_each_record() {
    let proxy = Arc::new(Proxy::new(fixture()));
    let snapshot = connections(&proxy, Some("loc_test1"))
        .snapshot(&user(), &|_, _| {})
        .await
        .unwrap();

    assert_eq!(snapshot.account, "loc_test1");
    assert_eq!(
        proxy.calls(),
        [
            (
                "HIGHLEVEL_MCP_LOCATIONS_GET_CUSTOM_FIELDS".to_owned(),
                json!({ "query_model": "all" })
            ),
            (
                "HIGHLEVEL_MCP_OPPORTUNITIES_GET_PIPELINES".to_owned(),
                json!({})
            ),
            (
                "HIGHLEVEL_MCP_CONTACTS_GET_CONTACTS".to_owned(),
                json!({ "query_limit": 100 })
            ),
            (
                "HIGHLEVEL_MCP_CONTACTS_GET_CONTACTS".to_owned(),
                contacts_after_wile()
            ),
            (
                "HIGHLEVEL_MCP_OPPORTUNITIES_SEARCH_OPPORTUNITY".to_owned(),
                opportunities_first()
            ),
            (
                "HIGHLEVEL_MCP_CONTACTS_GET_ALL_TASKS".to_owned(),
                json!({ "path_contactId": "con_wile1" })
            ),
            (
                "HIGHLEVEL_MCP_CONTACTS_GET_ALL_TASKS".to_owned(),
                json!({ "path_contactId": "con_road1" })
            ),
        ]
    );

    // No tool lists users, businesses or notes: each is a plan warning.
    for warning in [NO_USERS, NO_BUSINESSES, NO_NOTES] {
        assert!(
            snapshot.warnings.iter().any(|w| w == warning),
            "{warning} in {:?}",
            snapshot.warnings
        );
    }
    assert!(snapshot.owners.is_empty());
    assert!(snapshot.companies.is_empty());
    let stages: Vec<&str> = snapshot.pipelines[0]
        .stages
        .iter()
        .map(|stage| stage.name.as_str())
        .collect();
    assert_eq!(stages, ["New lead", "Application", "Closed"]);

    let wile = &snapshot.contacts[0];
    assert_eq!(wile.name.as_deref(), Some("Wile Coyote"));
    assert_eq!(wile.companies[0].as_str(), "biz_acme1");
    assert_eq!(wile.owner.as_ref().unwrap().as_str(), "usr_olive1");
    assert_eq!(
        wile.url.as_deref(),
        Some("https://app.gohighlevel.com/v2/location/loc_test1/contacts/detail/con_wile1")
    );
    let details: Vec<(&str, &str)> = wile
        .properties
        .iter()
        .map(|p| (p.label.as_str(), p.value.as_str()))
        .collect();
    for expected in [
        ("Tags", "refi, first-time buyer"),
        ("Loan amount", "450000"),
        ("Added", "2026-03-01"),
        (
            "Tasks",
            "Open: Collect pay stubs (due 2026-03-09). Last two months",
        ),
    ] {
        assert!(details.contains(&expected), "{expected:?} in {details:?}");
    }
    assert!(!details.iter().any(|(label, _)| *label == "Notes"));
    let road = &snapshot.contacts[1];
    assert_eq!(road.name.as_deref(), Some("Road Runner"));
    assert_eq!(road.email, None);
    assert!(
        road.properties
            .iter()
            .any(|p| p.label == "Tasks" && p.value == "Done: Intro call")
    );

    let deal = &snapshot.deals[0];
    assert_eq!(deal.amount, Some(450000.0));
    assert_eq!(deal.stage.as_ref().unwrap().as_str(), "stage_app1");
    assert_eq!(deal.status.as_deref(), Some("open"));
    assert_eq!(deal.contacts[0].as_str(), "con_wile1");
    assert_eq!(
        deal.companies[0].as_str(),
        "biz_acme1",
        "the contact's business"
    );
    assert!(
        deal.properties
            .iter()
            .any(|p| p.label == "Rate lock date" && p.value == "2026-04-15")
    );
}

#[tokio::test(start_paused = true)]
async fn a_connection_without_its_location_reads_nothing() {
    let proxy = Arc::new(Proxy::new(Vec::new()));
    let error = connections(&proxy, None)
        .snapshot(&user(), &|_, _| {})
        .await
        .unwrap_err();
    assert!(matches!(error, CrmError::NotConnected), "{error:?}");
    assert!(proxy.tools().is_empty());
}

/// HighLevel's 429 as a tool reports it: a failed tool naming it, or a
/// successful one whose MCP result is HighLevel's 429 answer.
fn too_many_requests(proxy: &Proxy, inside: bool) {
    if inside {
        proxy.answer(json!({
            "content": [{
                "type": "text",
                "text": "{\"statusCode\":429,\"message\":\"Too many requests\"}"
            }],
            "isError": true
        }));
    } else {
        proxy.fail("HighLevel answered 429 Too Many Requests");
    }
}

/// The first 429 ends the read at once, with no retry and no hold, and the
/// pages read before it are kept so the next attempt resumes after them.
#[tokio::test(start_paused = true)]
async fn the_first_429_stops_the_read_and_keeps_its_place() {
    for inside in [false, true] {
        let fixture = fixture();
        let checkpoints = Arc::new(Checkpoints::default());
        let proxy = Arc::new(Proxy::new(fixture[..=CONTACTS_1].to_vec()));
        too_many_requests(&proxy, inside);
        // Would let a retrying read finish; a stopped read never asks for it.
        proxy.answer(fixture[CONTACTS_1 + 1].clone());
        let started = tokio::time::Instant::now();
        let error = connections_keeping(&proxy, Some("loc_test1"), checkpoints.clone())
            .snapshot(&user(), &|_, _| {})
            .await
            .unwrap_err();
        let CrmError::Stopped(message) = &error else {
            panic!("{error:?}");
        };
        assert!(message.contains("rate limit"), "{message}");
        assert!(message.contains("resume"), "{message}");
        assert_eq!(proxy.tools().len(), 4, "no retry after the 429");
        assert!(started.elapsed() < Duration::from_secs(10), "no hold");
        assert_eq!(checkpoints.kept().len(), 1, "the first contacts page");
    }
}

/// A 429 on one contact's tasks is not a one-off refusal to warn about and
/// skip past: it stops the read like any other.
#[tokio::test(start_paused = true)]
async fn a_429_on_tasks_stops_the_read_instead_of_becoming_a_warning() {
    for inside in [false, true] {
        let proxy = Arc::new(Proxy::default());
        too_many_requests(&proxy, inside);
        let connections = connections(&proxy, Some("loc_test1"));
        let user = user();
        let client = client(&connections, &user).await;
        let error = client
            .activity(
                "tasks",
                "tasks",
                GhlRead::Tasks {
                    contact: ObjectId::parse("con_wile1").unwrap(),
                },
            )
            .await
            .unwrap_err();
        assert!(matches!(error, CrmError::Stopped(_)), "{error:?}");
        assert!(client.reader.warnings().is_empty());
    }
}

/// Notes have no tool: they are never asked for, and say so once.
#[tokio::test(start_paused = true)]
async fn notes_are_not_asked_for_and_say_so() {
    let proxy = Arc::new(Proxy::default());
    let connections = connections(&proxy, Some("loc_test1"));
    let user = user();
    let client = client(&connections, &user).await;
    for contact in ["con_wile1", "con_road1"] {
        let notes = client
            .activity(
                "notes",
                "notes",
                GhlRead::Notes {
                    contact: ObjectId::parse(contact).unwrap(),
                },
            )
            .await
            .unwrap();
        assert!(notes.is_empty());
    }
    assert!(proxy.tools().is_empty());
    assert_eq!(client.reader.warnings(), [NO_NOTES]);
}

/// With nothing configured but a real copy, no custom field value and no
/// note or task comes over, and the skipped fields are named, not valued.
#[tokio::test(start_paused = true)]
async fn by_default_no_custom_fields_notes_or_tasks_are_copied() {
    let proxy = Arc::new(Proxy::new(fixture()[..=OPPORTUNITIES].to_vec()));
    let snapshot = connections_with(&proxy, Arc::default(), safe())
        .snapshot(&user(), &|_, _| {})
        .await
        .unwrap();

    assert!(
        !proxy
            .tools()
            .iter()
            .any(|tool| tool == "HIGHLEVEL_MCP_CONTACTS_GET_ALL_TASKS"),
        "notes and tasks are not even read"
    );
    let labels: Vec<&str> = snapshot
        .contacts
        .iter()
        .flat_map(|c| c.properties.iter().map(|p| p.label.as_str()))
        .chain(
            snapshot
                .deals
                .iter()
                .flat_map(|d| d.properties.iter().map(|p| p.label.as_str())),
        )
        .collect();
    for absent in ["Loan amount", "Rate lock date", "Notes", "Tasks"] {
        assert!(!labels.contains(&absent), "{absent} in {labels:?}");
    }
    let skipped = snapshot
        .warnings
        .iter()
        .find(|w| w.contains("custom fields were not copied"))
        .expect("a warning naming the skipped fields");
    assert!(
        skipped.contains("Loan amount (contact.loan_amount)"),
        "{skipped}"
    );
    assert!(
        skipped.contains("Rate lock date (opportunity.rate_lock_date)"),
        "{skipped}"
    );
    assert!(
        snapshot
            .warnings
            .iter()
            .all(|w| !w.contains("450000") && !w.contains("2026-04-15")),
        "never a value: {:?}",
        snapshot.warnings
    );
    assert!(
        snapshot
            .warnings
            .iter()
            .any(|w| w.contains("notes and tasks were not copied")),
        "{:?}",
        snapshot.warnings
    );
}

#[tokio::test(start_paused = true)]
async fn only_custom_fields_on_the_allowlist_are_copied() {
    let proxy = Arc::new(Proxy::new(fixture()[..=OPPORTUNITIES].to_vec()));
    let snapshot = connections_with(
        &proxy,
        Arc::default(),
        Setup {
            custom_fields: HashSet::from(["contact.loan_amount".to_owned()]),
            ..safe()
        },
    )
    .snapshot(&user(), &|_, _| {})
    .await
    .unwrap();
    assert!(
        snapshot.contacts[0]
            .properties
            .iter()
            .any(|p| p.label == "Loan amount" && p.value == "450000")
    );
    assert!(
        !snapshot.deals[0]
            .properties
            .iter()
            .any(|p| p.label == "Rate lock date"),
        "not on the allowlist"
    );
    let skipped = snapshot
        .warnings
        .iter()
        .find(|w| w.contains("custom fields were not copied"))
        .unwrap();
    assert!(!skipped.contains("Loan amount"), "{skipped}");
    assert!(skipped.contains("Rate lock date"), "{skipped}");
    assert!(skipped.contains("Custom field cf_unknown1"), "{skipped}");
}

/// A preview: four reads, counts and field names (never a value), nothing
/// copied or kept, and pages an earlier read kept untouched.
#[tokio::test(start_paused = true)]
async fn a_preview_counts_names_fields_and_copies_nothing() {
    let fixture = fixture();
    let checkpoints = Arc::new(Checkpoints::default());
    let earlier = CheckpointPage {
        listing: "contacts".into(),
        next: None,
        items: vec![serde_json::json!({ "id": "con_kept1" })],
    };
    checkpoints.pages.lock().unwrap().push(earlier.clone());
    let proxy = Arc::new(Proxy::new(vec![
        fixture[CUSTOM_FIELDS].clone(),
        fixture[PIPELINES].clone(),
        fixture[CONTACTS_1].clone(),
        fixture[OPPORTUNITIES].clone(),
    ]));
    let preview = connections_with(&proxy, checkpoints.clone(), safe())
        .preview(&user())
        .await
        .unwrap()
        .unwrap();

    assert_eq!(
        preview.contacts,
        Count {
            found: 2,
            more: false
        }
    );
    assert_eq!(
        preview.deals,
        Count {
            found: 1,
            more: false
        }
    );
    assert_eq!(preview.pipelines, 1);
    assert!(preview.notes_and_tasks);
    let keys: Vec<(&str, &str)> = preview
        .custom_fields
        .iter()
        .map(|field| (field.key.as_str(), field.name.as_str()))
        .collect();
    assert!(
        keys.contains(&("contact.loan_amount", "Loan amount")),
        "{keys:?}"
    );
    assert!(
        keys.contains(&("opportunity.rate_lock_date", "Rate lock date")),
        "{keys:?}"
    );
    let shown = serde_json::to_string(&preview).unwrap();
    for value in ["Wile", "wile@", "450000", "Coyote refinance"] {
        assert!(
            !shown.contains(value),
            "no record data: {value:?} in {shown}"
        );
    }
    assert_eq!(
        proxy.tools(),
        [
            "HIGHLEVEL_MCP_LOCATIONS_GET_CUSTOM_FIELDS",
            "HIGHLEVEL_MCP_OPPORTUNITIES_GET_PIPELINES",
            "HIGHLEVEL_MCP_CONTACTS_GET_CONTACTS",
            "HIGHLEVEL_MCP_OPPORTUNITIES_SEARCH_OPPORTUNITY",
        ]
    );
    assert!(
        checkpoints.current.lock().unwrap().is_none(),
        "no read claimed"
    );
    assert_eq!(
        checkpoints.kept(),
        [earlier],
        "an earlier read's pages stay"
    );
}

/// Do-not-contact comes over first on every contact, and a contact whose
/// state HighLevel did not give reads Unknown, never No.
#[tokio::test(start_paused = true)]
async fn do_not_contact_comes_over_and_missing_reads_unknown() {
    let proxy = Arc::new(Proxy::new(fixture()));
    let snapshot = connections(&proxy, Some("loc_test1"))
        .snapshot(&user(), &|_, _| {})
        .await
        .unwrap();
    let first_two = |index: usize| -> Vec<(String, String)> {
        snapshot.contacts[index]
            .properties
            .iter()
            .take(2)
            .map(|p| (p.label.clone(), p.value.clone()))
            .collect()
    };
    assert_eq!(
        first_two(0),
        [
            ("Do not contact".to_owned(), "Yes".to_owned()),
            (
                "Do not contact channels".to_owned(),
                "Call (permanent), SMS".to_owned()
            ),
        ]
    );
    assert_eq!(
        first_two(1)[0],
        ("Do not contact".to_owned(), "Unknown".to_owned())
    );
}

#[tokio::test(start_paused = true)]
async fn a_repeated_cursor_fails_instead_of_looping() {
    let page = serde_json::json!({
        "contacts": [ { "id": "con_wile1" } ],
        "meta": {
            "nextPageUrl": "https://services.leadconnectorhq.com/contacts/?startAfterId=con_wile1",
            "startAfter": 1740821490255_u64,
            "startAfterId": "con_wile1"
        }
    });
    let proxy = Arc::new(Proxy::new(vec![page.clone(), page]));
    let connections = connections(&proxy, Some("loc_test1"));
    let user = user();
    let client = client(&connections, &user).await;
    let error = client
        .pages(
            "contacts",
            "contacts",
            Kept::default(),
            |after| GhlRead::Contacts { after },
            &|_| {},
        )
        .await
        .unwrap_err();
    assert!(matches!(error, CrmError::Decode(_)), "{error:?}");
    assert_eq!(proxy.tools().len(), 2);
}

/// A contact HighLevel no longer has keeps a warning, whether the tool
/// failed or answered HighLevel's 404 inside its result.
#[tokio::test(start_paused = true)]
async fn a_contact_whose_tasks_are_gone_keeps_a_warning() {
    let proxy = Arc::new(Proxy::default());
    proxy.fail("Contact not found");
    proxy.answer(json!({
        "data": { "success": false, "statusCode": 404, "message": "Contact not found" }
    }));
    let connections = connections(&proxy, Some("loc_test1"));
    let user = user();
    let client = client(&connections, &user).await;
    for _ in 0..2 {
        let tasks = client
            .activity(
                "tasks",
                "tasks",
                GhlRead::Tasks {
                    contact: ObjectId::parse("con_gone1").unwrap(),
                },
            )
            .await
            .unwrap();
        assert!(tasks.is_empty());
    }
    let warnings = client.reader.warnings();
    assert_eq!(warnings.len(), 2, "{warnings:?}");
    assert!(warnings[0].contains("502"), "{warnings:?}");
    assert!(warnings[1].contains("404"), "{warnings:?}");
}

/// A read that stops part way keeps what it read, and the next attempt
/// starts from the page after it instead of from the first page.
#[tokio::test(start_paused = true)]
async fn a_read_that_stops_resumes_from_its_last_page() {
    let fixture = fixture();
    let checkpoints = Arc::new(Checkpoints::default());
    let first = Arc::new(Proxy::new(fixture[..=CONTACTS_1].to_vec()));
    first.fail("upstream down");
    let error = connections_keeping(&first, Some("loc_test1"), checkpoints.clone())
        .snapshot(&user(), &|_, _| {})
        .await
        .unwrap_err();
    assert!(
        matches!(error, CrmError::Decode(_) | CrmError::Upstream { .. }),
        "{error:?}"
    );
    assert_eq!(checkpoints.kept().len(), 1, "the first contacts page");

    let second = Arc::new(Proxy::new(
        fixture[..CONTACTS_1]
            .iter()
            .chain(&fixture[CONTACTS_1 + 1..])
            .cloned()
            .collect(),
    ));
    let snapshot = connections_keeping(&second, Some("loc_test1"), checkpoints.clone())
        .snapshot(&user(), &|_, _| {})
        .await
        .unwrap();

    let contact_pages: Vec<Value> = second
        .calls()
        .into_iter()
        .filter(|(tool, _)| tool == "HIGHLEVEL_MCP_CONTACTS_GET_CONTACTS")
        .map(|(_, arguments)| arguments)
        .collect();
    assert_eq!(
        contact_pages,
        [contacts_after_wile()],
        "the first page is not read again"
    );
    let names: Vec<_> = snapshot.contacts.iter().map(|c| c.name.clone()).collect();
    assert_eq!(
        names,
        [
            Some("Wile Coyote".to_owned()),
            Some("Road Runner".to_owned())
        ]
    );
    assert!(
        snapshot.contacts[0]
            .properties
            .iter()
            .any(|p| p.label == "Tasks"),
        "tasks still come over for a resumed contact"
    );
    assert!(
        checkpoints.kept().is_empty(),
        "a whole read drops its pages"
    );
}

/// Kept notes and tasks are not read again.
#[tokio::test(start_paused = true)]
async fn kept_notes_and_tasks_are_not_read_again() {
    let fixture = fixture();
    let checkpoints = Arc::new(Checkpoints::default());
    checkpoints.pages.lock().unwrap().push(CheckpointPage {
        listing: "activity".into(),
        next: None,
        items: vec![serde_json::json!({
            "contact": "con_wile1",
            "notes": [ { "body": "Kept note", "dateAdded": "2026-03-02T00:00:00Z" } ],
            "tasks": []
        })],
    });
    // Everything but con_wile1's tasks.
    let proxy = Arc::new(Proxy::new(
        fixture[..WILE_TASKS]
            .iter()
            .chain(&fixture[WILE_TASKS + 1..])
            .cloned()
            .collect(),
    ));
    let snapshot = connections_keeping(&proxy, Some("loc_test1"), checkpoints)
        .snapshot(&user(), &|_, _| {})
        .await
        .unwrap();
    assert!(
        !proxy
            .calls()
            .iter()
            .any(|(_, arguments)| arguments["path_contactId"] == "con_wile1")
    );
    assert!(
        snapshot.contacts[0]
            .properties
            .iter()
            .any(|p| p.label == "Notes" && p.value == "2026-03-02: Kept note")
    );
}

/// Past the limit, contacts come over without notes and tasks, with a plan
/// warning, so one read stays inside the daily request limit.
#[tokio::test(start_paused = true)]
async fn notes_and_tasks_are_read_for_the_first_5000_contacts_only() {
    let total = MAX_ACTIVITY_CONTACTS + 1;
    let mut bodies = vec![
        serde_json::json!({ "customFields": [] }),
        serde_json::json!({ "pipelines": [] }),
    ];
    let ids: Vec<String> = (0..total).map(|n| format!("con_{n}")).collect();
    let pages: Vec<&[String]> = ids.chunks(PAGE).collect();
    for (index, page) in pages.iter().enumerate() {
        let last = page.last().unwrap();
        let more = index + 1 < pages.len();
        bodies.push(serde_json::json!({
            "contacts": page.iter().map(|id| serde_json::json!({ "id": id })).collect::<Vec<_>>(),
            "meta": {
                "nextPageUrl": if more { "https://services.leadconnectorhq.com/contacts/" } else { "" },
                "startAfter": index,
                "startAfterId": last
            }
        }));
    }
    bodies.push(serde_json::json!({ "opportunities": [], "meta": { "nextPageUrl": null } }));
    for _ in 0..MAX_ACTIVITY_CONTACTS {
        bodies.push(serde_json::json!({ "tasks": [] }));
    }
    let proxy = Arc::new(Proxy::new(bodies));

    let snapshot = connections(&proxy, Some("loc_test1"))
        .snapshot(&user(), &|_, _| {})
        .await
        .unwrap();

    assert_eq!(snapshot.contacts.len(), total);
    let task_reads = proxy
        .tools()
        .iter()
        .filter(|tool| *tool == "HIGHLEVEL_MCP_CONTACTS_GET_ALL_TASKS")
        .count();
    assert_eq!(task_reads, MAX_ACTIVITY_CONTACTS);
    let past = format!("con_{MAX_ACTIVITY_CONTACTS}");
    assert!(
        !proxy
            .calls()
            .iter()
            .any(|(_, arguments)| arguments["path_contactId"] == past.as_str()),
        "the contact past the limit is not asked for"
    );
    assert!(
        snapshot
            .warnings
            .iter()
            .any(|w| w.contains("first 5000 GoHighLevel contacts")),
        "{:?}",
        snapshot.warnings
    );
}

/// Every read and the tool it runs, with its arguments; reads with no tool
/// in the toolkit are unavailable with their warning.
#[test]
fn each_read_runs_its_tool() {
    let after = Some(After {
        start_after: "1740821490255".to_owned(),
        start_after_id: "con_wile1".to_owned(),
    });
    let contact = ObjectId::parse("con_wile1").unwrap();
    let run = |slug: &'static str, arguments: Value| GhlTool::Run { slug, arguments };
    for (read, tool) in [
        (GhlRead::Users, GhlTool::Unavailable(NO_USERS)),
        (
            GhlRead::Businesses { skip: 0 },
            GhlTool::Unavailable(NO_BUSINESSES),
        ),
        (
            GhlRead::Notes {
                contact: contact.clone(),
            },
            GhlTool::Unavailable(NO_NOTES),
        ),
        (
            GhlRead::CustomFields,
            run(
                "HIGHLEVEL_MCP_LOCATIONS_GET_CUSTOM_FIELDS",
                json!({ "query_model": "all" }),
            ),
        ),
        (
            GhlRead::Pipelines,
            run("HIGHLEVEL_MCP_OPPORTUNITIES_GET_PIPELINES", json!({})),
        ),
        (
            GhlRead::Contacts { after: None },
            run(
                "HIGHLEVEL_MCP_CONTACTS_GET_CONTACTS",
                json!({ "query_limit": 100 }),
            ),
        ),
        (
            GhlRead::Contacts {
                after: after.clone(),
            },
            run("HIGHLEVEL_MCP_CONTACTS_GET_CONTACTS", contacts_after_wile()),
        ),
        (
            GhlRead::Opportunities { after: None },
            run(
                "HIGHLEVEL_MCP_OPPORTUNITIES_SEARCH_OPPORTUNITY",
                opportunities_first(),
            ),
        ),
        (
            GhlRead::Opportunities { after },
            run(
                "HIGHLEVEL_MCP_OPPORTUNITIES_SEARCH_OPPORTUNITY",
                json!({
                    "query_limit": 100,
                    "query_status": "all",
                    "query_getNotes": false,
                    "query_getTasks": false,
                    "query_startAfter": "1740821490255",
                    "query_startAfterId": "con_wile1",
                }),
            ),
        ),
        (
            GhlRead::Tasks { contact },
            run(
                "HIGHLEVEL_MCP_CONTACTS_GET_ALL_TASKS",
                json!({ "path_contactId": "con_wile1" }),
            ),
        ),
    ] {
        assert_eq!(read.tool(), tool, "{read:?}");
    }
}

/// HighLevel's JSON is found under whatever envelope the tool wrapped it
/// in, and comes out exactly as HighLevel sent it.
#[test]
fn a_tool_answer_is_unwrapped_to_highlevels_json() {
    let page = json!({ "contacts": [{ "id": "con_wile1" }], "meta": { "total": 1 } });
    let text = page.to_string();
    for answer in [
        page.clone(),
        json!({ "data": page.clone() }),
        json!({ "data": { "data": page.clone() }, "successful": true }),
        json!({ "content": [{ "type": "text", "text": text.clone() }] }),
        json!({ "data": { "content": [{ "type": "text", "text": text.clone() }], "isError": false } }),
        json!({ "structuredContent": { "success": true, "data": page.clone() } }),
        json!({ "response_data": text.clone() }),
        Value::String(text.clone()),
    ] {
        assert_eq!(
            unwrap_answer("contacts", answer.clone()).unwrap(),
            page,
            "{answer}"
        );
    }
}

/// HighLevel's errors inside a tool's answer keep their status; a rate
/// limit is a 429 however it is said.
#[test]
fn an_error_inside_a_tool_answer_keeps_its_status() {
    for (answer, expected) in [
        (
            json!({ "data": { "statusCode": 429, "message": "Too many requests" } }),
            429,
        ),
        (
            json!({ "content": [{ "type": "text", "text": "Rate limit exceeded" }], "isError": true }),
            429,
        ),
        (
            json!({ "data": { "success": false, "status": 404, "message": "Contact not found" } }),
            404,
        ),
        (
            json!({ "content": [{ "type": "text", "text": "Something broke" }], "isError": true }),
            502,
        ),
    ] {
        match unwrap_answer("tasks", answer.clone()) {
            Err(CrmError::Upstream { status, .. }) => assert_eq!(status, expected, "{answer}"),
            other => panic!("{answer}: {other:?}"),
        }
    }
}

/// An answer without the list fails naming the envelope's fields, never
/// its values.
#[test]
fn an_answer_without_the_list_names_its_fields_only() {
    let error = unwrap_answer(
        "contacts",
        json!({ "data": { "people": [{ "email": "wile@example.com" }] } }),
    )
    .unwrap_err();
    let CrmError::Decode(message) = &error else {
        panic!("{error:?}");
    };
    assert!(message.contains("`contacts`"), "{message}");
    assert!(message.contains("data"), "{message}");
    assert!(!message.contains("wile@"), "{message}");
}
