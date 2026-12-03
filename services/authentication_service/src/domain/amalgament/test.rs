use super::*;
use macro_user_id::cowlike::CowLike;

const PLATFORM_USER: &str = "bbbbbbbb-2222-4222-8222-bbbbbbbbbbbb";
const PLATFORM_ORG: &str = "aaaaaaaa-1111-4111-8111-aaaaaaaaaaaa";
const MACRO_TEAM: &str = "cccccccc-3333-4333-8333-cccccccccccc";

struct FakeVerifier(Option<CurrentPlatformMember>);

impl PlatformMemberVerifier for FakeVerifier {
    async fn verify_current(
        &self,
        _assertion: &str,
        _requested_org: Uuid,
    ) -> Result<Option<CurrentPlatformMember>, BridgeError> {
        Ok(self.0.clone())
    }

    async fn current_role(
        &self,
        _platform_user: PlatformUserId,
        _platform_org: PlatformOrgId,
    ) -> Result<Option<PlatformRole>, BridgeError> {
        Ok(self.0.as_ref().map(|member| member.role))
    }
}

struct FakeLinks(Option<LinkedTeamMember>);

struct FakeDocuments {
    can_view: bool,
    name: Option<String>,
}

impl TeamDocumentResources for FakeDocuments {
    async fn can_view(
        &self,
        _actor: &MacroUserIdStr<'static>,
        _document: Uuid,
    ) -> Result<bool, BridgeError> {
        Ok(self.can_view)
    }
    async fn team_document_name(
        &self,
        _team: Uuid,
        _document: Uuid,
    ) -> Result<Option<String>, BridgeError> {
        Ok(self.name.clone())
    }
}

impl TeamMemberLinks for FakeLinks {
    async fn is_support_seat(
        &self,
        _macro_user: &MacroUserIdStr<'static>,
    ) -> Result<bool, BridgeError> {
        Ok(false)
    }

    async fn platform_user_of(
        &self,
        _macro_user: &MacroUserIdStr<'static>,
    ) -> Result<Option<PlatformUserId>, BridgeError> {
        Ok(self.0.as_ref().map(|_| current().user_id))
    }

    async fn pending_usage(
        &self,
        _platform_org: PlatformOrgId,
    ) -> Result<super::credits::PendingUsage, BridgeError> {
        Ok(super::credits::PendingUsage::default())
    }

    async fn linked_member(
        &self,
        _platform_user: PlatformUserId,
        _platform_org: PlatformOrgId,
    ) -> Result<Option<LinkedTeamMember>, BridgeError> {
        Ok(self.0.clone())
    }

    async fn platform_identity_of(
        &self,
        _macro_user: &MacroUserIdStr<'static>,
    ) -> Result<Option<(PlatformUserId, PlatformOrgId)>, BridgeError> {
        Ok(self
            .0
            .as_ref()
            .map(|_| (current().user_id, current().org_id)))
    }
}

fn current() -> CurrentPlatformMember {
    CurrentPlatformMember {
        user_id: PlatformUserId::new(Uuid::parse_str(PLATFORM_USER).unwrap()).unwrap(),
        org_id: PlatformOrgId::new(Uuid::parse_str(PLATFORM_ORG).unwrap()).unwrap(),
        role: PlatformRole::Member,
        email: first_arrival::VerifiedEmail::parse("bridged@bridged.invalid"),
        org_name: Some("Operations".to_string()),
    }
}

/// Records whether provisioning ran and, when it runs, makes the member
/// linked by returning normally (the fake links decide what is read next).
#[derive(Default)]
struct FakeArrivals {
    provisioned: std::sync::atomic::AtomicBool,
    refusal: Option<BridgeError>,
}

impl first_arrival::FirstArrivals for FakeArrivals {
    async fn provision(&self, _member: &CurrentPlatformMember) -> Result<(), BridgeError> {
        self.provisioned
            .store(true, std::sync::atomic::Ordering::SeqCst);
        self.refusal.map_or(Ok(()), Err)
    }
}

