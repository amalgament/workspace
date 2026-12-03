use std::sync::atomic::{AtomicU8, Ordering};

use feature_flags::{FlagSnapshot, FlagValue};

use super::*;

fn flags(value: Option<FlagValue>) -> FlagSnapshot {
    FlagSnapshot::new(value.map(|value| (AI_RUNTIME_FLAG.to_owned(), value)))
}

#[test]
fn the_flag_picks_the_runtime_and_anything_else_is_inmem() {
    let variant = |v: &str| flags(Some(FlagValue::Variant(v.to_owned())));
    assert_eq!(
        AiRuntime::from_snapshot(&variant("opencode")),
        AiRuntime::Opencode
    );
    assert_eq!(
        AiRuntime::from_snapshot(&variant("inmem")),
        AiRuntime::Inmem
    );
    assert_eq!(
        AiRuntime::from_snapshot(&variant("claude")),
        AiRuntime::Inmem
    );
    assert_eq!(
        AiRuntime::from_snapshot(&flags(Some(FlagValue::Boolean(true)))),
        AiRuntime::Inmem
    );
    assert_eq!(AiRuntime::from_snapshot(&flags(None)), AiRuntime::Inmem);
}

/// A runner claim that fails its first `failures` calls.
struct Claims {
    failures: u8,
    calls: AtomicU8,
}

impl Claims {
    fn failing(failures: u8) -> Self {
        Self {
            failures,
            calls: AtomicU8::new(0),
        }
    }
}

impl RunnerClaim for Claims {
    type Runner = u8;
    type Err = &'static str;

    async fn claim(&self) -> Result<u8, &'static str> {
        let call = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
        if call <= self.failures {
            Err("guest_agent_unreachable")
        } else {
            Ok(call)
        }
    }
}

#[tokio::test]
async fn inmem_never_claims_a_runner() {
    let claims = Claims::failing(0);
    assert!(matches!(
        route_turn(AiRuntime::Inmem, &claims).await,
        RuntimeRoute::Inmem
    ));
    assert_eq!(claims.calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn opencode_uses_the_first_claim() {
    let claims = Claims::failing(0);
    assert!(matches!(
        route_turn(AiRuntime::Opencode, &claims).await,
        RuntimeRoute::Opencode(1)
    ));
}

#[tokio::test]
async fn a_failed_claim_is_retried_once() {
    let claims = Claims::failing(1);
    assert!(matches!(
        route_turn(AiRuntime::Opencode, &claims).await,
        RuntimeRoute::Opencode(2)
    ));
}

#[tokio::test]
async fn two_failed_claims_fall_back_to_inmem() {
    let claims = Claims::failing(2);
    assert!(matches!(
        route_turn(AiRuntime::Opencode, &claims).await,
        RuntimeRoute::Fallback
    ));
    assert_eq!(claims.calls.load(Ordering::SeqCst), RUNNER_CLAIM_ATTEMPTS);
}

#[test]
fn the_host_setting_puts_listed_owners_or_everyone_on_opencode() {
    let unset = RuntimeSetting::parse(None, None).unwrap();
    assert_eq!(unset.decides("macro|a@example.com"), None);
    assert!(!unset.names_anyone());

    let listed = RuntimeSetting::parse(Some(" inmem "), Some("macro|A@example.com, ,macro|b@example.com")).unwrap();
    assert_eq!(listed.decides("macro|a@example.com"), Some(AiRuntime::Opencode));
    assert_eq!(listed.decides("macro|B@EXAMPLE.com"), Some(AiRuntime::Opencode));
    assert_eq!(listed.decides("macro|c@example.com"), None);
    assert!(listed.names_anyone());

    let everyone = RuntimeSetting::parse(Some("opencode"), None).unwrap();
    assert_eq!(everyone.decides("macro|c@example.com"), Some(AiRuntime::Opencode));
}

#[test]
fn a_bad_host_setting_is_refused() {
    assert_eq!(
        RuntimeSetting::parse(Some("claude"), None),
        Err(RuntimeSettingError::UnknownDefault("claude".to_owned()))
    );
    assert!(matches!(
        RuntimeSetting::parse(None, Some("someone@example.com")),
        Err(RuntimeSettingError::NotAUserId(_))
    ));
}
