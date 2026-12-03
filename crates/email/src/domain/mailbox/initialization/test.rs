use super::*;

fn fixtures() -> (
    InitializeMailbox,
    VerifiedMailboxGrant,
    InitializationSnapshot,
) {
    let actor = MacroUserIdStr::try_from("macro|actor@example.com".to_owned()).unwrap();
    let owner = Uuid::now_v7();
    (
        InitializeMailbox {
            attempt: Uuid::now_v7(),
            actor,
            actor_fusion_id: owner,
            force_share: false,
        },
        VerifiedMailboxGrant {
            scopes: vec![
                "User.Read".into(),
                "Mail.ReadWrite".into(),
                "Mail.Send".into(),
            ],
            calendar_requested: false,
            id: Uuid::now_v7(),
            generation: 1,
            owner,
            email: "mailbox@example.com".into(),
            tenant_id: "tenant".into(),
            mailbox_id: "mailbox".into(),
        },
        InitializationSnapshot {
            entitlement: crate::domain::inbox_entitlement::InboxConnectionFacts {
                accessible_inboxes: 0,
                reconnecting: false,
            },
            existing: Some(ExistingMailbox {
                id: Uuid::now_v7(),
                owner: MacroUserIdStr::try_from("macro|owner@example.com".to_owned()).unwrap(),
                grant_id: Some(Uuid::now_v7()),
                grant_generation: 1,
                sync_generation: 1,
                tenant_id: Some("tenant".into()),
                mailbox_id: Some("mailbox".into()),
                actor_has_access: false,
                owner_shares_actor_team: true,
            }),
            account_for_email: None,
        },
    )
}

#[test]
fn another_users_secondary_inbox_requires_explicit_sharing() {
    let (mut request, grant, snapshot) = fixtures();
    assert!(matches!(
        decide(&request, &grant, &snapshot),
        Err(InitializationError::SharingConfirmation { .. })
    ));
    request.force_share = true;
    assert_eq!(
        decide(&request, &grant, &snapshot).unwrap(),
        InitializationDecision::Promote
    );
}

#[test]
fn sharing_consent_cannot_replace_a_different_microsoft_identity() {
    let (mut request, mut grant, snapshot) = fixtures();
    request.force_share = true;
    grant.mailbox_id = "recycled-address".into();
    assert!(matches!(
        decide(&request, &grant, &snapshot),
        Err(InitializationError::IdentityConflict)
    ));
}

#[test]
fn existing_delegate_can_reconnect_without_promoting_the_owner() {
    let (request, grant, mut snapshot) = fixtures();
    snapshot.existing.as_mut().unwrap().actor_has_access = true;
    assert_eq!(
        decide(&request, &grant, &snapshot).unwrap(),
        InitializationDecision::Reconnect
    );
}

#[test]
fn verified_mailbox_account_uses_existing_scoped_delegation() {
    let (request, grant, mut snapshot) = fixtures();
    snapshot.existing.as_mut().unwrap().owner =
        MacroUserIdStr::try_from("macro|mailbox@example.com".to_owned()).unwrap();
    assert_eq!(
        decide(&request, &grant, &snapshot).unwrap(),
        InitializationDecision::Delegate
    );
}

#[test]
fn new_mailbox_uses_existing_macro_identity_without_moving_the_oauth_owner() {
    let (request, grant, mut snapshot) = fixtures();
    snapshot.existing = None;
    let owner = MacroUserIdStr::try_from("macro|mailbox@example.com".to_owned()).unwrap();
    snapshot.account_for_email = Some(MailboxAccount {
        id: owner.clone(),
        shares_actor_team: true,
    });
    assert_eq!(
        decide(&request, &grant, &snapshot).unwrap(),
        InitializationDecision::Create { owner }
    );
    assert_eq!(grant.owner, request.actor_fusion_id);
}

#[test]
fn new_mailbox_whose_account_is_on_another_team_is_owned_by_the_actor() {
    let (request, grant, mut snapshot) = fixtures();
    snapshot.existing = None;
    snapshot.account_for_email = Some(MailboxAccount {
        id: MacroUserIdStr::try_from("macro|mailbox@example.com".to_owned()).unwrap(),
        shares_actor_team: false,
    });
    assert_eq!(
        decide(&request, &grant, &snapshot).unwrap(),
        InitializationDecision::Create {
            owner: request.actor.clone()
        }
    );
}

#[test]
fn mailbox_connected_on_another_team_is_refused_without_naming_its_owner() {
    let (mut request, grant, mut snapshot) = fixtures();
    let existing = snapshot.existing.as_mut().unwrap();
    existing.owner_shares_actor_team = false;
    // Every shape that would otherwise reconnect, delegate or share is refused.
    for (owner, actor_has_access, force_share) in [
        ("macro|owner@example.com", false, false),
        ("macro|owner@example.com", false, true),
        ("macro|owner@example.com", true, false),
        ("macro|mailbox@example.com", false, false),
    ] {
        let existing = snapshot.existing.as_mut().unwrap();
        existing.owner = MacroUserIdStr::try_from(owner.to_owned()).unwrap();
        existing.actor_has_access = actor_has_access;
        request.force_share = force_share;
        let error = decide(&request, &grant, &snapshot).unwrap_err();
        assert!(matches!(error, InitializationError::ConnectedInAnotherTeam));
        assert!(!format!("{error} {error:?}").contains(owner.trim_start_matches("macro|")));
    }
}

#[test]
fn new_inboxes_up_to_the_limit_are_created_and_the_next_is_refused() {
    use crate::domain::inbox_entitlement::{INBOX_LIMIT, INBOX_LIMIT_MESSAGE};
    let (request, grant, mut snapshot) = fixtures();
    snapshot.existing = None;
    // The second to the fifth inbox.
    for connected in 1..INBOX_LIMIT {
        snapshot.entitlement.accessible_inboxes = connected;
        assert_eq!(
            decide(&request, &grant, &snapshot).unwrap(),
            InitializationDecision::Create {
                owner: request.actor.clone()
            }
        );
    }
    // The sixth.
    snapshot.entitlement.accessible_inboxes = INBOX_LIMIT;
    let error = decide(&request, &grant, &snapshot).unwrap_err();
    assert!(matches!(error, InitializationError::InboxLimitReached));
    assert_eq!(error.to_string(), INBOX_LIMIT_MESSAGE);
}

#[test]
fn an_inbox_can_be_reconnected_at_the_limit() {
    let (request, grant, mut snapshot) = fixtures();
    snapshot.existing.as_mut().unwrap().actor_has_access = true;
    snapshot.entitlement.accessible_inboxes = crate::domain::inbox_entitlement::INBOX_LIMIT;
    snapshot.entitlement.reconnecting = true;
    assert_eq!(
        decide(&request, &grant, &snapshot).unwrap(),
        InitializationDecision::Reconnect
    );
}