fn linked() -> LinkedTeamMember {
    LinkedTeamMember {
        macro_user_id: MacroUserIdStr::parse_from_str("macro|bridged@bridged.invalid")
            .unwrap()
            .into_owned(),
        team_id: Uuid::parse_str(MACRO_TEAM).unwrap(),
        team_name: "Operations".to_string(),
        role: PlatformRole::Member,
    }
}

#[tokio::test]
async fn resolves_only_the_linked_team() {
    let bridge = TeamBridge::new(FakeVerifier(Some(current())), FakeLinks(Some(linked())));
    let result = bridge
        .resolve_team(
            "assertion",
            Uuid::parse_str(PLATFORM_ORG).unwrap(),
            Uuid::parse_str(MACRO_TEAM).unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(result.name, "Operations");
    let actor = bridge
        .resolve_actor(
            "new-assertion",
            Uuid::parse_str(PLATFORM_ORG).unwrap(),
            Uuid::parse_str(MACRO_TEAM).unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        actor.macro_user_id.as_ref(),
        "macro|bridged@bridged.invalid"
    );
}

#[tokio::test]
async fn refuses_a_cross_organization_reference() {
    let bridge = TeamBridge::new(FakeVerifier(Some(current())), FakeLinks(Some(linked())));
    let result = bridge
        .resolve_team(
            "assertion",
            Uuid::parse_str("dddddddd-4444-4444-8444-dddddddddddd").unwrap(),
            Uuid::parse_str(MACRO_TEAM).unwrap(),
        )
        .await;
    assert!(matches!(result, Err(BridgeError::Unauthorized)));
}

#[tokio::test]
async fn refuses_another_team_by_direct_id() {
    let bridge = TeamBridge::new(FakeVerifier(Some(current())), FakeLinks(Some(linked())));
    let result = bridge
        .resolve_team(
            "assertion",
            Uuid::parse_str(PLATFORM_ORG).unwrap(),
            Uuid::parse_str("dddddddd-4444-4444-8444-dddddddddddd").unwrap(),
        )
        .await;
    assert!(matches!(result, Err(BridgeError::NotFound)));
}

#[tokio::test]
async fn refuses_removed_platform_or_macro_membership() {
    let platform_removed = TeamBridge::new(FakeVerifier(None), FakeLinks(Some(linked())));
    assert!(matches!(
        platform_removed
            .resolve_team(
                "assertion",
                Uuid::parse_str(PLATFORM_ORG).unwrap(),
                Uuid::parse_str(MACRO_TEAM).unwrap(),
            )
            .await,
        Err(BridgeError::Unauthorized)
    ));

    let macro_removed = TeamBridge::new(FakeVerifier(Some(current())), FakeLinks(None));
    assert!(matches!(
        macro_removed
            .resolve_team(
                "assertion",
                Uuid::parse_str(PLATFORM_ORG).unwrap(),
                Uuid::parse_str(MACRO_TEAM).unwrap(),
            )
            .await,
        Err(BridgeError::NotFound)
    ));
}

#[tokio::test]
async fn refuses_a_role_that_drifted_between_products() {
    let mut local = linked();
    local.role = PlatformRole::Admin;
    let bridge = TeamBridge::new(FakeVerifier(Some(current())), FakeLinks(Some(local)));
    assert!(matches!(
        bridge
            .resolve_team(
                "assertion",
                Uuid::parse_str(PLATFORM_ORG).unwrap(),
                Uuid::parse_str(MACRO_TEAM).unwrap(),
            )
            .await,
        Err(BridgeError::NotFound)
    ));
}

#[tokio::test]
async fn document_requires_both_macro_access_and_team_owned_metadata() {
    let bridge = TeamBridge::new(FakeVerifier(Some(current())), FakeLinks(Some(linked())));
    let org = Uuid::parse_str(PLATFORM_ORG).unwrap();
    let team = Uuid::parse_str(MACRO_TEAM).unwrap();
    let document = Uuid::parse_str("eeeeeeee-5555-4555-8555-eeeeeeeeeeee").unwrap();
    let denied = FakeDocuments {
        can_view: false,
        name: Some("Secret".to_string()),
    };
    assert!(matches!(
        bridge
            .resolve_document("assertion", org, team, document, &denied)
            .await,
        Err(BridgeError::NotFound)
    ));
    let wrong_owner = FakeDocuments {
        can_view: true,
        name: None,
    };
    assert!(matches!(
        bridge
            .resolve_document("assertion", org, team, document, &wrong_owner)
            .await,
        Err(BridgeError::NotFound)
    ));
    let allowed = FakeDocuments {
        can_view: true,
        name: Some("Operations".to_string()),
    };
    assert_eq!(
        bridge
            .resolve_document("assertion", org, team, document, &allowed)
            .await
            .unwrap()
            .name,
        "Operations"
    );
}

#[tokio::test]
async fn session_actor_is_the_linked_member_without_a_caller_chosen_team() {
    let bridge = TeamBridge::new(FakeVerifier(Some(current())), FakeLinks(Some(linked())));
    let (member, actor) = bridge
        .resolve_session_actor(
            "assertion",
            Uuid::parse_str(PLATFORM_ORG).unwrap(),
            &FakeArrivals::default(),
        )
        .await
        .unwrap();
    assert_eq!(member, current());
    assert_eq!(actor.team_id, Uuid::parse_str(MACRO_TEAM).unwrap());

    let mut admin = current();
    admin.role = PlatformRole::Admin;
    let drifted = TeamBridge::new(FakeVerifier(Some(admin)), FakeLinks(Some(linked())));
    assert_eq!(
        drifted
            .resolve_session_actor(
                "assertion",
                Uuid::parse_str(PLATFORM_ORG).unwrap(),
                &FakeArrivals::default()
            )
            .await
            .unwrap_err(),
        BridgeError::NotFound
    );
    let other_org = TeamBridge::new(FakeVerifier(Some(current())), FakeLinks(Some(linked())));
    assert_eq!(
        other_org
            .resolve_session_actor(
                "assertion",
                Uuid::parse_str(MACRO_TEAM).unwrap(),
                &FakeArrivals::default()
            )
            .await
            .unwrap_err(),
        BridgeError::Unauthorized
    );
}

#[tokio::test]
async fn a_session_continues_only_while_the_platform_membership_does() {
    let actor = linked().macro_user_id;
    // Not linked: outside the bridge, ordinary Macro rules apply.
    let unlinked = TeamBridge::new(FakeVerifier(None), FakeLinks(None));
    assert!(unlinked.session_still_current(&actor).await.unwrap());
    // Linked and current.
    let live = TeamBridge::new(FakeVerifier(Some(current())), FakeLinks(Some(linked())));
    assert!(live.session_still_current(&actor).await.unwrap());
    // Linked, removed or disabled on the platform.
    let removed = TeamBridge::new(FakeVerifier(None), FakeLinks(Some(linked())));
    assert!(!removed.session_still_current(&actor).await.unwrap());
    // Linked, role changed on the platform but not in Macro.
    let mut admin = current();
    admin.role = PlatformRole::Admin;
    let drifted = TeamBridge::new(FakeVerifier(Some(admin)), FakeLinks(Some(linked())));
    assert!(!drifted.session_still_current(&actor).await.unwrap());
}

/// Links that appear only after provisioning ran, like the real store.
struct LinksAfterProvisioning<'a> {
    arrivals: &'a FakeArrivals,
}

