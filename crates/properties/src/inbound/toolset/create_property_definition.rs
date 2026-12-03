//! CreatePropertyDefinition: a new custom property, over the same domain
//! call and checks as `POST /properties/definitions`.

use crate::domain::error::PropertiesErr;
use crate::domain::service::PropertiesService;
use ai_toolset::{AsyncTool, RequestContext, ServiceContext, ToolCallError, ToolResult};
use ai_toolset::{ToolAnnotated, ToolAnnotations};
use async_trait::async_trait;
use entity_access::domain::ports::EntityAccessService;
use models_properties::api::{
    CreatePropertyDefinitionRequest, CreatePropertyScope, PropertyDataType, SelectStringOption,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{PropertiesToolContext, caller_team_receipt_opt};

#[cfg(test)]
mod test;

/// Most options a new select property is created with.
const MAX_OPTIONS: usize = 100;

/// Who owns a new property.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PropertyOwnerScope {
    /// Only the user.
    Personal,
    /// The user's team. Needs team membership.
    Team,
}

/// The kind of value a property holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PropertyKind {
    /// Free text.
    Text,
    /// A number.
    Number,
    /// Yes or no.
    Checkbox,
    /// A date and time.
    Date,
    /// A start and an end date.
    DateRange,
    /// A web link.
    Link,
    /// One choice from `options`.
    Select,
    /// Any number of choices from `options`.
    MultiSelect,
}

/// Create a custom property.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(
    title = "CreatePropertyDefinition",
    description = "Create a custom property that items such as documents, tasks and contacts can carry, for example \"Lead source\" or \"Deal size\". Check GetEntityProperties first so you do not duplicate an existing property. Returns the new property's id, which SetEntityProperty takes as propertyDefinitionId. For tags, use CreateTag instead."
)]
pub struct CreatePropertyDefinition {
    #[schemars(description = "The property's name, 1 to 100 characters.")]
    pub name: String,

    #[schemars(description = "The kind of value it holds.")]
    pub kind: PropertyKind,

    #[schemars(
        description = "The choices, in order, for select and multi_select. Leave empty for other kinds."
    )]
    #[serde(default)]
    pub options: Vec<String>,

    #[schemars(
        description = "\"personal\" (the default) for the user's own property, or \"team\" to share it with their team."
    )]
    #[serde(default = "personal")]
    pub scope: PropertyOwnerScope,
}

fn personal() -> PropertyOwnerScope {
    PropertyOwnerScope::Personal
}

/// The new property.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CreatePropertyDefinitionResponse {
    /// Pass as propertyDefinitionId to SetEntityProperty.
    pub property_definition_id: Uuid,
    /// Its name.
    pub name: String,
    /// Who owns it.
    pub scope: PropertyOwnerScope,
    /// Human-readable summary.
    pub summary: String,
}

impl ToolAnnotated for CreatePropertyDefinition {
    const ANNOTATIONS: ToolAnnotations = ToolAnnotations::additive("Create property");
}

fn invalid(description: &str) -> ToolCallError {
    ToolCallError {
        description: description.to_string(),
        internal_error: anyhow::anyhow!("invalid property request: {description}"),
    }
}

impl CreatePropertyDefinition {
    /// The request the HTTP route takes, from the tool's simpler input.
    fn request(&self) -> Result<CreatePropertyDefinitionRequest, ToolCallError> {
        let select = |multi: bool| {
            if self.options.is_empty() || self.options.len() > MAX_OPTIONS {
                return Err(invalid(
                    "A select property needs between 1 and 100 options.",
                ));
            }
            Ok(PropertyDataType::SelectString {
                options: self
                    .options
                    .iter()
                    .zip(0..)
                    .map(|(value, display_order)| SelectStringOption {
                        display_order,
                        value: value.trim().to_string(),
                    })
                    .collect(),
                multi,
            })
        };
        let data_type = match self.kind {
            PropertyKind::Select => select(false)?,
            PropertyKind::MultiSelect => select(true)?,
            kind if !self.options.is_empty() => {
                return Err(invalid(&format!(
                    "Only select and multi_select properties take options, not {kind:?}."
                )));
            }
            PropertyKind::Text => PropertyDataType::String,
            PropertyKind::Number => PropertyDataType::Number,
            PropertyKind::Checkbox => PropertyDataType::Boolean,
            PropertyKind::Date => PropertyDataType::Date,
            PropertyKind::DateRange => PropertyDataType::DateRange,
            PropertyKind::Link => PropertyDataType::Link { multi: false },
        };
        Ok(CreatePropertyDefinitionRequest {
            scope: match self.scope {
                PropertyOwnerScope::Personal => CreatePropertyScope::User,
                PropertyOwnerScope::Team => CreatePropertyScope::Team,
            },
            display_name: self.name.trim().to_string(),
            data_type,
        })
    }
}

#[async_trait]
impl<T, A> AsyncTool<PropertiesToolContext<T, A>> for CreatePropertyDefinition
where
    T: PropertiesService,
    A: EntityAccessService,
{
    type Output = CreatePropertyDefinitionResponse;

    async fn call(
        &self,
        service_context: ServiceContext<PropertiesToolContext<T, A>>,
        request_context: RequestContext,
    ) -> ToolResult<Self::Output> {
        let request = self.request()?;
        if request.scope == CreatePropertyScope::Team
            && service_context.is_managed_team_definition_name(&request.display_name)
        {
            return Err(properties_error(PropertiesErr::ManagedDefinition));
        }
        let team = match request.scope {
            CreatePropertyScope::User => None,
            CreatePropertyScope::Team => Some(
                caller_team_receipt_opt(&service_context, &request_context)
                    .await?
                    .ok_or_else(|| properties_error(PropertiesErr::TeamMembershipRequired))?,
            ),
        };
        let property = service_context
            .service
            .create_property_definition(&request_context.user_id, team.as_ref(), &request)
            .await
            .map_err(properties_error)?;
        Ok(CreatePropertyDefinitionResponse {
            property_definition_id: property.id,
            summary: format!("Created the property \"{}\".", property.display_name),
            name: property.display_name,
            scope: self.scope,
        })
    }
}

fn properties_error(error: PropertiesErr) -> ToolCallError {
    let description = match &error {
        PropertiesErr::Validation(reason) => reason.clone(),
        PropertiesErr::TeamMembershipRequired => {
            "The user is not on a team, so the property cannot be a team property. Create a personal one instead.".to_string()
        }
        PropertiesErr::ManagedDefinition => {
            "That team property name is reserved by the app. Choose another name.".to_string()
        }
        other => format!("Failed to create the property: {other}"),
    };
    ToolCallError {
        description,
        internal_error: error.into(),
    }
}
