use super::*;
use feature_flags::{FlagSnapshot, FlagValue, outbound::fake::FakeFeatureFlags};

const KEY: &str = "some-feature";

fn owner(name: &str) -> MacroUserIdStr<'static> {
    MacroUserIdStr::try_from(format!("macro|{name}@example.com")).unwrap()
}

#[test]
fn the_setting_is_on_unless_it_says_off() {
    assert_eq!(FeatureSetting::parse(None), Ok(FeatureSetting::On));
    assert_eq!(FeatureSetting::parse(Some(" ")), Ok(FeatureSetting::On));
    assert_eq!(FeatureSetting::parse(Some("ON")), Ok(FeatureSetting::On));
    assert_eq!(FeatureSetting::parse(Some("off")), Ok(FeatureSetting::Off));
    assert!(FeatureSetting::parse(Some("yes")).is_err());
}

/// The harness on prod has no flag provider: the setting alone decides.
#[tokio::test]
async fn with_no_flag_source_the_setting_decides() {
    let on = TurnFeature::<FakeFeatureFlags>::new(FeatureSetting::On, None, KEY);
    let off = TurnFeature::<FakeFeatureFlags>::new(FeatureSetting::Off, None, KEY);
    assert!(on.enabled(&owner("a")).await);
    assert!(!off.enabled(&owner("a")).await);
}

fn flags(
    enabled: &MacroUserIdStr<'static>,
    disabled: &MacroUserIdStr<'static>,
    failing: &MacroUserIdStr<'static>,
) -> FakeFeatureFlags {
    let mut flags = FakeFeatureFlags::default();
    for (who, on) in [(enabled, true), (disabled, false)] {
        flags.set(
            who.clone(),
            Ok(FlagSnapshot::new([(KEY.into(), FlagValue::Boolean(on))])),
        );
    }
    flags.set(failing.clone(), Err("provider unavailable".into()));
    flags
}

/// Where flags are read, the owner's flag can still turn the feature off;
/// a failed read keeps the setting's on, and off is never overridden.
#[tokio::test]
async fn a_flag_source_can_turn_it_off_but_never_on_past_the_setting() {
    let (enabled, disabled, failing) = (owner("enabled"), owner("disabled"), owner("failing"));
    let feature = TurnFeature::new(
        FeatureSetting::On,
        Some(flags(&enabled, &disabled, &failing)),
        KEY,
    );
    assert!(feature.enabled(&enabled).await);
    assert!(!feature.enabled(&disabled).await);
    assert!(feature.enabled(&failing).await);

    let off = TurnFeature::new(
        FeatureSetting::Off,
        Some(flags(&enabled, &disabled, &failing)),
        KEY,
    );
    assert!(!off.enabled(&enabled).await);
}