impl TeamMemberLinks for LinksAfterProvisioning<'_> {
    async fn is_support_seat(
        &self,
        _macro_user: &MacroUserIdStr<'static>,
    ) -> Result<bool, BridgeError> {
        Ok(false)
    }

    async fn platform_user_of(
        &self,
        _macro_user: &MacroUserIdStr<'static>,
    ) -> Result<Option<PlatformUserId>, BridgeError> {
        Ok(None)
    }

    async fn pending_usage(
        &self,
        _platform_org: PlatformOrgId,
    ) -> Result<super::credits::PendingUsage, BridgeError> {
        Ok(super::credits::PendingUsage::default())
    }

    async fn linked_member(
        &self,
        _platform_user: PlatformUserId,
        _platform_org: PlatformOrgId,
    ) -> Result<Option<LinkedTeamMember>, BridgeError> {
        Ok(self
            .arrivals
            .provisioned
            .load(std::sync::atomic::Ordering::SeqCst)
            .then(linked))
    }

    async fn platform_identity_of(
        &self,
        _macro_user: &MacroUserIdStr<'static>,
    ) -> Result<Option<(PlatformUserId, PlatformOrgId)>, BridgeError> {
        Ok(None)
    }
}

#[tokio::test]
async fn an_unlinked_member_is_provisioned_and_a_linked_one_is_not() {
    let org = Uuid::parse_str(PLATFORM_ORG).unwrap();

    let arrivals = FakeArrivals::default();
    let bridge = TeamBridge::new(
        FakeVerifier(Some(current())),
        LinksAfterProvisioning {
            arrivals: &arrivals,
        },
    );
    let (_, actor) = bridge
        .resolve_session_actor("assertion", org, &arrivals)
        .await
        .unwrap();
    assert_eq!(actor.team_id, Uuid::parse_str(MACRO_TEAM).unwrap());
    assert!(
        arrivals
            .provisioned
            .load(std::sync::atomic::Ordering::SeqCst)
    );

    let untouched = FakeArrivals::default();
    let linked_bridge = TeamBridge::new(FakeVerifier(Some(current())), FakeLinks(Some(linked())));
    linked_bridge
        .resolve_session_actor("assertion", org, &untouched)
        .await
        .unwrap();
    assert!(
        !untouched
            .provisioned
            .load(std::sync::atomic::Ordering::SeqCst)
    );

    // A refusal from provisioning reaches the caller unchanged.
    let refusing = FakeArrivals {
        refusal: Some(BridgeError::AccountExistsUnlinked),
        ..FakeArrivals::default()
    };
    let unlinked = TeamBridge::new(FakeVerifier(Some(current())), FakeLinks(None));
    assert_eq!(
        unlinked
            .resolve_session_actor("assertion", org, &refusing)
            .await
            .unwrap_err(),
        BridgeError::AccountExistsUnlinked
    );
    // Provisioning that leaves no link (linked, but off the team) is refused.
    assert_eq!(
        unlinked
            .resolve_session_actor("assertion", org, &FakeArrivals::default())
            .await
            .unwrap_err(),
        BridgeError::NotFound
    );
}

