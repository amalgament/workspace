//! A write only puts a definition on an entity when the definition is the
//! system's, the writer's own, or the entity's team's.

use super::*;
use crate::domain::model::{
    EntityOptionUpdateOutcome, EntityPropertiesKey, EntityPropertyOptionUpdate,
};
use crate::domain::service_impl::helpers;
use models_properties::service::entity_property_with_definition::EntityPropertyWithDefinition;

fn definition_owned_by(id: Uuid, owner: PropertyOwner) -> PropertyDefinition {
    PropertyDefinition {
        owner,
        ..multi_select_definition(id, true)
    }
}

/// A service whose repository knows `definition` and answers the team check
/// with `team_allows`; it must never write.
fn refusing_service(
    definition: PropertyDefinition,
    team_allows: Option<bool>,
) -> PropertiesServiceImpl<
    MockPropertiesRepo,
    MockPermissionService,
    MockNotificationService,
    RecordingEventBroker,
> {
    let mut repo = MockPropertiesRepo::new();
    repo.expect_get_property_definition().returning(move |_| {
        let definition = definition.clone();
        Box::pin(async move { Ok(Some(definition)) })
    });
    match team_allows {
        Some(allowed) => {
            repo.expect_team_definition_allowed()
                .returning(move |_, _, _, _| Box::pin(async move { Ok(allowed) }));
        }
        None => {
            repo.expect_team_definition_allowed().times(0);
        }
    }
    repo.expect_upsert_entity_property().times(0);
    repo.expect_add_entity_property_option().times(0);
    repo.expect_bulk_update_entity_property_options().times(0);
    repo.expect_count_valid_property_options()
        .returning(|_, ids| {
            let count = ids.len() as i64;
            Box::pin(async move { Ok(count) })
        });
    service_with_event_broker(repo, RecordingEventBroker::default())
}

/// Every write path, each answering `Property definition not found`.
async fn assert_every_write_refused(
    service: &PropertiesServiceImpl<
        MockPropertiesRepo,
        MockPermissionService,
        MockNotificationService,
        RecordingEventBroker,
    >,
    access: &EditReceipt,
    definition: Uuid,
) {
    let option = Uuid::from_u128(0x0b7);
    let refused = |answer: Result<(), PropertiesErr>| {
        assert!(
            matches!(&answer, Err(PropertiesErr::Validation(message)) if message.starts_with("Property definition not found")),
            "{answer:?}"
        );
    };
    refused(
        service
            .set_entity_property(access, definition, None)
            .await
            .map(|_| ()),
    );
    refused(
        service
            .add_entity_property_option(access, definition, option)
            .await,
    );
    refused(
        service
            .bulk_update_entity_property_options(
                access,
                vec![EntityPropertyOptionUpdate {
                    property_definition_id: definition,
                    add_option_ids: vec![option],
                    remove_option_ids: vec![],
                }],
            )
            .await
            .map(|_| ()),
    );
    let outcomes = service
        .bulk_update_entities_property_options(
            std::slice::from_ref(access),
            definition,
            vec![option],
            vec![],
        )
        .await
        .unwrap();
    assert!(
        matches!(&outcomes[..], [EntityOptionUpdateOutcome::Failed { message }] if message.contains("Property definition not found")),
        "{outcomes:?}"
    );
}

#[tokio::test]
async fn another_teams_definition_is_refused_on_a_contact() {
    let definition = Uuid::from_u128(0xd1);
    let service = refusing_service(
        definition_owned_by(
            definition,
            PropertyOwner::Team {
                team_id: Uuid::from_u128(0x7b),
            },
        ),
        Some(false),
    );
    assert_every_write_refused(
        &service,
        &edit_receipt("01a09073-8a65-71f0-84b6-5ae47da19367", EntityType::Contact),
        definition,
    )
    .await;
}

#[tokio::test]
async fn a_team_definition_is_refused_where_the_writer_is_not_on_the_team() {
    let definition = Uuid::from_u128(0xd2);
    let service = refusing_service(
        definition_owned_by(
            definition,
            PropertyOwner::Team {
                team_id: Uuid::from_u128(0x7b),
            },
        ),
        Some(false),
    );
    assert_every_write_refused(
        &service,
        &edit_receipt("doc1", EntityType::Document),
        definition,
    )
    .await;
}

