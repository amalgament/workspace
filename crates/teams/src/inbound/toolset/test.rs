use super::list_team_members::ListTeamMembers;
use ai_toolset::schema::generate_validated_input_schema;

#[test]
fn test_list_team_members_schema_validation() {
    let result = generate_validated_input_schema::<ListTeamMembers>();
    assert!(result.is_ok(), "{:?}", result);

    let validated = result.unwrap();
    assert_eq!(
        validated.name, "ListTeamMembers",
        "Tool name should match the schemars title"
    );
    assert!(
        validated.description.contains("List"),
        "Description should contain expected text"
    );
}

mod admin_tools {
    use std::sync::{Arc, Mutex};

    use ai_toolset::{
        AsyncTool, RequestContext, ServiceContext, ToolAnnotated, ToolKind,
        schema::generate_validated_input_schema,
    };
    use entity_access::domain::{
        models::{
            AccessError, AccessLevel, AdminTeamRole, BotAccessScope, BotId, CallChannelInfo,
            EntityAccessReceipt, EntityPermission, EntityType, RequiredPermission, TeamRole,
            UserTeamInfo,
        },
        ports::EntityAccessService,
    };
    use macro_user_id::{
        cowlike::CowLike,
        lowercased::Lowercase,
        user_id::{MacroUserId, MacroUserIdStr},
    };
    use uuid::Uuid;

    use crate::domain::team_admin::{
        AccessChange, AccessChangeKind, Approval, AssignableTeamRole, InviteMemberOutcome,
        TeamAdminError, TeamAdminService, TeamSettings, TeamSettingsUpdate,
    };
    use crate::inbound::toolset::{
        InviteOutsideTeamMember, InviteTeamMember, MakeTeamAdmin, RemoveMember, SetMemberRole,
        SettingsLink, TeamAdminToolContext, ToolAssignableRole, TurnOnDomainAutoJoin,
        UpdateTeamSettings,
    };

    const CALLER: &str = "macro|caller@acme.com";
    const OWNER: &str = "macro|owner@acme.com";
    const SEAT: &str = "macro|support+x@support.amalgament.com";
    const TEAM_ID: &str = "55555555-5555-4555-8555-555555555555";
    const SETTINGS_URL: &str = "https://app.example.test/settings/team-members";

    /// Answers `get_user_team` with one team role; nothing else is called.
    #[derive(Clone)]
    struct Access {
        role: Option<TeamRole>,
    }

    impl EntityAccessService for Access {
        async fn generate_entity_access_receipt<T: RequiredPermission>(
            &self,
            _user_id: &MacroUserId<Lowercase<'_>>,
            _user_org_id: Option<i64>,
            _entity_id: &str,
            _entity_type: EntityType,
        ) -> Result<EntityAccessReceipt<T>, AccessError> {
            panic!("unexpected generate_entity_access_receipt call")
        }

        async fn generate_bot_entity_access_receipt<T: RequiredPermission>(
            &self,
            _bot_id: BotId,
            _scope: BotAccessScope,
            _entity_id: &str,
            _entity_type: EntityType,
        ) -> Result<EntityAccessReceipt<T>, AccessError> {
            panic!("unexpected generate_bot_entity_access_receipt call")
        }

        async fn get_access_level(
            &self,
            _user_id: Option<&MacroUserId<Lowercase<'_>>>,
            _entity_id: &str,
            _entity_type: EntityType,
        ) -> Result<Option<AccessLevel>, AccessError> {
            panic!("unexpected get_access_level call")
        }

        async fn check_access(
            &self,
            _user_id: Option<&MacroUserId<Lowercase<'_>>>,
            _entity_id: &str,
            _entity_type: EntityType,
            _required_level: AccessLevel,
        ) -> Result<AccessLevel, AccessError> {
            panic!("unexpected check_access call")
        }

        async fn check_public_access(
            &self,
            _entity_id: &str,
            _entity_type: EntityType,
            _required_level: AccessLevel,
        ) -> Result<AccessLevel, AccessError> {
            panic!("unexpected check_public_access call")
        }