/// Settles everything it is given; the bridge's own checks decide what
/// reaches it.
impl credits::PrepaidPlatformCredits for FakeVerifier {
    async fn reserve_attempt(
        &self,
        _platform_user: PlatformUserId,
        _platform_org: PlatformOrgId,
        _message_id: Uuid,
        _attempt_id: Uuid,
        _max_provider_cost_micros: u64,
        _max_tokens: u64,
        _pricing: credits::HoldPricing,
        _allow_shortfall: bool,
    ) -> Result<credits::AttemptHold, credits::ReserveAttemptError> {
        Err(credits::ReserveAttemptError::Denied)
    }

    async fn arm_attempt(
        &self,
        _platform_user: PlatformUserId,
        _platform_org: PlatformOrgId,
        _message_id: Uuid,
        _attempt_id: Uuid,
        _reservation_id: Uuid,
    ) -> Result<bool, credits::ReserveAttemptError> {
        Err(credits::ReserveAttemptError::Denied)
    }

    async fn settle_message(
        &self,
        message: &credits::PrepaidMessage,
    ) -> Result<credits::MessageSettlement, credits::SettleMessageError> {
        Ok(credits::MessageSettlement {
            charged_minor: u64::try_from(message.reservation_ids.len()).unwrap(),
            replayed: false,
            exceeded_minor: 0,
            uncharged_minor: 0,
        })
    }

