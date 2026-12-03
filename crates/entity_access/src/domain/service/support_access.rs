//! Support full access: the one place the rule is applied to an access check.
//!
//! A support seat the platform confirms as listed staff gets access to
//! everything its own team owns, unless the team turned that off. How much
//! is one stored setting, owner or edit (`support_full_access_level`): under
//! edit, deleting, sharing and changing ownership stay with the owner.
//! The repository decides who, what and how much; this module decides where
//! it applies: after the ordinary check, only when that check gave less than
//! the rule would, only for the kinds listed in
//! [`support_full_access_reaches`], and never without an audit record.

use std::collections::{BTreeMap, HashMap};

use macro_user_id::{lowercased::Lowercase, user_id::MacroUserId};
use uuid::Uuid;

use super::EntityAccessServiceImpl;
use crate::domain::{
    models::{
        AccessError, AccessLevel, EntityPermission, EntityType, RequiredPermission,
        SupportAccessAction, SupportAccessRecord, SupportAccessUse,
    },
    ports::AccessRepository,
};

/// Whether the rule reaches a kind of entity at all.
///
/// Mail threads, calendar events, calls, channels, outside chats,
/// reminders, chats and agent sessions stay as they are: the rule never opens
/// a connected mailbox, a conversation, or an AI chat. CRM records already
/// belong to the team.
pub(super) fn support_full_access_reaches(entity_type: EntityType) -> bool {
    match entity_type {
        EntityType::Document
        | EntityType::Project
        | EntityType::Initiative
        | EntityType::CrmPipeline
        | EntityType::Dashboard
        | EntityType::App
        | EntityType::Worker
        | EntityType::CodeProject
        | EntityType::Database
        | EntityType::DatabaseRow
        | EntityType::Form
        | EntityType::ScheduledAction => true,
        // An AI chat is its person's private conversation, like a direct message.
        EntityType::Chat
        | EntityType::AgentSession
        | EntityType::EmailThread
        | EntityType::CalendarEvent
        | EntityType::Call
        | EntityType::Channel
        | EntityType::ChannelMessage
        | EntityType::ExternalChat
        | EntityType::Reminder
        | EntityType::ForeignEntity
        | EntityType::CrmCompany
        | EntityType::CrmContact
        | EntityType::StaticFile
        | EntityType::Skill
        | EntityType::Team
        // A harness is someone's paired machine or runtime: never opened by the rule.
        | EntityType::Harness
        | EntityType::User => false,
    }
}

/// The audit action a permission requirement stands for: one that view
/// access meets is a read, one that edit access meets is an edit, and
/// anything stricter is an owner-only change.
pub fn support_access_action<T: RequiredPermission>() -> SupportAccessAction {
    let allows = |access_level| T::is_satisfied_by(&EntityPermission::AccessLevel { access_level });
    if allows(AccessLevel::View) {
        SupportAccessAction::Read
    } else if allows(AccessLevel::Edit) {
        SupportAccessAction::Edit
    } else {
        SupportAccessAction::OwnerChange
    }
}

/// The audit action for an explicitly required level.
pub(super) fn support_access_action_for_level(required: AccessLevel) -> SupportAccessAction {
    if required > AccessLevel::Edit {
        SupportAccessAction::OwnerChange
    } else if required > AccessLevel::View {
        SupportAccessAction::Edit
    } else {
        SupportAccessAction::Read
    }
}

/// Whether the rule's level lets an action through.
fn rule_allows(level: AccessLevel, action: SupportAccessAction) -> bool {
    action
        .required_level()
        .is_some_and(|required| level >= required)
}

