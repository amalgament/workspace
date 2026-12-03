use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use entity_access::domain::models::{
    AdminTeamRole, Entity, EntityAccessReceipt, EntityPermission, EntityType,
    TeamRole as AccessTeamRole,
};
use macro_user_id::{cowlike::CowLike, user_id::MacroUserIdStr};

use super::*;
use crate::domain::model::{SeatPlan, Team, TeamMember};

const TEAM_ID: &str = "55555555-5555-4555-8555-555555555555";
const OTHER_TEAM_ID: &str = "66666666-6666-4666-8666-666666666666";
const OWNER: &str = "macro|owner@acme.com";
const ADMIN: &str = "macro|admin@acme.com";
const MEMBER: &str = "macro|member@acme.com";
const SEAT: &str = "macro|support+aaaaaaaa-1111-4111-8111-aaaaaaaaaaaa@support.amalgament.com";
const LISTED_SEAT: &str = "macro|helper@acme.com";

fn user(id: &str) -> MacroUserIdStr<'static> {
    MacroUserIdStr::parse_from_str(id)
        .expect("valid user id")
        .into_owned()
}

fn team_id() -> uuid::Uuid {
    uuid::Uuid::parse_str(TEAM_ID).expect("valid team id")
}

fn admin_receipt() -> EntityAccessReceipt<AdminTeamRole> {
    EntityAccessReceipt::try_new_authenticated_user(
        user(ADMIN),
        Entity {
            entity_id: TEAM_ID.to_string(),
            entity_type: EntityType::Team,
        },
        EntityPermission::TeamRole {
            role: AccessTeamRole::Admin,
        },
    )
    .expect("admin receipt")
}

fn member(id: &str, role: TeamRole) -> TeamMember<'static> {
    TeamMember {
        team_id: team_id(),
        user_id: user(id),
        role,
        plan: SeatPlan::Premium,
    }
}

#[derive(Clone)]
struct FakeReads {
    team: TeamWithMembers,
    user_teams: HashMap<String, Vec<uuid::Uuid>>,
    seats: HashSet<String>,
}

impl FakeReads {
    fn new() -> Self {
        let team = Team::new(
            team_id(),
            "Acme".to_string(),
            "ACME".to_string(),
            user(OWNER),
            false,
            false,
        );
        Self {
            team: TeamWithMembers {
                team,
                members: vec![
                    member(OWNER, TeamRole::Owner),
                    member(ADMIN, TeamRole::Admin),
                    member(MEMBER, TeamRole::Member),
                    member(SEAT, TeamRole::Admin),
                    member(LISTED_SEAT, TeamRole::Admin),
                ],
                scheduled_seat_plans: None,
                crm_member_access: HashMap::new(),
            },
            user_teams: HashMap::new(),
            seats: HashSet::from([LISTED_SEAT.to_string()]),
        }
    }
}

impl TeamAdminReads for FakeReads {
    async fn team_with_members(&self, _team_id: &uuid::Uuid) -> Result<TeamWithMembers, TeamError> {
        Ok(self.team.clone())
    }

    async fn user_team_ids(
        &self,
        user_id: &MacroUserIdStr<'_>,
    ) -> Result<Vec<uuid::Uuid>, TeamError> {
        Ok(self
            .user_teams
            .get(user_id.as_ref())
            .cloned()
            .unwrap_or_default())
    }

    async fn is_staff_support_seat(&self, user_id: &MacroUserIdStr<'_>) -> Result<bool, TeamError> {
        Ok(self.seats.contains(user_id.as_ref()))
    }
}

/// Records each write; `invite` answers whether the invite is new.
#[derive(Clone, Default)]
struct FakeWrites {
    calls: Arc<Mutex<Vec<String>>>,
    invite_is_new: bool,
    auto_join_after_toggle: Option<String>,
}

impl FakeWrites {
    fn calls(&self) -> Vec<String> {
        self.calls.lock().expect("calls lock").clone()
    }

    fn record(&self, call: String) {
        self.calls.lock().expect("calls lock").push(call);
    }
}

impl TeamAdminWrites for FakeWrites {
    async fn invite(
        &self,
        acting: &MacroUserIdStr<'_>,
        email: &str,
    ) -> Result<bool, TeamAdminError> {
        self.record(format!("invite {acting} {email}"));
        Ok(self.invite_is_new)
    }

    async fn set_role(
        &self,
        acting: &MacroUserIdStr<'_>,
        user_id: &MacroUserIdStr<'_>,
        role: AssignableTeamRole,
    ) -> Result<(), TeamAdminError> {
        self.record(format!("set_role {acting} {user_id} {role:?}"));
        Ok(())
    }

