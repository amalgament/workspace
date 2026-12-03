//! Data feeds through the real CRM, pipeline, do-not-contact and access
//! services on a migrated database. Two teams: Ana owns North and Max is a
//! member there; Zoe owns South. Every person and number is made up.
#![cfg(feature = "outbound")]
// The pipeline service's futures nest deeper than the default allows.
#![recursion_limit = "256"]

use std::collections::BTreeMap;
use std::sync::Arc;

use ai_toolset::{AsyncTool, RequestContext, ServiceContext};
use crm::domain::{
    auth::CrmTeamReceipt,
    dnd::{AddressKind, DndRepo, DndState},
    feed::{
        models::{ExternalIds, NewEntryRecord, OnBackward},
        ports::{NewContact, Resolved, ReviewAnswer},
        *,
    },
    model::CrmError,
    pipeline_workflows::*,
    pipelines::{PipelineRecordType, PipelineServiceImpl, PipelineSharing},
    service::CrmServiceImpl,
    stages::*,
};
use crm::inbound::toolset::reviews::{
    CrmReviewToolContext, ListCrmReviews, ResolveCrmReview, ToolReviewAction,
};
use crm::outbound::{
    companies_repo::CompaniesRepositoryImpl, dnd::PgDndRepo, feed::PgFeedRepo,
    no_op_resolver::NoOpCompanyMetadataResolver, pipelines::PgPipelineRepo,
};
use databases::domain::models::Viewer;
use databases::outbound::{
    gateway_event_publisher::NoOpTableEventPublisher, pg_cell_store::PgCellStore,
};
use databases::wiring::{PgDatabasesService, build_service};
use entity_access::{
    domain::{models::*, service::EntityAccessServiceImpl},
    outbound::PgAccessRepository,
};
use macro_db_migrator::MACRO_DB_MIGRATIONS;
use macro_event_broker::NoopMacroEventBroker;
use macro_user_id::{cowlike::CowLike, user_id::MacroUserIdStr};
use properties::PropertiesPgRepo;
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

const ANA: &str = "macro|ana@north.example";
const MAX: &str = "macro|max@north.example";
const ZOE: &str = "macro|zoe@south.example";

type Access = EntityAccessServiceImpl<PgAccessRepository>;
type DatabaseService = PgDatabasesService<NoOpTableEventPublisher, NoopMacroEventBroker, Access>;
type Pipelines = PipelineServiceImpl<
    PgPipelineRepo<PgCellStore<PropertiesPgRepo>>,
    DatabaseService,
    Access,
    Stages,
>;
type Crm = CrmServiceImpl<CompaniesRepositoryImpl, NoOpCompanyMetadataResolver>;
type Workflows = PipelineWorkflowServiceImpl<Pipelines, Crm, Access>;
type Feed = CrmFeedServiceImpl<PgFeedRepo, PgDndRepo, Access, Workflows>;

/// The team's stage template: new pipelines copy it.
struct Stages;
impl StageDefinitionStore for Stages {
    async fn get_team_stage_set(
        &self,
        _: &CrmTeamReceipt<MemberTeamRole>,
    ) -> Result<Option<TeamStageSet>, CrmError> {
        Ok(Some(TeamStageSet {
            definition_id: Uuid::nil(),
            stages: vec![TeamStage {
                id: Uuid::nil(),
                label: "New".into(),
                display_order: 0,
            }],
        }))
    }
    async fn create_team_stage_set(
        &self,
        _: &CrmTeamReceipt<MemberTeamRole>,
        _: &[String],
    ) -> Result<TeamStageSet, CrmError> {
        unreachable!("feeds never edit the template")
    }
    async fn replace_stages(
        &self,
        _: &CrmTeamReceipt<MemberTeamRole>,
        _: Uuid,
        _: StageReplacePlan,
    ) -> Result<TeamStageSet, CrmError> {
        unreachable!("feeds never edit the template")
    }
    async fn delete_team_stage_set(
        &self,
        _: &CrmTeamReceipt<MemberTeamRole>,
        _: Uuid,
    ) -> Result<(), CrmError> {
        unreachable!("feeds never edit the template")
    }
}

fn user(id: &str) -> MacroUserIdStr<'static> {
    MacroUserIdStr::parse_from_str(id).unwrap().into_owned()
}

struct World {
    feed: Arc<Feed>,
    workflows: Arc<Workflows>,
    dnd: PgDndRepo,
    pool: PgPool,
    north: Uuid,
    south: Uuid,
    /// A North company, and Sam, a contact there the CRM already had.
    acme: Uuid,
    sam: Uuid,
}

impl World {
    fn as_(&self, person: &str, team: Uuid) -> FeedOrigin {
        FeedOrigin {
            user: user(person),
            team,
            worker_id: None,
            run_id: None,
            source: None,
        }
    }
    fn ana(&self) -> FeedOrigin {
        self.as_(ANA, self.north)
    }
    fn zoe(&self) -> FeedOrigin {
        self.as_(ZOE, self.south)
    }
    async fn contacts(&self, team: Uuid) -> i64 {
        sqlx::query_scalar!(
            r#"SELECT COUNT(*) AS "count!" FROM crm_contacts ct WHERE ct.team_id = $1"#,
            team
        )
        .fetch_one(&self.pool)
        .await
        .unwrap()
    }
    async fn identities(&self, contact: Uuid) -> Vec<(String, String, String)> {
        sqlx::query!(
            "SELECT kind, source, value FROM crm_identities WHERE contact_id = $1
             ORDER BY kind, source, value",
            contact
        )
        .fetch_all(&self.pool)
        .await
        .unwrap()
        .into_iter()
        .map(|row| (row.kind, row.source, row.value))
        .collect()
    }
    async fn open_reviews(&self, team: Uuid) -> i64 {
        sqlx::query_scalar!(
            r#"SELECT COUNT(*) AS "count!" FROM crm_review_items
               WHERE team_id = $1 AND status = 'open'"#,
            team
        )
        .fetch_one(&self.pool)
        .await
        .unwrap()
    }
}

async fn world(pool: &PgPool) -> World {
    for id in [ANA, MAX, ZOE] {
        let uid = Uuid::now_v7();
        sqlx::query!(
            "INSERT INTO macro_user (id, username, email, stripe_customer_id) VALUES ($1,$2,$2,$2)",
            uid,
            id
        )
        .execute(pool)
        .await
        .unwrap();
        sqlx::query!(
            r#"INSERT INTO "User" (id, email, macro_user_id) VALUES ($1,$1,$2)"#,
            id,
            uid
        )
        .execute(pool)
        .await
        .unwrap();
    }
    let team = async |name: &str, owner: &str, members: &[(&str, &str)]| {
        let team = Uuid::now_v7();
        sqlx::query!(
            "INSERT INTO team (id, name, owner_id) VALUES ($1, $2, $3)",
            team,
            name,
            owner
        )
        .execute(pool)
        .await
        .unwrap();
        for (id, role) in members {
            sqlx::query(
                "INSERT INTO team_user (team_id, user_id, team_role) VALUES ($1, $2, $3::team_role)",
            )
            .bind(team)
            .bind(id)
            .bind(role)
            .execute(pool)
            .await
            .unwrap();
        }
        sqlx::query!(
            "INSERT INTO team_crm_settings (team_id, crm_enabled) VALUES ($1, true)",
            team
        )
        .execute(pool)
        .await
        .unwrap();
        team
    };
    let north = team("North", ANA, &[(ANA, "owner"), (MAX, "member")]).await;
    let south = team("South", ZOE, &[(ZOE, "owner")]).await;
    let acme = Uuid::now_v7();
    sqlx::query!(
        "INSERT INTO crm_companies (id, team_id, custom_name, first_interaction, last_interaction)
         VALUES ($1, $2, 'Acme', now(), now())",
        acme,
        north
    )
    .execute(pool)
    .await
    .unwrap();
    sqlx::query!(
        "INSERT INTO crm_domains (company_id, team_id, domain) VALUES ($1, $2, 'acme.example')",
        acme,
        north
    )
    .execute(pool)
    .await
    .unwrap();
    let sam = Uuid::now_v7();
    sqlx::query!(
        "INSERT INTO crm_contacts (id, company_id, email, name, first_interaction, last_interaction)
         VALUES ($1, $2, 'sam@acme.example', 'Sam Lee', now(), now())",
        sam,
        acme
    )
    .execute(pool)
    .await
    .unwrap();

    let access = Arc::new(Access::new(PgAccessRepository::new(pool.clone())));
    let databases = Arc::new(build_service(
        pool.clone(),
        access.clone(),
        NoOpTableEventPublisher,
        NoopMacroEventBroker,
    ));
    let pipelines = Pipelines::new(
        PgPipelineRepo::new(
            pool.clone(),
            PgCellStore::new(pool.clone(), PropertiesPgRepo::new(pool.clone())),
        ),
        databases,
        access.clone(),
        Stages,
    );
    let crm = Arc::new(Crm::new(
        CompaniesRepositoryImpl::new(pool.clone()),
        NoOpCompanyMetadataResolver,
    ));
    let workflows = Arc::new(Workflows::new(
        Arc::new(pipelines),
        crm.clone(),
        access.clone(),
    ));
    World {
        feed: Arc::new(Feed::new(
            PgFeedRepo::new(pool.clone()),
            PgDndRepo::new(pool.clone()),
            access,
            workflows.clone(),
        )),
        workflows,
        dnd: PgDndRepo::new(pool.clone()),
        pool: pool.clone(),
        north,
        south,
        acme,
        sam,
    }
}