impl<R> EntityAccessServiceImpl<R>
where
    R: AccessRepository,
{
    /// Raise `ordinary` to the rule's level (owner or edit, a stored setting)
    /// when the support full access rule gives the caller this entity, and
    /// write the audit record for it. Any failure to decide or to record is
    /// an error, never a grant. Under the edit setting an owner-only request
    /// is recorded as refused and gets edit, which its gate then turns down.
    pub(super) async fn with_support_full_access(
        &self,
        ordinary: Option<AccessLevel>,
        entity_id: &str,
        user_id: Option<&MacroUserId<Lowercase<'_>>>,
        entity_type: EntityType,
        action: SupportAccessAction,
    ) -> Result<Option<AccessLevel>, AccessError> {
        if ordinary == Some(AccessLevel::Owner) || !support_full_access_reaches(entity_type) {
            return Ok(ordinary);
        }
        let (Some(user_id), Ok(entity_id)) = (user_id, Uuid::parse_str(entity_id)) else {
            return Ok(ordinary);
        };
        let covered = self
            .repo
            .support_full_access_covered(entity_type, &[entity_id], user_id)
            .await?;
        if !covered.contains(&entity_id) {
            return Ok(ordinary);
        }
        let level = self.repo.support_full_access_level().await?;
        if ordinary >= Some(level) {
            return Ok(ordinary);
        }
        self.repo
            .record_support_access(
                entity_type,
                Some(entity_id),
                user_id,
                SupportAccessRecord {
                    action,
                    allowed: rule_allows(level, action),
                    detail: None,
                },
            )
            .await?;
        Ok(Some(level))
    }

    /// Decide and record what a caller is about to do with an entity. See
    /// [`crate::domain::ports::EntityAccessService::support_access_use`].
    pub(super) async fn record_support_access_use(
        &self,
        user_id: &MacroUserId<Lowercase<'_>>,
        entity_id: &str,
        entity_type: EntityType,
        action: SupportAccessAction,
        detail: Option<&str>,
    ) -> Result<SupportAccessUse, AccessError> {
        // A listing or search is about a whole kind, not one entity.
        if matches!(
            action,
            SupportAccessAction::List | SupportAccessAction::Search
        ) || !support_full_access_reaches(entity_type)
        {
            return Ok(SupportAccessUse::NotSupportAccess);
        }
        let Ok(entity_uuid) = Uuid::parse_str(entity_id) else {
            return Ok(SupportAccessUse::NotSupportAccess);
        };
        let Some(sufficient) = action.required_level() else {
            return self
                .refuse_answer_without_own_edit(
                    user_id,
                    entity_id,
                    entity_uuid,
                    entity_type,
                    detail,
                )
                .await;
        };
        // Asked first: it costs nothing for a caller who is not a seat.
        let covered = self
            .repo
            .support_full_access_covered(entity_type, &[entity_uuid], user_id)
            .await?;
        if !covered.contains(&entity_uuid) {
            return Ok(SupportAccessUse::NotSupportAccess);
        }
        let own = self
            .ordinary_access(entity_id, Some(user_id), entity_type)
            .await?;
        if own >= Some(sufficient) {
            return Ok(SupportAccessUse::NotSupportAccess);
        }
        let level = self.repo.support_full_access_level().await?;
        let allowed = rule_allows(level, action);
        self.repo
            .record_support_access(
                entity_type,
                Some(entity_uuid),
                user_id,
                SupportAccessRecord {
                    action,
                    allowed,
                    detail,
                },
            )
            .await?;
        Ok(if allowed {
            SupportAccessUse::Allowed
        } else {
            SupportAccessUse::Refused
        })
    }

    /// An answer to an agent's request belongs to someone with their own
    /// edit access. It is judged on the caller's own grants alone, never on
    /// whether the rule covers the session at this instant, so a rule that
    /// lapses mid-request cannot make a seat look like an ordinary editor.
    async fn refuse_answer_without_own_edit(
        &self,
        user_id: &MacroUserId<Lowercase<'_>>,
        entity_id: &str,
        entity_uuid: Uuid,
        entity_type: EntityType,
        detail: Option<&str>,
    ) -> Result<SupportAccessUse, AccessError> {
        let own = self
            .ordinary_access(entity_id, Some(user_id), entity_type)
            .await?;
        if own >= Some(AccessLevel::Edit) {
            return Ok(SupportAccessUse::NotSupportAccess);
        }
        let recorded = self
            .repo
            .record_support_access(
                entity_type,
                Some(entity_uuid),
                user_id,
                SupportAccessRecord {
                    action: SupportAccessAction::Answer,
                    allowed: false,
                    detail,
                },
            )
            .await;
        match recorded {
            // Not a seat with access right now: nothing to record, and still
            // nothing of its own to answer with.
            Ok(()) | Err(AccessError::Unauthorized) => Ok(SupportAccessUse::Refused),
            Err(error) => Err(error),
        }
    }

    /// Add what the rule gives the caller to a list of grants, at the rule's
    /// level, keeping the list ordered by id, and record that the seat
    /// listed the kind.
    pub(super) async fn with_support_full_access_list(
        &self,
        grants: Vec<(Uuid, AccessLevel)>,
        user_id: &MacroUserId<Lowercase<'_>>,
        entity_type: EntityType,
    ) -> Result<Vec<(Uuid, AccessLevel)>, AccessError> {
        let covered = self
            .support_full_access_listed(user_id, entity_type)
            .await?;
        if covered.is_empty() {
            return Ok(grants);
        }
        let rule_level = self.repo.support_full_access_level().await?;
        let mut merged: BTreeMap<Uuid, AccessLevel> = grants.into_iter().collect();
        for id in covered {
            let level = merged.entry(id).or_insert(rule_level);
            *level = (*level).max(rule_level);
        }
        Ok(merged.into_iter().collect())
    }

    /// Everything of one kind the rule gives the caller, recorded as a list
    /// read when there is anything to give.
    pub(super) async fn support_full_access_listed(
        &self,
        user_id: &MacroUserId<Lowercase<'_>>,
        entity_type: EntityType,
    ) -> Result<Vec<Uuid>, AccessError> {
        let covered = self
            .repo
            .support_full_access_entities(entity_type, user_id)
            .await?;
        if !covered.is_empty() {
            self.repo
                .record_support_access(
                    entity_type,
                    None,
                    user_id,
                    SupportAccessRecord {
                        action: SupportAccessAction::List,
                        allowed: true,
                        detail: None,
                    },
                )
                .await?;
        }
        Ok(covered)
    }

    /// Raise the rows the rule gives the caller to its level. A table view asks
    /// about every row at once, so rows are not audited one by one here: the
    /// database's own check, which comes first, is.
    pub(super) async fn with_support_full_access_rows(
        &self,
        mut levels: HashMap<Uuid, AccessLevel>,
        row_ids: &[Uuid],
        user_id: &MacroUserId<Lowercase<'_>>,
    ) -> Result<HashMap<Uuid, AccessLevel>, AccessError> {
        let below_owner: Vec<Uuid> = row_ids
            .iter()
            .copied()
            .filter(|id| levels.get(id) != Some(&AccessLevel::Owner))
            .collect();
        if below_owner.is_empty() {
            return Ok(levels);
        }
        let covered = self
            .repo
            .support_full_access_covered(EntityType::DatabaseRow, &below_owner, user_id)
            .await?;
        if covered.is_empty() {
            return Ok(levels);
        }
        let rule_level = self.repo.support_full_access_level().await?;
        for id in covered {
            let level = levels.entry(id).or_insert(rule_level);
            *level = (*level).max(rule_level);
        }
        Ok(levels)
    }
}
