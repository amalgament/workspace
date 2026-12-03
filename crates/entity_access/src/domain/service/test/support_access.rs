//! The support full access rule as the service applies it: on top of the
//! ordinary check, at the stored level, only for the kinds it reaches, never
//! without a record.

use super::*;
use crate::domain::models::{SupportAccessAction, SupportAccessUse};
use std::sync::Mutex as StdMutex;
use std::sync::atomic::AtomicBool;

/// One audit line: kind, entity (none for a whole kind), action, allowed.
type Recorded = (EntityType, Option<Uuid>, SupportAccessAction, bool);

/// What the repository answers about the rule. Empty by default: the rule
/// gives nothing unless a test says the caller is covered.
pub(super) struct SupportRule {
    covered: StdMutex<Vec<Uuid>>,
    level: StdMutex<AccessLevel>,
    check_fails: AtomicBool,
    record_fails: AtomicBool,
    asked: StdMutex<Vec<EntityType>>,
    recorded: StdMutex<Vec<Recorded>>,
    details: StdMutex<Vec<Option<String>>>,
}

impl Default for SupportRule {
    fn default() -> Self {
        Self {
            covered: StdMutex::default(),
            level: StdMutex::new(AccessLevel::Owner),
            check_fails: AtomicBool::default(),
            record_fails: AtomicBool::default(),
            asked: StdMutex::default(),
            recorded: StdMutex::default(),
            details: StdMutex::default(),
        }
    }
}

impl SupportRule {
    pub(super) fn covered(
        &self,
        entity_type: EntityType,
        entity_ids: &[Uuid],
    ) -> Result<Vec<Uuid>, AccessError> {
        self.asked.lock().unwrap().push(entity_type);
        if self.check_fails.load(Ordering::SeqCst) {
            return Err(AccessError::internal("support rule unavailable"));
        }
        let covered = self.covered.lock().unwrap();
        Ok(entity_ids
            .iter()
            .copied()
            .filter(|id| covered.contains(id))
            .collect())
    }

    pub(super) fn entities(&self, entity_type: EntityType) -> Result<Vec<Uuid>, AccessError> {
        self.asked.lock().unwrap().push(entity_type);
        if self.check_fails.load(Ordering::SeqCst) {
            return Err(AccessError::internal("support rule unavailable"));
        }
        Ok(self.covered.lock().unwrap().clone())
    }

    pub(super) fn level(&self) -> AccessLevel {
        *self.level.lock().unwrap()
    }

    pub(super) fn record(
        &self,
        entity_type: EntityType,
        entity_id: Option<Uuid>,
        record: SupportAccessRecord<'_>,
    ) -> Result<(), AccessError> {
        if self.record_fails.load(Ordering::SeqCst) {
            return Err(AccessError::internal("audit unavailable"));
        }
        self.recorded
            .lock()
            .unwrap()
            .push((entity_type, entity_id, record.action, record.allowed));
        self.details
            .lock()
            .unwrap()
            .push(record.detail.map(str::to_owned));
        Ok(())
    }
}

const ENTITY: Uuid = uuid::uuid!("0198a805-3e22-75b2-97eb-d9c6b91acc01");
const OTHER_ENTITY: Uuid = uuid::uuid!("0198a805-3e22-75b2-97eb-d9c6b91acc02");
const LEVELS: [AccessLevel; 2] = [AccessLevel::Owner, AccessLevel::Edit];

fn repo_covering(ids: &[Uuid], level: AccessLevel) -> MockRepo {
    let repo = MockRepo::new();
    *repo.support.covered.lock().unwrap() = ids.to_vec();
    *repo.support.level.lock().unwrap() = level;
    repo
}

#[tokio::test]
async fn a_covered_private_document_gets_the_stored_level_and_a_read_record() {
    for rule_level in LEVELS {
        let repo = repo_covering(&[ENTITY], rule_level);
        let rule = repo.support.clone();
        let service = EntityAccessServiceImpl::new(repo);

        let level = service
            .get_access_level(
                Some(&test_user_id()),
                &ENTITY.to_string(),
                EntityType::Document,
            )
            .await
            .unwrap();

        assert_eq!(level, Some(rule_level));
        assert_eq!(
            *rule.recorded.lock().unwrap(),
            vec![(
                EntityType::Document,
                Some(ENTITY),
                SupportAccessAction::Read,
                true
            )]
        );
    }
}