    async fn remove(
        &self,
        acting: &MacroUserIdStr<'_>,
        user_id: &MacroUserIdStr<'_>,
    ) -> Result<(), TeamAdminError> {
        self.record(format!("remove {acting} {user_id}"));
        Ok(())
    }

    async fn rename(&self, acting: &MacroUserIdStr<'_>, name: &str) -> Result<(), TeamAdminError> {
        self.record(format!("rename {acting} {name}"));
        Ok(())
    }

    async fn toggle_auto_join_domain(
        &self,
        acting: &MacroUserIdStr<'_>,
    ) -> Result<Option<String>, TeamAdminError> {
        self.record(format!("toggle_auto_join {acting}"));
        Ok(self.auto_join_after_toggle.clone())
    }
}

#[tokio::test]
async fn invite_sends_through_the_admin_write() {
    let writes = FakeWrites {
        invite_is_new: true,
        ..FakeWrites::default()
    };
    let service = TeamAdminServiceImpl::new(FakeReads::new(), writes.clone());

    let outcome = service
        .invite_member(&admin_receipt(), " New@Acme.com ", Approval::Direct)
        .await
        .expect("invited");

    assert_eq!(outcome, InviteMemberOutcome::Invited);
    assert_eq!(writes.calls(), vec![format!("invite {ADMIN} new@acme.com")]);
}

#[tokio::test]
async fn invite_refuses_someone_on_another_team() {
    let mut reads = FakeReads::new();
    reads.user_teams.insert(
        "macro|taken@example.com".to_string(),
        vec![uuid::Uuid::parse_str(OTHER_TEAM_ID).expect("valid id")],
    );
    let writes = FakeWrites::default();
    let service = TeamAdminServiceImpl::new(reads, writes.clone());

    let error = service
        .invite_member(
            &admin_receipt(),
            "taken@example.com",
            Approval::ApprovedByPerson,
        )
        .await
        .expect_err("refused");

    assert!(matches!(error, TeamAdminError::AlreadyInAnotherTeam));
    assert!(writes.calls().is_empty());
}

#[tokio::test]
async fn invite_reports_an_existing_member_without_writing() {
    let mut reads = FakeReads::new();
    reads.user_teams.insert(MEMBER.to_string(), vec![team_id()]);
    let writes = FakeWrites::default();
    let service = TeamAdminServiceImpl::new(reads, writes.clone());

    let outcome = service
        .invite_member(&admin_receipt(), "member@acme.com", Approval::Direct)
        .await
        .expect("answered");

    assert_eq!(outcome, InviteMemberOutcome::AlreadyMember);
    assert!(writes.calls().is_empty());
}

#[tokio::test]
async fn invite_refuses_a_support_seat_address() {
    let writes = FakeWrites::default();
    let service = TeamAdminServiceImpl::new(FakeReads::new(), writes.clone());

    let error = service
        .invite_member(
            &admin_receipt(),
            "support+x@Support.Amalgament.com",
            Approval::ApprovedByPerson,
        )
        .await
        .expect_err("refused");

    assert!(matches!(error, TeamAdminError::StaffSupportSeat));
    assert!(writes.calls().is_empty());
}

#[tokio::test]
async fn invite_rejects_a_malformed_address() {
    let writes = FakeWrites::default();
    let service = TeamAdminServiceImpl::new(FakeReads::new(), writes.clone());

    let error = service
        .invite_member(&admin_receipt(), "not an email", Approval::ApprovedByPerson)
        .await
        .expect_err("refused");

    assert!(matches!(error, TeamAdminError::InvalidEmail));
    assert!(writes.calls().is_empty());
}

#[tokio::test]
async fn role_and_removal_never_touch_the_owner() {
    let writes = FakeWrites::default();
    let service = TeamAdminServiceImpl::new(FakeReads::new(), writes.clone());

    let demote = service
        .set_member_role(
            &admin_receipt(),
            &user(OWNER),
            AssignableTeamRole::Member,
            Approval::ApprovedByPerson,
        )
        .await
        .expect_err("refused");
    let remove = service
        .remove_member(&admin_receipt(), &user(OWNER), Approval::ApprovedByPerson)
        .await
        .expect_err("refused");

    assert!(matches!(demote, TeamAdminError::TeamOwner));
    assert!(matches!(remove, TeamAdminError::TeamOwner));
    assert!(writes.calls().is_empty());
}

#[tokio::test]
async fn role_and_removal_never_touch_a_support_seat() {
    let writes = FakeWrites::default();
    let service = TeamAdminServiceImpl::new(FakeReads::new(), writes.clone());

    // One seat is known by its address, the other only by its seat row.
    for seat in [SEAT, LISTED_SEAT] {
        let demote = service
            .set_member_role(
                &admin_receipt(),
                &user(seat),
                AssignableTeamRole::Member,
                Approval::ApprovedByPerson,
            )
            .await
            .expect_err("refused");
        let remove = service
            .remove_member(&admin_receipt(), &user(seat), Approval::ApprovedByPerson)
            .await
            .expect_err("refused");

        assert!(matches!(demote, TeamAdminError::StaffSupportSeat), "{seat}");
        assert!(matches!(remove, TeamAdminError::StaffSupportSeat), "{seat}");
    }
    assert!(writes.calls().is_empty());
}

