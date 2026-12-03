use super::*;
use macro_user_id::cowlike::CowLike;

const PLATFORM_USER: &str = "bbbbbbbb-2222-4222-8222-bbbbbbbbbbbb";
const OTHER_ACCOUNT: &str = "99999999-9999-4999-8999-999999999999";
const TEAM: &str = "cccccccc-3333-4333-8333-cccccccccccc";
const OTHER_TEAM: &str = "dddddddd-4444-4444-8444-dddddddddddd";

fn platform_user() -> PlatformUserId {
    PlatformUserId::new(Uuid::parse_str(PLATFORM_USER).unwrap()).unwrap()
}

fn profile() -> MacroUserIdStr<'static> {
    MacroUserIdStr::parse_from_str("macro|arrival@arrival.invalid")
        .unwrap()
        .into_owned()
}

#[test]
fn no_account_with_the_address_means_create() {
    assert_eq!(
        account_step(platform_user(), None).unwrap(),
        AccountStep::Create
    );
}

#[test]
fn an_existing_unlinked_account_is_refused_not_merged() {
    let someone_else = ExistingAccount {
        macro_user_id: Some(profile()),
        fusionauth_user_id: Some(Uuid::parse_str(OTHER_ACCOUNT).unwrap()),
    };
    assert_eq!(
        account_step(platform_user(), Some(someone_else)).unwrap_err(),
        BridgeError::AccountExistsUnlinked
    );
    // An identity-provider row without a Macro profile is still someone's.
    let half = ExistingAccount {
        macro_user_id: None,
        fusionauth_user_id: Some(provisioned_account_id(platform_user())),
    };
    assert_eq!(
        account_step(platform_user(), Some(half)).unwrap_err(),
        BridgeError::AccountExistsUnlinked
    );
}

#[test]
fn the_bridges_own_unfinished_account_is_resumed() {
    let own = ExistingAccount {
        macro_user_id: Some(profile()),
        fusionauth_user_id: Some(provisioned_account_id(platform_user())),
    };
    assert_eq!(
        account_step(platform_user(), Some(own)).unwrap(),
        AccountStep::Resume(profile())
    );
}

#[test]
fn team_follows_the_organization_and_one_team_per_user() {
    let team = Uuid::parse_str(TEAM).unwrap();
    let other = Uuid::parse_str(OTHER_TEAM).unwrap();
    assert_eq!(team_step(None, None).unwrap(), TeamStep::Create);
    assert_eq!(team_step(Some(team), None).unwrap(), TeamStep::Join(team));
    assert_eq!(
        team_step(Some(team), Some(team)).unwrap(),
        TeamStep::AlreadyMember(team)
    );
    assert_eq!(
        team_step(Some(team), Some(other)).unwrap_err(),
        BridgeError::MemberOfAnotherTeam
    );
    assert_eq!(
        team_step(None, Some(other)).unwrap_err(),
        BridgeError::MemberOfAnotherTeam
    );
}

#[test]
fn team_name_is_the_organization_name_within_macros_limit() {
    assert_eq!(
        TeamName::from_org_name(Some("  Field Operations ")).as_str(),
        "Field Operations"
    );
    assert_eq!(TeamName::from_org_name(None).as_str(), DEFAULT_TEAM_NAME);
    assert_eq!(
        TeamName::from_org_name(Some("   ")).as_str(),
        DEFAULT_TEAM_NAME
    );
    // 49 ASCII bytes and a two-byte character straddling the limit.
    let long = format!("{}é tail", "a".repeat(49));
    assert_eq!(
        TeamName::from_org_name(Some(&long)).as_str(),
        "a".repeat(49)
    );
}

#[test]
fn a_verified_email_is_lowercased_and_never_printed() {
    let email = VerifiedEmail::parse(" Arrival@Arrival.Invalid ").unwrap();
    assert_eq!(email.as_str(), "arrival@arrival.invalid");
    assert!(!format!("{email:?}").contains("arrival"));
    assert!(VerifiedEmail::parse("not an address").is_none());
}

#[test]
fn a_seat_opens_a_workspace_that_has_none_and_never_leaves_another_team() {
    let team = Uuid::from_u128(1);
    let other = Uuid::from_u128(2);
    assert_eq!(seat_team_step(None, None).unwrap(), TeamStep::Create);
    assert_eq!(
        seat_team_step(Some(team), None).unwrap(),
        TeamStep::Join(team)
    );
    assert_eq!(
        seat_team_step(Some(team), Some(team)).unwrap(),
        TeamStep::AlreadyMember(team)
    );
    assert_eq!(
        seat_team_step(Some(team), Some(other)).unwrap_err(),
        BridgeError::MemberOfAnotherTeam
    );
    assert_eq!(
        seat_team_step(None, Some(other)).unwrap_err(),
        BridgeError::MemberOfAnotherTeam
    );
}

#[test]
fn only_an_arriving_platform_owner_takes_the_team_owner_row() {
    assert!(takes_team_ownership(PlatformRole::Owner, false));
    assert!(!takes_team_ownership(PlatformRole::Owner, true));
    for role in [
        PlatformRole::Admin,
        PlatformRole::Member,
        PlatformRole::Support,
    ] {
        assert!(!takes_team_ownership(role, false));
    }
}