    async fn release_attempt(
        &self,
        _organization_id: PlatformOrgId,
        _message_id: Uuid,
        _attempt_id: Uuid,
        _reservation_id: Uuid,
    ) -> Result<bool, credits::ReleaseAttemptError> {
        Err(credits::ReleaseAttemptError::Unavailable)
    }

    async fn trim_attempt(
        &self,
        _organization_id: PlatformOrgId,
        _message_id: Uuid,
        _attempt_id: Uuid,
        _reservation_id: Uuid,
        _line: &credits::ChargeLine,
    ) -> Result<credits::TrimmedHold, credits::TrimAttemptError> {
        Ok(credits::TrimmedHold {
            amount_minor: 3,
            trimmed: true,
            raised: false,
        })
    }
}

fn message_with(holds: usize) -> credits::PrepaidMessage {
    credits::PrepaidMessage {
        organization_id: PlatformOrgId::new(Uuid::parse_str(PLATFORM_ORG).unwrap()).unwrap(),
        message_id: Uuid::now_v7(),
        reservation_ids: (0..holds).map(|_| Uuid::now_v7()).collect(),
        line: credits::ChargeLine {
            tier: credits::ChargeTier::Premium,
            input_tokens: 1,
            cached_input_tokens: 0,
            output_tokens: 1,
            cost_micros: 1,
        },
    }
}

/// A message settles with as many holds as the workspace may open for it,
/// and no more: the limit is the one the workspace shares.
#[tokio::test]
async fn a_message_settles_up_to_the_shared_attempt_limit() {
    let bridge = TeamBridge::new(FakeVerifier(Some(current())), FakeLinks(Some(linked())));
    let limit = ai_billing::domain::financial::MAX_MESSAGE_ATTEMPTS;
    assert_eq!(limit, 512);
    let settled = bridge
        .settle_ai_message(&message_with(limit))
        .await
        .unwrap();
    assert_eq!(settled.charged_minor, 512);
    assert_eq!(
        bridge.settle_ai_message(&message_with(limit + 1)).await,
        Err(credits::SettleMessageError::Conflict)
    );
}

/// A trim forwards an exact hold and refuses a nil id or negative usage
/// before asking the platform.
#[tokio::test]
async fn a_trim_needs_exact_ids_and_nonnegative_usage() {
    let bridge = TeamBridge::new(FakeVerifier(Some(current())), FakeLinks(Some(linked())));
    let org = PlatformOrgId::new(Uuid::parse_str(PLATFORM_ORG).unwrap()).unwrap();
    let line = message_with(1).line;
    let id = Uuid::now_v7;
    assert_eq!(
        bridge.trim_ai_attempt(org, id(), id(), id(), &line).await,
        Ok(credits::TrimmedHold {
            amount_minor: 3,
            trimmed: true,
            raised: false
        })
    );
    for (message, attempt, reservation) in [
        (Uuid::nil(), id(), id()),
        (id(), Uuid::nil(), id()),
        (id(), id(), Uuid::nil()),
    ] {
        assert_eq!(
            bridge
                .trim_ai_attempt(org, message, attempt, reservation, &line)
                .await,
            Err(credits::TrimAttemptError::Conflict)
        );
    }
    let negative = credits::ChargeLine {
        cost_micros: -1,
        ..line
    };
    assert_eq!(
        bridge
            .trim_ai_attempt(org, id(), id(), id(), &negative)
            .await,
        Err(credits::TrimAttemptError::Conflict)
    );
}

