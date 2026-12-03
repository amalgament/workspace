use macro_db_migrator::MACRO_DB_MIGRATIONS;
use macro_user_id::cowlike::CowLike;
use sqlx::PgPool;

use super::*;
use crate::domain::dnd::{ContactGate, DndGate, Refusal};

const OWNER: &str = "macro|dnd-owner@example.com";
const OUTSIDER: &str = "macro|dnd-outsider@example.com";

fn user(id: &str) -> MacroUserIdStr<'static> {
    MacroUserIdStr::parse_from_str(id).unwrap().into_owned()
}

async fn person(pool: &PgPool, id: &str) {
    let macro_id = Uuid::now_v7();
    let email = id.trim_start_matches("macro|");
    sqlx::query!(
        "INSERT INTO macro_user (id, username, email, stripe_customer_id) VALUES ($1, $2, $2, $3)",
        macro_id,
        email,
        format!("cus_{macro_id}"),
    )
    .execute(pool)
    .await
    .unwrap();
    sqlx::query!(
        r#"INSERT INTO "User" (id, email, macro_user_id) VALUES ($1, $2, $3)"#,
        id,
        email,
        macro_id,
    )
    .execute(pool)
    .await
    .unwrap();
}

async fn team(pool: &PgPool) -> Uuid {
    person(pool, OWNER).await;
    person(pool, OUTSIDER).await;
    let team = Uuid::now_v7();
    sqlx::query!(
        "INSERT INTO team (id, name, owner_id) VALUES ($1, 'dnd', $2)",
        team,
        OWNER
    )
    .execute(pool)
    .await
    .unwrap();
    sqlx::query!(
        "INSERT INTO team_user (user_id, team_id, team_role) VALUES ($1, $2, 'member')",
        OWNER,
        team,
    )
    .execute(pool)
    .await
    .unwrap();
    team
}

async fn audit(pool: &PgPool, team: Uuid) -> Vec<(Option<String>, String, String)> {
    sqlx::query!(
        "SELECT from_state, to_state, changed_by FROM crm_contact_dnd_audit
         WHERE team_id = $1 ORDER BY changed_at, id",
        team,
    )
    .fetch_all(pool)
    .await
    .unwrap()
    .into_iter()
    .map(|row| (row.from_state, row.to_state, row.changed_by))
    .collect()
}

/// An import only makes a state stricter or known, never clears a block,
/// and every change is audited; the gate then holds blocked and unknown.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn an_import_never_loosens_and_the_gate_holds_blocked_and_unknown(pool: PgPool) {
    let repo = PgDndRepo::new(pool.clone());
    let team = team(&pool).await;
    let read = |state| {
        vec![
            (
                AddressKind::Email,
                " Pat@Example.com".to_owned(),
                ContactChannel::Email,
                state,
            ),
            (
                AddressKind::Phone,
                "(555) 010-0001".to_owned(),
                ContactChannel::Sms,
                DndState::Allowed,
            ),
            // A mismatched pair is skipped, never stored.
            (
                AddressKind::Email,
                "pat@example.com".to_owned(),
                ContactChannel::Call,
                DndState::Allowed,
            ),
        ]
    };
    assert_eq!(
        repo.record_import(
            team,
            None,
            "gohighlevel",
            &read(DndState::Unknown),
            "import:gohighlevel"
        )
        .await
        .unwrap(),
        2
    );
    let gate = DndGate::new(repo.clone());
    let owner = user(OWNER);
    assert_eq!(
        gate.check(
            &owner,
            ContactChannel::Email,
            &["PAT@example.com".to_owned()]
        )
        .await,
        Err(Refusal::Held {
            channel: ContactChannel::Email,
            addresses: vec!["PAT@example.com".into()],
        }),
        "unknown holds"
    );
    assert_eq!(
        gate.check(&owner, ContactChannel::Sms, &["+1 555 010 0001".to_owned()])
            .await,
        Ok(()),
        "allowed passes"
    );

    // Known now: blocked.
    repo.record_import(
        team,
        None,
        "gohighlevel",
        &read(DndState::Blocked),
        "import:gohighlevel",
    )
    .await
    .unwrap();
    // A later import saying allowed never clears it.
    repo.record_import(
        team,
        None,
        "gohighlevel",
        &read(DndState::Allowed),
        "import:gohighlevel",
    )
    .await
    .unwrap();
    assert!(matches!(
        gate.check(
            &owner,
            ContactChannel::Email,
            &["pat@example.com".to_owned()]
        )
        .await,
        Err(Refusal::Held { .. })
    ));
    assert_eq!(
        audit(&pool, team).await,
        vec![
            (None, "unknown".into(), "import:gohighlevel".into()),
            (None, "allowed".into(), "import:gohighlevel".into()),
            (
                Some("unknown".into()),
                "blocked".into(),
                "import:gohighlevel".into()
            ),
        ]
    );
    // Someone on no team holding them is never held.
    assert_eq!(
        gate.check(
            &user(OUTSIDER),
            ContactChannel::Email,
            &["pat@example.com".to_owned()]
        )
        .await,
        Ok(())
    );
}

