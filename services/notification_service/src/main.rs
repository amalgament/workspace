#![recursion_limit = "256"]
use crate::api::context::{ApiContext, AuthorizationService};
use crate::api::user_notification::BLOCKABLE_NOTIFICATIONS;
use ::notification::domain::models::email_notification_digest::ports::DigestBatch;
use ::notification::domain::service::NotificationEgressService;
use ::notification::inbound::notification_events_listener::NotificationEventsListener;
use ::notification::inbound::worker::NotificationWorker;
use ::notification::outbound::email::{EmailAdapter, SignedUnsubscribeLinks};
use ::notification::outbound::fanout_notification_realtime::FanoutNotificationRealtimePublisher;
use ::notification::outbound::fanout_realtime::FanoutRealtimeSender;
use ::notification::outbound::kafka_notification_realtime::KafkaNotificationRealtimePublisher;
use ::notification::outbound::kafka_realtime::KafkaRealtimeSender;
use ::notification::outbound::notification_events::PgNotificationEventsReceiver;
use ::notification::outbound::rate_limit::RedisRateLimitAdapter;
use ::notification::outbound::websocket::{ConnectionGatewayClient, WebSocketGatewayAdapter};
use ::rate_limit::RateLimitServiceImpl;
use anyhow::Context;
use config::Config;
use email_formatting::EmailDigestNotification;
use hmac::{Hmac, Mac};
use macro_auth::middleware::decode_jwt::JwtValidationArgs;
use macro_authorization::{
    InternalAuthConfig, MacroAuthJwtValidator, MacroAuthorizationState,
    PgUserApiKeyAuthorizationRepo, PgUserApiKeyAuthorizer,
};
use macro_entrypoint::MacroEntrypoint;
use macro_env::Environment;
use macro_event_broker::{GlobalSpawner, KafkaEventPublisher, MacroEventBrokerService};
use macro_service_urls::ConnectionGatewayUrl;
use secretsmanager_client::SecretManager;
use sha2::Sha256;
use sqlx::postgres::PgPoolOptions;
use std::sync::Arc;

mod api;
mod config;
mod env;
mod model;
mod notification;

