//! The webhook tools over a fake service and entity access. A webhook's
//! token must never reach the model: these tests hold real tokens in the
//! fake and check that no tool output or error carries one.

use std::sync::Mutex;

use ai_toolset::schema::generate_validated_input_schema;
use chrono::TimeZone;
use entity_access::domain::models::{
    AccessLevel, BotAccessScope, CallChannelInfo, Entity as AccessEntity, EntityPermission,
    EntityType as AccessEntityType, RequiredPermission, TeamRole, UserTeamInfo,
};
use macro_user_id::lowercased::Lowercase;
use macro_user_id::user_id::MacroUserId;
use serde_json::Value;

use super::*;
use crate::domain::models::{CreatedWebhook, Delivery, WebhookId};
use crate::domain::token;

const USER: &str = "macro|wolf@macro.com";
const DATABASE: Uuid = Uuid::from_u128(0x0dbb_0000_0000_0000_0000_0000_0000_0001);
const LEADS: Uuid = Uuid::from_u128(0x7ab1_0000_0000_0000_0000_0000_0000_0001);
const OTHER_TABLE: Uuid = Uuid::from_u128(0x7ab1_0000_0000_0000_0000_0000_0000_0002);

fn user() -> MacroUserIdStr<'static> {
    MacroUserIdStr::parse_from_str(USER).unwrap()
}

/// Webhooks made with real tokens; records whether anything tried to mint one.
struct FakeService {
    tokens: Vec<String>,
    webhooks: Vec<DatabaseWebhook>,
    minted: Mutex<usize>,
    checked: Mutex<Vec<TableId>>,
}

impl FakeService {
    fn with_two_webhooks() -> Self {
        let tokens = vec![token::generate(), token::generate()];
        let webhooks = tokens
            .iter()
            .map(|token| DatabaseWebhook {
                id: Uuid::now_v7(),
                database_id: DatabaseId::from_uuid(DATABASE),
                table_id: TableId::from_uuid(LEADS),
                created_by: USER.to_string(),
                token_prefix: token::prefix(token),
                created_at: Utc.with_ymd_and_hms(2026, 11, 12, 9, 0, 0).unwrap(),
            })
            .collect();
        Self {
            tokens,
            webhooks,
            minted: Mutex::new(0),
            checked: Mutex::new(Vec::new()),
        }
    }
}

impl DatabaseWebhooksService for FakeService {
    async fn create_webhook(
        &self,
        _receipt: EntityAccessReceipt<EditAccessLevel>,
        _table_id: TableId,
    ) -> Result<CreatedWebhook, DatabaseWebhookError> {
        *self.minted.lock().unwrap() += 1;
        Err(DatabaseWebhookError::Forbidden(
            "tools must not mint tokens",
        ))
    }

    async fn check_table(
        &self,
        _receipt: EntityAccessReceipt<EditAccessLevel>,
        table_id: TableId,
    ) -> Result<(), DatabaseWebhookError> {
        self.checked.lock().unwrap().push(table_id);
        if table_id == TableId::from_uuid(LEADS) {
            Ok(())
        } else {
            Err(DatabaseWebhookError::NotFound)
        }
    }

    async fn list_webhooks(
        &self,
        _receipt: EntityAccessReceipt<EditAccessLevel>,
    ) -> Result<Vec<DatabaseWebhook>, DatabaseWebhookError> {
        Ok(self.webhooks.clone())
    }

    async fn delete_webhook(
        &self,
        _receipt: EntityAccessReceipt<EditAccessLevel>,
        _webhook_id: WebhookId,
    ) -> Result<(), DatabaseWebhookError> {
        unimplemented!("no tool deletes webhooks")
    }

    async fn deliver(
        &self,
        _token: &str,
        _payload: &Value,
        _key: Option<models_databases::ColumnId>,
    ) -> Result<Delivery, DatabaseWebhookError> {
        unimplemented!("no tool delivers")
    }
}

/// Grants `level` on every database, or nothing.
#[derive(Clone)]
struct FakeAccess {
    level: Option<AccessLevel>,
}

