use super::*;

#[test]
fn an_unset_provider_keeps_the_default() {
    for unset in [None, Some(""), Some("   ")] {
        assert_eq!(
            SandboxProvider::from_setting(unset).expect("unset is valid"),
            SandboxProvider::Unchanged
        );
    }
}

#[test]
fn the_three_providers_are_named() {
    for (name, provider) in [
        ("daytona", SandboxProvider::Daytona),
        ("local", SandboxProvider::Local),
        ("agent37", SandboxProvider::Agent37),
        (" agent37 ", SandboxProvider::Agent37),
    ] {
        assert_eq!(
            SandboxProvider::from_setting(Some(name)).expect("a known name is valid"),
            provider
        );
    }
}

/// A typo must not quietly select the default provider.
#[test]
fn an_unknown_provider_is_a_startup_error() {
    for unknown in ["Agent37", "agent-37", "docker", "e2b"] {
        assert!(
            SandboxProvider::from_setting(Some(unknown)).is_err(),
            "{unknown:?} should be refused"
        );
    }
}

/// With `SANDBOX_PROVIDER` unset (or naming the provider the default already
/// is) the harness never selects agent37, whatever the local flag says.
#[test]
fn an_unset_provider_never_selects_agent37() {
    for (setting, local) in [
        (None, false),
        (None, true),
        (Some(""), false),
        (Some("daytona"), false),
        (Some("local"), true),
    ] {
        assert!(
            !selects_agent37(setting, local).expect("valid"),
            "{setting:?} local={local}"
        );
    }
    assert!(selects_agent37(Some("agent37"), false).expect("valid"));
}

/// Where AI is prepaid only agent37 sandbox time is charged, so a provider
/// that would serve customers unbilled stops the service; local development
/// without prepaid AI is unaffected.
#[test]
fn prepaid_ai_refuses_unbilled_sandbox_providers() {
    // prepaid, agent37, local Docker, Daytona with a key
    assert!(refuse_unbilled_sandboxes(true, false, true, false).is_err());
    assert!(refuse_unbilled_sandboxes(true, false, false, true).is_err());
    assert!(refuse_unbilled_sandboxes(true, true, false, false).is_ok());
    assert!(refuse_unbilled_sandboxes(true, false, false, false).is_ok());
    assert!(refuse_unbilled_sandboxes(false, false, true, true).is_ok());
}

/// A runner sits idle 10 minutes unless configured, never more than 30, and
/// a value that is not a whole number in range stops startup.
#[test]
fn runner_idle_minutes_default_to_ten_and_are_capped_at_thirty() {
    assert_eq!(
        runner_idle_minutes(None).expect("unset"),
        DEFAULT_RUNNER_IDLE_MINUTES
    );
    assert_eq!(DEFAULT_RUNNER_IDLE_MINUTES, 10);
    assert_eq!(runner_idle_minutes(Some(" ")).expect("blank"), 10);
    assert_eq!(runner_idle_minutes(Some("1")).expect("one"), 1);
    assert_eq!(runner_idle_minutes(Some("30")).expect("thirty"), 30);
    for bad in ["0", "31", "-1", "1.5", "ten"] {
        assert!(runner_idle_minutes(Some(bad)).is_err(), "{bad}");
    }
}

/// Runners dial the public https egress site, never the in-network address.
#[test]
fn runners_need_the_https_egress_site() {
    assert_eq!(
        runner_egress_base_url(Some("https://egress.example.invalid/")).expect("https"),
        "https://egress.example.invalid"
    );
    for bad in [None, Some(""), Some("http://agent-harness-service:8102")] {
        assert!(runner_egress_base_url(bad).is_err(), "{bad:?}");
    }
}
