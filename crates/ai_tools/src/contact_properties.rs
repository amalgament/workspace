//! The CRM's [`ContactPropertyStore`] over the properties service: team text
//! properties on CRM contacts, read and written as Macro AI for the user, so
//! each write keeps the contact's edit check.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crm::domain::contact_fields::{ContactPropertyError, ContactPropertyStore};
use databases::domain::models::Viewer;
use entity_access::domain::models::{
    BotAccessScope, EditAccessLevel, Entity, EntityAccessReceipt, EntityPermission, EntityType,
    MemberTeamRole, RequiredPermission, TeamRole, ViewAccessLevel,
};
use entity_access::domain::ports::EntityAccessService;
use models_properties::api::requests::{
    CreatePropertyDefinitionRequest, CreatePropertyScope, PropertyDataType, SetPropertyValue,
};
use models_properties::shared::{DataType, PropertyOwner};
use models_properties::service::property_value::PropertyValue;
use properties::domain::service::PropertiesService;
use uuid::Uuid;

/// Contact properties as the viewer, over `properties` and `access`.
pub struct ContactProperties<Properties, Access> {
    properties: Arc<Properties>,
    access: Arc<Access>,
}

impl<Properties, Access> ContactProperties<Properties, Access> {
    /// A store over the properties service and entity access.
    pub fn new(properties: Arc<Properties>, access: Arc<Access>) -> Self {
        Self { properties, access }
    }
}

fn failed(what: &str, error: impl std::fmt::Debug) -> ContactPropertyError {
    ContactPropertyError::Failed(anyhow::anyhow!("{what}: {error:?}"))
}

impl<Properties, Access> ContactProperties<Properties, Access>
where
    Properties: PropertiesService,
    Access: EntityAccessService,
{
    /// The viewer's team receipt and team id.
    async fn team(
        &self,
        viewer: &Viewer,
    ) -> Result<(EntityAccessReceipt<MemberTeamRole>, Uuid, TeamRole), ContactPropertyError> {
        let team = self
            .access
            .get_user_team(&viewer.user_id)
            .await
            .map_err(|error| failed("reading the user's team", error))?
            .ok_or_else(|| ContactPropertyError::Refused("The user is not on a team.".into()))?;
        let receipt = EntityAccessReceipt::try_new_authenticated_user(
            viewer.user_id.clone(),
            Entity {
                entity_id: team.team_id.to_string(),
                entity_type: EntityType::Team,
            },
            EntityPermission::TeamRole { role: team.role },
        )
        .map_err(|error| failed("the team receipt", error))?;
        Ok((receipt, team.team_id, team.role))
    }

    /// A receipt on `contact`, as the viewer's agent when one acts for them.
    async fn contact_receipt<T: RequiredPermission>(
        &self,
        viewer: &Viewer,
        contact: Uuid,
    ) -> Result<EntityAccessReceipt<T>, ContactPropertyError> {
        let id = contact.to_string();
        match viewer.acting_bot {
            Some(bot) => {
                self.access
                    .generate_bot_entity_access_receipt::<T>(
                        bot,
                        BotAccessScope::user(viewer.user_id.clone()),
                        &id,
                        EntityType::CrmContact,
                    )
                    .await
            }
            None => {
                self.access
                    .generate_entity_access_receipt::<T>(
                        &viewer.user_id,
                        None,
                        &id,
                        EntityType::CrmContact,
                    )
                    .await
            }
        }
        .map_err(|_| ContactPropertyError::Refused("No access to a contact.".into()))
    }

    /// The team's text definitions for contacts, by lowercased name.
    async fn team_text_definitions(
        &self,
        viewer: &Viewer,
    ) -> Result<HashMap<String, (String, Uuid)>, ContactPropertyError> {
        let (receipt, team_id, _) = self.team(viewer).await?;
        let definitions = self
            .properties
            .list_property_definitions(
                Some(&receipt),
                Some(&viewer.user_id),
                false,
                Some(models_properties::EntityType::Contact),
            )
            .await
            .map_err(|error| failed("listing properties", error))?;
        Ok(definitions
            .into_iter()
            .filter(|definition| {
                definition.owner == PropertyOwner::Team { team_id }
                    && definition.data_type == DataType::String
                    && !definition.is_multi_select
            })
            .map(|definition| {
                (
                    definition.display_name.to_lowercase(),
                    (definition.display_name, definition.id),
                )
            })
            .collect())
    }
}

