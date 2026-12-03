use super::*;
use feature_flags::{FlagSnapshot, FlagValue, outbound::fake::FakeFeatureFlags};

#[tokio::test]
async fn only_flagged_owners_get_the_map_and_unavailable_flags_do_not() {
    let owners: Vec<_> = ["enabled", "disabled", "failure"]
        .map(|name| MacroUserIdStr::try_from(format!("macro|{name}@example.com")).unwrap())
        .into();
    let mut flags = FakeFeatureFlags::default();
    for (owner, on) in [(&owners[0], true), (&owners[1], false)] {
        flags.set(
            owner.clone(),
            Ok(FlagSnapshot::new([(
                WORKSPACE_MAP.into(),
                FlagValue::Boolean(on),
            )])),
        );
    }
    flags.set(owners[2].clone(), Err("provider unavailable".into()));
    let policy = FlaggedWorkspaceMap::new(flags);

    assert!(policy.maps(&owners[0]).await);
    assert!(!policy.maps(&owners[1]).await);
    assert!(!policy.maps(&owners[2]).await);
    assert!(!NoWorkspaceMap.maps(&owners[0]).await);
}