#[tokio::test]
async fn someone_elses_personal_definition_is_refused() {
    let definition = Uuid::from_u128(0xd3);
    let service = refusing_service(
        definition_owned_by(
            definition,
            PropertyOwner::User {
                user_id: "macro|someone-else@test.com".to_owned(),
            },
        ),
        None,
    );
    assert_every_write_refused(
        &service,
        &edit_receipt("doc1", EntityType::Document),
        definition,
    )
    .await;
}

#[tokio::test]
async fn a_database_column_definition_is_refused() {
    let definition = Uuid::from_u128(0xd4);
    let service = refusing_service(
        definition_owned_by(
            definition,
            PropertyOwner::Database {
                database_id: Uuid::from_u128(0xdb),
            },
        ),
        None,
    );
    assert_every_write_refused(
        &service,
        &edit_receipt("01a09073-8a65-71f0-84b6-5ae47da19367", EntityType::Contact),
        definition,
    )
    .await;
}

#[tokio::test]
async fn the_entitys_own_team_definition_is_written() {
    let definition = Uuid::from_u128(0xd5);
    let team_id = Uuid::from_u128(0x7a);
    let contact = "01a09073-8a65-71f0-84b6-5ae47da19367";
    let mut repo = MockPropertiesRepo::new();
    repo.expect_get_property_definition().return_once(move |_| {
        Box::pin(async move {
            Ok(Some(definition_owned_by(
                definition,
                PropertyOwner::Team { team_id },
            )))
        })
    });
    repo.expect_team_definition_allowed()
        .withf(move |team, entity, entity_type, user| {
            *team == team_id
                && entity == contact
                && *entity_type == EntityType::Contact
                && user.as_deref() == Some(caller_user_id().as_ref())
        })
        .return_once(|_, _, _, _| Box::pin(async { Ok(true) }));
    repo.expect_upsert_entity_property()
        .times(1)
        .return_once(move |_, _, _, _| Box::pin(async move { Err(anyhow!("reached the write")) }));
    let service = service_with_event_broker(repo, RecordingEventBroker::default());

    // The write is reached: the definition passed the scope check.
    let answer = service
        .set_entity_property(
            &edit_receipt(contact, EntityType::Contact),
            definition,
            None,
        )
        .await;
    assert!(
        matches!(&answer, Err(PropertiesErr::Repo(error)) if error.to_string().contains("reached the write")),
        "{answer:?}"
    );
}

/// One attached property of `definition` on `entity_id`.
fn attached(
    entity_id: &str,
    entity_type: EntityType,
    definition: PropertyDefinition,
) -> EntityPropertyWithDefinition {
    EntityPropertyWithDefinition {
        property: models_properties::service::entity_property::EntityProperty {
            id: Uuid::now_v7(),
            entity_id: entity_id.to_owned(),
            entity_type,
            property_definition_id: definition.id,
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
        },
        definition,
        value: None,
        options: None,
    }
}

const OWN_TEAM: Uuid = Uuid::from_u128(0x7a);
const OTHER_TEAM: Uuid = Uuid::from_u128(0x7b);

/// A definition of each owner, attached to one entity: only the system's,
/// the caller's team's and the caller's own are theirs to see there.
fn every_owner(entity_id: &str, entity_type: EntityType) -> Vec<EntityPropertyWithDefinition> {
    [
        (0x51, PropertyOwner::System),
        (0x52, PropertyOwner::Team { team_id: OWN_TEAM }),
        (
            0x53,
            PropertyOwner::Team {
                team_id: OTHER_TEAM,
            },
        ),
        (
            0x54,
            PropertyOwner::User {
                user_id: caller_user_id().to_string(),
            },
        ),
        (
            0x55,
            PropertyOwner::User {
                user_id: "macro|someone-else@test.com".to_owned(),
            },
        ),
        (
            0x56,
            PropertyOwner::Database {
                database_id: Uuid::from_u128(0xdb),
            },
        ),
    ]
    .into_iter()
    .map(|(id, owner)| {
        attached(
            entity_id,
            entity_type,
            definition_owned_by(Uuid::from_u128(id), owner),
        )
    })
    .collect()
}