#[tokio::test]
async fn role_and_removal_refuse_someone_off_the_team() {
    let writes = FakeWrites::default();
    let service = TeamAdminServiceImpl::new(FakeReads::new(), writes.clone());
    let outsider = user("macro|outsider@example.com");

    let demote = service
        .set_member_role(
            &admin_receipt(),
            &outsider,
            AssignableTeamRole::Admin,
            Approval::ApprovedByPerson,
        )
        .await
        .expect_err("refused");
    let remove = service
        .remove_member(&admin_receipt(), &outsider, Approval::ApprovedByPerson)
        .await
        .expect_err("refused");

    assert!(matches!(demote, TeamAdminError::NotAMember));
    assert!(matches!(remove, TeamAdminError::NotAMember));
    assert!(writes.calls().is_empty());
}

#[tokio::test]
async fn a_member_is_re_roled_and_removed_as_the_admin() {
    let writes = FakeWrites::default();
    let service = TeamAdminServiceImpl::new(FakeReads::new(), writes.clone());

    service
        .set_member_role(
            &admin_receipt(),
            &user(MEMBER),
            AssignableTeamRole::Admin,
            Approval::ApprovedByPerson,
        )
        .await
        .expect("re-roled");
    service
        .remove_member(&admin_receipt(), &user(MEMBER), Approval::ApprovedByPerson)
        .await
        .expect("removed");

    assert_eq!(
        writes.calls(),
        vec![
            format!("set_role {ADMIN} {MEMBER} Admin"),
            format!("remove {ADMIN} {MEMBER}"),
        ]
    );
}

#[tokio::test]
async fn settings_toggle_auto_join_only_when_it_must_change() {
    let writes = FakeWrites {
        auto_join_after_toggle: Some("acme.com".to_string()),
        ..FakeWrites::default()
    };
    let service = TeamAdminServiceImpl::new(FakeReads::new(), writes.clone());

    let off = service
        .update_settings(
            &admin_receipt(),
            TeamSettingsUpdate {
                name: None,
                auto_join_domain: Some(false),
            },
            Approval::Direct,
        )
        .await
        .expect("unchanged");
    assert_eq!(off.auto_join_domain, None);
    assert!(writes.calls().is_empty());

    let on = service
        .update_settings(
            &admin_receipt(),
            TeamSettingsUpdate {
                name: Some(" Acme Inc ".to_string()),
                auto_join_domain: Some(true),
            },
            Approval::ApprovedByPerson,
        )
        .await
        .expect("changed");
    assert_eq!(on.auto_join_domain.as_deref(), Some("acme.com"));
    assert_eq!(
        writes.calls(),
        vec![
            format!("rename {ADMIN} Acme Inc"),
            format!("toggle_auto_join {ADMIN}"),
        ]
    );
}

#[tokio::test]
async fn settings_refuse_a_blank_name() {
    let writes = FakeWrites::default();
    let service = TeamAdminServiceImpl::new(FakeReads::new(), writes.clone());

    let error = service
        .update_settings(
            &admin_receipt(),
            TeamSettingsUpdate {
                name: Some("   ".to_string()),
                auto_join_domain: None,
            },
            Approval::Direct,
        )
        .await
        .expect_err("refused");

    assert!(matches!(error, TeamAdminError::BlankTeamName));
    assert!(writes.calls().is_empty());
}

#[tokio::test]
async fn direct_calls_never_apply_a_change_that_grants_access() {
    let writes = FakeWrites {
        invite_is_new: true,
        auto_join_after_toggle: Some("acme.com".to_string()),
        ..FakeWrites::default()
    };
    let service = TeamAdminServiceImpl::new(FakeReads::new(), writes.clone());

    let invite = service
        .invite_member(&admin_receipt(), "jane@example.com", Approval::Direct)
        .await
        .expect_err("needs approval");
    let make_admin = service
        .set_member_role(
            &admin_receipt(),
            &user(MEMBER),
            AssignableTeamRole::Admin,
            Approval::Direct,
        )
        .await
        .expect_err("needs approval");
    let remove = service
        .remove_member(&admin_receipt(), &user(MEMBER), Approval::Direct)
        .await
        .expect_err("needs approval");
    // A rename alongside it is not applied either.
    let auto_join = service
        .update_settings(
            &admin_receipt(),
            TeamSettingsUpdate {
                name: Some("Renamed".to_string()),
                auto_join_domain: Some(true),
            },
            Approval::Direct,
        )
        .await
        .expect_err("needs approval");

    assert!(matches!(
        invite,
        TeamAdminError::NeedsApproval(AccessChangeKind::InviteOutsideDomain)
    ));
    assert!(matches!(
        make_admin,
        TeamAdminError::NeedsApproval(AccessChangeKind::MakeAdmin)
    ));
    assert!(matches!(
        remove,
        TeamAdminError::NeedsApproval(AccessChangeKind::RemoveMember)
    ));
    assert!(matches!(
        auto_join,
        TeamAdminError::NeedsApproval(AccessChangeKind::TurnOnAutoJoin)
    ));
    assert!(writes.calls().is_empty());
}