impl EntityAccessService for FakeAccess {
    async fn generate_entity_access_receipt<T: RequiredPermission>(
        &self,
        _user_id: &MacroUserId<Lowercase<'_>>,
        _user_org_id: Option<i64>,
        _entity_id: &str,
        _entity_type: AccessEntityType,
    ) -> Result<EntityAccessReceipt<T>, AccessError> {
        unimplemented!("the tools act through their agent")
    }

    async fn generate_bot_entity_access_receipt<T: RequiredPermission>(
        &self,
        bot_id: BotId,
        scope: BotAccessScope,
        entity_id: &str,
        entity_type: AccessEntityType,
    ) -> Result<EntityAccessReceipt<T>, AccessError> {
        let Some(access_level) = self.level else {
            return Err(AccessError::Unauthorized);
        };
        EntityAccessReceipt::try_new_bot(
            bot_id.into_storage_id(),
            (&scope).into(),
            AccessEntity {
                entity_id: entity_id.to_string(),
                entity_type,
            },
            EntityPermission::AccessLevel { access_level },
        )
    }

    async fn get_access_level(
        &self,
        _user_id: Option<&MacroUserId<Lowercase<'_>>>,
        _entity_id: &str,
        _entity_type: AccessEntityType,
    ) -> Result<Option<AccessLevel>, AccessError> {
        Ok(self.level)
    }

    async fn check_access(
        &self,
        _user_id: Option<&MacroUserId<Lowercase<'_>>>,
        _entity_id: &str,
        _entity_type: AccessEntityType,
        _required_level: AccessLevel,
    ) -> Result<AccessLevel, AccessError> {
        self.level.ok_or(AccessError::Unauthorized)
    }

    async fn check_public_access(
        &self,
        _entity_id: &str,
        _entity_type: AccessEntityType,
        _required_level: AccessLevel,
    ) -> Result<AccessLevel, AccessError> {
        Err(AccessError::Unauthorized)
    }

    async fn get_entity_permission(
        &self,
        _user_id: Option<&MacroUserId<Lowercase<'_>>>,
        _entity_id: &str,
        _entity_type: AccessEntityType,
        _user_org_id: Option<i64>,
    ) -> Result<EntityPermission, AccessError> {
        self.level
            .map(|access_level| EntityPermission::AccessLevel { access_level })
            .ok_or(AccessError::Unauthorized)
    }

    async fn get_crm_entity_permission_with_team(
        &self,
        _user_id: Option<&MacroUserId<Lowercase<'_>>>,
        _entity_id: &str,
        _entity_type: AccessEntityType,
    ) -> Result<(EntityPermission, Uuid, TeamRole), AccessError> {
        unimplemented!("webhook tools never touch CRM entities")
    }

    async fn get_users_by_entity(
        &self,
        _entity_id: &str,
        _entity_type: AccessEntityType,
    ) -> Result<Vec<MacroUserIdStr<'static>>, AccessError> {
        Ok(vec![user()])
    }

    async fn get_call_channel(
        &self,
        _call_id: &Uuid,
    ) -> Result<Option<CallChannelInfo>, AccessError> {
        Ok(None)
    }

    async fn get_call_channel_by_channel_id(
        &self,
        _channel_id: &Uuid,
    ) -> Result<Option<CallChannelInfo>, AccessError> {
        Ok(None)
    }

    async fn get_user_team(
        &self,
        _user_id: &MacroUserId<Lowercase<'_>>,
    ) -> Result<Option<UserTeamInfo>, AccessError> {
        Ok(None)
    }
}

type Context = DatabaseWebhookToolContext<FakeService, FakeAccess>;

fn context(level: Option<AccessLevel>, app_url: Option<&str>) -> ServiceContext<Context> {
    ServiceContext(DatabaseWebhookToolContext {
        service: Arc::new(FakeService::with_two_webhooks()),
        entity_access_service: Arc::new(FakeAccess { level }),
        actor: bot_id::MACRO_AI_BOT_ID,
        app_url: app_url.map(str::to_string),
    })
}