#[tokio::main]
pub async fn main() -> anyhow::Result<()> {
    MacroEntrypoint::default().init();

    // Parse our configuration from the environment.
    let config = Config::from_env().context("expected to be able to generate config")?;

    tracing::trace!("initialized config");

    let (min_connections, max_connections): (u32, u32) = match config.environment {
        Environment::Production => (5, 30),
        Environment::Develop => (1, 25),
        Environment::Local => (1, 10),
    };

    let db = PgPoolOptions::new()
        .min_connections(min_connections)
        .max_connections(max_connections)
        .connect(config.database_url.as_ref())
        .await
        .context("could not connect to db")?;

    tracing::trace!(
        min_connections,
        max_connections,
        "initialized db connection"
    );

    let aws_config = macro_aws_config::get_macro_aws_config().await;

    let secretsmanager_client = secretsmanager_client::SecretsManager::new(
        aws_sdk_secretsmanager::Client::new(&aws_config),
    );

    let unsubscribe_hmac_secret = secretsmanager_client
        .get_maybe_secret_value(config.environment, config.url_signing_hmac.clone())
        .await?;

    let connection_gateway_url = ConnectionGatewayUrl::new()?.to_string();

    let hmac_key = Hmac::<Sha256>::new_from_slice(unsubscribe_hmac_secret.as_ref().as_bytes())
        .expect("HMAC accepts any key size");

    let redis_client =
        redis::Client::open(config.redis_uri.as_ref()).expect("failed to create redis client");

    let jwt_args =
        JwtValidationArgs::new_with_secret_manager(config.environment, &secretsmanager_client)
            .await?;
    let authorization_state = MacroAuthorizationState::new(Arc::new(AuthorizationService::new(
        MacroAuthJwtValidator::new(jwt_args.clone()),
        InternalAuthConfig {
            api_key: config.internal_api_key.as_ref().to_string(),
            default_user_id: None,
        },
        macro_authorization::NoBotAuthorizer,
        PgUserApiKeyAuthorizer::new(PgUserApiKeyAuthorizationRepo::new(db.clone())),
    )));

    let notification_repository =
        ::notification::outbound::repository::DbNotificationRepository::new(db.clone());

    let notification_queue = ::notification::outbound::queue::SqsQueue::new(
        aws_sdk_sqs::Client::new(&aws_config),
        macro_queues::NotificationQueue::new().to_string(),
    );
    let realtime_event_broker = MacroEventBrokerService::new(
        KafkaEventPublisher::new(config.kafka_brokers.as_ref())
            .context("failed to create Kafka realtime notification publisher")?,
        GlobalSpawner,
    );
    let reader_realtime_adapter = FanoutNotificationRealtimePublisher::new(
        WebSocketGatewayAdapter {
            gateway: ConnectionGatewayClient::new(
                config.internal_api_key.as_ref().to_string(),
                connection_gateway_url.clone(),
            ),
        },
        KafkaNotificationRealtimePublisher::new(realtime_event_broker.clone()),
    );
    let notification_events_realtime_adapter = FanoutNotificationRealtimePublisher::new(
        WebSocketGatewayAdapter {
            gateway: ConnectionGatewayClient::new(
                config.internal_api_key.as_ref().to_string(),
                connection_gateway_url.clone(),
            ),
        },
        KafkaNotificationRealtimePublisher::new(realtime_event_broker.clone()),
    );
    let notification_events_receiver = PgNotificationEventsReceiver::new(db.clone());
    let mut notification_events_listener = NotificationEventsListener::new(
        notification_events_receiver,
        notification_events_realtime_adapter,
    );
    tokio::spawn(async move {
        tracing::info!("starting notification database event listener");
        notification_events_listener.run().await
    });

    let reader_service = ::notification::domain::service::NotificationReaderService {
        repository: notification_repository,
        realtime: reader_realtime_adapter,
    };
    let ingress_state = ::notification::inbound::http::NotificationRouterState::new(
        reader_service,
        &BLOCKABLE_NOTIFICATIONS,
        hmac_key.clone(),
        authorization_state.clone(),
    );

    // Set up egress worker for delivering notifications from the queue
    let egress_repository =
        ::notification::outbound::repository::DbNotificationRepository::new(db.clone());

    let realtime_adapter = FanoutRealtimeSender::new(
        WebSocketGatewayAdapter {
            gateway: ConnectionGatewayClient::new(
                config.internal_api_key.as_ref().to_string(),
                connection_gateway_url,
            ),
        },
        KafkaRealtimeSender::new(realtime_event_broker),
    );

    let ses_client = aws_sdk_sesv2::Client::new(&aws_config);
    let email_adapter = SignedUnsubscribeLinks::new(
        EmailAdapter::new(
            ses_client,
            crate::env::SENDER_ADDRESS.clone(),
            config.ses_configuration_set.value().map(str::to_owned),
        ),
        macro_service_urls::NotificationServiceUrl::new_for_environment(config.environment)?
            .parse_url()?,
        hmac_key.clone(),
    );

    let redis_multiplexed_conn = redis_client
        .get_multiplexed_async_connection()
        .await
        .context("failed to get multiplexed redis connection for egress state machine")?;
    let rate_limit_adapter = RateLimitServiceImpl {
        repo: RedisRateLimitAdapter {
            redis: redis_client,
        },
    };

    let egress_digest_batcher =
        ::notification::outbound::digest_batcher::RedisDigestBatcher::new(redis_multiplexed_conn);

    let egress_service = NotificationEgressService {
        queue: notification_queue,
        repository: egress_repository,
        realtime: realtime_adapter,
        email: email_adapter,
        rate_limiter: rate_limit_adapter,
        digest_batcher: egress_digest_batcher,
    };

    let worker = Arc::new(NotificationWorker::new(egress_service));

    let worker_clone = worker.clone();
    tokio::spawn(async move {
        tracing::info!("starting notification egress worker");
        worker_clone.run_notifications().await
    });

    let env = config.environment;
    let digest_batch_to_email = move |batch: DigestBatch| {
        EmailDigestNotification::new_from_digest_batch(batch, env, hmac_key.clone())
    };

    tokio::spawn(async move {
        tracing::info!("starting digest worker");
        worker.run_digests(digest_batch_to_email).await
    });

    // Set up ingress worker for processing notification requests from the ingress queue.
    // Keep digest/rate-limit Redis usage on REDIS_URI, but read last-online state from the
    // connection-gateway Redis because that is where websocket presence is recorded.
    let ingress_redis_conn = redis::Client::open(config.redis_uri.as_ref())
        .expect("failed to create redis client for ingress")
        .get_multiplexed_async_connection()
        .await
        .context("failed to get redis connection for ingress state machine")?;

    let last_online_redis_conn = redis::Client::open(config.last_online_redis_uri.as_ref())
        .expect("failed to create redis client for last online checker")
        .get_multiplexed_async_connection()
        .await
        .context("failed to get redis connection for last online checker")?;

    let ingress_state_machine =
        ::notification::domain::models::email_notification_digest::StateMachineDriverA::new_with_defaults(
            ::notification::outbound::user_existence_checker::DbUserExistenceChecker::new(
                db.clone(),
            ),
            ::notification::outbound::last_online_checker::LastOnlineCheckerImpl::new(
                last_online_tracker::domain::services::LastOnlineService::new(
                    last_online_tracker::outbound::time::DefaultTime,
                    last_online_tracker::outbound::redis::RedisLastOnlineRepo::new(
                        last_online_redis_conn,
                    ),
                ),
            ),
            ::notification::outbound::digest_batcher::RedisDigestBatcher::new(ingress_redis_conn),
            model_notifications::digest_state::digest_email_block_list(),
        );

    let ingress_repository =
        ::notification::outbound::repository::DbNotificationRepository::new(db.clone());
    let ingress_delivery_queue = ::notification::outbound::queue::SqsQueue::new(
        aws_sdk_sqs::Client::new(&aws_config),
        macro_queues::NotificationQueue::new().to_string(),
    );
    let ingress_service = ::notification::domain::service::NotificationIngressService::new(
        ingress_repository,
        ingress_delivery_queue,
        ingress_state_machine,
    );

    let ingress_queue = ::notification::outbound::queue::SqsQueue::new(
        aws_sdk_sqs::Client::new(&aws_config),
        macro_queues::NotificationIngressQueue::new().to_string(),
    );
    let ingress_worker =
        ::notification::inbound::ingress_worker::IngressWorker::new(ingress_service, ingress_queue);

    tokio::spawn(async move {
        tracing::info!("starting notification ingress worker");
        ingress_worker.run().await
    });

    api::setup_and_serve(
        ApiContext {
            correlation: agent_correlation::inbound::CorrelationState::new(db.clone(), jwt_args),
            item_preferences: ::notification::domain::item_preferences::ItemNotificationPreferenceService::new(
                ::notification::outbound::item_preferences::PgItemNotificationPreferenceRepository(db.clone()),
            ),
            internal_api_key: config.internal_api_key.clone(),
            owner_notes: api::owner_note::OwnerNotes {
                ingress: std::sync::Arc::new(::notification::domain::service::SqsNotificationIngress {
                    queue: ::notification::outbound::queue::SqsQueue::new(
                        aws_sdk_sqs::Client::new(&aws_config),
                        macro_queues::NotificationIngressQueue::new().to_string(),
                    ),
                }),
                workspace_origin: macro_service_urls::AppServiceUrl::new()?.to_string(),
            },
            db,
            config: Arc::new(config),
            authorization_state,
        },
        ingress_state,
    )
    .await?;

    Ok(())
}