#[tokio::test]
async fn an_edit_receipt_on_a_covered_document_is_recorded_as_an_edit() {
    for rule_level in LEVELS {
        let repo = repo_covering(&[ENTITY], rule_level);
        let rule = repo.support.clone();
        let service = EntityAccessServiceImpl::new(repo);

        let receipt = service
            .generate_entity_access_receipt::<EditAccessLevel>(
                &test_user_id(),
                None,
                &ENTITY.to_string(),
                EntityType::Document,
            )
            .await
            .unwrap();

        assert_eq!(
            *receipt.entity_permission(),
            EntityPermission::AccessLevel {
                access_level: rule_level
            }
        );
        assert_eq!(
            *rule.recorded.lock().unwrap(),
            vec![(
                EntityType::Document,
                Some(ENTITY),
                SupportAccessAction::Edit,
                true
            )]
        );
    }
}

const OWNER_GATED_KINDS: [EntityType; 8] = [
    EntityType::Document,
    EntityType::Project,
    EntityType::Database,
    EntityType::Form,
    EntityType::Dashboard,
    EntityType::App,
    EntityType::Worker,
    EntityType::ScheduledAction,
];

/// Deleting, sharing and changing ownership all ask for owner access. Under
/// the owner setting the rule gives it, and says so on the record.
#[tokio::test]
async fn under_the_owner_setting_an_owner_receipt_is_given_and_recorded() {
    for entity_type in OWNER_GATED_KINDS {
        let repo = repo_covering(&[ENTITY], AccessLevel::Owner);
        let rule = repo.support.clone();
        let service = EntityAccessServiceImpl::new(repo);

        let receipt = service
            .generate_entity_access_receipt::<OwnerAccessLevel>(
                &test_user_id(),
                None,
                &ENTITY.to_string(),
                entity_type,
            )
            .await
            .unwrap();

        assert_eq!(
            *receipt.entity_permission(),
            EntityPermission::AccessLevel {
                access_level: AccessLevel::Owner
            },
            "{entity_type:?}"
        );
        assert_eq!(
            *rule.recorded.lock().unwrap(),
            vec![(
                entity_type,
                Some(ENTITY),
                SupportAccessAction::OwnerChange,
                true
            )]
        );
    }
}

/// Under the edit setting the same requests are refused, for every kind the
/// rule reaches, and the refusal is recorded.
#[tokio::test]
async fn under_the_edit_setting_an_owner_receipt_is_refused_and_recorded() {
    for entity_type in OWNER_GATED_KINDS {
        let repo = repo_covering(&[ENTITY], AccessLevel::Edit);
        let rule = repo.support.clone();
        let service = EntityAccessServiceImpl::new(repo);

        let result = service
            .generate_entity_access_receipt::<OwnerAccessLevel>(
                &test_user_id(),
                None,
                &ENTITY.to_string(),
                entity_type,
            )
            .await;

        assert!(
            matches!(result, Err(AccessError::Unauthorized)),
            "{entity_type:?}"
        );
        assert_eq!(
            *rule.recorded.lock().unwrap(),
            vec![(
                entity_type,
                Some(ENTITY),
                SupportAccessAction::OwnerChange,
                false
            )]
        );
        assert!(
            service
                .check_access(
                    Some(&test_user_id()),
                    &ENTITY.to_string(),
                    entity_type,
                    AccessLevel::Owner
                )
                .await
                .is_err(),
            "{entity_type:?}"
        );
    }
}

