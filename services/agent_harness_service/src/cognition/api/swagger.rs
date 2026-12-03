use crate::cognition::api::{
    attachments::get_chats_for_attachment,
    chats::{chat_history, chat_history_batch_messages},
    citations, confirmed_actions, database_query, decisions, health,
    preview::get_batch_preview,
    stream::chat_message::{
        self, ChatMessageError, HttpSendChatMessageRequest, SendChatMessageResponse,
    },
    stream::stop::{
        self as stream_stop, StopChatStreamError, StopChatStreamRequest, StopChatStreamResponse,
    },
    structured_completion::{
        self, StructuredCompletionError, StructuredCompletionRequest, StructuredCompletionResponse,
    },
};
use crate::cognition::model::{
    response::attachments::GetChatsForAttachmentResponse,
    stream::{ChatStream, SendChatMessagePayload, StreamError, ToolSet},
};
use ai_usage::inbound::axum_router::{self as ai_usage_api};
use image_generation::inbound::axum_router::{self as image_generation_api};
use import::inbound::axum_router::{self as import_api, ImportEverythingRequest, RunImportRequest};
use mcp_client::inbound::axum_router::{
    self as mcp_api, AddServerRequest, ServerResponse, StartAuthRequest, StartAuthResponse,
    UpdateServerRequest,
};
use memory::inbound::axum_router::{
    self as memory_api, MemoryErrorBody, MemoryResponse, UpdateExplicitMemoryRequest,
};
use onboarding::inbound::axum_router::{self as onboarding_api, CompleteOnboardingRequest};
use pipedream_mcp::inbound::axum_router::{
    self as pipedream_api, PipedreamCatalogEntryResponse, PipedreamCatalogResponse,
    PipedreamCompleteRequest, PipedreamConnectCompleteRequest, PipedreamConnectionResponse,
    PipedreamOverlayResponse, PipedreamProviderResponse, PipedreamRecoverRequest,
    PipedreamTokenConnectRequest, PipedreamTokenRequest, PipedreamTokenResponse,
    PipedreamUpdateRequest,
};

use crate::cognition::api::preview::get_batch_preview::{
    GetBatchPreviewRequest, GetBatchPreviewResponse,
};

use chat::domain::models::{ChatResponse, FreeTierModel, GetChatResponse, WebCitation};
use chat::inbound::http::router::{
    self as chat_router, CallToolRequest, CallToolResponse, CreateChatRequest,
    GetChatPermissionsResponse, PatchChatRequest, RejectToolCallRequest, UpdateToolCallRequest,
    UpdateToolResponseRequest,
};

use model::{
    chat::{
        AttachmentMetadata, AttachmentType, Chat, ChatAttachment, ChatHistory, ChatMessage,
        ChatMessageWithAttachments, ConversationRecord, MessageWithAttachments, NewAttachment,
        NewChatMessage, NewMessageAttachment,
    },
    response::{GenericErrorResponse, StringIDResponse},
    version::DocumentCognitionServiceApiVersion,
};

use model::citations::DocumentTextPart;
use models_dcs::api::ChatHistoryBatchMessagesRequest;
use models_permissions::share_permission::channel_share_permission::UpdateOperation;
use utoipa::OpenApi;

