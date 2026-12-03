//! Converting a company pipeline to contacts, matched by an address field.

use super::*;
use crm::domain::pipelines::{PipelineRepo, PipelineService};
use databases::domain::models::RowId;
use entity_access::domain::ports::EntityAccessService;

const ADDRESSES: &str = "Contacts";

fn request(dry_run: bool, leave_unmatched: bool) -> ContactConversionRequest {
    ContactConversionRequest {
        email_field: ADDRESSES.into(),
        dry_run,
        leave_unmatched,
    }
}

async fn contact(pool: &PgPool, company: Uuid, email: &str) -> Uuid {
    let id = Uuid::now_v7();
    sqlx::query!(
        "INSERT INTO crm_contacts (id, company_id, email, name, first_interaction, last_interaction)
         VALUES ($1, $2, $3, $3, now(), now())",
        id,
        company,
        email
    )
    .execute(pool)
    .await
    .unwrap();
    id
}

async fn make_admin(pool: &PgPool, user: &str) {
    sqlx::query!(
        "UPDATE team_user SET team_role = 'owner' WHERE user_id = $1",
        user
    )
    .execute(pool)
    .await
    .unwrap();
}

/// The primary column's referenced type and whether it is still protected.
async fn primary_column(pool: &PgPool, pipeline: Uuid) -> (Option<String>, bool, Uuid) {
    let row = sqlx::query!(
        r#"SELECT d.specific_entity_type::text AS kind, d.id AS definition,
                  EXISTS (SELECT 1 FROM database_column_protections pr
                          WHERE pr.column_id = c.id AND pr.capability = 'change_type') AS "protected!"
           FROM crm_pipeline_entities p
           JOIN database_columns c ON c.id = p.primary_column_id
           JOIN property_definitions d ON d.id = c.property_definition_id
           WHERE p.id = $1"#,
        pipeline
    )
    .fetch_one(pool)
    .await
    .unwrap();
    (row.kind, row.protected, row.definition)
}

/// Each entry's non-record fields, by entry.
fn fields_by_entry(found: &FoundEntries) -> Vec<(RowId, Vec<(String, FieldValue)>)> {
    let mut entries: Vec<_> = found
        .entries
        .iter()
        .map(|entry| (entry.entry_id, entry.fields.clone()))
        .collect();
    entries.sort_by_key(|(id, _)| *id);
    entries
}