/// Only a team member sets a state by hand; their No is what clears a
/// block, it is audited with who, and a later import keeps it unless it
/// reads a block.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_persons_choice_is_audited_and_kept_by_later_imports(pool: PgPool) {
    let repo = PgDndRepo::new(pool.clone());
    let team = team(&pool).await;
    let blocked = [(
        AddressKind::Email,
        "pat@example.com".to_owned(),
        ContactChannel::Email,
        DndState::Blocked,
    )];
    repo.record_import(team, None, "gohighlevel", &blocked, "import:gohighlevel")
        .await
        .unwrap();
    // Lifting a block takes an admin (see lifting_a_block_takes_an_owner_or_admin).
    sqlx::query!(
        "UPDATE team_user SET team_role = 'admin' WHERE team_id = $1 AND user_id = $2",
        team,
        OWNER,
    )
    .execute(&pool)
    .await
    .unwrap();

    assert!(matches!(
        repo.set_by_person(
            team,
            &user(OUTSIDER),
            AddressKind::Email,
            "pat@example.com",
            ContactChannel::Email,
            DndState::Allowed
        )
        .await,
        Err(DndError::NotAMember)
    ));
    repo.set_by_person(
        team,
        &user(OWNER),
        AddressKind::Email,
        "PAT@example.com",
        ContactChannel::Email,
        DndState::Allowed,
    )
    .await
    .unwrap();
    let gate = DndGate::new(repo.clone());
    assert_eq!(
        gate.check(
            &user(OWNER),
            ContactChannel::Email,
            &["pat@example.com".to_owned()]
        )
        .await,
        Ok(())
    );
    let unknown = [(
        AddressKind::Email,
        "pat@example.com".to_owned(),
        ContactChannel::Email,
        DndState::Unknown,
    )];
    repo.record_import(team, None, "gohighlevel", &unknown, "import:gohighlevel")
        .await
        .unwrap();
    assert_eq!(
        gate.check(
            &user(OWNER),
            ContactChannel::Email,
            &["pat@example.com".to_owned()]
        )
        .await,
        Ok(()),
        "an import never undoes a person's No to unknown"
    );
    let last = audit(&pool, team).await.pop().unwrap();
    assert_eq!(
        last,
        (Some("blocked".into()), "allowed".into(), OWNER.into())
    );
    let stored = repo
        .states(team, &[(AddressKind::Email, "pat@example.com".into())])
        .await
        .unwrap();
    assert_eq!(
        (stored.len(), stored[0].source.as_str()),
        (1, PERSON_SOURCE)
    );
}