#[tokio::test]
async fn direct_calls_apply_changes_that_grant_nothing() {
    let mut reads = FakeReads::new();
    reads.team.team = Team::new(
        team_id(),
        "Acme".to_string(),
        "ACME".to_string(),
        user(OWNER),
        false,
        false,
    );
    let writes = FakeWrites {
        invite_is_new: true,
        ..FakeWrites::default()
    };
    let service = TeamAdminServiceImpl::new(reads, writes.clone());

    service
        .invite_member(&admin_receipt(), "new@ACME.com", Approval::Direct)
        .await
        .expect("own domain");
    service
        .set_member_role(
            &admin_receipt(),
            &user(MEMBER),
            AssignableTeamRole::Member,
            Approval::Direct,
        )
        .await
        .expect("demotion");
    service
        .update_settings(
            &admin_receipt(),
            TeamSettingsUpdate {
                name: Some("Acme Inc".to_string()),
                auto_join_domain: Some(false),
            },
            Approval::Direct,
        )
        .await
        .expect("rename");

    assert_eq!(
        writes.calls(),
        vec![
            format!("invite {ADMIN} new@acme.com"),
            format!("set_role {ADMIN} {MEMBER} Member"),
            format!("rename {ADMIN} Acme Inc"),
        ]
    );
}

#[tokio::test]
async fn a_personal_owner_domain_makes_every_invite_outside() {
    let mut reads = FakeReads::new();
    reads.team.team = Team::new(
        team_id(),
        "Acme".to_string(),
        "ACME".to_string(),
        user("macro|owner@gmail.com"),
        false,
        false,
    );
    let writes = FakeWrites::default();
    let service = TeamAdminServiceImpl::new(reads, writes.clone());

    let error = service
        .invite_member(&admin_receipt(), "friend@gmail.com", Approval::Direct)
        .await
        .expect_err("needs approval");

    assert!(matches!(
        error,
        TeamAdminError::NeedsApproval(AccessChangeKind::InviteOutsideDomain)
    ));
    assert!(writes.calls().is_empty());
}

#[tokio::test]
async fn checking_a_change_runs_its_guards_and_writes_nothing() {
    let writes = FakeWrites::default();
    let service = TeamAdminServiceImpl::new(FakeReads::new(), writes.clone());

    service
        .check_access_change(
            &admin_receipt(),
            &AccessChange::RemoveMember {
                user_id: user(MEMBER),
            },
        )
        .await
        .expect("allowed");
    let owner = service
        .check_access_change(
            &admin_receipt(),
            &AccessChange::RemoveMember {
                user_id: user(OWNER),
            },
        )
        .await
        .expect_err("refused");
    let seat = service
        .check_access_change(
            &admin_receipt(),
            &AccessChange::MakeAdmin {
                user_id: user(SEAT),
            },
        )
        .await
        .expect_err("refused");

    assert!(matches!(owner, TeamAdminError::TeamOwner));
    assert!(matches!(seat, TeamAdminError::StaffSupportSeat));
    assert_eq!(
        seat.to_string(),
        "To end Amalgament support access, contact Amalgament."
    );
    assert!(writes.calls().is_empty());
}

#[tokio::test]
async fn invite_refuses_non_ascii_control_and_bidi_characters() {
    let writes = FakeWrites {
        invite_is_new: true,
        ..FakeWrites::default()
    };
    let service = TeamAdminServiceImpl::new(FakeReads::new(), writes.clone());

    for email in [
        "jan\u{e9}@acme.com",
        "jane@\u{430}cme.com",
        "ja\u{0}ne@acme.com",
        "jane\t@acme.com",
        "jane@\u{202e}acme.com",
        "jane\u{200f}@acme.com",
    ] {
        let error = service
            .invite_member(&admin_receipt(), email, Approval::ApprovedByPerson)
            .await
            .expect_err("refused");
        assert!(matches!(error, TeamAdminError::InvalidEmail), "{email:?}");
    }
    assert!(writes.calls().is_empty());
}