        async fn get_entity_permission(
            &self,
            _user_id: Option<&MacroUserId<Lowercase<'_>>>,
            _entity_id: &str,
            _entity_type: EntityType,
            _organization_id: Option<i64>,
        ) -> Result<EntityPermission, AccessError> {
            panic!("unexpected get_entity_permission call")
        }

        async fn get_crm_entity_permission_with_team(
            &self,
            _user_id: Option<&MacroUserId<Lowercase<'_>>>,
            _entity_id: &str,
            _entity_type: EntityType,
        ) -> Result<(EntityPermission, Uuid, TeamRole), AccessError> {
            panic!("unexpected get_crm_entity_permission_with_team call")
        }

        async fn get_users_by_entity(
            &self,
            _entity_id: &str,
            _entity_type: EntityType,
        ) -> Result<Vec<MacroUserIdStr<'static>>, AccessError> {
            panic!("unexpected get_users_by_entity call")
        }

        async fn get_call_channel(
            &self,
            _call_id: &Uuid,
        ) -> Result<Option<CallChannelInfo>, AccessError> {
            panic!("unexpected get_call_channel call")
        }

        async fn get_call_channel_by_channel_id(
            &self,
            _channel_id: &Uuid,
        ) -> Result<Option<CallChannelInfo>, AccessError> {
            panic!("unexpected get_call_channel_by_channel_id call")
        }