/// The audit cannot be changed or deleted, and having it never stops a
/// contact, or the team, from being deleted.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn the_audit_is_append_only_and_never_blocks_a_delete(pool: PgPool) {
    let repo = PgDndRepo::new(pool.clone());
    let team = team(&pool).await;
    let company = Uuid::now_v7();
    sqlx::query!(
        "INSERT INTO crm_companies (id, team_id, custom_name, first_interaction, last_interaction)
         VALUES ($1, $2, 'Acme', now(), now())",
        company,
        team,
    )
    .execute(&pool)
    .await
    .unwrap();
    let contact = Uuid::now_v7();
    sqlx::query!(
        "INSERT INTO crm_contacts (id, company_id, email, name, first_interaction, last_interaction)
         VALUES ($1, $2, 'pat@example.com', 'Pat', now(), now())",
        contact,
        company,
    )
    .execute(&pool)
    .await
    .unwrap();
    let read = [(
        AddressKind::Email,
        "pat@example.com".to_owned(),
        ContactChannel::Email,
        DndState::Unknown,
    )];
    repo.record_import(
        team,
        Some(contact),
        "gohighlevel",
        &read,
        "import:gohighlevel",
    )
    .await
    .unwrap();

    assert!(
        sqlx::query!(
            "UPDATE crm_contact_dnd_audit SET to_state = 'allowed' WHERE team_id = $1",
            team
        )
        .execute(&pool)
        .await
        .is_err()
    );
    assert!(
        sqlx::query!("DELETE FROM crm_contact_dnd_audit WHERE team_id = $1", team)
            .execute(&pool)
            .await
            .is_err()
    );
    sqlx::query!("DELETE FROM crm_contacts WHERE id = $1", contact)
        .execute(&pool)
        .await
        .expect("a contact delete succeeds");
    sqlx::query!("DELETE FROM team WHERE id = $1", team)
        .execute(&pool)
        .await
        .expect("a team delete succeeds");
    assert_eq!(audit(&pool, team).await.len(), 1, "the audit outlives both");
}

/// A member may mark anyone blocked and an unknown OK to contact, but
/// lifting a block takes the team's owner or an admin; nothing changes when
/// a member tries.
#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn lifting_a_block_takes_an_owner_or_admin(pool: PgPool) {
    let repo = PgDndRepo::new(pool.clone());
    let team = team(&pool).await;
    let set = |state| {
        let repo = repo.clone();
        async move {
            repo.set_by_person(
                team,
                &user(OWNER),
                AddressKind::Email,
                "pat@example.com",
                ContactChannel::Email,
                state,
            )
            .await
        }
    };
    let read = [(
        AddressKind::Email,
        "pat@example.com".to_owned(),
        ContactChannel::Email,
        DndState::Unknown,
    )];
    repo.record_import(team, None, "gohighlevel", &read, "import:gohighlevel")
        .await
        .unwrap();
    // OWNER is a plain member of this team: unknown to OK is theirs to do.
    set(DndState::Allowed).await.unwrap();
    set(DndState::Blocked).await.unwrap();
    assert!(matches!(
        set(DndState::Allowed).await,
        Err(DndError::NeedsAdmin)
    ));
    let stored = repo
        .states(team, &[(AddressKind::Email, "pat@example.com".into())])
        .await
        .unwrap();
    assert_eq!(
        stored[0].state,
        DndState::Blocked,
        "a refused lift changes nothing"
    );

    sqlx::query!(
        "UPDATE team_user SET team_role = 'admin' WHERE team_id = $1 AND user_id = $2",
        team,
        OWNER,
    )
    .execute(&pool)
    .await
    .unwrap();
    set(DndState::Allowed).await.unwrap();
}

mod unsubscribe {
    use super::*;
    use crate::domain::dnd::unsubscribe::{UnsubscribeLink, issue, redeem};

    const BASE: &str = "https://api.example.test";

    fn token(link: &UnsubscribeLink) -> String {
        link.url.rsplit('/').next().unwrap().to_owned()
    }

    async fn email_state(pool: &PgPool, team: Uuid, address: &str) -> Option<(String, String)> {
        sqlx::query!(
            "SELECT state, source FROM crm_contact_dnd
             WHERE team_id = $1 AND address_kind = 'email' AND address = $2 AND channel = 'email'",
            team,
            address,
        )
        .fetch_optional(pool)
        .await
        .unwrap()
        .map(|row| (row.state, row.source))
    }

    #[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
    async fn a_link_blocks_its_address_for_its_team_once(pool: PgPool) {
        let team = team(&pool).await;
        let repo = PgDndRepo::new(pool.clone());
        let link = issue(&repo, BASE, &[team], "Pat@Example.com")
            .await
            .unwrap()
            .unwrap();
        // Nothing changes until the link is followed.
        assert_eq!(email_state(&pool, team, "pat@example.com").await, None);
        let token = token(&link);
        redeem(&repo, &token).await.unwrap();
        assert_eq!(
            email_state(&pool, team, "pat@example.com").await,
            Some(("blocked".to_owned(), "unsubscribe".to_owned()))
        );
        // Again: idempotent, no second audit row.
        redeem(&repo, &token).await.unwrap();
        assert_eq!(
            audit(&pool, team).await,
            vec![(None, "blocked".to_owned(), "unsubscribe_link".to_owned())]
        );
        // The gate now holds it for the sender.
        let gate = DndGate::new(repo.clone());
        assert!(matches!(
            gate.check(
                &user(OWNER),
                ContactChannel::Email,
                &["pat@example.com".to_owned()]
            )
            .await,
            Err(Refusal::Held { .. })
        ));
    }