impl<Properties, Access> ContactPropertyStore for ContactProperties<Properties, Access>
where
    Properties: PropertiesService,
    Access: EntityAccessService,
{
    async fn team_admin(&self, viewer: &Viewer) -> Result<bool, ContactPropertyError> {
        let (_, _, role) = self.team(viewer).await?;
        Ok(role >= TeamRole::Admin)
    }

    async fn text_definitions(
        &self,
        viewer: &Viewer,
        names: &[String],
        create: bool,
    ) -> Result<HashMap<String, Uuid>, ContactPropertyError> {
        let mut held = self.team_text_definitions(viewer).await?;
        let mut found = HashMap::new();
        for name in names {
            let key = name.to_lowercase();
            if let Some((_, id)) = held.get(&key) {
                found.insert(name.clone(), *id);
                continue;
            }
            if !create {
                continue;
            }
            let (receipt, _, _) = self.team(viewer).await?;
            let created = self
                .properties
                .create_property_definition(
                    &viewer.user_id,
                    Some(&receipt),
                    &CreatePropertyDefinitionRequest {
                        scope: CreatePropertyScope::Team,
                        display_name: name.clone(),
                        data_type: PropertyDataType::String,
                    },
                )
                .await
                .map_err(|error| {
                    ContactPropertyError::Refused(format!(
                        "The team property \"{name}\" could not be created: {error}"
                    ))
                })?;
            held.insert(key, (created.display_name, created.id));
            found.insert(name.clone(), created.id);
        }
        Ok(found)
    }

    async fn filled(
        &self,
        viewer: &Viewer,
        contacts: &[Uuid],
        definitions: &[Uuid],
    ) -> Result<HashMap<Uuid, HashSet<Uuid>>, ContactPropertyError> {
        let mut receipts = Vec::with_capacity(contacts.len());
        for contact in contacts {
            receipts.push(self.contact_receipt::<ViewAccessLevel>(viewer, *contact).await?);
        }
        let read = self
            .properties
            .get_bulk_entity_properties(&receipts, definitions.to_vec())
            .await
            .map_err(|error| failed("reading contact properties", error))?;
        let mut filled: HashMap<Uuid, HashSet<Uuid>> = HashMap::new();
        for (key, values) in read {
            let Ok(contact) = Uuid::parse_str(&key.entity_id) else {
                continue;
            };
            let held = filled.entry(contact).or_default();
            for value in values {
                let empty = match &value.value {
                    None => true,
                    Some(PropertyValue::Str(text)) => text.trim().is_empty(),
                    Some(_) => false,
                };
                if !empty {
                    held.insert(value.definition.id);
                }
            }
        }
        Ok(filled)
    }

    async fn set_text(
        &self,
        viewer: &Viewer,
        contact: Uuid,
        definition: Uuid,
        value: &str,
    ) -> Result<(), ContactPropertyError> {
        let receipt = self
            .contact_receipt::<EditAccessLevel>(viewer, contact)
            .await?;
        self.properties
            .set_entity_property(
                &receipt,
                definition,
                Some(SetPropertyValue::String {
                    value: value.to_owned(),
                }),
            )
            .await
            .map_err(|error| ContactPropertyError::Refused(error.to_string()))?;
        Ok(())
    }
}

/// Set `values` on `contact`, creating missing team properties, filling only
/// the empty ones.
pub(crate) async fn fill_contact_properties(
    store: &impl ContactPropertyStore,
    viewer: &Viewer,
    contact: Uuid,
    values: &[(String, String)],
) -> Result<(), ContactPropertyError> {
    let values: Vec<&(String, String)> = values
        .iter()
        .filter(|(_, value)| !value.trim().is_empty())
        .collect();
    if values.is_empty() {
        return Ok(());
    }
    let names: Vec<String> = values.iter().map(|(name, _)| name.clone()).collect();
    let definitions = store.text_definitions(viewer, &names, true).await?;
    let ids: Vec<Uuid> = definitions.values().copied().collect();
    let filled = store.filled(viewer, &[contact], &ids).await?;
    let held = filled.get(&contact);
    for (name, value) in values {
        let Some(definition) = definitions.get(name) else {
            continue;
        };
        if held.is_some_and(|held| held.contains(definition)) {
            continue;
        }
        store.set_text(viewer, contact, *definition, value).await?;
    }
    Ok(())
}