/// A membership converted to support keeps its Macro user and link; only the
/// platform's current role says so, and routines never run as it.
#[tokio::test]
async fn the_support_role_check_reads_the_platform_role() {
    let user = MacroUserIdStr::parse_from_str("macro|bridged@bridged.invalid")
        .unwrap()
        .into_owned();
    let check = |role: Option<PlatformRole>, linked: bool| {
        let user = user.clone();
        async move {
            let member = role.map(|role| CurrentPlatformMember { role, ..current() });
            TeamBridge::new(
                FakeVerifier(member),
                FakeLinks(linked.then(linked_member_of)),
            )
            .support_role_check(&user)
            .await
            .unwrap()
        }
    };
    assert!(check(Some(PlatformRole::Support), true).await);
    assert!(!check(Some(PlatformRole::Member), true).await);
    assert!(!check(Some(PlatformRole::Owner), true).await);
    // No longer a member, or never linked: not support.
    assert!(!check(None, true).await);
    assert!(!check(Some(PlatformRole::Support), false).await);
}

fn linked_member_of() -> LinkedTeamMember {
    linked()
}

/// Links for the workspace identity: a seat flag and a fixed identity answer.
struct IdentityLinks {
    seat: bool,
    identity: Result<Option<(PlatformUserId, PlatformOrgId)>, BridgeError>,
}

impl TeamMemberLinks for IdentityLinks {
    async fn is_support_seat(
        &self,
        _macro_user: &MacroUserIdStr<'static>,
    ) -> Result<bool, BridgeError> {
        Ok(self.seat)
    }

    async fn platform_user_of(
        &self,
        _macro_user: &MacroUserIdStr<'static>,
    ) -> Result<Option<PlatformUserId>, BridgeError> {
        Ok(None)
    }

    async fn pending_usage(
        &self,
        _platform_org: PlatformOrgId,
    ) -> Result<super::credits::PendingUsage, BridgeError> {
        Ok(super::credits::PendingUsage::default())
    }

    async fn linked_member(
        &self,
        _platform_user: PlatformUserId,
        _platform_org: PlatformOrgId,
    ) -> Result<Option<LinkedTeamMember>, BridgeError> {
        Ok(None)
    }

    async fn platform_identity_of(
        &self,
        _macro_user: &MacroUserIdStr<'static>,
    ) -> Result<Option<(PlatformUserId, PlatformOrgId)>, BridgeError> {
        self.identity
    }
}

#[tokio::test]
async fn workspace_identity_reports_the_linked_org_and_the_seat_flag() {
    let user = MacroUserIdStr::parse_from_str("macro|someone@bridged.invalid")
        .unwrap()
        .into_owned();
    let org = Uuid::parse_str(PLATFORM_ORG).unwrap();
    let ident =
        |seat, identity| TeamBridge::new(FakeVerifier(None), IdentityLinks { seat, identity });

    // A member on a linked team: the org, not a seat.
    let member = ident(false, Ok(Some((current().user_id, current().org_id))));
    assert_eq!(
        member.workspace_identity(&user).await.unwrap(),
        WorkspaceIdentity {
            platform_org_id: Some(org),
            support_seat: false
        }
    );
    // A support seat on its organization's team.
    let seat = ident(true, Ok(Some((current().user_id, current().org_id))));
    assert_eq!(
        seat.workspace_identity(&user).await.unwrap(),
        WorkspaceIdentity {
            platform_org_id: Some(org),
            support_seat: true
        }
    );
    // Not governed by the bridge at all.
    let plain = ident(false, Ok(None));
    assert_eq!(
        plain.workspace_identity(&user).await.unwrap(),
        WorkspaceIdentity {
            platform_org_id: None,
            support_seat: false
        }
    );
    // Linked but off every linked team: no current business, still a seat.
    let stranded = ident(true, Err(BridgeError::NotFound));
    assert_eq!(
        stranded.workspace_identity(&user).await.unwrap(),
        WorkspaceIdentity {
            platform_org_id: None,
            support_seat: true
        }
    );
    // The store failing is an error, never a guess.
    let down = ident(false, Err(BridgeError::Unavailable));
    assert_eq!(
        down.workspace_identity(&user).await,
        Err(BridgeError::Unavailable)
    );
}
