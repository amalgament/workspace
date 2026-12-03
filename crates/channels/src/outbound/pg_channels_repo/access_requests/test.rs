use super::*;
use crate::domain::{
    access_requests::{ChannelAccessRequestErr, ChannelAccessRequestService},
    events::ChannelEvent,
    ports::{ChannelEventDispatcher, ChannelRepo},
    service::{ChannelServiceImpl, NoopChannelReferenceSharePermissions},
};
use entity_access::domain::models::{
    Entity, EntityAccessReceipt, EntityPermission, EntityType, MemberParticipantRole,
    ParticipantRole as AccessRole,
};
use macro_db_migrator::MACRO_DB_MIGRATIONS;
use sqlx::PgPool;
use std::sync::{Arc, Mutex};

/// A team channel. `outsider` and `latecomer` are on its team but not in it.
const TEAM: Uuid = Uuid::from_u128(0x10);
/// A private channel owned by `owner`, so its team is the owner's.
const PRIVATE: Uuid = Uuid::from_u128(0x13);
/// A private channel whose owner is on no team.
const OWNER_WITHOUT_TEAM: Uuid = Uuid::from_u128(0x14);
const PUBLIC: Uuid = Uuid::from_u128(0x11);
const DIRECT_MESSAGE: Uuid = Uuid::from_u128(0x12);

#[derive(Clone, Default)]
struct RecordedEvents(Arc<Mutex<Vec<ChannelEvent>>>);

impl RecordedEvents {
    fn take(&self) -> Vec<ChannelEvent> {
        std::mem::take(&mut *self.0.lock().unwrap())
    }
}

impl ChannelEventDispatcher for RecordedEvents {
    fn dispatch(&self, event: ChannelEvent) {
        self.0.lock().unwrap().push(event);
    }
}

type Service = ChannelServiceImpl<PgChannelsRepo, RecordedEvents>;

fn service(pool: &PgPool) -> (Service, RecordedEvents) {
    let events = RecordedEvents::default();
    let service = ChannelServiceImpl::with_dependencies(
        PgChannelsRepo::new(pool.clone()),
        events.clone(),
        NoopChannelReferenceSharePermissions,
    );
    (service, events)
}

fn user(name: &str) -> MacroUserIdStr<'static> {
    MacroUserIdStr::try_from(format!("macro|{name}@join.test")).unwrap()
}

fn participant(name: &str, channel_id: Uuid) -> EntityAccessReceipt<MemberParticipantRole> {
    EntityAccessReceipt::try_new_authenticated_user(
        user(name),
        Entity {
            entity_id: channel_id.to_string(),
            entity_type: EntityType::Channel,
        },
        EntityPermission::ChannelRole {
            role: AccessRole::Member,
        },
    )
    .unwrap()
}