/// No token, nor any part of one past its shown prefix, is in `text`.
fn assert_no_secret(service: &FakeService, text: &str) {
    assert!(!service.tokens.is_empty());
    for token in &service.tokens {
        let secret = token.rsplit('_').next().unwrap();
        assert!(!text.contains(token.as_str()), "a token leaked: {text}");
        assert!(!text.contains(secret), "a token's secret leaked: {text}");
    }
}

#[tokio::test]
async fn setting_up_a_webhook_links_to_the_dialog_and_mints_nothing() {
    let context = context(Some(AccessLevel::Edit), Some("https://macro.com/"));

    let response = CreateDatabaseWebhook {
        database_id: DATABASE,
        table_id: LEADS,
    }
    .call(context.clone(), RequestContext::new(user()))
    .await
    .unwrap();

    assert_eq!(
        response.setup_link,
        format!("https://macro.com/app/database/{DATABASE}?webhooks={LEADS}")
    );
    let output = serde_json::to_string(&response).unwrap();
    assert!(!output.contains("mdbw_"), "{output}");
    assert_no_secret(&context.service, &output);
    assert_eq!(*context.service.minted.lock().unwrap(), 0);
    assert_eq!(
        *context.service.checked.lock().unwrap(),
        vec![TableId::from_uuid(LEADS)]
    );
}

#[tokio::test]
async fn setting_up_a_webhook_on_a_missing_table_points_at_the_tables() {
    let context = context(Some(AccessLevel::Edit), Some("https://macro.com"));

    let error = CreateDatabaseWebhook {
        database_id: DATABASE,
        table_id: OTHER_TABLE,
    }
    .call(context.clone(), RequestContext::new(user()))
    .await
    .unwrap_err();

    assert!(
        error.description.contains("DescribeDatabase"),
        "{}",
        error.description
    );
    assert_no_secret(
        &context.service,
        &format!("{} {:?}", error.description, error.internal_error),
    );
}

#[tokio::test]
async fn webhooks_need_edit_access_before_the_service_is_reached() {
    let context = context(Some(AccessLevel::View), Some("https://macro.com"));

    let setup = CreateDatabaseWebhook {
        database_id: DATABASE,
        table_id: LEADS,
    }
    .call(context.clone(), RequestContext::new(user()))
    .await;
    let list = ListDatabaseWebhooks {
        database_id: DATABASE,
    }
    .call(context.clone(), RequestContext::new(user()))
    .await;

    let setup = setup.unwrap_err();
    assert!(
        setup.description.contains("edit access"),
        "{}",
        setup.description
    );
    assert!(list.is_err());
    assert!(context.service.checked.lock().unwrap().is_empty());
}

#[tokio::test]
async fn without_an_app_url_no_link_is_made() {
    let context = context(Some(AccessLevel::Edit), None);

    let error = CreateDatabaseWebhook {
        database_id: DATABASE,
        table_id: LEADS,
    }
    .call(context, RequestContext::new(user()))
    .await
    .unwrap_err();

    assert!(
        error.description.contains("Webhooks"),
        "{}",
        error.description
    );
}

#[tokio::test]
async fn listing_webhooks_shows_prefixes_and_never_a_token() {
    let context = context(Some(AccessLevel::Edit), Some("https://macro.com"));

    let response = ListDatabaseWebhooks {
        database_id: DATABASE,
    }
    .call(context.clone(), RequestContext::new(user()))
    .await
    .unwrap();

    let output = serde_json::to_string(&response).unwrap();
    assert_eq!(response.webhooks.len(), 2);
    for (listed, token) in response.webhooks.iter().zip(&context.service.tokens) {
        assert_eq!(listed.token_prefix, token::prefix(token));
        assert_eq!(listed.table_id, LEADS);
    }
    assert_no_secret(&context.service, &output);
    assert_eq!(*context.service.minted.lock().unwrap(), 0);
}

#[test]
fn the_tool_schemas_validate() {
    let create = generate_validated_input_schema::<CreateDatabaseWebhook>().unwrap();
    let list = generate_validated_input_schema::<ListDatabaseWebhooks>().unwrap();

    assert_eq!(create.name, "CreateDatabaseWebhook");
    assert_eq!(list.name, "ListDatabaseWebhooks");
}