    #[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
    async fn a_person_allowing_someone_gives_way_to_their_unsubscribe(pool: PgPool) {
        let team = team(&pool).await;
        let repo = PgDndRepo::new(pool.clone());
        repo.set_by_person(
            team,
            &user(OWNER),
            AddressKind::Email,
            "pat@example.com",
            ContactChannel::Email,
            DndState::Allowed,
        )
        .await
        .unwrap();
        let link = issue(&repo, BASE, &[team], "pat@example.com")
            .await
            .unwrap()
            .unwrap();
        redeem(&repo, &token(&link)).await.unwrap();
        assert_eq!(
            email_state(&pool, team, "pat@example.com").await.unwrap().0,
            "blocked"
        );
    }

    #[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
    async fn an_unknown_token_changes_nothing(pool: PgPool) {
        let team = team(&pool).await;
        let repo = PgDndRepo::new(pool.clone());
        issue(&repo, BASE, &[team], "pat@example.com")
            .await
            .unwrap()
            .unwrap();
        let stranger = format!("mun_{}", "B".repeat(43));
        redeem(&repo, &stranger).await.unwrap();
        assert!(audit(&pool, team).await.is_empty());
        let used = sqlx::query_scalar!(
            "SELECT count(*) AS \"n!\" FROM crm_unsubscribe_links WHERE used_at IS NOT NULL"
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(used, 0);
    }

    #[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
    async fn a_deleted_team_takes_its_links(pool: PgPool) {
        let team = team(&pool).await;
        let repo = PgDndRepo::new(pool.clone());
        issue(&repo, BASE, &[team], "pat@example.com")
            .await
            .unwrap()
            .unwrap();
        sqlx::query!("DELETE FROM team_user WHERE team_id = $1", team)
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query!("DELETE FROM team WHERE id = $1", team)
            .execute(&pool)
            .await
            .unwrap();
        let left = sqlx::query_scalar!("SELECT count(*) AS \"n!\" FROM crm_unsubscribe_links")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(left, 0);
    }
}

mod contact_links {
    use super::*;
    use crate::domain::dnd::unsubscribe::ContactLinks;

    async fn contact(pool: &PgPool, team: Uuid, email: &str) {
        sqlx::query(
            "INSERT INTO crm_contacts (id, team_id, email, hidden, first_interaction, last_interaction)
             VALUES ($1, $2, $3, false, now(), now())",
        )
        .bind(Uuid::now_v7())
        .bind(team)
        .bind(email)
        .execute(pool)
        .await
        .unwrap();
    }

    #[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
    async fn without_a_public_base_a_send_to_a_contact_is_refused(pool: PgPool) {
        let team = team(&pool).await;
        contact(&pool, team, "lead@example.com").await;
        let links = PgContactLinks::new(PgDndRepo::new(pool.clone()), None);
        assert!(matches!(
            links.link(&user(OWNER), "lead@example.com").await,
            Err(DndError::NoPublicUrl)
        ));
        // Anyone who is not a contact needs no link, so nothing is refused.
        assert_eq!(
            links
                .link(&user(OWNER), "friend@example.com")
                .await
                .unwrap(),
            None
        );
    }

    #[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
    async fn a_contacts_link_is_below_the_public_route(pool: PgPool) {
        let team = team(&pool).await;
        contact(&pool, team, "lead@example.com").await;
        let base = crate::domain::dnd::unsubscribe::public_base(Some(
            "https://console.example.test/agent-harness",
        ));
        let links = PgContactLinks::new(PgDndRepo::new(pool.clone()), base);
        let link = links
            .link(&user(OWNER), "Lead <lead@example.com>")
            .await
            .unwrap()
            .unwrap();
        assert!(
            link.url
                .starts_with("https://console.example.test/agent-harness/unsubscribe/mun_"),
            "{}",
            link.url
        );
    }
}
