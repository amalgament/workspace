//! The contact tools on a migrated database, over the real CRM service and
//! the real access layer. Alice owns team A and Bob is a member of it; Carol
//! owns team B; Dave is on no team.

use std::sync::Arc;

use ai_toolset::{AsyncTool, RequestContext, ServiceContext};
use entity_access::domain::models::EntityType as AccessEntityType;
use entity_access::domain::service::EntityAccessServiceImpl;
use entity_access::outbound::PgAccessRepository;
use macro_db_migrator::MACRO_DB_MIGRATIONS;
use macro_user_id::{cowlike::CowLike, user_id::MacroUserIdStr};
use properties::domain::model::TaskAssignedNotification;
use properties::domain::model::{EditReceipt, ViewReceipt};
use properties::{NotificationService, PermissionService, PropertiesPgRepo, PropertiesServiceImpl};
use sqlx::PgPool;
use uuid::Uuid;

use crate::domain::service::CrmServiceImpl;
use crate::inbound::toolset::{
    CrmToolContext, EditContact, GetContact, SearchContacts, ToolContact,
};
use crate::outbound::companies_repo::CompaniesRepositoryImpl;
use crate::outbound::no_op_resolver::NoOpCompanyMetadataResolver;

const ALICE: &str = "macro|alice@team-a.test";
const BOB: &str = "macro|bob@team-a.test";
const CAROL: &str = "macro|carol@team-b.test";
const DAVE: &str = "macro|dave@nowhere.test";

struct NoPermissions;

impl PermissionService for NoPermissions {
    type Err = anyhow::Error;

    async fn mint_view_receipt<'a>(
        &self,
        _user_id: Option<&'a MacroUserIdStr<'a>>,
        _entity_id: &str,
        _entity_type: AccessEntityType,
    ) -> Result<ViewReceipt, Self::Err> {
        unimplemented!("the contact tools never read properties")
    }

    async fn mint_edit_receipt<'a>(
        &self,
        _user_id: &MacroUserIdStr<'a>,
        _entity_id: &str,
        _entity_type: AccessEntityType,
    ) -> Result<EditReceipt, Self::Err> {
        unimplemented!("the contact tools never write properties")
    }

    async fn grant_permissions_to_task<'a>(
        &self,
        _user_ids: &[MacroUserIdStr<'a>],
        _task_id: &str,
    ) -> Result<(), Self::Err> {
        unimplemented!("the contact tools never touch tasks")
    }
}

struct NoNotifications;

impl NotificationService for NoNotifications {
    type Err = anyhow::Error;

    async fn send_task_assigned<'a>(
        &self,
        _notification: TaskAssignedNotification<'a>,
    ) -> Result<(), Self::Err> {
        unimplemented!("the contact tools never notify")
    }
}

type Context = CrmToolContext<
    CrmServiceImpl<CompaniesRepositoryImpl, NoOpCompanyMetadataResolver>,
    EntityAccessServiceImpl<PgAccessRepository>,
    PropertiesServiceImpl<PropertiesPgRepo, NoPermissions, NoNotifications>,
>;

fn context(pool: &PgPool) -> Context {
    CrmToolContext::new(
        CrmServiceImpl::new(
            CompaniesRepositoryImpl::new(pool.clone()),
            NoOpCompanyMetadataResolver,
        ),
        EntityAccessServiceImpl::new(PgAccessRepository::new(pool.clone())),
        Arc::new(PropertiesServiceImpl::new(
            PropertiesPgRepo::new(pool.clone()),
            None::<NoPermissions>,
            None::<NoNotifications>,
        )),
    )
}

fn request(user: &str) -> RequestContext {
    RequestContext::new(
        MacroUserIdStr::parse_from_str(user)
            .expect("valid user id")
            .into_owned(),
    )
}