        async fn get_user_team(
            &self,
            _user_id: &MacroUserId<Lowercase<'_>>,
        ) -> Result<Option<UserTeamInfo>, AccessError> {
            Ok(self.role.map(|role| UserTeamInfo {
                team_id: Uuid::parse_str(TEAM_ID).expect("valid team id"),
                role,
            }))
        }
    }

    /// Records calls; refuses the owner and seats the way the domain does.
    #[derive(Clone, Default)]
    struct Admin {
        calls: Arc<Mutex<Vec<String>>>,
        other_team_email: Option<&'static str>,
        /// What the team service answers every invite with, when it refuses.
        invites_refused: Option<&'static str>,
    }

    impl Admin {
        fn calls(&self) -> Vec<String> {
            self.calls.lock().expect("calls lock").clone()
        }

        fn record(&self, call: String) {
            self.calls.lock().expect("calls lock").push(call);
        }

        fn guard(&self, user_id: &MacroUserIdStr<'_>) -> Result<(), TeamAdminError> {
            match user_id.as_ref() {
                OWNER => Err(TeamAdminError::TeamOwner),
                SEAT => Err(TeamAdminError::StaffSupportSeat),
                _ => Ok(()),
            }
        }
    }

    impl TeamAdminService for Admin {
        async fn invite_member(
            &self,
            receipt: &EntityAccessReceipt<AdminTeamRole>,
            email: &str,
            approval: Approval,
        ) -> Result<InviteMemberOutcome, TeamAdminError> {
            assert_eq!(receipt.entity().entity_id, TEAM_ID);
            if self.other_team_email == Some(email) {
                return Err(TeamAdminError::AlreadyInAnotherTeam);
            }
            if let Some(reason) = self.invites_refused {
                return Err(TeamAdminError::Refused(reason.to_string()));
            }
            if approval == Approval::Direct && !email.ends_with("@acme.com") {
                return Err(TeamAdminError::NeedsApproval(
                    AccessChangeKind::InviteOutsideDomain,
                ));
            }
            self.record(format!("invite {email} {approval:?}"));
            Ok(InviteMemberOutcome::Invited)
        }

        async fn set_member_role(
            &self,
            _receipt: &EntityAccessReceipt<AdminTeamRole>,
            user_id: &MacroUserIdStr<'_>,
            role: AssignableTeamRole,
            approval: Approval,
        ) -> Result<(), TeamAdminError> {
            self.guard(user_id)?;
            if approval == Approval::Direct && role == AssignableTeamRole::Admin {
                return Err(TeamAdminError::NeedsApproval(AccessChangeKind::MakeAdmin));
            }
            self.record(format!("set_role {user_id} {role:?} {approval:?}"));
            Ok(())
        }

        async fn remove_member(
            &self,
            _receipt: &EntityAccessReceipt<AdminTeamRole>,
            user_id: &MacroUserIdStr<'_>,
            approval: Approval,
        ) -> Result<(), TeamAdminError> {
            self.guard(user_id)?;
            if approval == Approval::Direct {
                return Err(TeamAdminError::NeedsApproval(
                    AccessChangeKind::RemoveMember,
                ));
            }
            self.record(format!("remove {user_id} {approval:?}"));
            Ok(())
        }

        async fn update_settings(
            &self,
            _receipt: &EntityAccessReceipt<AdminTeamRole>,
            update: TeamSettingsUpdate,
            approval: Approval,
        ) -> Result<TeamSettings, TeamAdminError> {
            if approval == Approval::Direct && update.auto_join_domain == Some(true) {
                return Err(TeamAdminError::NeedsApproval(
                    AccessChangeKind::TurnOnAutoJoin,
                ));
            }
            self.record(format!("settings {update:?} {approval:?}"));
            Ok(TeamSettings {
                name: update.name.unwrap_or_else(|| "Acme".to_string()),
                auto_join_domain: update
                    .auto_join_domain
                    .and_then(|on| on.then(|| "acme.com".to_string())),
            })
        }

        async fn check_access_change(
            &self,
            _receipt: &EntityAccessReceipt<AdminTeamRole>,
            change: &AccessChange,
        ) -> Result<(), TeamAdminError> {
            if let AccessChange::MakeAdmin { user_id } | AccessChange::RemoveMember { user_id } =
                change
            {
                self.guard(user_id)?;
            }
            self.record(format!("check {change:?}"));
            Ok(())
        }
    }

    fn context(
        admin: &Admin,
        role: Option<TeamRole>,
    ) -> ServiceContext<TeamAdminToolContext<Admin, Access>> {
        ServiceContext(TeamAdminToolContext {
            service: Arc::new(admin.clone()),
            entity_access_service: Arc::new(Access { role }),
            settings_url: SETTINGS_URL.to_string(),
            custom_connections: None,
        })
    }

    fn caller() -> RequestContext {
        RequestContext::new(
            MacroUserIdStr::parse_from_str(CALLER)
                .expect("valid user id")
                .into_owned(),
        )
    }

    #[test]
    fn admin_tool_schemas_are_valid() {
        for (name, validated) in [
            (
                "InviteTeamMember",
                generate_validated_input_schema::<InviteTeamMember>(),
            ),
            (
                "SetMemberRole",
                generate_validated_input_schema::<SetMemberRole>(),
            ),
            (
                "RemoveMember",
                generate_validated_input_schema::<RemoveMember>(),
            ),
            (
                "UpdateTeamSettings",
                generate_validated_input_schema::<UpdateTeamSettings>(),
            ),
            (
                "InviteOutsideTeamMember",
                generate_validated_input_schema::<InviteOutsideTeamMember>(),
            ),
            (
                "MakeTeamAdmin",
                generate_validated_input_schema::<MakeTeamAdmin>(),
            ),
            (
                "TurnOnDomainAutoJoin",
                generate_validated_input_schema::<TurnOnDomainAutoJoin>(),
            ),
            (
                "RemoveMember",
                generate_validated_input_schema::<SettingsLink<RemoveMember>>(),
            ),
        ] {
            let validated = validated.unwrap_or_else(|error| panic!("{name}: {error}"));
            assert_eq!(validated.name, name);
        }
    }

    #[test]
    fn removal_is_destructive_and_its_link_changes_nothing() {
        assert_eq!(RemoveMember::ANNOTATIONS.kind, ToolKind::Destructive);
        assert_eq!(
            <SettingsLink<RemoveMember> as ToolAnnotated>::ANNOTATIONS.kind,
            ToolKind::ReadOnly
        );
        let schema = generate_validated_input_schema::<RemoveMember>().expect("valid schema");
        assert!(schema.description.contains("must approve"));
    }

    #[tokio::test]
    async fn a_member_cannot_use_the_admin_tools() {
        let admin = Admin::default();
        for role in [Some(TeamRole::Member), None] {
            let invite = InviteTeamMember {
                email: "new@acme.com".to_string(),
            }
            .call(context(&admin, role), caller())
            .await
            .expect_err("refused");
            let set_role = SetMemberRole {
                user_id: "macro|member@acme.com".to_string(),
                role: ToolAssignableRole::Admin,
            }
            .call(context(&admin, role), caller())
            .await
            .expect_err("refused");
            let remove = RemoveMember {
                user_id: "macro|member@acme.com".to_string(),
            }
            .call(context(&admin, role), caller())
            .await
            .expect_err("refused");
            let settings = UpdateTeamSettings {
                name: Some("New".to_string()),
                auto_join_domain: None,
                members_may_create_custom_connections: None,
            }
            .call(context(&admin, role), caller())
            .await
            .expect_err("refused");

            let expected = if role.is_some() {
                "only team owners and admins"
            } else {
                "not in a team"
            };
            for error in [invite, set_role, remove, settings] {
                assert!(
                    error.description.contains(expected),
                    "{}",
                    error.description
                );
            }
        }
        assert!(admin.calls().is_empty());
    }

    #[tokio::test]
    async fn owners_and_admins_reach_the_service() {
        for role in [TeamRole::Admin, TeamRole::Owner] {
            let admin = Admin::default();
            RemoveMember {
                user_id: "macro|member@acme.com".to_string(),
            }
            .call(context(&admin, Some(role)), caller())
            .await
            .expect("removed");
            assert_eq!(
                admin.calls(),
                vec!["remove macro|member@acme.com ApprovedByPerson"]
            );
        }
    }

    #[tokio::test]
    async fn the_owner_is_never_removed_or_re_roled() {
        let admin = Admin::default();
        let remove = RemoveMember {
            user_id: OWNER.to_string(),
        }
        .call(context(&admin, Some(TeamRole::Admin)), caller())
        .await
        .expect_err("refused");
        let set_role = SetMemberRole {
            user_id: OWNER.to_string(),
            role: ToolAssignableRole::Member,
        }
        .call(context(&admin, Some(TeamRole::Admin)), caller())
        .await
        .expect_err("refused");

        for error in [remove, set_role] {
            assert!(error.description.contains("owner"), "{}", error.description);
        }
        assert!(admin.calls().is_empty());
    }

    #[tokio::test]
    async fn a_support_seat_is_never_removed_or_re_roled() {
        let admin = Admin::default();
        let remove = RemoveMember {
            user_id: SEAT.to_string(),
        }
        .call(context(&admin, Some(TeamRole::Owner)), caller())
        .await
        .expect_err("refused");
        let set_role = SetMemberRole {
            user_id: SEAT.to_string(),
            role: ToolAssignableRole::Member,
        }
        .call(context(&admin, Some(TeamRole::Owner)), caller())
        .await
        .expect_err("refused");

        for error in [remove, set_role] {
            assert_eq!(
                error.description,
                "To end Amalgament support access, contact Amalgament."
            );
        }
        assert!(admin.calls().is_empty());
    }

    #[tokio::test]
    async fn someone_on_another_team_is_not_invited() {
        let admin = Admin {
            other_team_email: Some("taken@example.com"),
            ..Admin::default()
        };
        let error = InviteTeamMember {
            email: "taken@example.com".to_string(),
        }
        .call(context(&admin, Some(TeamRole::Admin)), caller())
        .await
        .expect_err("refused");

        assert!(
            error.description.contains("another team"),
            "{}",
            error.description
        );
        assert!(admin.calls().is_empty());
    }

    #[tokio::test]
    async fn a_malformed_user_id_is_refused_before_any_lookup() {
        let admin = Admin::default();
        let error = RemoveMember {
            user_id: "not a user".to_string(),
        }
        .call(context(&admin, Some(TeamRole::Admin)), caller())
        .await
        .expect_err("refused");

        assert!(
            error.description.contains("invalid user id"),
            "{}",
            error.description
        );
        assert!(admin.calls().is_empty());
    }

    #[tokio::test]
    async fn direct_tools_send_changes_that_grant_access_to_the_approval_tools() {
        let admin = Admin::default();
        let invite = InviteTeamMember {
            email: "jane@partner.com".to_string(),
        }
        .call(context(&admin, Some(TeamRole::Admin)), caller())
        .await
        .expect_err("needs approval");
        let promote = SetMemberRole {
            user_id: "macro|member@acme.com".to_string(),
            role: ToolAssignableRole::Admin,
        }
        .call(context(&admin, Some(TeamRole::Admin)), caller())
        .await
        .expect_err("needs approval");
        let auto_join = UpdateTeamSettings {
            name: None,
            auto_join_domain: Some(true),
            members_may_create_custom_connections: None,
        }
        .call(context(&admin, Some(TeamRole::Admin)), caller())
        .await
        .expect_err("needs approval");

        for (error, tool) in [
            (invite, "InviteOutsideTeamMember"),
            (promote, "MakeTeamAdmin"),
            (auto_join, "TurnOnDomainAutoJoin"),
        ] {
            assert!(
                error.description.contains("needs a person's approval")
                    && error.description.contains(tool),
                "{}",
                error.description
            );
        }
        assert!(admin.calls().is_empty());
    }

    #[tokio::test]
    async fn direct_tools_apply_changes_that_grant_nothing() {
        let admin = Admin::default();
        InviteTeamMember {
            email: "new@acme.com".to_string(),
        }
        .call(context(&admin, Some(TeamRole::Admin)), caller())
        .await
        .expect("own domain");
        SetMemberRole {
            user_id: "macro|member@acme.com".to_string(),
            role: ToolAssignableRole::Member,
        }
        .call(context(&admin, Some(TeamRole::Admin)), caller())
        .await
        .expect("demotion");

        assert_eq!(
            admin.calls(),
            vec![
                "invite new@acme.com Direct",
                "set_role macro|member@acme.com Member Direct",
            ]
        );
    }

    #[tokio::test]
    async fn approved_tools_apply_as_approved_by_a_person() {
        let admin = Admin::default();
        InviteOutsideTeamMember {
            email: "jane@partner.com".to_string(),
        }
        .call(context(&admin, Some(TeamRole::Admin)), caller())
        .await
        .expect("invited");
        MakeTeamAdmin {
            user_id: "macro|member@acme.com".to_string(),
        }
        .call(context(&admin, Some(TeamRole::Admin)), caller())
        .await
        .expect("promoted");
        TurnOnDomainAutoJoin {}
            .call(context(&admin, Some(TeamRole::Admin)), caller())
            .await
            .expect("turned on");

        let calls = admin.calls();
        assert_eq!(calls.len(), 3);
        assert!(
            calls.iter().all(|call| call.ends_with("ApprovedByPerson")),
            "{calls:?}"
        );
    }

    #[tokio::test]
    async fn settings_links_check_the_change_and_apply_nothing() {
        let admin = Admin::default();
        let invite = SettingsLink(InviteOutsideTeamMember {
            email: "jane@partner.com".to_string(),
        })
        .call(context(&admin, Some(TeamRole::Admin)), caller())
        .await
        .expect("link");
        let promote = SettingsLink(MakeTeamAdmin {
            user_id: "macro|member@acme.com".to_string(),
        })
        .call(context(&admin, Some(TeamRole::Admin)), caller())
        .await
        .expect("link");
        let auto_join = SettingsLink(TurnOnDomainAutoJoin {})
            .call(context(&admin, Some(TeamRole::Admin)), caller())
            .await
            .expect("link");
        let remove = SettingsLink(RemoveMember {
            user_id: "macro|member@acme.com".to_string(),
        })
        .call(context(&admin, Some(TeamRole::Admin)), caller())
        .await
        .expect("link");

        assert_eq!(
            invite.approval_url,
            format!("{SETTINGS_URL}?change=invite&email=jane%40partner.com")
        );
        assert_eq!(
            promote.approval_url,
            format!("{SETTINGS_URL}?change=make-admin&member=macro%7Cmember%40acme.com")
        );
        assert_eq!(
            auto_join.approval_url,
            format!("{SETTINGS_URL}?change=auto-join-on")
        );
        assert_eq!(
            remove.approval_url,
            format!("{SETTINGS_URL}?change=remove&member=macro%7Cmember%40acme.com")
        );
        let calls = admin.calls();
        assert_eq!(calls.len(), 4);
        assert!(
            calls.iter().all(|call| call.starts_with("check ")),
            "{calls:?}"
        );
    }

    #[tokio::test]
    async fn a_settings_link_is_refused_for_the_owner_or_a_seat() {
        let admin = Admin::default();
        for user_id in [OWNER, SEAT] {
            SettingsLink(RemoveMember {
                user_id: user_id.to_string(),
            })
            .call(context(&admin, Some(TeamRole::Admin)), caller())
            .await
            .expect_err("refused");
        }
        assert!(admin.calls().is_empty());
    }

    #[tokio::test]
    async fn a_support_seat_caller_passes_the_admin_gate() {
        let admin = Admin::default();
        let seat_caller = RequestContext::new(
            MacroUserIdStr::parse_from_str(SEAT)
                .expect("valid user id")
                .into_owned(),
        );
        InviteTeamMember {
            email: "new@acme.com".to_string(),
        }
        .call(context(&admin, Some(TeamRole::Admin)), seat_caller)
        .await
        .expect("a seat acts as an admin");
        assert_eq!(admin.calls(), vec!["invite new@acme.com Direct"]);
    }

    /// Where the team service refuses invites (accounts come only from the
    /// identity bridge), both invite tools answer with the service's own
    /// words and invite nobody.
    #[tokio::test]
    async fn a_refused_invite_reaches_the_model_in_the_services_words() {
        const WORKSPACE_INVITES_OFF: &str = "Invites are not sent from the workspace. An owner or admin invites people from the business's account page.";
        let admin = Admin {
            invites_refused: Some(WORKSPACE_INVITES_OFF),
            ..Admin::default()
        };
        let same_domain = InviteTeamMember {
            email: "new@acme.com".to_string(),
        }
        .call(context(&admin, Some(TeamRole::Admin)), caller())
        .await
        .expect_err("refused");
        let outside = InviteOutsideTeamMember {
            email: "jane@partner.com".to_string(),
        }
        .call(context(&admin, Some(TeamRole::Admin)), caller())
        .await
        .expect_err("refused");

        for error in [same_domain, outside] {
            assert_eq!(error.description, WORKSPACE_INVITES_OFF);
        }
        assert!(admin.calls().is_empty());
    }

    /// The custom connections service's say, as a recording fake.
    struct Policy(Arc<Mutex<Vec<bool>>>);

    #[async_trait::async_trait]
    impl super::super::CustomConnectionPolicy for Policy {
        async fn set_members_may_create(
            &self,
            _user: &MacroUserIdStr<'static>,
            allowed: bool,
        ) -> Result<bool, String> {
            self.0.lock().unwrap().push(allowed);
            Ok(allowed)
        }
    }

    #[tokio::test]
    async fn update_team_settings_stops_members_making_custom_connections_but_never_widens() {
        let admin = Admin::default();
        let asked = Arc::new(Mutex::new(Vec::new()));
        let mut ctx = context(&admin, Some(TeamRole::Admin));
        ctx.0.custom_connections = Some(Arc::new(Policy(asked.clone())));

        let off = UpdateTeamSettings {
            name: None,
            auto_join_domain: None,
            members_may_create_custom_connections: Some(false),
        }
        .call(ServiceContext(ctx.0.clone()), caller())
        .await
        .expect("stopped");
        assert_eq!(off.members_may_create_custom_connections, Some(false));

        let on = UpdateTeamSettings {
            name: Some("New".to_string()),
            auto_join_domain: None,
            members_may_create_custom_connections: Some(true),
        }
        .call(ServiceContext(ctx.0.clone()), caller())
        .await
        .expect_err("widening is a person's own click");
        assert!(on.description.contains("in Settings"), "{}", on.description);
        // Only the stop reached the service, and the refused call renamed
        // nothing.
        assert_eq!(asked.lock().unwrap().as_slice(), [false]);
        assert!(!admin.calls().iter().any(|call| call.contains("New")));

        // A member cannot stop it either.
        let member = UpdateTeamSettings {
            name: None,
            auto_join_domain: None,
            members_may_create_custom_connections: Some(false),
        }
        .call(
            {
                let mut ctx = context(&admin, Some(TeamRole::Member));
                ctx.0.custom_connections = Some(Arc::new(Policy(asked.clone())));
                ctx
            },
            caller(),
        )
        .await
        .expect_err("members are refused");
        assert!(member.description.contains("only team owners and admins"));
        assert_eq!(asked.lock().unwrap().len(), 1);
    }
}
