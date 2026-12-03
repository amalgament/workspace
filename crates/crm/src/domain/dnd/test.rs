use std::sync::Mutex;

use macro_user_id::cowlike::CowLike;

use super::*;

#[test]
fn emails_are_lowercased_and_trimmed_and_must_be_emails() {
    assert_eq!(
        normalize_email("  Pat@Example.COM "),
        Some("pat@example.com".into())
    );
    for wrapped in [
        "<pat@example.com>",
        "Pat <Pat@Example.com>",
        "mailto:pat@example.com",
        "<mailto:pat@example.com>",
    ] {
        assert_eq!(
            normalize_email(wrapped),
            Some("pat@example.com".into()),
            "{wrapped}"
        );
    }
    for bad in [
        "",
        "pat",
        "@example.com",
        "pat@localhost",
        "pat @example.com",
    ] {
        assert_eq!(normalize_email(bad), None, "{bad}");
    }
}

#[test]
fn phones_are_e164() {
    for (raw, want) in [
        ("+1 (555) 010-0001", "+15550100001"),
        ("555.010.0001", "+15550100001"),
        ("15550100001", "+15550100001"),
        ("+44 20 7946 0958", "+442079460958"),
        ("0044 20 7946 0958", "+442079460958"),
    ] {
        assert_eq!(normalize_phone(raw).as_deref(), Some(want), "{raw}");
    }
    for bad in ["", "12345", "0207 946 0958", "+1234567890123456"] {
        assert_eq!(normalize_phone(bad), None, "{bad}");
    }
}

/// An import only makes a state stricter or known: it never clears a block
/// and never turns allowed back to unknown.
#[test]
fn an_import_only_makes_a_state_stricter_or_known() {
    use DndState::{Allowed, Blocked, Unknown};
    for (current, read, want) in [
        (Unknown, Blocked, Blocked),
        (Unknown, Allowed, Allowed),
        (Unknown, Unknown, Unknown),
        (Allowed, Blocked, Blocked),
        (Allowed, Unknown, Allowed),
        (Allowed, Allowed, Allowed),
        (Blocked, Allowed, Blocked),
        (Blocked, Unknown, Blocked),
    ] {
        assert_eq!(
            current.after_import(read),
            want,
            "{current:?} then {read:?}"
        );
    }
}

/// Mutation guard: unknown holds a send exactly as blocked does.
#[test]
fn unknown_holds_a_send_like_blocked() {
    assert!(DndState::Unknown.holds());
    assert!(DndState::Blocked.holds());
    assert!(!DndState::Allowed.holds());
}

#[derive(Default)]
struct Fake {
    teams: Vec<Uuid>,
    held: Vec<(ContactChannel, String)>,
    any: bool,
    fail: bool,
    asked: Mutex<Vec<String>>,
}

impl DndRepo for Fake {
    async fn teams_of(&self, _: &MacroUserIdStr<'_>) -> Result<Vec<Uuid>, DndError> {
        if self.fail {
            return Err(DndError::Storage(anyhow::anyhow!("down")));
        }
        Ok(self.teams.clone())
    }

    async fn held(
        &self,
        _: &[Uuid],
        channel: ContactChannel,
        addresses: &[String],
    ) -> Result<Vec<String>, DndError> {
        self.asked.lock().unwrap().extend(addresses.iter().cloned());
        Ok(addresses
            .iter()
            .filter(|address| self.held.contains(&(channel, (*address).clone())))
            .cloned()
            .collect())
    }

    async fn holds_any(&self, _: &[Uuid]) -> Result<bool, DndError> {
        Ok(self.any)
    }

    async fn record_import(
        &self,
        _: Uuid,
        _: Option<Uuid>,
        _: &str,
        _: &[(AddressKind, String, ContactChannel, DndState)],
        _: &str,
    ) -> Result<u64, DndError> {
        unreachable!("the gate never writes")
    }

    async fn set_by_person(
        &self,
        _: Uuid,
        _: &MacroUserIdStr<'_>,
        _: AddressKind,
        _: &str,
        _: ContactChannel,
        _: DndState,
    ) -> Result<(), DndError> {
        unreachable!("the gate never writes")
    }

    async fn states(
        &self,
        _: Uuid,
        _: &[(AddressKind, String)],
    ) -> Result<Vec<StoredDnd>, DndError> {
        unreachable!("the gate reads held addresses only")
    }
}

fn sender() -> MacroUserIdStr<'static> {
    MacroUserIdStr::parse_from_str("macro|sender@example.com")
        .unwrap()
        .into_owned()
}

fn recipients(list: &[&str]) -> Vec<String> {
    list.iter().map(|each| (*each).to_owned()).collect()
}

