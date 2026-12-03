//! Copying a contact pipeline's text fields onto its contacts.

use super::*;
use crm::domain::contact_fields::*;
use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

/// Team contact properties in memory: definitions by name, values by
/// contact and definition.
#[derive(Default)]
struct Properties {
    admin: bool,
    definitions: Mutex<HashMap<String, Uuid>>,
    values: Mutex<HashMap<(Uuid, Uuid), String>>,
}

impl Properties {
    fn value(&self, contact: Uuid, name: &str) -> Option<String> {
        let definition = *self.definitions.lock().unwrap().get(name)?;
        self.values
            .lock()
            .unwrap()
            .get(&(contact, definition))
            .cloned()
    }
}

impl ContactPropertyStore for Properties {
    async fn team_admin(&self, _: &Viewer) -> Result<bool, ContactPropertyError> {
        Ok(self.admin)
    }

    async fn text_definitions(
        &self,
        _: &Viewer,
        names: &[String],
        create: bool,
    ) -> Result<HashMap<String, Uuid>, ContactPropertyError> {
        let mut held = self.definitions.lock().unwrap();
        let mut found = HashMap::new();
        for name in names {
            match held.get(name) {
                Some(id) => {
                    found.insert(name.clone(), *id);
                }
                None if create => {
                    let id = Uuid::now_v7();
                    held.insert(name.clone(), id);
                    found.insert(name.clone(), id);
                }
                None => {}
            }
        }
        Ok(found)
    }

    async fn filled(
        &self,
        _: &Viewer,
        contacts: &[Uuid],
        definitions: &[Uuid],
    ) -> Result<HashMap<Uuid, HashSet<Uuid>>, ContactPropertyError> {
        let values = self.values.lock().unwrap();
        Ok(contacts
            .iter()
            .map(|contact| {
                (
                    *contact,
                    definitions
                        .iter()
                        .filter(|definition| values.contains_key(&(*contact, **definition)))
                        .copied()
                        .collect(),
                )
            })
            .collect())
    }

    async fn set_text(
        &self,
        _: &Viewer,
        contact: Uuid,
        definition: Uuid,
        value: &str,
    ) -> Result<(), ContactPropertyError> {
        self.values
            .lock()
            .unwrap()
            .insert((contact, definition), value.to_owned());
        Ok(())
    }
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn pipeline_fields_fill_only_empty_contact_properties(pool: PgPool) {
    let Fixture { workflows, sam, .. } = fixture(&pool).await;
    let owner = viewer(OWNER);
    let field = |name: &str| NewField {
        name: name.into(),
        kind: NewFieldKind::Text,
        options: Vec::new(),
    };
    let people = workflows
        .create(
            &owner,
            NewPipeline {
                name: "Imported contacts".into(),
                record_type: Some(PipelineRecordType::Contact),
                sharing: PipelineSharing::Private,
                stages: Vec::new(),
                fields: vec![field("UTM Source"), field("Landing Page"), field("Notes")],
            },
        )
        .await
        .unwrap();
    let id = people.pipeline.pipeline.id;
    workflows
        .add(
            &owner,
            id,
            vec![EntryAddition {
                record: Some(RecordTarget::Id(sam)),
                set: vec![
                    set("UTM Source", "search"),
                    set("Landing Page", "/rates"),
                ],
            }],
            false,
        )
        .await
        .unwrap();
    let properties = Properties {
        admin: true,
        ..Properties::default()
    };
    // The contact already holds a UTM Source someone set.
    let utm = Uuid::now_v7();
    properties
        .definitions
        .lock()
        .unwrap()
        .insert("UTM Source".into(), utm);
    properties
        .values
        .lock()
        .unwrap()
        .insert((sam, utm), "newsletter".into());
    let request = |dry_run| CopyFieldsRequest {
        pipeline: id,
        fields: vec!["utm source".into(), "Landing Page".into(), "Notes".into()],
        dry_run,
    };

    let dry = copy_pipeline_fields_to_contacts(&workflows, &properties, &owner, request(true))
        .await
        .unwrap();
    assert_eq!(dry.entries, 1);
    let counts = |copied: &CopiedFields| -> Vec<(String, bool, usize, usize, usize)> {
        copied
            .fields
            .iter()
            .map(|f| (f.field.clone(), f.new_property, f.filled, f.kept, f.empty))
            .collect()
    };
    assert_eq!(
        counts(&dry),
        [
            ("UTM Source".to_owned(), false, 0, 1, 0),
            ("Landing Page".to_owned(), true, 1, 0, 0),
            ("Notes".to_owned(), true, 0, 0, 1),
        ]
    );
    // The dry run wrote nothing.
    assert_eq!(properties.definitions.lock().unwrap().len(), 1);
    assert_eq!(properties.values.lock().unwrap().len(), 1);

    let applied = copy_pipeline_fields_to_contacts(&workflows, &properties, &owner, request(false))
        .await
        .unwrap();
    assert_eq!(counts(&applied), counts(&dry));
    assert_eq!(
        properties.value(sam, "UTM Source").as_deref(),
        Some("newsletter")
    );
    assert_eq!(
        properties.value(sam, "Landing Page").as_deref(),
        Some("/rates")
    );
    assert_eq!(properties.value(sam, "Notes"), None);

    // Applying again fills nothing more.
    let again = copy_pipeline_fields_to_contacts(&workflows, &properties, &owner, request(false))
        .await
        .unwrap();
    assert!(again.fields.iter().all(|field| field.filled == 0));

    // Only an owner or admin may copy.
    let member = Properties::default();
    let refused = copy_pipeline_fields_to_contacts(&workflows, &member, &owner, request(true))
        .await
        .unwrap_err();
    assert!(
        matches!(refused, CopyFieldsError::Workflow(WorkflowError::Forbidden(_))),
        "{refused:?}"
    );
}

#[sqlx::test(migrator = "MACRO_DB_MIGRATIONS")]
async fn a_company_pipeline_has_no_contact_fields_to_copy(pool: PgPool) {
    let Fixture { workflows, .. } = fixture(&pool).await;
    let sales = sales(&workflows, PipelineSharing::Private).await;
    let properties = Properties {
        admin: true,
        ..Properties::default()
    };
    let refused = copy_pipeline_fields_to_contacts(
        &workflows,
        &properties,
        &viewer(OWNER),
        CopyFieldsRequest {
            pipeline: sales.pipeline.pipeline.id,
            fields: vec!["Stage".into()],
            dry_run: true,
        },
    )
    .await
    .unwrap_err();
    assert!(
        matches!(refused, CopyFieldsError::Workflow(WorkflowError::Invalid(_))),
        "{refused:?}"
    );
}