async fn person(pool: &PgPool, id: &str) -> sqlx::Result<()> {
    let macro_user_id = Uuid::now_v7();
    sqlx::query(
        r#"INSERT INTO macro_user (id, username, email, stripe_customer_id) VALUES ($1, $2, $2, $3)"#,
    )
    .bind(macro_user_id)
    .bind(id)
    .bind(format!("stripe_{macro_user_id}"))
    .execute(pool)
    .await?;
    sqlx::query(r#"INSERT INTO "User" (id, email, macro_user_id) VALUES ($1, $1, $2)"#)
        .bind(id)
        .bind(macro_user_id)
        .execute(pool)
        .await?;
    Ok(())
}

async fn team(pool: &PgPool, owner: &str, members: &[&str]) -> sqlx::Result<Uuid> {
    let team_id = Uuid::now_v7();
    sqlx::query(r#"INSERT INTO team (id, name, owner_id) VALUES ($1, 'test team', $2)"#)
        .bind(team_id)
        .bind(owner)
        .execute(pool)
        .await?;
    for (user, role) in
        std::iter::once((owner, "owner")).chain(members.iter().map(|member| (*member, "member")))
    {
        sqlx::query(
            r#"INSERT INTO team_user (team_id, user_id, team_role)
               VALUES ($1, $2, $3::team_role) ON CONFLICT DO NOTHING"#,
        )
        .bind(team_id)
        .bind(user)
        .bind(role)
        .execute(pool)
        .await?;
    }
    Ok(team_id)
}

async fn contact(
    pool: &PgPool,
    team_id: Uuid,
    domain: &str,
    contacts: &[(&str, &str, bool)],
) -> sqlx::Result<Vec<Uuid>> {
    let company_id = Uuid::now_v7();
    sqlx::query(
        r#"INSERT INTO crm_companies (id, team_id, email_sync, first_interaction, last_interaction)
           VALUES ($1, $2, false, now(), now())"#,
    )
    .bind(company_id)
    .bind(team_id)
    .execute(pool)
    .await?;
    sqlx::query(r#"INSERT INTO crm_domains (company_id, team_id, domain) VALUES ($1, $2, $3)"#)
        .bind(company_id)
        .bind(team_id)
        .bind(domain)
        .execute(pool)
        .await?;
    let mut ids = Vec::new();
    for (email, name, hidden) in contacts {
        let contact_id = Uuid::now_v7();
        sqlx::query(
            r#"INSERT INTO crm_contacts
                   (id, company_id, email, name, hidden, first_interaction, last_interaction)
               VALUES ($1, $2, $3, $4, $5, now(), now())"#,
        )
        .bind(contact_id)
        .bind(company_id)
        .bind(*email)
        .bind(*name)
        .bind(*hidden)
        .execute(pool)
        .await?;
        ids.push(contact_id);
    }
    Ok(ids)
}

struct Crm {
    context: Context,
    pool: PgPool,
    ada: Uuid,
    hidden: Uuid,
    carl: Uuid,
}

async fn crm(pool: PgPool) -> anyhow::Result<Crm> {
    for id in [ALICE, BOB, CAROL, DAVE] {
        person(&pool, id).await?;
    }
    let team_a = team(&pool, ALICE, &[BOB]).await?;
    let team_b = team(&pool, CAROL, &[]).await?;
    let a = contact(
        &pool,
        team_a,
        "acme.test",
        &[
            ("ada@acme.test", "Ada Team A", false),
            ("hid@acme.test", "Hidden Team A", true),
        ],
    )
    .await?;
    let b = contact(
        &pool,
        team_b,
        "bco.test",
        &[("carl@bco.test", "Carl Team B", false)],
    )
    .await?;
    Ok(Crm {
        context: context(&pool),
        pool,
        ada: a[0],
        hidden: a[1],
        carl: b[0],
    })
}

impl Crm {
    async fn get(&self, user: &str, tool: GetContact) -> Result<ToolContact, String> {
        tool.call(ServiceContext(self.context.clone()), request(user))
            .await
            .map_err(|error| error.description)
    }

    async fn by_id(&self, user: &str, contact_id: Uuid) -> Result<ToolContact, String> {
        self.get(
            user,
            GetContact {
                contact_id: Some(contact_id),
                email: None,
            },
        )
        .await
    }

    async fn search(&self, user: &str, query: Option<&str>) -> Result<Vec<String>, String> {
        SearchContacts {
            query: query.map(str::to_owned),
            limit: None,
        }
        .call(ServiceContext(self.context.clone()), request(user))
        .await
        .map(|found| {
            let mut emails: Vec<String> = found
                .contacts
                .into_iter()
                .filter_map(|contact| contact.email)
                .collect();
            emails.sort();
            emails
        })
        .map_err(|error| error.description)
    }

    async fn edit(
        &self,
        user: &str,
        contact_id: Uuid,
        name: Option<&str>,
        hidden: Option<bool>,
    ) -> Result<ToolContact, String> {
        EditContact {
            contact_id,
            name: name.map(str::to_owned),
            hidden,
        }
        .call(ServiceContext(self.context.clone()), request(user))
        .await
        .map_err(|error| error.description)
    }

    /// The contact's stored name and hidden flag.
    async fn stored(&self, contact_id: Uuid) -> sqlx::Result<(Option<String>, bool)> {
        sqlx::query_as(r#"SELECT name, hidden FROM crm_contacts WHERE id = $1"#)
            .bind(contact_id)
            .fetch_one(&self.pool)
            .await
    }
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_team_member_reads_and_searches_the_team_s_visible_contacts(
    pool: PgPool,
) -> anyhow::Result<()> {
    let crm = crm(pool).await?;

    let ada = crm
        .by_id(BOB, crm.ada)
        .await
        .expect("a member reads a contact");
    assert_eq!(ada.email.as_deref(), Some("ada@acme.test"));
    assert_eq!(ada.name.as_deref(), Some("Ada Team A"));
    let by_email = crm
        .get(
            BOB,
            GetContact {
                contact_id: None,
                email: Some(" ada@acme.test ".to_owned()),
            },
        )
        .await
        .expect("a member reads a contact by email");
    assert_eq!(by_email.contact_id, crm.ada);

    assert_eq!(crm.search(BOB, None).await.unwrap(), ["ada@acme.test"]);
    assert_eq!(
        crm.search(BOB, Some("team a")).await.unwrap(),
        ["ada@acme.test"]
    );
    assert_eq!(
        crm.search(BOB, Some("carl")).await.unwrap(),
        Vec::<String>::new()
    );
    Ok(())
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_hidden_contact_is_read_only_by_the_team_s_admins(pool: PgPool) -> anyhow::Result<()> {
    let crm = crm(pool).await?;

    let refusal = crm.by_id(BOB, crm.hidden).await.unwrap_err();
    assert!(refusal.contains("not found"), "{refusal}");
    let by_email = crm
        .get(
            BOB,
            GetContact {
                contact_id: None,
                email: Some("hid@acme.test".to_owned()),
            },
        )
        .await
        .unwrap_err();
    assert!(by_email.contains("not found"), "{by_email}");

    assert!(
        crm.by_id(ALICE, crm.hidden)
            .await
            .expect("the owner reads it")
            .hidden
    );
    assert_eq!(
        crm.search(ALICE, None).await.unwrap(),
        ["ada@acme.test", "hid@acme.test"]
    );
    Ok(())
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_caller_from_another_team_reads_and_changes_nothing(pool: PgPool) -> anyhow::Result<()> {
    let crm = crm(pool).await?;

    let refusal = crm.by_id(CAROL, crm.ada).await.unwrap_err();
    assert!(refusal.contains("not found"), "{refusal}");
    let by_email = crm
        .get(
            CAROL,
            GetContact {
                contact_id: None,
                email: Some("ada@acme.test".to_owned()),
            },
        )
        .await
        .unwrap_err();
    assert!(by_email.contains("not found"), "{by_email}");
    assert_eq!(crm.search(CAROL, None).await.unwrap(), ["carl@bco.test"]);
    assert_eq!(
        crm.search(CAROL, Some("ada")).await.unwrap(),
        Vec::<String>::new()
    );

    let edit = crm
        .edit(CAROL, crm.ada, Some("Taken over"), Some(true))
        .await
        .unwrap_err();
    assert!(edit.contains("not found"), "{edit}");
    assert_eq!(
        crm.stored(crm.ada).await?,
        (Some("Ada Team A".to_owned()), false)
    );
    // And the owner of team A cannot reach team B's contact either.
    crm.by_id(ALICE, crm.carl).await.unwrap_err();
    Ok(())
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_caller_on_no_team_is_refused(pool: PgPool) -> anyhow::Result<()> {
    let crm = crm(pool).await?;

    let search = crm.search(DAVE, None).await.unwrap_err();
    assert!(search.contains("not in a team"), "{search}");
    let read = crm.by_id(DAVE, crm.ada).await.unwrap_err();
    assert!(read.contains("not found"), "{read}");
    let edit = crm
        .edit(DAVE, crm.ada, Some("Mine"), None)
        .await
        .unwrap_err();
    assert!(edit.contains("not found"), "{edit}");
    assert_eq!(
        crm.stored(crm.ada).await?,
        (Some("Ada Team A".to_owned()), false)
    );
    Ok(())
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_member_renames_but_only_an_admin_hides_and_unhides(pool: PgPool) -> anyhow::Result<()> {
    let crm = crm(pool).await?;

    let renamed = crm
        .edit(BOB, crm.ada, Some("Ada Lovelace"), None)
        .await
        .expect("a member renames a contact");
    assert_eq!(renamed.name.as_deref(), Some("Ada Lovelace"));

    // A member's hide is refused, and the rename sent with it is not applied.
    let refusal = crm
        .edit(BOB, crm.ada, Some("Not applied"), Some(true))
        .await
        .unwrap_err();
    assert!(refusal.contains("admin or owner"), "{refusal}");
    assert_eq!(
        crm.stored(crm.ada).await?,
        (Some("Ada Lovelace".to_owned()), false)
    );

    let hidden = crm
        .edit(ALICE, crm.ada, None, Some(true))
        .await
        .expect("the owner hides a contact");
    assert!(hidden.hidden);
    assert_eq!(crm.search(BOB, None).await.unwrap(), Vec::<String>::new());

    let shown = crm
        .edit(ALICE, crm.ada, None, Some(false))
        .await
        .expect("the owner shows it again");
    assert!(!shown.hidden);
    assert_eq!(crm.search(BOB, None).await.unwrap(), ["ada@acme.test"]);

    // A name the rename would refuse stops the call before the hide is written.
    let too_long = "n".repeat(201);
    for bad_name in ["   ", too_long.as_str()] {
        let refusal = crm
            .edit(ALICE, crm.ada, Some(bad_name), Some(true))
            .await
            .unwrap_err();
        assert!(refusal.contains("name"), "{refusal}");
        assert_eq!(
            crm.stored(crm.ada).await?,
            (Some("Ada Lovelace".to_owned()), false),
            "a refused name changes nothing"
        );
    }

    let nothing = crm.edit(ALICE, crm.ada, None, None).await.unwrap_err();
    assert!(nothing.contains("pass a new name"), "{nothing}");
    Ok(())
}
