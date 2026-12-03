//! Helper functions for property service implementation.

use entity_access::domain::models::{BotReceiptScope, EntityAccessAuth};
use models_properties::service::entity_property_with_definition::EntityPropertyWithDefinition;
use models_properties::service::property_value::PropertyValue;
use models_properties::{EntityType, PropertyOwner};

use crate::domain::model::DefinitionViewer;
use system_properties::SystemPropertyKey;
use uuid::Uuid;

/// Who reads, from the receipt: a machine sees everything, a person or a
/// user-scoped bot reads as that person, a team-scoped bot as its team, and
/// anyone else sees only system definitions.
pub fn definition_viewer(auth: &EntityAccessAuth) -> DefinitionViewer {
    match auth {
        EntityAccessAuth::Internal => DefinitionViewer {
            internal: true,
            ..DefinitionViewer::default()
        },
        EntityAccessAuth::Authenticated(user) => DefinitionViewer {
            user: Some(user.as_ref().to_owned()),
            ..DefinitionViewer::default()
        },
        EntityAccessAuth::Bot(bot) => match bot.scope() {
            BotReceiptScope::User { acting_user } => DefinitionViewer {
                user: Some(acting_user.as_ref().to_owned()),
                ..DefinitionViewer::default()
            },
            BotReceiptScope::Team { team_id } => DefinitionViewer {
                bot_team: Some(*team_id),
                ..DefinitionViewer::default()
            },
            BotReceiptScope::Channel { .. } => DefinitionViewer::default(),
        },
        EntityAccessAuth::Unauthenticated => DefinitionViewer::default(),
    }
}

/// Whether a definition with `owner` is shown on an entity of `entity_type`
/// to `viewer`, who is on `teams`. Another team's or person's definition, or
/// a database column off its rows, is never shown, whatever it holds.
pub fn definition_visible(
    owner: &PropertyOwner,
    entity_type: EntityType,
    viewer: &DefinitionViewer,
    teams: &[Uuid],
) -> bool {
    if viewer.internal {
        return true;
    }
    match owner {
        PropertyOwner::System => true,
        PropertyOwner::Database { .. } => entity_type == EntityType::DatabaseRow,
        PropertyOwner::User { user_id } => viewer.user.as_deref() == Some(user_id.as_str()),
        PropertyOwner::Team { team_id } => {
            viewer.bot_team == Some(*team_id) || teams.contains(team_id)
        }
    }
}

/// Drops the properties whose definitions `viewer` may not see.
pub fn retain_visible_definitions(
    properties: &mut Vec<EntityPropertyWithDefinition>,
    entity_type: EntityType,
    viewer: &DefinitionViewer,
    teams: &[Uuid],
) {
    properties.retain(|property| {
        definition_visible(&property.definition.owner, entity_type, viewer, teams)
    });
}

/// Extract option IDs from a PropertyValue.
pub fn extract_option_ids_from_property_value(value: &Option<PropertyValue>) -> Vec<Uuid> {
    match value {
        Some(PropertyValue::SelectOption(ids)) => ids.clone(),
        _ => Vec::new(),
    }
}

/// Check if a property can be attached to the given entity type.
pub fn is_property_applicable_to(property_id: Uuid, entity_type: EntityType) -> bool {
    // Task-only properties: Parent Task, Subtasks and Project
    if property_id == SystemPropertyKey::PARENT_TASK_UUID
        || property_id == SystemPropertyKey::SUBTASKS_UUID
        || property_id == SystemPropertyKey::PROJECT_UUID
    {
        return entity_type == EntityType::Task;
    }

    // CRM-company-only properties: Stage, Owner, Revenue
    if property_id == SystemPropertyKey::STAGE_UUID
        || property_id == SystemPropertyKey::COMPANY_OWNER_UUID
        || property_id == SystemPropertyKey::REVENUE_UUID
    {
        return entity_type == EntityType::Company;
    }

    true
}