fn person(
    email: Option<&str>,
    phone: Option<&str>,
    external: Option<(&str, &str)>,
) -> UpsertContact {
    UpsertContact {
        email: email.map(str::to_owned),
        phone: phone.map(str::to_owned),
        external: ExternalIds::Many(
            external
                .into_iter()
                .map(|(source, id)| ExternalId {
                    source: source.to_owned(),
                    id: id.to_owned(),
                })
                .collect(),
        ),
        ..UpsertContact::default()
    }
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_person_is_found_again_by_outside_id_then_email_then_phone(pool: PgPool) {
    let world = world(&pool).await;
    let ana = world.ana();
    let created = world
        .feed
        .upsert_contact(
            &ana,
            UpsertContact {
                name: Some("Dana Reed".into()),
                ..person(
                    Some("Dana.Reed@Mail.Example"),
                    Some("(303) 555-0142"),
                    Some(("los_borrower", "B-0091")),
                )
            },
        )
        .await
        .unwrap();
    assert_eq!(created.outcome, ContactOutcome::Created);
    let dana = created.contact_id.unwrap();
    // Stored normalized.
    assert_eq!(
        world.identities(dana).await,
        [
            (
                "email".to_owned(),
                String::new(),
                "dana.reed@mail.example".to_owned()
            ),
            (
                "external".to_owned(),
                "los_borrower".to_owned(),
                "B-0091".to_owned()
            ),
            ("phone".to_owned(), String::new(), "+13035550142".to_owned()),
        ]
    );

    // Each identifier alone, in another spelling, finds the same person,
    // and so does a rerun of the whole record.
    for again in [
        person(None, None, Some(("los_borrower", " B-0091 "))),
        person(Some(" DANA.REED@mail.example"), None, None),
        person(None, Some("303.555.0142"), None),
        person(
            Some("dana.reed@mail.example"),
            Some("+1 303 555 0142"),
            Some(("los_borrower", "B-0091")),
        ),
    ] {
        let found = world.feed.upsert_contact(&ana, again).await.unwrap();
        assert_eq!(found.outcome, ContactOutcome::Matched);
        assert_eq!(found.contact_id, Some(dana));
    }
    // A second kind of id from the same system is attached to them.
    let found = world
        .feed
        .upsert_contact(
            &ana,
            person(
                Some("dana.reed@mail.example"),
                None,
                Some(("los_guid", "9f1c")),
            ),
        )
        .await
        .unwrap();
    assert_eq!(found.contact_id, Some(dana));
    assert_eq!(world.identities(dana).await.len(), 4);
    // Sam and Dana: nobody was added along the way.
    assert_eq!(world.contacts(world.north).await, 2);
    assert_eq!(world.open_reviews(world.north).await, 0);
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_contact_the_crm_already_had_is_matched_by_its_email_and_keeps_its_name(pool: PgPool) {
    let world = world(&pool).await;
    let name = async || {
        sqlx::query_scalar!("SELECT name FROM crm_contacts WHERE id = $1", world.sam)
            .fetch_one(&pool)
            .await
            .unwrap()
    };
    // A feed that knows his email, and brings an outside id that happens to
    // read like a name and another name for him: his own name stays.
    let found = world
        .feed
        .upsert_contact(
            &world.ana(),
            UpsertContact {
                name: Some("Someone Else".into()),
                ..person(Some("SAM@acme.example"), None, Some(("a", "Sam Lee")))
            },
        )
        .await
        .unwrap();
    assert_eq!(found.outcome, ContactOutcome::Matched);
    assert_eq!(found.contact_id, Some(world.sam));
    assert_eq!(name().await.as_deref(), Some("Sam Lee"));

    // Knowing his email is not enough to put a phone on him: a person is
    // asked, and nothing is attached.
    let before = world.identities(world.sam).await;
    let asked = world
        .feed
        .upsert_contact(
            &world.ana(),
            person(Some("sam@acme.example"), Some("720-555-0188"), None),
        )
        .await
        .unwrap();
    assert_eq!(asked.outcome, ContactOutcome::Review);
    assert_eq!(asked.reason, Some("new_phone_or_email_for_contact"));
    assert_eq!(world.identities(world.sam).await, before);
    let by_phone = world
        .feed
        .upsert_contact(
            &world.ana(),
            UpsertContact {
                create: Some(false),
                ..person(None, Some("7205550188"), None)
            },
        )
        .await
        .unwrap();
    assert_eq!(by_phone.reason, Some("no_contact_matches"));
    // Nor is an outside id enough to add a second email.
    let asked = world
        .feed
        .upsert_contact(
            &world.ana(),
            person(Some("other@mail.example"), None, Some(("a", "Sam Lee"))),
        )
        .await
        .unwrap();
    assert_eq!(asked.reason, Some("new_phone_or_email_for_contact"));
    assert_eq!(world.identities(world.sam).await, before);
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_lead_with_only_a_phone_becomes_a_contact_and_gains_an_email_only_from_a_person(
    pool: PgPool,
) {
    let world = world(&pool).await;
    let ana = world.ana();
    let created = world
        .feed
        .upsert_contact(&ana, person(None, Some("303-555-0171"), None))
        .await
        .unwrap();
    assert_eq!(created.outcome, ContactOutcome::Created);
    let lead = created.contact_id.unwrap();
    let row = async || {
        sqlx::query!(
            r#"SELECT ct.email, ct.name, ct.manually_created, ct.company_id
               FROM crm_contacts ct
               WHERE ct.id = $1"#,
            lead
        )
        .fetch_one(&pool)
        .await
        .unwrap()
    };
    let stored = row().await;
    // No email or name was given, so none is stored: nothing stands in for
    // either, and the contact has no company.
    assert_eq!(stored.email, None);
    assert_eq!(stored.name, None);
    assert!(stored.manually_created);
    assert_eq!(stored.company_id, None);

    // The same lead again adds nobody, and a name fills the empty one.
    let again = world
        .feed
        .upsert_contact(
            &ana,
            UpsertContact {
                name: Some("Lee Park".into()),
                ..person(None, Some("(303) 555 0171"), None)
            },
        )
        .await
        .unwrap();
    assert_eq!(
        (again.outcome, again.contact_id),
        (ContactOutcome::Matched, Some(lead))
    );
    assert_eq!(row().await.name.as_deref(), Some("Lee Park"));

    // Whoever knows the number cannot put their own email on its contact:
    // a phone with a new email beside it is left for a person, even though
    // the contact has no email yet.
    let asked = world
        .feed
        .upsert_contact(
            &ana,
            person(Some("lee.park@gmail.com"), Some("303-555-0171"), None),
        )
        .await
        .unwrap();
    assert_eq!(asked.outcome, ContactOutcome::Review);
    assert_eq!(asked.reason, Some("phone_matches_contact_with_other_email"));
    assert_eq!(row().await.email, None);
    assert_eq!(world.contacts(world.north).await, 2);

    // A person says it is them: now the email is theirs. A second answer
    // to the same item is refused and writes nothing.
    let answer = ReviewResolution::UseContact { contact_id: lead };
    world
        .feed
        .resolve_review(&ana, asked.review_id.unwrap(), answer)
        .await
        .unwrap();
    assert_eq!(row().await.email.as_deref(), Some("lee.park@gmail.com"));
    assert!(matches!(
        world
            .feed
            .resolve_review(&ana, asked.review_id.unwrap(), ReviewResolution::NewContact)
            .await,
        Err(FeedError::Refused(_))
    ));
    assert_eq!(world.contacts(world.north).await, 2);
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_new_contact_with_an_email_goes_where_the_crm_would_put_them(pool: PgPool) {
    let world = world(&pool).await;
    let ana = world.ana();
    let company = async |contact: Uuid| {
        sqlx::query!(
            r#"SELECT ct.company_id FROM crm_contacts ct WHERE ct.id = $1"#,
            contact
        )
        .fetch_one(&pool)
        .await
        .unwrap()
    };
    // A business domain the team has a company for: that company.
    sqlx::query!(
        "INSERT INTO crm_domains (company_id, team_id, domain) VALUES ($1, $2, 'acme-widgets.com')",
        world.acme,
        world.north
    )
    .execute(&pool)
    .await
    .unwrap();
    let at_acme = world
        .feed
        .upsert_contact(
            &ana,
            person(Some("kay@acme-widgets.com"), None, Some(("los", "1"))),
        )
        .await
        .unwrap()
        .contact_id
        .unwrap();
    assert_eq!(company(at_acme).await.company_id, Some(world.acme));
    // A personal provider, or a business domain it has no company for: no
    // company, and never a new one.
    for email in ["kay@gmail.com", "kay@unknown-firm-llc.com"] {
        let contact = world
            .feed
            .upsert_contact(&ana, person(Some(email), None, None))
            .await
            .unwrap()
            .contact_id
            .unwrap();
        assert_eq!(company(contact).await.company_id, None);
    }
    // Two feeds bringing one new outside id at once, under different
    // emails, settle on one contact: the other is left for a person.
    let one = world.feed.upsert_contact(
        &ana,
        person(Some("first@gmail.com"), None, Some(("los", "77"))),
    );
    let two = world.feed.upsert_contact(
        &ana,
        person(Some("second@gmail.com"), None, Some(("los", "77"))),
    );
    let (one, two) = tokio::join!(one, two);
    let mut outcomes = [one.unwrap().outcome, two.unwrap().outcome];
    outcomes.sort_by_key(|outcome| outcome.as_ref().to_owned());
    assert_eq!(outcomes, [ContactOutcome::Created, ContactOutcome::Review]);
    let holders = sqlx::query_scalar!(
        r#"SELECT COUNT(*) AS "count!" FROM crm_contacts ct
           WHERE ct.team_id = $1 AND ct.email IN ('first@gmail.com', 'second@gmail.com')"#,
        world.north
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(holders, 1);
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn an_opt_out_always_stores_a_hold_or_is_refused(pool: PgPool) {
    let world = world(&pool).await;
    let ana = world.ana();
    let held = async |addresses: &[(AddressKind, &str)]| {
        let addresses: Vec<(AddressKind, String)> = addresses
            .iter()
            .map(|(kind, address)| (*kind, (*address).to_owned()))
            .collect();
        world
            .dnd
            .states(world.north, &addresses)
            .await
            .unwrap()
            .into_iter()
            .filter(|stored| stored.state == DndState::Blocked)
            .count()
    };
    world
        .feed
        .upsert_contact(
            &ana,
            person(
                Some("casey@mail.example"),
                Some("303-555-0166"),
                Some(("los", "9")),
            ),
        )
        .await
        .unwrap();
    // The opt-out names the person only by their outside id: every address
    // the team holds for them is held, on every channel.
    let opt_out = || UpsertContact {
        do_not_contact: Some(DoNotContact::All(true)),
        ..person(None, None, Some(("los", "9")))
    };
    world.feed.hold_contact(&ana, &opt_out()).await.unwrap();
    assert_eq!(
        held(&[
            (AddressKind::Email, "casey@mail.example"),
            (AddressKind::Phone, "+13035550166"),
        ])
        .await,
        4
    );
    let matched = world.feed.upsert_contact(&ana, opt_out()).await.unwrap();
    assert_eq!(matched.outcome, ContactOutcome::Matched);

    // Nobody matches and there is no address: nothing could be held, so the
    // call is refused and nobody is added. Never a success with no hold.
    let unknown = UpsertContact {
        do_not_contact: Some(DoNotContact::All(true)),
        ..person(None, None, Some(("los", "404")))
    };
    let before = world.contacts(world.north).await;
    assert!(matches!(
        world.feed.hold_contact(&ana, &unknown).await,
        Err(FeedError::Refused(_))
    ));
    assert!(matches!(
        world.feed.upsert_contact(&ana, unknown).await,
        Err(FeedError::Refused(_))
    ));
    assert_eq!(world.contacts(world.north).await, before);
    // An opt-out that brings a new number for a known email waits for a
    // person, and still holds every address the team has for that contact.
    let robin = world
        .feed
        .upsert_contact(
            &ana,
            person(Some("robin@mail.example"), Some("303-555-0111"), None),
        )
        .await
        .unwrap()
        .contact_id
        .unwrap();
    let moved = UpsertContact {
        do_not_contact: Some(DoNotContact::All(true)),
        ..person(Some("robin@mail.example"), Some("303-555-0122"), None)
    };
    world.feed.hold_contact(&ana, &moved).await.unwrap();
    assert_eq!(held(&[(AddressKind::Phone, "+13035550111")]).await, 3);
    let asked = world.feed.upsert_contact(&ana, moved).await.unwrap();
    assert_eq!(asked.outcome, ContactOutcome::Review);
    assert_eq!(asked.contact_id, Some(robin));
    assert_eq!(world.identities(robin).await.len(), 2);

    // With an address and no match, the address is held and the person added.
    let new = UpsertContact {
        do_not_contact: Some(DoNotContact::All(true)),
        ..person(Some("quinn@mail.example"), None, None)
    };
    world.feed.upsert_contact(&ana, new).await.unwrap();
    assert_eq!(held(&[(AddressKind::Email, "quinn@mail.example")]).await, 1);
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn an_answer_never_moves_an_email_off_the_contact_that_has_it(pool: PgPool) {
    let world = world(&pool).await;
    let ana = world.ana();
    // Tess is known only from email: her address is on her contact row and
    // nowhere else.
    let tess = Uuid::now_v7();
    sqlx::query!(
        "INSERT INTO crm_contacts (id, company_id, email, name, first_interaction, last_interaction)
         VALUES ($1, $2, 'tess@acme.example', 'Tess Roe', now(), now())",
        tess,
        world.acme
    )
    .execute(&pool)
    .await
    .unwrap();
    let elsewhere = async || {
        sqlx::query_scalar!(
            r#"SELECT COUNT(*) AS "count!" FROM crm_identities
               WHERE kind = 'email' AND value = 'tess@acme.example' AND contact_id <> $1"#,
            tess
        )
        .fetch_one(&pool)
        .await
        .unwrap()
    };
    let form = |phone: &str| person(Some("tess@acme.example"), Some(phone), None);

    // A form sends her email with a number she does not have. The answer
    // names her, and nothing is attached.
    let asked = world
        .feed
        .upsert_contact(&ana, form("720-555-0101"))
        .await
        .unwrap();
    assert_eq!(asked.outcome, ContactOutcome::Review);
    assert_eq!(asked.reason, Some("new_phone_or_email_for_contact"));
    assert_eq!(asked.contact_id, Some(tess));
    assert!(world.identities(tess).await.is_empty());
    // A person says it is someone new: the new contact takes the phone,
    // and the email stays hers.
    world
        .feed
        .resolve_review(&ana, asked.review_id.unwrap(), ReviewResolution::NewContact)
        .await
        .unwrap();
    assert_eq!(elsewhere().await, 0);
    // The same with an answer naming another contact.
    let asked = world
        .feed
        .upsert_contact(&ana, form("720-555-0102"))
        .await
        .unwrap();
    world
        .feed
        .resolve_review(
            &ana,
            asked.review_id.unwrap(),
            ReviewResolution::UseContact {
                contact_id: world.sam,
            },
        )
        .await
        .unwrap();
    assert_eq!(elsewhere().await, 0);
    // Her email still finds her, and only her.
    let found = world
        .feed
        .upsert_contact(&ana, person(Some("tess@acme.example"), None, None))
        .await
        .unwrap();
    assert_eq!(
        (found.outcome, found.contact_id),
        (ContactOutcome::Matched, Some(tess))
    );
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn review_items_are_capped_trimmed_and_shown_only_to_those_who_may_see(pool: PgPool) {
    let world = world(&pool).await;
    let ana = world.ana();
    let max = world.as_(MAX, world.north);
    // An item about a contact hidden from a member is not theirs to list
    // or answer; the refusal says nothing a stranger's item would not.
    sqlx::query!(
        "UPDATE crm_contacts SET hidden = TRUE WHERE id = $1",
        world.sam
    )
    .execute(&pool)
    .await
    .unwrap();
    let about_sam = world
        .feed
        .upsert_contact(
            &ana,
            person(Some("sam@acme.example"), Some("720-555-0188"), None),
        )
        .await
        .unwrap()
        .review_id
        .unwrap();
    assert_eq!(world.feed.reviews(&ana).await.unwrap().len(), 1);
    assert!(world.feed.reviews(&max).await.unwrap().is_empty());
    let refused = |result: Result<(), FeedError>| match result {
        Err(FeedError::Refused(text)) => text,
        other => panic!("expected a refusal, got {other:?}"),
    };
    let hidden = refused(
        world
            .feed
            .resolve_review(&max, about_sam, ReviewResolution::Dismiss)
            .await,
    );
    let missing = refused(
        world
            .feed
            .resolve_review(&max, Uuid::now_v7(), ReviewResolution::Dismiss)
            .await,
    );
    assert_eq!(hidden, missing);
    // A match on him is refused to the member in the same words as
    // anything else out of their reach.
    let Err(FeedError::Refused(text)) = world
        .feed
        .upsert_contact(&max, person(Some("sam@acme.example"), None, None))
        .await
    else {
        panic!("a hidden contact was matched for a member");
    };
    assert_eq!(text, "This is not available to the person this runs as.");

    // An entry's item keeps the key and the field names, never the values,
    // and is listed only for those who may change the pipeline.
    let pipeline = loans(&world, ANA, PipelineRecordType::Company).await;
    sqlx::query("DELETE FROM entity_access WHERE entity_id = $1 AND source_type = 'team'")
        .bind(pipeline)
        .execute(&pool)
        .await
        .unwrap();
    world
        .feed
        .upsert_entry(
            &ana,
            entry(
                pipeline,
                &[
                    ("Loan Number", json!("LN-5")),
                    ("Lender", json!("a private note")),
                ],
            ),
        )
        .await
        .unwrap();
    let items = world.feed.reviews(&ana).await.unwrap();
    let item = items
        .iter()
        .find(|item| item.pipeline_id == Some(pipeline))
        .unwrap();
    assert_eq!(item.incoming["key"], json!("LN-5"));
    assert!(!item.incoming.to_string().contains("a private note"));
    assert!(world.feed.reviews(&max).await.unwrap().is_empty());
    assert_eq!(
        refused(
            world
                .feed
                .resolve_review(&max, item.id, ReviewResolution::Dismiss)
                .await
        ),
        missing
    );

    // An answer kept for an idempotency key is replayed only to someone who
    // may still change the pipeline.
    let keyed = || UpsertEntry {
        create: Some(NewEntryRecord {
            record_id: world.acme,
        }),
        idempotency_key: Some("delivery-1".into()),
        ..entry(pipeline, &[("Loan Number", json!("LN-6"))])
    };
    world.feed.upsert_entry(&ana, keyed()).await.unwrap();
    assert!(
        world
            .feed
            .upsert_entry(&ana, keyed())
            .await
            .unwrap()
            .repeated
    );
    assert!(world.feed.upsert_entry(&max, keyed()).await.is_err());

    // A team holds at most so many open items; past that a call that would
    // open one more is refused, and a repeat of an open question is not.
    sqlx::query(
        "INSERT INTO crm_review_items
             (id, team_id, kind, reason, incoming, dedupe_key, created_by)
         SELECT gen_random_uuid(), $1, 'contact', 'no_contact_matches', '{}'::jsonb,
                'filler-' || n, 'macro|ana@north.example'
         FROM generate_series(1, 498) AS n",
    )
    .bind(world.north)
    .execute(&pool)
    .await
    .unwrap();
    let one_more = UpsertContact {
        create: Some(false),
        ..person(Some("overflow@mail.example"), None, None)
    };
    assert!(matches!(
        world.feed.upsert_contact(&ana, one_more).await,
        Err(FeedError::Refused(_))
    ));
    let repeat = world
        .feed
        .upsert_contact(
            &ana,
            person(Some("sam@acme.example"), Some("720-555-0188"), None),
        )
        .await
        .unwrap();
    assert_eq!(repeat.review_id, Some(about_sam));
    // More values than a field takes is refused before anything is read.
    let many: Vec<Value> = (0..51).map(|n| json!(n.to_string())).collect();
    assert!(matches!(
        world
            .feed
            .upsert_entry(
                &ana,
                entry(
                    pipeline,
                    &[("Loan Number", json!("LN-5")), ("Lender", json!(many))]
                ),
            )
            .await,
        Err(FeedError::Invalid(_))
    ));
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn an_uncertain_match_changes_nothing_and_asks_a_person_once(pool: PgPool) {
    let world = world(&pool).await;
    let ana = world.ana();
    let by_email = world
        .feed
        .upsert_contact(&ana, person(Some("pat@mail.example"), None, None))
        .await
        .unwrap()
        .contact_id
        .unwrap();
    let by_phone = world
        .feed
        .upsert_contact(&ana, person(None, Some("303-555-0110"), None))
        .await
        .unwrap()
        .contact_id
        .unwrap();
    let before = (
        world.identities(by_email).await,
        world.identities(by_phone).await,
        world.contacts(world.north).await,
    );

    // The email is one contact's and the phone is another's.
    let mixed = || UpsertContact {
        name: Some("Pat Doe".into()),
        ..person(
            Some("pat@mail.example"),
            Some("303-555-0110"),
            Some(("los_borrower", "B-7")),
        )
    };
    let asked = world.feed.upsert_contact(&ana, mixed()).await.unwrap();
    assert_eq!(asked.outcome, ContactOutcome::Review);
    assert_eq!(asked.contact_id, None);
    assert_eq!(asked.reason, Some("identifiers_match_different_contacts"));
    // Nothing merged, attached, renamed or added.
    assert_eq!(
        (
            world.identities(by_email).await,
            world.identities(by_phone).await,
            world.contacts(world.north).await,
        ),
        before
    );
    // A rerun asks the same question, not a second one.
    let again = world.feed.upsert_contact(&ana, mixed()).await.unwrap();
    assert_eq!(again.review_id, asked.review_id);
    assert_eq!(world.open_reviews(world.north).await, 1);

    let items = world.feed.reviews(&ana).await.unwrap();
    assert_eq!(items.len(), 1);
    let mut candidates = items[0].candidates.clone();
    candidates.sort();
    let mut expected = vec![by_email, by_phone];
    expected.sort();
    assert_eq!(candidates, expected);

    // A person says who it is; what came in goes to that contact only.
    world
        .feed
        .resolve_review(
            &ana,
            items[0].id,
            ReviewResolution::UseContact {
                contact_id: by_email,
            },
        )
        .await
        .unwrap();
    assert_eq!(world.open_reviews(world.north).await, 0);
    assert!(world.identities(by_email).await.contains(&(
        "external".to_owned(),
        "los_borrower".to_owned(),
        "B-7".to_owned()
    )));
    let resolved = world
        .feed
        .upsert_contact(&ana, person(None, None, Some(("los_borrower", "B-7"))))
        .await
        .unwrap();
    assert_eq!(resolved.contact_id, Some(by_email));
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn people_who_share_a_phone_stay_apart(pool: PgPool) {
    let world = world(&pool).await;
    let ana = world.ana();
    let first = world
        .feed
        .upsert_contact(
            &ana,
            person(Some("jo@mail.example"), Some("303-555-0133"), None),
        )
        .await
        .unwrap()
        .contact_id
        .unwrap();
    // The same number with someone else's email: not Jo for certain.
    let asked = world
        .feed
        .upsert_contact(
            &ana,
            person(Some("kim@mail.example"), Some("303-555-0133"), None),
        )
        .await
        .unwrap();
    assert_eq!(asked.outcome, ContactOutcome::Review);
    assert_eq!(asked.reason, Some("phone_matches_contact_with_other_email"));
    assert_eq!(world.contacts(world.north).await, 2);

    // A person says it is someone new: a second contact holds the number.
    // Two answers at once: one is taken, the other is refused and adds
    // nobody.
    let answer = || {
        world
            .feed
            .resolve_review(&ana, asked.review_id.unwrap(), ReviewResolution::NewContact)
    };
    let (one, two) = tokio::join!(answer(), answer());
    assert_eq!(usize::from(one.is_ok()) + usize::from(two.is_ok()), 1);
    assert_eq!(world.contacts(world.north).await, 3);
    // Storage itself refuses an answer to an item that is not open, and
    // writes nothing: the claim and the writes are one step.
    let late = ReviewAnswer::New(NewContact {
        name: Some("Late Answer".into()),
        email: None,
        personal: false,
        identities: Vec::new(),
        shared: true,
        confirmed_by: ANA.into(),
        include_hidden: true,
    });
    let resolved = PgFeedRepo::new(pool.clone())
        .resolve_review(world.north, asked.review_id.unwrap(), ANA, &late)
        .await
        .unwrap();
    assert_eq!(resolved, Resolved::NotOpen);
    assert_eq!(world.contacts(world.north).await, 3);
    let kim = world
        .feed
        .upsert_contact(&ana, person(Some("kim@mail.example"), None, None))
        .await
        .unwrap()
        .contact_id
        .unwrap();
    assert_ne!(kim, first);
    // The number alone now picks nobody.
    let shared = world
        .feed
        .upsert_contact(&ana, person(None, Some("303-555-0133"), None))
        .await
        .unwrap();
    assert_eq!(shared.outcome, ContactOutcome::Review);
    assert_eq!(shared.reason, Some("phone_shared_by_several_contacts"));
    // With their own email beside it, each is still found.
    let jo = world
        .feed
        .upsert_contact(
            &ana,
            person(Some("jo@mail.example"), Some("303-555-0133"), None),
        )
        .await
        .unwrap();
    assert_eq!(
        (jo.outcome, jo.contact_id),
        (ContactOutcome::Matched, Some(first))
    );
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn nobody_is_added_when_the_feed_may_not_add(pool: PgPool) {
    let world = world(&pool).await;
    let asked = world
        .feed
        .upsert_contact(
            &world.ana(),
            UpsertContact {
                create: Some(false),
                ..person(Some("new@mail.example"), None, None)
            },
        )
        .await
        .unwrap();
    assert_eq!(asked.outcome, ContactOutcome::Review);
    assert_eq!(asked.reason, Some("no_contact_matches"));
    assert_eq!(world.contacts(world.north).await, 1);
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn one_team_never_matches_or_reaches_another_teams_contacts(pool: PgPool) {
    let world = world(&pool).await;
    let same = || {
        person(
            Some("riley@mail.example"),
            Some("303-555-0155"),
            Some(("los_borrower", "B-1")),
        )
    };
    let south = world
        .feed
        .upsert_contact(&world.zoe(), same())
        .await
        .unwrap();
    assert_eq!(south.outcome, ContactOutcome::Created);

    // North sends the very same person: South's contact is not found, and
    // North gets its own.
    let north = world
        .feed
        .upsert_contact(&world.ana(), same())
        .await
        .unwrap();
    assert_eq!(north.outcome, ContactOutcome::Created);
    assert_ne!(north.contact_id, south.contact_id);
    assert_eq!(world.contacts(world.south).await, 1);
    // Sam was already there in North.
    assert_eq!(world.contacts(world.north).await, 2);

    // Zoe is on South. Asking for North, by any route, is refused before
    // anything is read or written.
    let crossing = world.as_(ZOE, world.north);
    assert!(matches!(
        world.feed.upsert_contact(&crossing, same()).await,
        Err(FeedError::Refused(_))
    ));
    assert!(matches!(
        world.feed.reviews(&crossing).await,
        Err(FeedError::Refused(_))
    ));
    // Resolving a review toward another team's contact is refused too.
    let asked = world
        .feed
        .upsert_contact(
            &world.ana(),
            UpsertContact {
                create: Some(false),
                ..person(Some("someone@mail.example"), None, None)
            },
        )
        .await
        .unwrap();
    assert!(matches!(
        world
            .feed
            .resolve_review(
                &world.ana(),
                asked.review_id.unwrap(),
                ReviewResolution::UseContact {
                    contact_id: south.contact_id.unwrap()
                },
            )
            .await,
        Err(FeedError::Refused(_))
    ));
    // And South cannot see or close North's review item.
    assert!(world.feed.reviews(&world.zoe()).await.unwrap().is_empty());
    for answer in [
        ReviewResolution::Dismiss,
        // Nor take what North was asked about onto a South contact.
        ReviewResolution::UseContact {
            contact_id: south.contact_id.unwrap(),
        },
    ] {
        assert!(matches!(
            world
                .feed
                .resolve_review(&world.zoe(), asked.review_id.unwrap(), answer)
                .await,
            Err(FeedError::Refused(_))
        ));
    }
    assert_eq!(world.open_reviews(world.north).await, 1);
    assert_eq!(world.identities(south.contact_id.unwrap()).await.len(), 3);
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_member_never_learns_of_a_contact_hidden_from_them(pool: PgPool) {
    let world = world(&pool).await;
    sqlx::query!(
        "UPDATE crm_contacts SET hidden = TRUE WHERE id = $1",
        world.sam
    )
    .execute(&pool)
    .await
    .unwrap();
    let sam = || person(Some("sam@acme.example"), None, None);
    assert!(matches!(
        world
            .feed
            .upsert_contact(&world.as_(MAX, world.north), sam())
            .await,
        Err(FeedError::Refused(_))
    ));
    // The team's owner may see him.
    let found = world
        .feed
        .upsert_contact(&world.ana(), sam())
        .await
        .unwrap();
    assert_eq!(found.contact_id, Some(world.sam));
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn do_not_contact_is_only_ever_made_stricter(pool: PgPool) {
    let world = world(&pool).await;
    let ana = world.ana();
    let with = |dnd: DoNotContact| UpsertContact {
        do_not_contact: Some(dnd),
        ..person(Some("casey@mail.example"), Some("303-555-0166"), None)
    };
    let states = async || {
        let mut states: Vec<(String, DndState)> = world
            .dnd
            .states(
                world.north,
                &[
                    (AddressKind::Email, "casey@mail.example".to_owned()),
                    (AddressKind::Phone, "+13035550166".to_owned()),
                ],
            )
            .await
            .unwrap()
            .into_iter()
            .map(|stored| (stored.channel.as_ref().to_owned(), stored.state))
            .collect();
        states.sort_by(|left, right| left.0.cmp(&right.0));
        states
    };

    // Saying "may be contacted" about someone not held stores nothing.
    world
        .feed
        .upsert_contact(&ana, with(DoNotContact::All(false)))
        .await
        .unwrap();
    assert!(states().await.is_empty());

    // One channel is held.
    world
        .feed
        .upsert_contact(
            &ana,
            with(DoNotContact::Channels {
                email: None,
                sms: Some(true),
                call: None,
                whatsapp: None,
            }),
        )
        .await
        .unwrap();
    assert_eq!(states().await, [("sms".to_owned(), DndState::Blocked)]);

    // A weaker value over a hold refuses the whole call, and changes nothing.
    for weaker in [
        DoNotContact::All(false),
        DoNotContact::Channels {
            email: Some(true),
            sms: Some(false),
            call: None,
            whatsapp: None,
        },
    ] {
        assert!(matches!(
            world.feed.upsert_contact(&ana, with(weaker)).await,
            Err(FeedError::Refused(_))
        ));
        assert_eq!(states().await, [("sms".to_owned(), DndState::Blocked)]);
    }

    // Every channel the email and phone reach is held; none is lifted.
    world
        .feed
        .upsert_contact(&ana, with(DoNotContact::All(true)))
        .await
        .unwrap();
    assert_eq!(
        states().await,
        ["call", "email", "sms", "whatsapp"].map(|channel| (channel.to_owned(), DndState::Blocked))
    );
    // A channel whose address the call does not bring is held on the
    // address the team has for the matched contact.
    let by_phone = world
        .feed
        .upsert_contact(
            &ana,
            UpsertContact {
                do_not_contact: Some(DoNotContact::Channels {
                    email: Some(true),
                    sms: None,
                    call: None,
                    whatsapp: None,
                }),
                ..person(None, Some("303-555-0166"), None)
            },
        )
        .await
        .unwrap();
    assert_eq!(by_phone.outcome, ContactOutcome::Matched);
    assert_eq!(states().await.len(), 4);
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_member_kept_out_of_the_crm_writes_nothing(pool: PgPool) {
    let world = world(&pool).await;
    sqlx::query!(
        "UPDATE team_user SET crm_access = FALSE WHERE team_id = $1 AND user_id = $2",
        world.north,
        MAX
    )
    .execute(&pool)
    .await
    .unwrap();
    assert!(matches!(
        world
            .feed
            .upsert_contact(
                &world.as_(MAX, world.north),
                person(None, Some("303-555-0199"), None)
            )
            .await,
        Err(FeedError::Refused(_))
    ));
    assert_eq!(world.contacts(world.north).await, 1);
}

// ---- Pipeline entries ----

const STAGES: [&str; 5] = ["New", "Submitted", "Approved", "Funded", "Withdrawn"];

async fn loans(world: &World, owner: &str, record_type: PipelineRecordType) -> Uuid {
    world
        .workflows
        .create(
            &Viewer {
                user_id: user(owner),
                acting_bot: None,
            },
            NewPipeline {
                name: "Loans".into(),
                record_type: Some(record_type),
                sharing: PipelineSharing::Team,
                stages: STAGES.iter().map(|stage| (*stage).to_owned()).collect(),
                fields: vec![
                    NewField {
                        name: "Loan Number".into(),
                        kind: NewFieldKind::Text,
                        options: Vec::new(),
                    },
                    NewField {
                        name: "Lender".into(),
                        kind: NewFieldKind::Text,
                        options: Vec::new(),
                    },
                    NewField {
                        name: "Borrower SSN".into(),
                        kind: NewFieldKind::Text,
                        options: Vec::new(),
                    },
                ],
            },
        )
        .await
        .unwrap()
        .pipeline
        .pipeline
        .id
}

fn forward_only(on_backward: OnBackward) -> StageRule {
    StageRule {
        order: STAGES[..4]
            .iter()
            .map(|stage| (*stage).to_owned())
            .collect(),
        terminal: vec!["Funded".into()],
        any_time: vec!["Withdrawn".into()],
        on_backward,
    }
}

fn entry(pipeline: Uuid, fields: &[(&str, Value)]) -> UpsertEntry {
    UpsertEntry {
        pipeline_id: pipeline,
        key_field: "loan number".into(),
        fields: fields
            .iter()
            .map(|(name, value)| ((*name).to_owned(), value.clone()))
            .collect::<BTreeMap<_, _>>(),
        stages: Some(forward_only(OnBackward::Skip)),
        ..UpsertEntry::default()
    }
}

/// The pipeline's entries as (loan number, stage, lender).
async fn entries(world: &World, pipeline: Uuid) -> Vec<(String, String, String)> {
    let found = world
        .workflows
        .find(
            &Viewer {
                user_id: user(ANA),
                acting_bot: None,
            },
            pipeline,
            EntryQuery {
                limit: 100,
                ..EntryQuery::default()
            },
        )
        .await
        .unwrap();
    let text = |entry: &PipelineEntryView, name: &str| {
        entry
            .fields
            .iter()
            .find(|(field, _)| field == name)
            .map(|(_, value)| match value {
                FieldValue::Text(text) => text.clone(),
                FieldValue::Labels(labels) => labels.join(","),
                other => format!("{other:?}"),
            })
            .unwrap_or_default()
    };
    let mut rows: Vec<_> = found
        .entries
        .iter()
        .map(|entry| {
            (
                text(entry, "Loan Number"),
                text(entry, "Stage"),
                text(entry, "Lender"),
            )
        })
        .collect();
    rows.sort();
    rows
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn an_entry_is_added_only_when_asked_and_found_by_its_key_after(pool: PgPool) {
    let world = world(&pool).await;
    let ana = world.ana();
    let pipeline = loans(&world, ANA, PipelineRecordType::Company).await;
    let loan = |stage: &str| {
        entry(
            pipeline,
            &[
                ("Loan Number", json!("LN-000123")),
                ("Stage", json!(stage)),
                ("Lender", json!("First Example")),
            ],
        )
    };

    // No entry holds the key and the feed may not add one: a person is asked.
    let asked = world.feed.upsert_entry(&ana, loan("New")).await.unwrap();
    assert_eq!(asked.outcome, EntryOutcome::Review);
    assert_eq!(asked.reason, Some("no_entry_holds_the_key"));
    assert!(entries(&world, pipeline).await.is_empty());
    let again = world.feed.upsert_entry(&ana, loan("New")).await.unwrap();
    assert_eq!(again.review_id, asked.review_id);

    // Asked to add it for a company: one entry, and every rerun finds it.
    let adds = |stage: &str| UpsertEntry {
        create: Some(NewEntryRecord {
            record_id: world.acme,
        }),
        ..loan(stage)
    };
    let created = world.feed.upsert_entry(&ana, adds("New")).await.unwrap();
    assert_eq!(created.outcome, EntryOutcome::Created);
    for _ in 0..2 {
        let updated = world
            .feed
            .upsert_entry(&ana, adds("Submitted"))
            .await
            .unwrap();
        assert_eq!(updated.outcome, EntryOutcome::Updated);
        assert_eq!(updated.entry_id, created.entry_id);
    }
    assert_eq!(
        entries(&world, pipeline).await,
        [(
            "LN-000123".to_owned(),
            "Submitted".to_owned(),
            "First Example".to_owned()
        )]
    );

    // A null, missing or empty value never empties a field.
    let kept = world
        .feed
        .upsert_entry(
            &ana,
            entry(
                pipeline,
                &[
                    ("Loan Number", json!("LN-000123")),
                    ("Lender", json!(null)),
                    ("Stage", json!("")),
                ],
            ),
        )
        .await
        .unwrap();
    assert_eq!(kept.outcome, EntryOutcome::Updated);
    assert!(kept.written.is_empty());
    assert_eq!(
        entries(&world, pipeline).await,
        [(
            "LN-000123".to_owned(),
            "Submitted".to_owned(),
            "First Example".to_owned()
        )]
    );
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn stages_move_forward_only_when_the_call_asks_for_that(pool: PgPool) {
    let world = world(&pool).await;
    let ana = world.ana();
    let pipeline = loans(&world, ANA, PipelineRecordType::Company).await;
    let at = |stage: &str, lender: &str| UpsertEntry {
        create: Some(NewEntryRecord {
            record_id: world.acme,
        }),
        ..entry(
            pipeline,
            &[
                ("Loan Number", json!("LN-7")),
                ("Stage", json!(stage)),
                ("Lender", json!(lender)),
            ],
        )
    };
    let stage = async || entries(&world, pipeline).await[0].clone();

    world
        .feed
        .upsert_entry(&ana, at("Approved", "One"))
        .await
        .unwrap();
    // Backward is skipped and said so; the other fields are still written.
    let back = world
        .feed
        .upsert_entry(&ana, at("Submitted", "Two"))
        .await
        .unwrap();
    assert_eq!(back.stage, Some(StageMove::SkippedBackward));
    assert_eq!(back.written, ["Lender"]);
    assert_eq!(
        stage().await,
        ("LN-7".to_owned(), "Approved".to_owned(), "Two".to_owned())
    );
    // Or refused whole, when the call says so.
    let refuse = UpsertEntry {
        stages: Some(forward_only(OnBackward::Refuse)),
        ..at("New", "Three")
    };
    assert!(matches!(
        world.feed.upsert_entry(&ana, refuse).await,
        Err(FeedError::Invalid(_))
    ));
    assert_eq!(stage().await.2, "Two");
    // An exit is open from any stage, and can be left again.
    let out = world
        .feed
        .upsert_entry(&ana, at("Withdrawn", "Two"))
        .await
        .unwrap();
    assert_eq!(out.stage, Some(StageMove::Moved));
    world
        .feed
        .upsert_entry(&ana, at("Submitted", "Two"))
        .await
        .unwrap();
    assert_eq!(stage().await.1, "Submitted");
    // A terminal stage is never left.
    world
        .feed
        .upsert_entry(&ana, at("Funded", "Two"))
        .await
        .unwrap();
    for wanted in ["Approved", "Withdrawn"] {
        let kept = world
            .feed
            .upsert_entry(&ana, at(wanted, "Two"))
            .await
            .unwrap();
        assert_eq!(kept.stage, Some(StageMove::KeptTerminal));
    }
    assert_eq!(stage().await.1, "Funded");
    // Without a rule the stage is just a field: the caller did not ask.
    let free = UpsertEntry {
        stages: None,
        ..at("New", "Two")
    };
    world.feed.upsert_entry(&ana, free).await.unwrap();
    assert_eq!(stage().await.1, "New");
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn several_entries_with_one_key_are_left_for_a_person(pool: PgPool) {
    let world = world(&pool).await;
    let ana = world.ana();
    let pipeline = loans(&world, ANA, PipelineRecordType::Contact).await;
    // A contact-tracking pipeline takes contacts. Two entries by hand share
    // one loan number.
    let viewer = Viewer {
        user_id: user(ANA),
        acting_bot: None,
    };
    world
        .workflows
        .add(
            &viewer,
            pipeline,
            vec![
                EntryAddition {
                    record: Some(RecordTarget::Id(world.sam)),
                    set: vec![("Loan Number".into(), FieldInput::One("LN-9".into()))],
                };
                2
            ],
            true,
        )
        .await
        .unwrap();
    let asked = world
        .feed
        .upsert_entry(
            &ana,
            UpsertEntry {
                create: Some(NewEntryRecord {
                    record_id: world.sam,
                }),
                ..entry(
                    pipeline,
                    &[("Loan Number", json!("LN-9")), ("Stage", json!("Approved"))],
                )
            },
        )
        .await
        .unwrap();
    assert_eq!(asked.outcome, EntryOutcome::Review);
    assert_eq!(asked.reason, Some("several_entries_hold_the_key"));
    // Neither was changed and none was added.
    assert_eq!(
        entries(&world, pipeline).await,
        vec![("LN-9".to_owned(), String::new(), String::new()); 2]
    );
    // A similar key is a different key: "LN-90" is not "LN-9".
    let other = world
        .feed
        .upsert_entry(
            &ana,
            UpsertEntry {
                create: Some(NewEntryRecord {
                    record_id: world.sam,
                }),
                ..entry(pipeline, &[("Loan Number", json!("LN-90"))])
            },
        )
        .await
        .unwrap();
    assert_eq!(other.outcome, EntryOutcome::Created);
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn sensitive_fields_and_other_teams_pipelines_are_refused(pool: PgPool) {
    let world = world(&pool).await;
    let pipeline = loans(&world, ANA, PipelineRecordType::Company).await;
    let adds = |fields: &[(&str, Value)]| UpsertEntry {
        create: Some(NewEntryRecord {
            record_id: world.acme,
        }),
        ..entry(pipeline, fields)
    };
    assert!(matches!(
        world
            .feed
            .upsert_entry(
                &world.ana(),
                adds(&[
                    ("Loan Number", json!("LN-1")),
                    ("Borrower SSN", json!("000-00-0000"))
                ]),
            )
            .await,
        Err(FeedError::Refused(_))
    ));
    // A caller held to approved columns is held to those columns: with
    // none approved nothing is set, with the pipeline's own it is.
    let held_to = |columns: Vec<Uuid>| UpsertEntry {
        allowed_fields: Some(columns),
        ..adds(&[("Loan Number", json!("LN-2"))])
    };
    assert!(matches!(
        world
            .feed
            .upsert_entry(&world.ana(), held_to(Vec::new()))
            .await,
        Err(FeedError::Invalid(_))
    ));
    let columns = world
        .feed
        .pipeline_facts(&world.ana(), pipeline)
        .await
        .unwrap()
        .fields
        .into_iter()
        .filter(|(_, name)| name == "Loan Number")
        .map(|(id, _)| id)
        .collect();
    world
        .feed
        .upsert_entry(&world.ana(), held_to(columns))
        .await
        .unwrap();
    // One field in two spellings, and a list longer than a pipeline has
    // fields, are refused.
    assert!(matches!(
        world
            .feed
            .upsert_entry(
                &world.ana(),
                adds(&[("Loan Number", json!(null)), ("loan number", json!("A1"))]),
            )
            .await,
        Err(FeedError::Invalid(_))
    ));
    let long = UpsertEntry {
        match_stages: vec!["New".to_owned(); 51],
        ..adds(&[("Loan Number", json!("LN-3"))])
    };
    assert!(matches!(
        world.feed.upsert_entry(&world.ana(), long).await,
        Err(FeedError::Invalid(_))
    ));
    // A manifest cannot name it either.
    let facts = world
        .feed
        .pipeline_facts(&world.ana(), pipeline)
        .await
        .unwrap();
    assert_eq!(facts.name, "Loans");
    assert!(facts.fields.iter().any(|(_, name)| name == "Loan Number"));
    assert!(!facts.fields.iter().any(|(_, name)| name.contains("SSN")));

    world
        .feed
        .upsert_entry(
            &world.ana(),
            adds(&[("Loan Number", json!("LN-1")), ("Lender", json!("First"))]),
        )
        .await
        .unwrap();
    // Zoe is on South: North's pipeline is out of reach, for a call and for
    // a manifest, and stays so even if someone shares it with her.
    let zoe = world.zoe();
    assert!(world.feed.pipeline_facts(&zoe, pipeline).await.is_err());
    assert!(
        world
            .feed
            .upsert_entry(&zoe, adds(&[("Loan Number", json!("LN-1"))]))
            .await
            .is_err()
    );
    sqlx::query(
        "INSERT INTO entity_access (entity_id, entity_type, source_id, source_type, access_level)
         SELECT entity_id, entity_type, $2, 'user', 'edit' FROM entity_access
         WHERE entity_id = $1 LIMIT 1",
    )
    .bind(pipeline)
    .bind(ZOE)
    .execute(&pool)
    .await
    .unwrap();
    assert!(matches!(
        world.feed.pipeline_facts(&zoe, pipeline).await,
        Err(FeedError::Refused(_))
    ));
    // Not even an entry that is already there.
    let changes = entry(
        pipeline,
        &[("Loan Number", json!("LN-1")), ("Lender", json!("Taken"))],
    );
    assert!(world.feed.upsert_entry(&zoe, changes).await.is_err());
    assert_eq!(
        entries(&world, pipeline).await,
        [
            ("LN-1".to_owned(), String::new(), "First".to_owned()),
            ("LN-2".to_owned(), String::new(), String::new()),
        ]
    );
}

/// A public form: each submission finds the contact by email and their
/// entry still in the first stage, or starts a new one.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_form_submission_updates_the_open_entry_or_starts_a_new_one(pool: PgPool) {
    let world = world(&pool).await;
    let ana = world.ana();
    let pipeline = loans(&world, ANA, PipelineRecordType::Contact).await;
    let lead = world
        .feed
        .upsert_contact(
            &ana,
            person(Some("Lee.Park@Gmail.com"), Some("303-555-0171"), None),
        )
        .await
        .unwrap()
        .contact_id
        .unwrap();
    // The phone on file is never replaced, and a form cannot add another:
    // a different number for the same email is left for a person.
    let other_phone = world
        .feed
        .upsert_contact(
            &ana,
            person(Some("lee.park@gmail.com"), Some("720-555-0188"), None),
        )
        .await
        .unwrap();
    assert_eq!(other_phone.outcome, ContactOutcome::Review);
    assert_eq!(world.identities(lead).await.len(), 2);

    // "Loan Number" is the caller's key (here the lowercased email), "Lender"
    // the note, "Borrower SSN" is not used.
    let submit = |note: &str, source: &str, key: Option<&str>| UpsertEntry {
        create: Some(NewEntryRecord { record_id: lead }),
        stages: None,
        match_stages: vec!["New".into()],
        create_only: vec!["Stage".into()],
        append: vec!["Lender".into()],
        idempotency_key: key.map(str::to_owned),
        ..entry(
            pipeline,
            &[
                ("Loan Number", json!("lee.park@gmail.com")),
                ("Stage", json!(source)),
                ("Lender", json!(note)),
            ],
        )
    };
    let first = world
        .feed
        .upsert_entry(&ana, submit("First note", "New", Some("sub-1")))
        .await
        .unwrap();
    assert_eq!(first.outcome, EntryOutcome::Created);
    // The sender repeats the same submission: nothing is written twice.
    let repeat = world
        .feed
        .upsert_entry(&ana, submit("First note", "New", Some("sub-1")))
        .await
        .unwrap();
    assert!(repeat.repeated);
    assert_eq!(repeat.entry_id, first.entry_id);
    // A second submission adds its note on a new line, and a field kept for
    // new entries is not written again.
    let second = world
        .feed
        .upsert_entry(&ana, submit("Second note", "Submitted", Some("sub-2")))
        .await
        .unwrap();
    assert_eq!(
        (second.outcome, second.entry_id),
        (EntryOutcome::Updated, first.entry_id)
    );
    assert_eq!(
        entries(&world, pipeline).await,
        [(
            "lee.park@gmail.com".to_owned(),
            "New".to_owned(),
            "First note\nSecond note".to_owned()
        )]
    );

    // A person moves the entry on. The next submission does not touch it:
    // it starts a new entry beside it.
    world
        .feed
        .upsert_entry(
            &ana,
            entry(
                pipeline,
                &[
                    ("Loan Number", json!("lee.park@gmail.com")),
                    ("Stage", json!("Approved")),
                ],
            ),
        )
        .await
        .unwrap();
    let third = world
        .feed
        .upsert_entry(&ana, submit("Third note", "New", Some("sub-3")))
        .await
        .unwrap();
    assert_eq!(third.outcome, EntryOutcome::Created);
    assert_ne!(third.entry_id, first.entry_id);
    assert_eq!(
        entries(&world, pipeline).await,
        [
            (
                "lee.park@gmail.com".to_owned(),
                "Approved".to_owned(),
                "First note\nSecond note".to_owned()
            ),
            (
                "lee.park@gmail.com".to_owned(),
                "New".to_owned(),
                "Third note".to_owned()
            ),
        ]
    );

    // A contact with no email shows none: the stored stand-in never
    // reaches a reader.
    let no_email = world
        .feed
        .upsert_contact(&ana, person(None, Some("303-555-0177"), None))
        .await
        .unwrap()
        .contact_id
        .unwrap();
    world
        .feed
        .upsert_entry(
            &ana,
            UpsertEntry {
                create: Some(NewEntryRecord {
                    record_id: no_email,
                }),
                ..entry(pipeline, &[("Loan Number", json!("phone-only"))])
            },
        )
        .await
        .unwrap();
    let found = world
        .workflows
        .find(
            &Viewer {
                user_id: user(ANA),
                acting_bot: None,
            },
            pipeline,
            EntryQuery {
                records: vec![no_email],
                limit: 10,
                ..EntryQuery::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(found.entries.len(), 1);
    let record = found.entries[0].record.as_ref().unwrap();
    assert_eq!(record.detail, None);
    assert_eq!(record.name, None);

    // Fill only while empty.
    let fills = UpsertEntry {
        fill_if_empty: vec!["Lender".into()],
        match_stages: vec!["New".into()],
        stages: None,
        ..entry(
            pipeline,
            &[
                ("Loan Number", json!("lee.park@gmail.com")),
                ("Lender", json!("Other")),
            ],
        )
    };
    let kept = world.feed.upsert_entry(&ana, fills).await.unwrap();
    assert!(kept.written.is_empty());

    // Hostile values: too long, control characters, an unknown option, and
    // an id that is not the team's.
    let hostile = |fields: &[(&str, Value)]| UpsertEntry {
        match_stages: vec!["New".into()],
        stages: None,
        ..entry(pipeline, fields)
    };
    let key = ("Loan Number", json!("lee.park@gmail.com"));
    for bad in [
        ("Lender", json!("x".repeat(2_001))),
        ("Lender", json!("bell\u{7}")),
        ("Stage", json!("No such stage")),
    ] {
        assert!(matches!(
            world
                .feed
                .upsert_entry(&ana, hostile(&[key.clone(), bad]))
                .await,
            Err(FeedError::Invalid(_))
        ));
    }
    // Price-like text in a text field stays text.
    world
        .feed
        .upsert_entry(
            &ana,
            hostile(&[key.clone(), ("Lender", json!("$1,250.00"))]),
        )
        .await
        .unwrap();
    assert!(
        entries(&world, pipeline)
            .await
            .iter()
            .any(|row| row.2 == "$1,250.00")
    );
    // A record id from another team cannot start an entry.
    let south = world
        .feed
        .upsert_contact(
            &world.zoe(),
            person(Some("someone@mail.example"), None, None),
        )
        .await
        .unwrap()
        .contact_id
        .unwrap();
    assert!(
        world
            .feed
            .upsert_entry(
                &ana,
                UpsertEntry {
                    create: Some(NewEntryRecord { record_id: south }),
                    ..hostile(&[("Loan Number", json!("other-key"))])
                },
            )
            .await
            .is_err()
    );
    assert_eq!(entries(&world, pipeline).await.len(), 3);
}

/// The two tools a person's AI uses, over the real services: what each
/// person sees, and that an answer is theirs to give.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_person_lists_and_answers_review_items_through_the_tools(pool: PgPool) {
    let world = world(&pool).await;
    let tools = CrmReviewToolContext {
        service: world.feed.clone(),
    };
    let list = async |person: &str| {
        ListCrmReviews {}
            .call(
                ServiceContext(tools.clone()),
                RequestContext::new(user(person)),
            )
            .await
    };
    let resolve = async |person: &str, review_id: Uuid, action, contact_id| {
        ResolveCrmReview {
            review_id,
            action,
            contact_id,
        }
        .call(
            ServiceContext(tools.clone()),
            RequestContext::new(user(person)),
        )
        .await
    };
    // An app named "Lead form" leaves an item about Sam.
    let from_app = FeedOrigin {
        source: Some("Lead form".into()),
        ..world.ana()
    };
    let asked = world
        .feed
        .upsert_contact(
            &from_app,
            UpsertContact {
                name: Some("Sam L.".into()),
                ..person(Some("sam@acme.example"), Some("720-555-0188"), None)
            },
        )
        .await
        .unwrap()
        .review_id
        .unwrap();

    // The owner and a member each see it, with what came in and who it
    // might be.
    for person in [ANA, MAX] {
        let listed = list(person).await.unwrap();
        assert_eq!(listed.reviews.len(), 1, "{person}");
        let review = &listed.reviews[0];
        assert_eq!(review.review_id, asked);
        assert_eq!(review.reason, "new_phone_or_email_for_contact");
        assert!(!review.why.is_empty());
        assert_eq!(review.age_hours, 0);
        assert_eq!(review.from_app.as_deref(), Some("Lead form"));
        assert_eq!(review.name.as_deref(), Some("Sam L."));
        let mut identifiers: Vec<(&str, &str)> = review
            .identifiers
            .iter()
            .map(|identifier| (identifier.kind.as_str(), identifier.value.as_str()))
            .collect();
        identifiers.sort_unstable();
        assert_eq!(
            identifiers,
            [("email", "sam@acme.example"), ("phone", "+17205550188")]
        );
        assert_eq!(review.contacts.len(), 1);
        assert_eq!(review.contacts[0].contact_id, world.sam);
        assert_eq!(review.contacts[0].name.as_deref(), Some("Sam Lee"));
    }
    // Another team sees nothing and can answer nothing.
    assert!(list(ZOE).await.unwrap().reviews.is_empty());
    assert!(
        resolve(ZOE, asked, ToolReviewAction::Dismiss, None)
            .await
            .is_err()
    );
    // Once Sam is hidden, the item is the owner's alone.
    sqlx::query!(
        "UPDATE crm_contacts SET hidden = TRUE WHERE id = $1",
        world.sam
    )
    .execute(&pool)
    .await
    .unwrap();
    assert!(list(MAX).await.unwrap().reviews.is_empty());
    assert!(
        resolve(MAX, asked, ToolReviewAction::UseContact, Some(world.sam))
            .await
            .is_err()
    );
    assert_eq!(list(ANA).await.unwrap().reviews.len(), 1);
    assert!(world.identities(world.sam).await.is_empty());

    // An answer needs its contact, and the owner's answer is taken once.
    assert!(
        resolve(ANA, asked, ToolReviewAction::UseContact, None)
            .await
            .is_err()
    );
    resolve(ANA, asked, ToolReviewAction::UseContact, Some(world.sam))
        .await
        .unwrap();
    assert!(list(ANA).await.unwrap().reviews.is_empty());
    assert!(world.identities(world.sam).await.contains(&(
        "phone".to_owned(),
        String::new(),
        "+17205550188".to_owned()
    )));
    assert!(
        resolve(ANA, asked, ToolReviewAction::Dismiss, None)
            .await
            .is_err()
    );
}
