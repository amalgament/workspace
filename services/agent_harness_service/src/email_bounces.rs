//! Bounce handling for every synced inbox, from the email topic: each
//! received message that could be a delivery report is read
//! (`email::domain::bounce`), and a permanent failure answering a message
//! the inbox sent holds the recipients it failed for as do not contact
//! (source `bounce`). An inbox not synced into Amalgament produces no
//! events, so nothing happens for it.
//!
//! Offsets are committed after each event; a store failure is retried a few
//! times, then logged and skipped, so one message never stalls a partition.

use std::time::Duration;

use email::domain::bounce::{handle_received, may_be_report};
use email::domain::events::{EmailMacroEvent, EmailTopicEvent};
use email::outbound::bounce_pg::PgBounceStore;
use kafka_util::{GroupName, InitialOffset, KafkaEventConsumer, consumer_span, record_span_error};
use macro_event_broker::{
    KafkaConsumerAdapter, MacroEvent as _, MacroEventCollection as _, MacroEventConsumerService,
};
use rdkafka::consumer::CommitMode;
use tokio_retry::{Retry, strategy::ExponentialBackoff};
use tokio_util::sync::CancellationToken;
use tracing::Instrument as _;

/// Consumer group owning the email topic offsets of bounce handling.
struct EmailBounceConsumerGroup;

impl GroupName for EmailBounceConsumerGroup {
    const GROUP_NAME: &'static str = "agent-harness-email-bounces";
    // Reports from before this consumer existed are left alone.
    const INITIAL_OFFSET: InitialOffset = InitialOffset::Latest;
}

macro_event_broker::declare_topics!(DeclaredMacroEvent: EmailMacroEvent);

type BounceKafkaAdapter = KafkaConsumerAdapter<EmailBounceConsumerGroup, DeclaredMacroEvent>;
type BounceConsumer = MacroEventConsumerService<DeclaredMacroEvent, BounceKafkaAdapter>;

const ATTEMPTS: usize = 3;

/// Consume email events until `shutdown`, holding bounced recipients.
pub async fn run(
    brokers: &str,
    store: PgBounceStore,
    shutdown: CancellationToken,
) -> anyhow::Result<()> {
    let consumer = KafkaEventConsumer::<EmailBounceConsumerGroup>::from_env(brokers)?;
    let consumer = KafkaConsumerAdapter::<EmailBounceConsumerGroup, ()>::new(consumer)
        .subscribe::<DeclaredMacroEvent>()
        .map_err(|error| anyhow::anyhow!("failed to subscribe to email events: {error:?}"))?;
    let consumer = BounceConsumer::new(consumer);
    tracing::info!(
        topics = ?DeclaredMacroEvent::topics(),
        group = EmailBounceConsumerGroup::GROUP_NAME,
        "email bounce consumer listening"
    );
    loop {
        tokio::select! {
            () = shutdown.cancelled() => return Ok(()),
            result = consumer.recv() => {
                let message = match result {
                    Ok(message) => message,
                    Err(error) => {
                        tracing::error!(error = ?error, "failed to receive email event");
                        continue;
                    }
                };
                let kafka_message = message.inner();
                let span = consumer_span(kafka_message, EmailBounceConsumerGroup::GROUP_NAME);
                async {
                    match message.decode_payload() {
                        Ok(DeclaredMacroEvent::EmailMacroEvent(event)) => {
                            if let EmailTopicEvent::MessageReceived(received) = &event.event().event
                                && may_be_report(received.from_email.as_deref(), received.subject.as_deref())
                            {
                                handle(&store, received).await;
                            }
                        }
                        Err(error) => {
                            record_span_error(&tracing::Span::current(), &error);
                            tracing::warn!(error = ?error, "skipping an undecodable email event");
                        }
                    }
                    consumer
                        .inner()
                        .commit_message(kafka_message, CommitMode::Async)
                        .inspect_err(|error| tracing::warn!(error = ?error, "failed to commit an email bounce offset"))
                        .ok();
                }
                .instrument(span)
                .await;
            }
        }
    }
}

async fn handle(store: &PgBounceStore, received: &email::domain::events::MessageReceivedMetadata) {
    let retries = ExponentialBackoff::from_millis(2)
        .factor(100)
        .max_delay(Duration::from_secs(5))
        .take(ATTEMPTS - 1);
    Retry::start(retries, || {
        handle_received(
            store,
            received.link_id,
            &received.owner,
            received.message_id,
        )
    })
    .await
    .inspect_err(|error| {
        tracing::error!(
            error = ?error,
            link_id = %received.link_id,
            message_id = %received.message_id,
            attempts = ATTEMPTS,
            "skipping a possible bounce after retries"
        );
    })
    .ok();
}