fn shown(properties: &[EntityPropertyWithDefinition]) -> Vec<u128> {
    let mut ids: Vec<u128> = properties
        .iter()
        .map(|property| property.definition.id.as_u128())
        .collect();
    ids.sort_unstable();
    ids
}

#[tokio::test]
async fn a_read_shows_no_other_teams_or_persons_definition() {
    let mut repo = MockPropertiesRepo::new();
    repo.expect_get_entity_properties_with_definitions()
        .return_once(|entity, entity_type| {
            let properties = every_owner(entity, entity_type);
            Box::pin(async move { Ok(properties) })
        });
    repo.expect_user_team_ids()
        .withf(|user| user == caller_user_id().as_ref())
        .times(1)
        .return_once(|_| Box::pin(async { Ok(vec![OWN_TEAM]) }));
    let service = service_with_event_broker(repo, RecordingEventBroker::default());

    let properties = service
        .get_entity_properties_with_definitions(&view_receipt(
            "01a09073-8a65-71f0-84b6-5ae47da19367",
            EntityType::Contact,
        ))
        .await
        .unwrap();
    assert_eq!(shown(&properties), vec![0x51, 0x52, 0x54]);
}

#[tokio::test]
async fn a_bulk_read_filters_each_entity_and_reads_the_teams_once() {
    let entities = ["doc1", "doc2"];
    let mut repo = MockPropertiesRepo::new();
    repo.expect_get_document_sub_types()
        .returning(|_| Box::pin(async { Ok(HashMap::new()) }));
    repo.expect_get_entity_properties_batch()
        .return_once(move |refs| {
            let found = refs
                .iter()
                .map(|reference| {
                    (
                        EntityPropertiesKey::from(reference),
                        every_owner(&reference.entity_id, reference.entity_type),
                    )
                })
                .collect();
            Box::pin(async move { Ok(found) })
        });
    repo.expect_user_team_ids()
        .times(1)
        .return_once(|_| Box::pin(async { Ok(vec![OWN_TEAM]) }));
    let service = service_with_event_broker(repo, RecordingEventBroker::default());

    let receipts: Vec<ViewReceipt> = entities
        .iter()
        .map(|entity| view_receipt(entity, EntityType::Document))
        .collect();
    let found = service
        .get_bulk_entity_properties(&receipts, Vec::new())
        .await
        .unwrap();
    assert_eq!(found.len(), 2);
    for properties in found.values() {
        assert_eq!(shown(properties), vec![0x51, 0x52, 0x54]);
    }
}

#[tokio::test]
async fn a_database_column_shows_only_on_its_rows() {
    let viewer = helpers::definition_viewer(view_receipt("doc1", EntityType::Document).auth());
    let column = PropertyOwner::Database {
        database_id: Uuid::from_u128(0xdb),
    };
    assert!(helpers::definition_visible(
        &column,
        EntityType::DatabaseRow,
        &viewer,
        &[]
    ));
    assert!(!helpers::definition_visible(
        &column,
        EntityType::Document,
        &viewer,
        &[]
    ));
}

#[tokio::test]
async fn removing_an_option_of_another_teams_definition_is_refused() {
    let definition = Uuid::from_u128(0xd6);
    let mut repo = MockPropertiesRepo::new();
    repo.expect_get_property_definition().return_once(move |_| {
        Box::pin(async move {
            Ok(Some(definition_owned_by(
                definition,
                PropertyOwner::Team {
                    team_id: OTHER_TEAM,
                },
            )))
        })
    });
    repo.expect_team_definition_allowed()
        .return_once(|_, _, _, _| Box::pin(async { Ok(false) }));
    repo.expect_remove_entity_property_option().times(0);
    let service = service_with_event_broker(repo, RecordingEventBroker::default());

    let answer = service
        .remove_entity_property_option(
            &edit_receipt("doc1", EntityType::Document),
            definition,
            Uuid::from_u128(0x0b7),
        )
        .await;
    assert!(
        matches!(&answer, Err(PropertiesErr::Validation(message)) if message.starts_with("Property definition not found")),
        "{answer:?}"
    );
}