/// What a route reports after the level lookup: recorded as what it is, with
/// whether the stored level allows it, and only when the caller's own grants
/// would not have.
#[tokio::test]
async fn a_reported_use_is_recorded_as_what_it_is() {
    for (rule_level, owner_only) in [
        (AccessLevel::Owner, SupportAccessUse::Allowed),
        (AccessLevel::Edit, SupportAccessUse::Refused),
    ] {
        let repo = repo_covering(&[ENTITY], rule_level).with_document_access(AccessLevel::View);
        let rule = repo.support.clone();
        let service = EntityAccessServiceImpl::new(repo);
        let user = test_user_id();
        let id = ENTITY.to_string();

        // The seat's own view grant covers a read.
        assert_eq!(
            service
                .support_access_use(
                    &user,
                    &id,
                    EntityType::Document,
                    SupportAccessAction::Read,
                    None
                )
                .await
                .unwrap(),
            SupportAccessUse::NotSupportAccess
        );
        let actions = [
            (SupportAccessAction::Edit, SupportAccessUse::Allowed),
            (SupportAccessAction::Delete, owner_only),
            (SupportAccessAction::PermanentDelete, owner_only),
            (SupportAccessAction::Share, owner_only),
            (SupportAccessAction::OwnerChange, owner_only),
            // Never the seat's to answer, whatever the level.
            (SupportAccessAction::Answer, SupportAccessUse::Refused),
        ];
        for (action, expected) in actions {
            assert_eq!(
                service
                    .support_access_use(
                        &user,
                        &id,
                        EntityType::Document,
                        action,
                        Some("DELETE /documents/x")
                    )
                    .await
                    .unwrap(),
                expected,
                "{action:?}"
            );
        }
        assert_eq!(
            *rule.recorded.lock().unwrap(),
            actions
                .map(|(action, used)| (
                    EntityType::Document,
                    Some(ENTITY),
                    action,
                    used == SupportAccessUse::Allowed
                ))
                .to_vec()
        );
        assert!(
            rule.details
                .lock()
                .unwrap()
                .iter()
                .all(|detail| detail.as_deref() == Some("DELETE /documents/x"))
        );

        // Not covered, or not a kind the rule reaches: nothing rests on the
        // rule and nothing more is recorded.
        for (entity_id, entity_type) in [
            (OTHER_ENTITY.to_string(), EntityType::Document),
            (id.clone(), EntityType::EmailThread),
        ] {
            assert_eq!(
                service
                    .support_access_use(
                        &user,
                        &entity_id,
                        entity_type,
                        SupportAccessAction::Edit,
                        None
                    )
                    .await
                    .unwrap(),
                SupportAccessUse::NotSupportAccess
            );
        }
        assert_eq!(rule.recorded.lock().unwrap().len(), actions.len());
    }
}

#[tokio::test]
async fn an_owner_reporting_a_delete_or_an_answer_is_not_a_support_use() {
    let repo =
        repo_covering(&[ENTITY], AccessLevel::Owner).with_document_access(AccessLevel::Owner);
    let rule = repo.support.clone();
    let service = EntityAccessServiceImpl::new(repo);

    for action in [SupportAccessAction::Delete, SupportAccessAction::Answer] {
        let used = service
            .support_access_use(
                &test_user_id(),
                &ENTITY.to_string(),
                EntityType::Document,
                action,
                None,
            )
            .await
            .unwrap();
        assert_eq!(used, SupportAccessUse::NotSupportAccess);
    }
    assert!(rule.recorded.lock().unwrap().is_empty());
}

/// An answer is judged on the caller's own grants alone. A caller with edit
/// of its own may answer; one without may not, even at the instant the rule
/// has stopped covering the session or its record cannot name a seat.
#[tokio::test]
async fn an_answer_needs_the_callers_own_edit_whatever_the_rule_says_right_now() {
    let own_edit = repo_covering(&[], AccessLevel::Owner).with_document_access(AccessLevel::Edit);
    assert_eq!(
        EntityAccessServiceImpl::new(own_edit)
            .support_access_use(
                &test_user_id(),
                &ENTITY.to_string(),
                EntityType::Document,
                SupportAccessAction::Answer,
                None,
            )
            .await
            .unwrap(),
        SupportAccessUse::NotSupportAccess
    );

    // No longer covered: the rule lapsed after the route's own check.
    for own in [None, Some(AccessLevel::View), Some(AccessLevel::Comment)] {
        let mut repo = repo_covering(&[], AccessLevel::Owner);
        if let Some(own) = own {
            repo = repo.with_document_access(own);
        }
        let rule = repo.support.clone();
        let service = EntityAccessServiceImpl::new(repo);

        let used = service
            .support_access_use(
                &test_user_id(),
                &ENTITY.to_string(),
                EntityType::Document,
                SupportAccessAction::Answer,
                None,
            )
            .await
            .unwrap();

        assert_eq!(used, SupportAccessUse::Refused, "{own:?}");
        // The rule was never asked whether it covers the session.
        assert!(rule.asked.lock().unwrap().is_empty());
    }
}