async fn is_participant(pool: &PgPool, channel_id: Uuid, name: &str) -> bool {
    PgChannelsRepo::new(pool.clone())
        .get_participants(channel_id)
        .await
        .unwrap()
        .iter()
        .any(|p| p.user_id == user(name).as_ref())
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../../fixtures", scripts("channel_access_requests"))
)]
async fn a_request_is_announced_once_and_approval_adds_the_requester(pool: PgPool) {
    let (service, events) = service(&pool);

    let request = service
        .request_access(user("outsider"), TEAM)
        .await
        .unwrap();
    assert_eq!(request.status, ChannelAccessRequestStatus::Pending);
    let replay = service
        .request_access(user("outsider"), TEAM)
        .await
        .unwrap();
    assert_eq!(replay.id, request.id);
    let announced = events.take();
    assert_eq!(announced.len(), 1, "a replay is not announced again");
    let ChannelEvent::AccessRequested {
        participant_user_ids,
        requester_name,
        ..
    } = &announced[0]
    else {
        panic!("expected an announcement, got {announced:?}");
    };
    assert_eq!(participant_user_ids.len(), 2);
    // The timeline shows the name stored with the announcement at mount.
    assert_eq!(requester_name.as_deref(), Some("Olive Outsider"));

    assert!(matches!(
        service
            .resolve_access_request(
                participant("outsider", TEAM),
                request.id,
                ChannelAccessDecision::Approve
            )
            .await,
        Err(ChannelAccessRequestErr::Forbidden)
    ));
    let approved = service
        .resolve_access_request(
            participant("member", TEAM),
            request.id,
            ChannelAccessDecision::Approve,
        )
        .await
        .unwrap();
    assert_eq!(approved.status, ChannelAccessRequestStatus::Approved);
    assert_eq!(approved.resolved_by, Some(user("member")));
    assert!(is_participant(&pool, TEAM, "outsider").await);
    let resolved = events.take();
    assert!(matches!(
        resolved.as_slice(),
        [
            ChannelEvent::AccessRequestResolved { .. },
            ChannelEvent::ParticipantsAdded { recipient_user_ids, .. },
        ] if recipient_user_ids == &vec![user("outsider")]
    ));

    assert!(matches!(
        service
            .resolve_access_request(
                participant("owner", TEAM),
                request.id,
                ChannelAccessDecision::Deny
            )
            .await,
        Err(ChannelAccessRequestErr::Conflict)
    ));
    assert!(matches!(
        service.request_access(user("outsider"), TEAM).await,
        Err(ChannelAccessRequestErr::NotRequestable(_))
    ));
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../../fixtures", scripts("channel_access_requests"))
)]
async fn approving_someone_who_already_joined_adds_no_member(pool: PgPool) {
    let (service, events) = service(&pool);
    let request = service
        .request_access(user("outsider"), TEAM)
        .await
        .unwrap();
    PgChannelsRepo::new(pool.clone())
        .add_participant(
            TEAM,
            user("outsider"),
            crate::domain::models::ParticipantRole::Member,
        )
        .await
        .unwrap();
    events.take();

    service
        .resolve_access_request(
            participant("member", TEAM),
            request.id,
            ChannelAccessDecision::Approve,
        )
        .await
        .unwrap();
    assert!(matches!(
        events.take().as_slice(),
        [ChannelEvent::AccessRequestResolved { .. }]
    ));
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../../fixtures", scripts("channel_access_requests"))
)]
async fn denial_and_withdrawal_make_the_requester_wait(pool: PgPool) {
    let (service, events) = service(&pool);

    let denied = service
        .request_access(user("outsider"), TEAM)
        .await
        .unwrap();
    let denied = service
        .resolve_access_request(
            participant("member", TEAM),
            denied.id,
            ChannelAccessDecision::Deny,
        )
        .await
        .unwrap();
    assert_eq!(denied.status, ChannelAccessRequestStatus::Denied);
    assert!(!is_participant(&pool, TEAM, "outsider").await);
    let until = denied.resolved_at.unwrap() + crate::domain::access_requests::DENIAL_COOLDOWN;
    assert!(matches!(
        service.request_access(user("outsider"), TEAM).await,
        Err(ChannelAccessRequestErr::Cooldown(at)) if at == until
    ));
    let state = service
        .my_access_request(user("outsider"), TEAM)
        .await
        .unwrap();
    assert_eq!(state.retry_after, Some(until));
    assert!(state.can_request);

    let withdrawn = service
        .request_access(user("latecomer"), TEAM)
        .await
        .unwrap();
    sqlx::query!(
        "UPDATE comms_channel_access_request SET created_at = created_at - interval '2 minutes' WHERE id = $1",
        withdrawn.id,
    )
    .execute(&pool)
    .await
    .unwrap();
    service
        .cancel_access_request(user("latecomer"), TEAM)
        .await
        .unwrap();
    service
        .cancel_access_request(user("latecomer"), TEAM)
        .await
        .unwrap();
    assert!(matches!(
        service.request_access(user("latecomer"), TEAM).await,
        Err(ChannelAccessRequestErr::Cooldown(_))
    ));
    sqlx::query!(
        "UPDATE comms_channel_access_request SET resolved_at = resolved_at - interval '2 minutes' WHERE id = $1",
        withdrawn.id,
    )
    .execute(&pool)
    .await
    .unwrap();
    events.take();
    let again = service
        .request_access(user("latecomer"), TEAM)
        .await
        .unwrap();
    assert_ne!(
        again.id, withdrawn.id,
        "each attempt is announced separately"
    );
    assert!(matches!(
        events.take().as_slice(),
        [ChannelEvent::AccessRequested { request, .. }] if request.id == again.id
    ));
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../../fixtures", scripts("channel_access_requests"))
)]
async fn only_private_and_team_channels_accept_requests(pool: PgPool) {
    let (service, _) = service(&pool);
    // Neither has an owning team, so a request is answered as for a channel
    // that does not exist.
    for channel_id in [PUBLIC, DIRECT_MESSAGE] {
        assert!(matches!(
            service.request_access(user("outsider"), channel_id).await,
            Err(ChannelAccessRequestErr::ChannelNotFound)
        ));
        assert!(matches!(
            service
                .my_access_request(user("outsider"), channel_id)
                .await,
            Err(ChannelAccessRequestErr::ChannelNotFound)
        ));
    }
    assert!(matches!(
        service
            .request_access(user("outsider"), Uuid::from_u128(0x99))
            .await,
        Err(ChannelAccessRequestErr::ChannelNotFound)
    ));
}

#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../../fixtures", scripts("channel_access_requests"))
)]
async fn concurrent_requests_share_one_pending_attempt(pool: PgPool) {
    let (service, events) = service(&pool);
    let mut attempts = tokio::task::JoinSet::new();
    for _ in 0..10 {
        let service = service.clone();
        attempts.spawn(async move { service.request_access(user("outsider"), TEAM).await });
    }
    let ids: std::collections::HashSet<_> = attempts
        .join_all()
        .await
        .into_iter()
        .map(|r| r.unwrap().id)
        .collect();
    assert_eq!(ids.len(), 1);
    assert_eq!(events.take().len(), 1);
}