// TODO: update to a real license - I added this bc it's required by orval
#[derive(OpenApi)]
#[openapi(
        info(
            title = "Document Cognition Service",
            version = "1.0.0",
            terms_of_service = "https://macro.com/terms",
            license(name = "Proprietary", identifier = "Proprietary"),
        ),
        paths(
            health::health_handler,
            chat_router::get_chat_handler,
            chat_router::create_chat_handler,
            chat_router::copy_chat_handler,
            chat_router::get_chat_permissions_handler,
            chat_router::delete_chat_handler,
            chat_router::permanently_delete_chat_handler,
            chat_router::patch_chat_handler,
            chat_router::revert_delete_handler,
            chat_router::update_tool_call_handler,
            chat_router::update_tool_response_handler,
            chat_router::call_tool_handler,
            chat_router::reject_tool_call_handler,
            get_chats_for_attachment::get_chats_for_attachment_handler,
            citations::get_citation_handler,
            get_batch_preview::handler,
            chat_history::get_chat_history_handler,
            chat_history_batch_messages::get_chat_history_batch_messages_handler,
            chat_message::send_chat_message,
            super::chat_models::chat_models,
            stream_stop::stop_chat_stream,
            structured_completion::structured_completion,
            decisions::decide,
            confirmed_actions::send_confirmed_email,
            confirmed_actions::create_confirmed_calendar_event,
            image_generation_api::generate_image_handler,
            web_search::inbound::axum_router::search_handler,
            web_search::inbound::axum_router::fetch_handler,
            skills::inbound::axum_router::list_skills_handler,
            skills::inbound::axum_router::read_skill_handler,
            database_query::generate_database_query,
            memory_api::get_memory_handler,
            memory_api::get_explicit_memory_handler,
            memory_api::update_explicit_memory_handler,
            memory_api::get_user_activity_handler,
            activity::inbound::axum_router::read_activity_handler,
            import_api::get_state_handler,
            import_api::run_import_handler,
            import_api::discover_handler,
            import_api::notion_report_handler,
            import_api::workspace_report_handler,
            import_api::approve_workspace_handler,
            import_api::cancel_workspace_handler,
            import_api::cancel_notion_handler,
            import_api::import_everything_handler,
            import_api::one_click_runs_handler,
            import_api::mapped_report_handler,
            import_api::cancel_mapped_handler,
            import_api::retry_unconfirmed_handler,
            import_api::ledger::list_entities_handler,
            import_api::ledger::track_entity_handler,
            import_api::ledger::decline_entity_handler,
            import_api::ledger::import_notion_page_handler,
            onboarding_api::get_state_handler,
            onboarding_api::complete_handler,
            onboarding_api::dismissed_prompts_handler,
            onboarding_api::dismiss_prompt_handler,
            ai_usage_api::get_usage_handler,
            ai_usage_api::set_pricing_handler,
            mcp_api::list_servers,
            mcp_api::add_server,
            mcp_api::update_server,
            mcp_api::delete_server,
            mcp_api::start_auth,
            mcp_api::client_metadata,
            mcp_api::auth_callback,
            mcp_api::sharing::list_shares,
            mcp_api::sharing::create_share,
            mcp_api::sharing::delete_share,
            mcp_api::sharing::list_server_uses,
            mcp_api::sharing::list_shared_with_me,
            mcp_api::sharing::hide_shared_with_me,
            mcp_api::sharing::list_my_uses,
            pipedream_api::list_connections,
            pipedream_api::list_disconnected_after_import,
            pipedream_api::update_connection,
            pipedream_api::delete_connection,
            pipedream_api::create_connect_token,
            pipedream_api::complete_connection,
            pipedream_api::recover_connection,
            pipedream_api::token_connect,
            pipedream_api::complete_connect,
            pipedream_api::browse_catalog_handler,
            pipedream_api::list_overlays,
            pipedream_api::intents::read_intent,
            pipedream_api::intents::confirm_intent,
            pipedream_api::sharing::list_shares,
            pipedream_api::sharing::create_share,
            pipedream_api::sharing::delete_share,
            pipedream_api::sharing::list_connection_uses,
            pipedream_api::sharing::list_shared_with_me,
            pipedream_api::sharing::list_my_uses,
            pipedream_api::routine_drafts::create_routine_draft
        ),
        components(
            schemas(
                DocumentCognitionServiceApiVersion,
                // Generic
                StringIDResponse,
                GenericErrorResponse,
                // Permissions V2
                models_permissions::share_permission::LinkShare, models_permissions::share_permission::access_level::AccessLevel, models_permissions::share_permission::SharePermissionV2, models_permissions::share_permission::UpdateSharePermissionRequestV2, // Share permission
                models_permissions::share_permission::channel_share_permission::ChannelSharePermission, models_permissions::share_permission::channel_share_permission::UpdateChannelSharePermission, // Channel share permissions

                // Chat
                Chat,
                ChatAttachment,
                AttachmentType,
                ChatHistory,
                ConversationRecord,
                MessageWithAttachments,
                ChatMessage,
                ChatMessageWithAttachments,
                ChatResponse,
                NewChatMessage,
                NewMessageAttachment,
                WebCitation,

                // Chat History
                ChatHistoryBatchMessagesRequest,

                // Citation
                DocumentTextPart,

                // Chat Request
                CreateChatRequest,
                PatchChatRequest,
                AttachmentMetadata,
                // Chat Response
                GetChatPermissionsResponse,
                GetChatResponse,

                // Tool Operations
                UpdateToolCallRequest,
                UpdateToolResponseRequest,
                CallToolRequest,
                CallToolResponse,
                RejectToolCallRequest,

                // Share Permission
                UpdateOperation,

                //stream
                ChatStream,
                SendChatMessagePayload,
                StreamError,

                // Attachments
                GetChatsForAttachmentResponse,
                NewAttachment,

                // Preview
                GetBatchPreviewRequest,
                GetBatchPreviewResponse,

                // Stream HTTP API
                HttpSendChatMessageRequest,
                SendChatMessageResponse,
                ChatMessageError,
                StopChatStreamRequest,
                StopChatStreamResponse,
                StopChatStreamError,
                StreamError,
                ToolSet,
                FreeTierModel,
                super::chat_models::ChatModelsResponse,
                super::chat_models::ChatModelEntry,
                StructuredCompletionRequest,
                StructuredCompletionResponse,
                StructuredCompletionError,
                jev::domain::DecisionRequest,
                jev::domain::DecisionResponse,
                decisions::DecisionErrorBody,
                image_generation_api::GenerateImageRequest,
                image_generation_api::GenerateImageResponse,
                image_generation_api::GenerateImageErrorBody,
                image_generation_api::GenerateImageAspectRatio,
                image_generation_api::GenerateImageReference,
                web_search::domain::models::WebSearch,
                web_search::domain::models::WebSearchResponse,
                web_search::domain::models::WebSearchResult,
                web_search::domain::models::WebSearchTopic,
                web_search::domain::models::WebFetch,
                web_search::domain::models::WebFetchResponse,
                web_search::inbound::axum_router::WebErrorBody,
                skills::inbound::axum_router::SkillsMatchType,
                skills::inbound::axum_router::SkillListing,
                skills::inbound::axum_router::SkillsResponse,
                skills::inbound::axum_router::SkillContentResponse,
                skills::inbound::axum_router::SkillErrorBody,
                agent::structured_output::DynamicSchema,

                // Memory
                MemoryResponse,
                MemoryErrorBody,
                UpdateExplicitMemoryRequest,
                memory::domain::models::ExplicitMemory,
                memory::domain::models::MemoryEdit,
                memory::domain::models::ActivityReports,
                memory::domain::models::Activity,
                memory::domain::models::Granularity,
                // Activity
                activity::domain::activity_range::ReadActivityResponse,
                activity::domain::activity_range::ToolActivityEvent,
                activity::domain::activity_range::ToolActivityAction,
                activity::inbound::axum_router::ActivityErrorBody,

                // Import pipeline
                import::domain::models::ImportState,
                import::domain::models::ImportEntity,
                import::domain::models::ImportRun,
                import::domain::models::ImportSource,
                import::domain::models::ImportKind,
                import::domain::models::ImportStatus,
                import::domain::models::Initiator,
                import::domain::models::RunStatus,
                import::domain::models::LinearIssueMeta,
                import::domain::models::NotionDocMeta,
                import::domain::models::NotionPlanItem,
                import::domain::models::NotionDecision,
                import::domain::models::NotionTaskFields,
                import::domain::models::NotionImportReport,
                import::domain::models::NotionReportItem,
                import::domain::models::SlackChannelMeta,
                import::domain::models::SlackParticipant,
                import::domain::service::RunImportOutcome,
                import::domain::models::OneClickRun,
                import::domain::models::NotionSharing,
                import::domain::models::mapped::MappedImportReport,
                import::domain::models::mapped::MappedRunStatus,
                import::domain::models::mapped::Mapping,
                import::domain::models::mapped::ResourceMapping,
                import::domain::models::mapped::FieldMapping,
                import::domain::models::mapped::FieldType,
                import::domain::models::mapped::MappedTarget,
                import::domain::models::mapped::ParentLink,
                import::domain::models::mapped::ResourceEstimate,
                import::domain::models::mapped::ResourceProgress,
                import::domain::models::mapped::TableContainer,
                RunImportRequest,
                ImportEverythingRequest,
                import_api::ledger::ImportEntitiesResponse,
                import_api::ledger::TrackImportStatus,
                import_api::ledger::TrackImportEntityRequest,
                import_api::ledger::TrackImportOutcome,
                import_api::ledger::TrackImportEntityResponse,
                import_api::ledger::ImportNotionPageRequest,
                import_api::ledger::ImportNotionPageResult,
                import_api::ledger::ImportNotionPageResponse,

                // Onboarding
                onboarding::domain::models::OnboardingState,
                onboarding::domain::models::DismissedPrompts,
                onboarding::domain::models::OnboardingRow,
                onboarding::domain::models::OnboardingStatus,
                onboarding::domain::models::ConnectedServer,
                CompleteOnboardingRequest,

                // AI cost
                ai_usage_api::UsageRequest,
                ai_usage_api::SetPricingRequest,
                ai_usage_api::ErrorBody,
                ai_usage::inbound::models::UsageSummary,
                ai_usage::inbound::models::FeatureUsage,
                ai_usage::inbound::models::CompletionUsage,
                ai_usage::inbound::models::Usage,
                ai_usage::inbound::models::Price,
                ai_usage::AiFeature,

                // MCP
                ServerResponse,
                mcp_api::sharing::ServerShareGranteeBody,
                mcp_api::sharing::ShareServerRequest,
                mcp_api::sharing::ServerShareResponse,
                mcp_api::sharing::SharedServerResponse,
                mcp_api::sharing::ServerShareUseResponse,
                mcp_api::sharing::HideSharedServerRequest,
                AddServerRequest,
                UpdateServerRequest,
                StartAuthRequest,
                StartAuthResponse,

                // Pipedream MCP connectors
                PipedreamConnectionResponse,
                pipedream_mcp::inbound::axum_router::DisconnectedAfterImportResponse,
                PipedreamUpdateRequest,
                PipedreamTokenRequest,
                PipedreamTokenResponse,
                PipedreamProviderResponse,
                PipedreamConnectCompleteRequest,
                PipedreamCompleteRequest,
                PipedreamRecoverRequest,
                PipedreamTokenConnectRequest,
                PipedreamCatalogResponse,
                PipedreamCatalogEntryResponse,
                PipedreamOverlayResponse,
                pipedream_api::intents::ConnectIntentResponse,
                pipedream_api::intents::ConfirmIntentRequest,
                pipedream_mcp::domain::models::ConnectionPurpose,
                pipedream_api::sharing::ShareGranteeBody,
                pipedream_api::sharing::ShareConnectionRequest,
                pipedream_api::sharing::ConnectionShareResponse,
                pipedream_api::sharing::SharedConnectionResponse,
                pipedream_api::sharing::ShareUseResponse,
                pipedream_api::routine_drafts::RoutineDraftRequest,
                pipedream_api::routine_drafts::RoutineDraftResponse,
                pipedream_mcp::domain::models::ShareMode,
                pipedream_mcp::domain::models::UseOutcome,
                model_error_response::ErrorResponse,
            ),
        ),
        tags(
            (name = "macro document cognition service", description = "Document Cognition Service")
        )
    )]
pub struct ApiDoc;

#[cfg(test)]
mod test;