#[tokio::test]
async fn an_entity_the_rule_does_not_cover_keeps_its_ordinary_answer() {
    let repo = repo_covering(&[OTHER_ENTITY], AccessLevel::Owner);
    let rule = repo.support.clone();
    let service = EntityAccessServiceImpl::new(repo);

    let result = service
        .generate_entity_access_receipt::<ViewAccessLevel>(
            &test_user_id(),
            None,
            &ENTITY.to_string(),
            EntityType::Document,
        )
        .await;

    assert!(matches!(result, Err(AccessError::Unauthorized)));
    assert!(rule.recorded.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_shared_view_grant_is_raised_to_the_stored_level_when_covered() {
    for rule_level in LEVELS {
        let repo = repo_covering(&[ENTITY], rule_level).with_document_access(AccessLevel::View);
        let service = EntityAccessServiceImpl::new(repo);

        let level = service
            .get_access_level(
                Some(&test_user_id()),
                &ENTITY.to_string(),
                EntityType::Document,
            )
            .await
            .unwrap();

        assert_eq!(level, Some(rule_level));
    }
}

#[tokio::test]
async fn a_caller_whose_own_grant_matches_the_stored_level_is_not_recorded() {
    let repo = repo_covering(&[ENTITY], AccessLevel::Edit).with_document_access(AccessLevel::Edit);
    let rule = repo.support.clone();
    let service = EntityAccessServiceImpl::new(repo);

    let level = service
        .get_access_level(
            Some(&test_user_id()),
            &ENTITY.to_string(),
            EntityType::Document,
        )
        .await
        .unwrap();

    assert_eq!(level, Some(AccessLevel::Edit));
    assert!(rule.recorded.lock().unwrap().is_empty());
}

#[tokio::test]
async fn an_owner_is_never_asked_about_the_rule() {
    let repo =
        repo_covering(&[ENTITY], AccessLevel::Owner).with_document_access(AccessLevel::Owner);
    let rule = repo.support.clone();
    let service = EntityAccessServiceImpl::new(repo);

    let level = service
        .get_access_level(
            Some(&test_user_id()),
            &ENTITY.to_string(),
            EntityType::Document,
        )
        .await
        .unwrap();

    assert_eq!(level, Some(AccessLevel::Owner));
    assert!(rule.asked.lock().unwrap().is_empty());
    assert!(rule.recorded.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_signed_out_caller_is_never_asked_about_the_rule() {
    let repo = repo_covering(&[ENTITY], AccessLevel::Owner);
    let rule = repo.support.clone();
    let service = EntityAccessServiceImpl::new(repo);

    let level = service
        .get_access_level(None, &ENTITY.to_string(), EntityType::Document)
        .await
        .unwrap();

    assert_eq!(level, None);
    assert!(rule.asked.lock().unwrap().is_empty());
}

/// The mailbox, an AI chat, and every other conversation or personal kind,
/// is left exactly as it was even when the repository would call the id
/// covered.
#[tokio::test]
async fn mail_and_conversations_are_never_widened() {
    for entity_type in [
        EntityType::Chat,
        EntityType::AgentSession,
        EntityType::EmailThread,
        EntityType::CalendarEvent,
        EntityType::Call,
        EntityType::Channel,
        EntityType::ExternalChat,
        EntityType::Reminder,
    ] {
        let repo = repo_covering(&[ENTITY], AccessLevel::Owner);
        let rule = repo.support.clone();
        let service = EntityAccessServiceImpl::new(repo);

        let level = service
            .get_access_level(Some(&test_user_id()), &ENTITY.to_string(), entity_type)
            .await
            .unwrap();

        assert_eq!(level, None, "{entity_type:?} must stay closed");
        assert!(rule.asked.lock().unwrap().is_empty());
        assert!(rule.recorded.lock().unwrap().is_empty());
    }
}

#[tokio::test]
async fn mail_thread_receipts_are_never_widened() {
    let repo = repo_covering(&[ENTITY], AccessLevel::Owner);
    let rule = repo.support.clone();
    let service = EntityAccessServiceImpl::new(repo);

    let receipts = service
        .generate_email_thread_view_access_receipts(&test_user_id(), None, &[ENTITY.to_string()])
        .await;

    assert!(matches!(
        receipts[&ENTITY.to_string()],
        Err(AccessError::Unauthorized)
    ));
    assert!(rule.asked.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_rule_that_cannot_answer_grants_nothing() {
    let repo = repo_covering(&[ENTITY], AccessLevel::Owner);
    repo.support.check_fails.store(true, Ordering::SeqCst);
    let rule = repo.support.clone();
    let service = EntityAccessServiceImpl::new(repo);

    let result = service
        .get_access_level(
            Some(&test_user_id()),
            &ENTITY.to_string(),
            EntityType::Document,
        )
        .await;

    assert!(matches!(result, Err(AccessError::Internal(_))));
    assert!(rule.recorded.lock().unwrap().is_empty());
}

#[tokio::test]
async fn access_that_cannot_be_recorded_is_not_granted() {
    let repo = repo_covering(&[ENTITY], AccessLevel::Owner);
    repo.support.record_fails.store(true, Ordering::SeqCst);
    let service = EntityAccessServiceImpl::new(repo);

    let result = service
        .generate_entity_access_receipt::<ViewAccessLevel>(
            &test_user_id(),
            None,
            &ENTITY.to_string(),
            EntityType::Document,
        )
        .await;

    assert!(matches!(result, Err(AccessError::Internal(_))));
}

#[tokio::test]
async fn lists_gain_covered_entities_at_the_stored_level_and_the_listing_is_recorded() {
    for rule_level in LEVELS {
        let repo = repo_covering(&[ENTITY, OTHER_ENTITY], rule_level)
            .with_database_access_list(vec![(OTHER_ENTITY, AccessLevel::View)]);
        let rule = repo.support.clone();
        let service = EntityAccessServiceImpl::new(repo);

        let databases = service.accessible_databases(&test_user_id()).await.unwrap();

        assert_eq!(
            databases,
            vec![(ENTITY, rule_level), (OTHER_ENTITY, rule_level)]
        );
        assert_eq!(
            *rule.recorded.lock().unwrap(),
            vec![(EntityType::Database, None, SupportAccessAction::List, true)]
        );
    }
}

#[tokio::test]
async fn routine_ids_gain_covered_routines_once() {
    let repo = repo_covering(&[ENTITY, OTHER_ENTITY], AccessLevel::Owner);
    *repo.accessible_scheduled_action_ids.lock().await = vec![ENTITY];
    let service = EntityAccessServiceImpl::new(repo);

    let ids = service
        .accessible_scheduled_action_ids(&test_user_id())
        .await
        .unwrap();

    assert_eq!(ids, vec![ENTITY, OTHER_ENTITY]);
}

#[tokio::test]
async fn covered_rows_in_a_table_view_get_the_stored_level_without_a_row_per_row_record() {
    for rule_level in LEVELS {
        let repo = repo_covering(&[ENTITY], rule_level);
        let rule = repo.support.clone();
        let service = EntityAccessServiceImpl::new(repo);

        let receipts = service
            .generate_database_row_view_access_receipts(
                &test_user_id(),
                &[ENTITY.to_string(), OTHER_ENTITY.to_string()],
            )
            .await;

        assert_eq!(
            *receipts[&ENTITY.to_string()]
                .as_ref()
                .unwrap()
                .entity_permission(),
            EntityPermission::AccessLevel {
                access_level: rule_level
            }
        );
        assert!(matches!(
            receipts[&OTHER_ENTITY.to_string()],
            Err(AccessError::Unauthorized)
        ));
        assert!(rule.recorded.lock().unwrap().is_empty());
    }
}