async fn stored_requests(pool: &PgPool) -> i64 {
    sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM comms_channel_access_request")
        .fetch_one(pool)
        .await
        .unwrap()
}

/// The answer a caller sees over HTTP: the status and the message.
fn answer(result: Result<ChannelAccessRequest, ChannelAccessRequestErr>) -> String {
    match result {
        Ok(request) => format!("stored {}", request.id),
        Err(error) => format!("{error:?}: {error}"),
    }
}

/// A request never crosses teams: someone on another team who asks to join
/// a team's channel stores nothing, notifies nobody, and gets the same answer
/// as for a channel id that does not exist.
#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../../fixtures", scripts("channel_access_requests"))
)]
async fn a_request_from_another_team_is_answered_as_a_missing_channel(pool: PgPool) {
    let (service, events) = service(&pool);

    let missing = answer(
        service
            .request_access(user("stranger"), Uuid::from_u128(0x99))
            .await,
    );
    let other_team = answer(service.request_access(user("stranger"), TEAM).await);

    assert_eq!(
        missing,
        answer(Err(ChannelAccessRequestErr::ChannelNotFound))
    );
    assert_eq!(other_team, missing);
    assert_eq!(stored_requests(&pool).await, 0);
    assert!(events.take().is_empty());
    assert!(!is_participant(&pool, TEAM, "stranger").await);

    // A teammate's request for the same channel still works.
    let request = service
        .request_access(user("outsider"), TEAM)
        .await
        .unwrap();
    assert_eq!(request.status, ChannelAccessRequestStatus::Pending);
    assert_eq!(stored_requests(&pool).await, 1);
    assert_eq!(events.take().len(), 1);
}

/// A private channel names no team, so its team is its owner's. A teammate
/// of the owner may ask to join: the request is stored and the participants
/// are told, as upstream does. Someone on another team gets the answer for a
/// channel that does not exist, and nothing is stored or announced.
#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../../fixtures", scripts("channel_access_requests"))
)]
async fn a_private_channel_takes_requests_from_its_owners_team_only(pool: PgPool) {
    let (service, events) = service(&pool);
    let missing = answer(Err(ChannelAccessRequestErr::ChannelNotFound));

    assert_eq!(
        answer(service.request_access(user("stranger"), PRIVATE).await),
        missing
    );
    assert_eq!(stored_requests(&pool).await, 0);
    assert!(events.take().is_empty());

    let request = service
        .request_access(user("outsider"), PRIVATE)
        .await
        .unwrap();
    assert_eq!(request.status, ChannelAccessRequestStatus::Pending);
    assert_eq!(stored_requests(&pool).await, 1);
    let announced = events.take();
    let [
        ChannelEvent::AccessRequested {
            participant_user_ids,
            ..
        },
    ] = announced.as_slice()
    else {
        panic!("expected one announcement, got {announced:?}");
    };
    assert_eq!(participant_user_ids.len(), 2);
}

/// A private channel whose owner is on no team belongs to no team: every
/// request is answered as a missing channel.
#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../../fixtures", scripts("channel_access_requests"))
)]
async fn a_private_channel_whose_owner_has_no_team_takes_no_requests(pool: PgPool) {
    let (service, events) = service(&pool);
    let missing = answer(Err(ChannelAccessRequestErr::ChannelNotFound));

    for requester in ["stranger", "outsider"] {
        assert_eq!(
            answer(
                service
                    .request_access(user(requester), OWNER_WITHOUT_TEAM)
                    .await
            ),
            missing,
            "{requester}"
        );
    }

    assert_eq!(stored_requests(&pool).await, 0);
    assert!(events.take().is_empty());
}

/// Looking at your own request follows the same rule as asking: someone on
/// another team gets the answer for a channel that does not exist, for a team
/// channel and for a private one, and a teammate still sees their state.
#[sqlx::test(
    migrator = "MACRO_DB_MIGRATIONS",
    fixtures(path = "../../../../fixtures", scripts("channel_access_requests"))
)]
async fn my_request_from_another_team_is_answered_as_a_missing_channel(pool: PgPool) {
    let (service, _) = service(&pool);
    let missing = service
        .my_access_request(user("stranger"), Uuid::from_u128(0x99))
        .await
        .unwrap_err();
    assert!(matches!(missing, ChannelAccessRequestErr::ChannelNotFound));

    for channel_id in [TEAM, PRIVATE, OWNER_WITHOUT_TEAM] {
        let other_team = service
            .my_access_request(user("stranger"), channel_id)
            .await
            .unwrap_err();
        assert_eq!(
            format!("{other_team:?}: {other_team}"),
            format!("{missing:?}: {missing}")
        );
    }

    for channel_id in [TEAM, PRIVATE] {
        let state = service
            .my_access_request(user("outsider"), channel_id)
            .await
            .unwrap();
        assert!(state.can_request);
        assert_eq!(state.request, None);
    }
}