/// A send naming any held recipient is refused whole, naming every held
/// recipient as the caller gave them; anyone the team does not hold passes.
#[tokio::test]
async fn a_held_recipient_refuses_the_whole_send_and_is_named() {
    let gate = DndGate::new(Fake {
        teams: vec![Uuid::now_v7()],
        held: vec![(ContactChannel::Email, "held@example.com".into())],
        any: true,
        ..Fake::default()
    });
    let to = recipients(&["Held@Example.com", "free@example.com"]);
    assert_eq!(
        gate.check(&sender(), ContactChannel::Email, &to).await,
        Err(Refusal::Held {
            channel: ContactChannel::Email,
            addresses: vec!["Held@Example.com".into()],
        })
    );
    assert_eq!(
        gate.check(
            &sender(),
            ContactChannel::Email,
            &recipients(&["free@example.com"])
        )
        .await,
        Ok(())
    );
    // Held on email says nothing of SMS.
    assert_eq!(
        gate.check(
            &sender(),
            ContactChannel::Sms,
            &recipients(&["+15550100001"])
        )
        .await,
        Ok(())
    );
}

/// The gate fails closed: when it cannot answer, the send is refused.
#[tokio::test]
async fn the_gate_refuses_when_it_cannot_answer() {
    let gate = DndGate::new(Fake {
        fail: true,
        ..Fake::default()
    });
    assert_eq!(
        gate.check(
            &sender(),
            ContactChannel::Email,
            &recipients(&["a@example.com"])
        )
        .await,
        Err(Refusal::Unchecked)
    );
}

/// An address that cannot be read is held only when the team holds anyone,
/// and a sender on no team is never held.
#[tokio::test]
async fn an_unreadable_address_is_held_only_where_anyone_is_held() {
    let holding = DndGate::new(Fake {
        teams: vec![Uuid::now_v7()],
        any: true,
        ..Fake::default()
    });
    assert!(matches!(
        holding
            .check(&sender(), ContactChannel::Sms, &recipients(&["call me"]))
            .await,
        Err(Refusal::Held { .. })
    ));
    let empty = DndGate::new(Fake {
        teams: vec![Uuid::now_v7()],
        ..Fake::default()
    });
    assert_eq!(
        empty
            .check(&sender(), ContactChannel::Sms, &recipients(&["call me"]))
            .await,
        Ok(())
    );
    let teamless = DndGate::new(Fake::default());
    assert_eq!(
        teamless
            .check(
                &sender(),
                ContactChannel::Email,
                &recipients(&["a@example.com"])
            )
            .await,
        Ok(())
    );
}

/// A worker's call naming a held recipient is refused even when its name
/// does not look like a send; an agent's plain check still lets it through,
/// as before.
#[tokio::test]
async fn a_reaching_call_naming_a_held_recipient_is_refused() {
    let gate = DndGate::new(Fake {
        teams: vec![Uuid::now_v7()],
        held: vec![(ContactChannel::Email, "held@example.com".into())],
        any: true,
        ..Fake::default()
    });
    let note = serde_json::json!({"email": "held@example.com", "body": "hello"});
    assert!(
        gate.check_reaching_call(&sender(), "hubspot:HUBSPOT_CREATE_NOTE", &note)
            .await
            .is_err()
    );
    assert_eq!(
        gate.check_call(&sender(), "hubspot:HUBSPOT_CREATE_NOTE", &note)
            .await,
        Ok(())
    );
    assert_eq!(
        gate.check_reaching_call(
            &sender(),
            "hubspot:HUBSPOT_CREATE_NOTE",
            &serde_json::json!({"email": "free@example.com"})
        )
        .await,
        Ok(())
    );
}

/// A worker's refusal says how many are held, never who: no email-shaped
/// or phone-shaped value reaches the run output.
#[tokio::test]
async fn a_reaching_refusal_names_nobody() {
    let gate = DndGate::new(Fake {
        teams: vec![Uuid::now_v7()],
        held: vec![
            (ContactChannel::Email, "held@example.com".into()),
            (ContactChannel::Email, "other@example.com".into()),
        ],
        any: true,
        ..Fake::default()
    });
    let refusal = gate
        .check_reaching_call(
            &sender(),
            "custom_connection:SEND_EMAIL",
            &serde_json::json!({"to_email": ["held@example.com", "other@example.com"]}),
        )
        .await
        .unwrap_err();
    assert_eq!(
        refusal,
        "Nothing was sent. 2 people on this change can't be contacted."
    );
    assert!(!refusal.contains('@'));
    assert!(refusal.chars().filter(char::is_ascii_digit).count() < 5);
    // An agent's own check still names who, as before.
    let named = gate
        .check(
            &sender(),
            ContactChannel::Email,
            &["held@example.com".to_owned()],
        )
        .await
        .unwrap_err();
    assert!(named.to_string().contains("held@example.com"));
}
