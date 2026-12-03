//! Shared policy for user quota admission and prospective usage counting.

use macro_user_id::user_id::MacroUserIdStr;

use super::ports::{AiFeature, SYSTEM_USER_ID};

#[cfg(test)]
mod test;

/// Whether new user AI work is subject to quota admission and usage counting.
/// This policy does not enable financial settlement or payment collection.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum AiUsageEnforcement {
    /// Skip quota admission and do not count new usage toward allowances.
    #[default]
    Disabled,
    /// Check quota and count billable, user-owned work.
    Enabled,
    /// Check quota and count every user-owned feature, including the ones
    /// [`NON_BILLABLE_AI_FEATURES`] lists, so no AI runs on the operator's
    /// keys unpaid. For deployments where every organization pays for its
    /// own AI (`ENABLE_AI_USAGE_ENFORCEMENT=every_feature`).
    EveryFeature,
}

impl AiUsageEnforcement {
    /// Whether quota enforcement is enabled.
    pub const fn is_enabled(self) -> bool {
        matches!(self, Self::Enabled | Self::EveryFeature)
    }

    /// Whether this policy counts `feature`'s usage, independent of identity.
    pub const fn counts_feature(self, feature: AiFeature) -> bool {
        match self {
            Self::Disabled => false,
            Self::Enabled => is_billable_feature(feature),
            Self::EveryFeature => true,
        }
    }

    /// Whether this work requires quota admission and counts toward user usage.
    /// Callers must supply the trusted originating user and server-selected feature;
    /// the system identity is only for work with no originating end-user.
    pub fn should_count(self, user: &MacroUserIdStr<'_>, feature: AiFeature) -> bool {
        self.counts_feature(feature) && user != &*SYSTEM_USER_ID
    }
}

/// Features whose provider costs are recorded but, under
/// [`AiUsageEnforcement::Enabled`], never consume allowances, prepaid credits,
/// or overage; [`AiUsageEnforcement::EveryFeature`] counts them too, except
/// platform overhead ([`PLATFORM_OVERHEAD_AI_FEATURES`]), which is recorded
/// but never counted under any policy. Dictation is the Whispr transcription feature;
/// chat rename is the automatic title given to a new chat or agent session; agent
/// mode choice is the Auto composer routing a prompt to Chat or Code; agent
/// activity summary is the live status line over a running session's tool calls; email
/// focus classifies incoming mail in the background; a non-billable agent
/// session is background work its opener chose not to bill.
pub const NON_BILLABLE_AI_FEATURES: [AiFeature; 13] = [
    AiFeature::Memory,
    AiFeature::AiProjection,
    AiFeature::CallSummary,
    AiFeature::Dictation,
    AiFeature::ChatRename,
    AiFeature::AgentModeChoice,
    AiFeature::AgentActivitySummary,
    AiFeature::EmailFocus,
    AiFeature::NonBillableAgentSession,
    AiFeature::AgentDocumentationSelection,
    AiFeature::SkillSelection,
    AiFeature::AutoModelChoice,
    AiFeature::MemoryPrivacyReview,
];

/// Features the platform pays for itself: the short internal model calls that
/// name an agent session (the first name, and the retitle with its yes/no
/// check), word its live activity line, and route an Auto-mode prompt to Chat
/// or Code (one yes/no classification), and the per-turn Jev routing that
/// picks an agent turn's SDK documentation, skills and Auto model, and the
/// privacy review of each piece of memory before it is saved. Owner decision (2026-11-19):
/// these are platform overhead, never charged to customer credits. Every one
/// is bounded small: names and activity lines cap their output tokens, and a
/// classification answers probabilities only, over a truncated prompt.
///
/// Their usage is still recorded, priced and attributed to the session's
/// owner for cost tracking, but the row is never counted, under any
/// enforcement, `every_feature` included, so no batch or settlement charges
/// it. Their provider calls run in a platform-overhead scope instead of a
/// funded one ([`is_platform_overhead`]). Admission is unchanged.
pub const PLATFORM_OVERHEAD_AI_FEATURES: [AiFeature; 7] = [
    AiFeature::ChatRename,
    AiFeature::AgentActivitySummary,
    AiFeature::AgentModeChoice,
    AiFeature::AgentDocumentationSelection,
    AiFeature::SkillSelection,
    AiFeature::AutoModelChoice,
    AiFeature::MemoryPrivacyReview,
];

/// Whether `feature` is platform overhead ([`PLATFORM_OVERHEAD_AI_FEATURES`]).
pub const fn is_platform_overhead(feature: AiFeature) -> bool {
    matches!(
        feature,
        AiFeature::ChatRename
            | AiFeature::AgentActivitySummary
            | AiFeature::AgentModeChoice
            | AiFeature::AgentDocumentationSelection
            | AiFeature::SkillSelection
            | AiFeature::AutoModelChoice
            | AiFeature::MemoryPrivacyReview
    )
}

/// Whether a feature's usage is billable, independent of enforcement or identity.
/// Every new feature must explicitly choose its classification here.
pub const fn is_billable_feature(feature: AiFeature) -> bool {
    match feature {
        AiFeature::Memory
        | AiFeature::AiProjection
        | AiFeature::CallSummary
        | AiFeature::Dictation
        | AiFeature::ChatRename
        | AiFeature::AgentModeChoice
        | AiFeature::AgentActivitySummary
        | AiFeature::EmailFocus
        | AiFeature::NonBillableAgentSession
        | AiFeature::AgentDocumentationSelection
        | AiFeature::SkillSelection
        | AiFeature::AutoModelChoice
        | AiFeature::MemoryPrivacyReview => false,
        AiFeature::Chat
        | AiFeature::Automation
        | AiFeature::DynamicCompletionsApi
        | AiFeature::ChannelBot
        | AiFeature::AiEditing
        | AiFeature::Import
        | AiFeature::AgentSession
        | AiFeature::AgentRepositoryChoice
        | AiFeature::ImageGeneration
        | AiFeature::TaskDedup
        | AiFeature::WebSearch => true,
    }
}
