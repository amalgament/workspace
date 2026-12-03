use super::*;

fn settings(pairs: &[(&'static str, &str)]) -> GhlSettings {
    let pairs: Vec<(&'static str, String)> = pairs
        .iter()
        .map(|(var, value)| (*var, (*value).to_owned()))
        .collect();
    GhlSettings::from_lookup(|var| {
        pairs
            .iter()
            .find(|(name, _)| *name == var)
            .map(|(_, value)| value.clone())
    })
}

#[test]
fn nothing_set_is_the_slow_default() {
    assert_eq!(settings(&[]), GhlSettings::default());
    assert_eq!(settings(&[]).interval, Duration::from_millis(500));
}

#[test]
fn the_pace_can_be_slowed_and_a_typo_keeps_the_default() {
    assert_eq!(
        settings(&[(INTERVAL_VAR, "1000")]).interval,
        Duration::from_secs(1)
    );
    assert_eq!(settings(&[(INTERVAL_VAR, "fast")]), GhlSettings::default());
}

#[test]
fn the_pace_never_goes_under_the_floor() {
    assert_eq!(settings(&[(INTERVAL_VAR, "0")]).interval, MIN_INTERVAL);
    assert_eq!(settings(&[(INTERVAL_VAR, "50")]).interval, MIN_INTERVAL);
}

/// What a read copies is the person's choice per import, never a
/// deployment's: the old switches are gone, so setting them changes nothing.
#[test]
fn copy_choices_are_not_deployment_settings() {
    let set = settings(&[
        ("GHL_IMPORT_DRY_RUN", "false"),
        ("GHL_IMPORT_CUSTOM_FIELDS", "contact.loan_amount"),
        ("GHL_IMPORT_NOTES_AND_TASKS", "true"),
    ]);
    assert_eq!(set, GhlSettings::default());
}