async fn all(workflows: &Workflows, viewer: &Viewer, id: Uuid) -> FoundEntries {
    workflows
        .find(
            viewer,
            id,
            EntryQuery {
                limit: 100,
                ..Default::default()
            },
        )
        .await
        .unwrap()
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_company_pipeline_converts_to_contacts_by_address(pool: PgPool) {
    let Fixture {
        workflows,
        pipelines,
        access,
        acme,
        globex,
        sam,
        ..
    } = fixture(&pool).await;
    make_admin(&pool, OWNER).await;
    let owner = viewer(OWNER);
    let pat = contact(&pool, globex, "pat@globex.example.com").await;
    let loans = workflows
        .create(
            &owner,
            NewPipeline {
                name: "Loans".into(),
                record_type: Some(PipelineRecordType::Company),
                sharing: PipelineSharing::Team,
                stages: Vec::new(),
                fields: vec![NewField {
                    name: ADDRESSES.into(),
                    kind: NewFieldKind::Text,
                    options: Vec::new(),
                }],
            },
        )
        .await
        .unwrap();
    let id = loans.pipeline.pipeline.id;
    let entry = |company: Uuid, stage: &str, addresses: &str| EntryAddition {
        record: Some(RecordTarget::Id(company)),
        set: vec![set("Stage", stage), set(ADDRESSES, addresses)],
    };
    // A placeholder company holds the third deal, whose borrower is not yet
    // a contact.
    let individuals = Uuid::now_v7();
    sqlx::query!(
        "INSERT INTO crm_companies (id, team_id, custom_name, first_interaction, last_interaction)
         SELECT $1, team_id, 'Individuals', now(), now() FROM crm_companies WHERE id = $2",
        individuals,
        acme
    )
    .execute(&pool)
    .await
    .unwrap();
    let added = workflows
        .add(
            &owner,
            id,
            vec![
                entry(acme, "Prospect", "sam@acme.example.com, other@acme.example.com"),
                entry(globex, "Demo", "PAT@globex.example.com"),
                entry(individuals, "Won", "lee@individual.example.com"),
            ],
            false,
        )
        .await
        .unwrap();
    let rows: Vec<RowId> = added.added.iter().map(|entry| entry.entry_id).collect();
    let before = all(&workflows, &owner, id).await;
    let version = before.pipeline.version;

    // The dry run counts and writes nothing.
    let dry = workflows
        .convert_to_contacts(&owner, id, request(true, false))
        .await
        .unwrap();
    assert_eq!(dry.entries, 3);
    // Entries come back in table order, which need not be the order added.
    let mut matched = dry.matched.clone();
    matched.sort_by_key(|(row, _)| row.into_uuid());
    let mut expected = vec![(rows[0], sam), (rows[1], pat)];
    expected.sort_by_key(|(row, _)| row.into_uuid());
    assert_eq!(matched, expected);
    assert_eq!(dry.several_addresses, vec![rows[0]]);
    assert_eq!(dry.no_contact, vec![rows[2]]);
    assert!(dry.no_email.is_empty() && dry.ambiguous.is_empty());
    assert!(!dry.converted);
    let after_dry = all(&workflows, &owner, id).await;
    assert_eq!(after_dry.pipeline.version, version);
    assert_eq!(
        after_dry.pipeline.pipeline.pipeline.record_type,
        Some(PipelineRecordType::Company)
    );

    // Applying with an unmatched entry is refused and changes nothing.
    let refused = workflows
        .convert_to_contacts(&owner, id, request(false, false))
        .await
        .unwrap_err();
    assert!(
        matches!(&refused, WorkflowError::Invalid(message) if message.contains("1 of 3")),
        "{refused:?}"
    );
    assert_eq!(all(&workflows, &owner, id).await.pipeline.version, version);
    assert_eq!(primary_column(&pool, id).await.0.as_deref(), Some("COMPANY"));

    // A member who is not an admin may not convert, even with edit access.
    let member = workflows
        .convert_to_contacts(&viewer(MEMBER), id, request(true, false))
        .await
        .unwrap_err();
    assert!(matches!(member, WorkflowError::Forbidden(_)), "{member:?}");

    // Once the third borrower is a contact, every entry matches.
    let lee = contact(&pool, individuals, "lee@individual.example.com").await;
    let converted = workflows
        .convert_to_contacts(&owner, id, request(false, false))
        .await
        .unwrap();
    assert!(converted.converted);
    assert_eq!(converted.matched.len(), 3);
    assert!(converted.version.is_some_and(|after| after.0 > version.0));

    let after = all(&workflows, &owner, id).await;
    assert_eq!(
        after.pipeline.pipeline.pipeline.record_type,
        Some(PipelineRecordType::Contact)
    );
    let (kind, protected, definition) = primary_column(&pool, id).await;
    assert_eq!(kind.as_deref(), Some("CONTACT"));
    assert!(protected);
    assert_eq!(after.pipeline.fields[0].name, "Contact");
    let mut records: Vec<(RowId, Uuid)> = after
        .entries
        .iter()
        .map(|entry| (entry.entry_id, entry.record.as_ref().unwrap().id))
        .collect();
    records.sort();
    let mut expected = vec![(rows[0], sam), (rows[1], pat), (rows[2], lee)];
    expected.sort();
    assert_eq!(records, expected);
    // Stages and every other field are as they were.
    assert_eq!(fields_by_entry(&after), fields_by_entry(&before));

    // Entries are found by their contact's address.
    let found = workflows
        .find(
            &owner,
            id,
            EntryQuery {
                search: Some("pat@globex.example.com".into()),
                limit: 10,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(
        found.entries.iter().map(|e| e.entry_id).collect::<Vec<_>>(),
        [rows[1]]
    );

    // The record cards see contacts, not companies.
    let repo = PgPipelineRepo::new(
        pool.clone(),
        PgCellStore::new(pool.clone(), PropertiesPgRepo::new(pool.clone())),
    );
    let contacts = repo
        .referencing_rows(PipelineRecordType::Contact, &[sam, pat, lee], Some(id))
        .await
        .unwrap();
    assert_eq!(contacts.len(), 3);
    let companies = repo
        .referencing_rows(
            PipelineRecordType::Company,
            &[acme, globex, individuals],
            Some(id),
        )
        .await
        .unwrap();
    assert!(companies.is_empty());
    let receipt = access
        .generate_entity_access_receipt::<ViewAccessLevel>(
            &owner.user_id,
            None,
            &id.to_string(),
            EntityType::CrmPipeline,
        )
        .await
        .unwrap();
    assert_eq!(pipelines.record_rows(receipt, &[pat]).await.unwrap().len(), 1);

    // A contact pipeline is not converted again.
    let again = workflows
        .convert_to_contacts(&owner, id, request(true, false))
        .await
        .unwrap_err();
    assert!(matches!(again, WorkflowError::Invalid(_)), "{again:?}");

    // The type protection still refuses an ordinary type change.
    let retype = sqlx::query!(
        "UPDATE property_definitions SET specific_entity_type = 'COMPANY' WHERE id = $1",
        definition
    )
    .execute(&pool)
    .await
    .unwrap_err();
    assert!(retype.to_string().contains("protected"), "{retype}");
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn applying_with_leave_unmatched_keeps_unmatched_entries_on_their_company(pool: PgPool) {
    let Fixture {
        workflows,
        acme,
        globex,
        sam,
        ..
    } = fixture(&pool).await;
    make_admin(&pool, OWNER).await;
    let owner = viewer(OWNER);
    let loans = workflows
        .create(
            &owner,
            NewPipeline {
                name: "Loans".into(),
                record_type: Some(PipelineRecordType::Company),
                sharing: PipelineSharing::Private,
                stages: Vec::new(),
                fields: vec![NewField {
                    name: ADDRESSES.into(),
                    kind: NewFieldKind::Text,
                    options: Vec::new(),
                }],
            },
        )
        .await
        .unwrap();
    let id = loans.pipeline.pipeline.id;
    let added = workflows
        .add(
            &owner,
            id,
            vec![
                EntryAddition {
                    record: Some(RecordTarget::Id(acme)),
                    set: vec![set(ADDRESSES, "sam@acme.example.com")],
                },
                EntryAddition {
                    record: Some(RecordTarget::Id(globex)),
                    set: Vec::new(),
                },
            ],
            false,
        )
        .await
        .unwrap();
    let converted = workflows
        .convert_to_contacts(&owner, id, request(false, true))
        .await
        .unwrap();
    assert!(converted.converted);
    assert_eq!(converted.matched, vec![(added.added[0].entry_id, sam)]);
    assert_eq!(converted.no_email, vec![added.added[1].entry_id]);
    let globex_cell = sqlx::query_scalar!(
        r#"SELECT ep.values -> 'value' -> 0 ->> 'entity_id' AS "id!"
           FROM entity_properties ep
           JOIN crm_pipeline_entities p ON p.id = $1
           JOIN database_columns c ON c.id = p.primary_column_id
           WHERE ep.entity_type = 'DATABASE_ROW' AND ep.entity_id = $2
             AND ep.property_definition_id = c.property_definition_id"#,
        id,
        added.added[1].entry_id.to_string()
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(globex_cell, globex.to_string());
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_generic_pipeline_is_not_converted(pool: PgPool) {
    let Fixture { workflows, .. } = fixture(&pool).await;
    make_admin(&pool, OWNER).await;
    let owner = viewer(OWNER);
    let launch = workflows
        .create(
            &owner,
            NewPipeline {
                name: "Launch".into(),
                record_type: None,
                sharing: PipelineSharing::Private,
                stages: Vec::new(),
                fields: Vec::new(),
            },
        )
        .await
        .unwrap();
    let refused = workflows
        .convert_to_contacts(
            &owner,
            launch.pipeline.pipeline.id,
            ContactConversionRequest {
                email_field: "Name".into(),
                dry_run: true,
                leave_unmatched: false,
            },
        )
        .await
        .unwrap_err();
    assert!(matches!(refused, WorkflowError::Invalid(_)), "{refused:?}");
}
