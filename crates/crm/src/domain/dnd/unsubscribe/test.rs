use std::sync::Mutex;

use uuid::Uuid;

use super::*;

#[derive(Default)]
struct Store {
    saved: Mutex<Vec<([u8; 32], Vec<Uuid>, String)>>,
    applied: Mutex<Vec<[u8; 32]>>,
    fail: bool,
}

impl UnsubscribeStore for Store {
    async fn save(&self, hash: [u8; 32], teams: &[Uuid], address: &str) -> Result<(), DndError> {
        if self.fail {
            return Err(DndError::Storage(anyhow::anyhow!("down")));
        }
        self.saved
            .lock()
            .unwrap()
            .push((hash, teams.to_vec(), address.to_owned()));
        Ok(())
    }

    async fn apply(&self, hash: [u8; 32]) -> Result<bool, DndError> {
        if self.fail {
            return Err(DndError::Storage(anyhow::anyhow!("down")));
        }
        self.applied.lock().unwrap().push(hash);
        Ok(self
            .saved
            .lock()
            .unwrap()
            .iter()
            .any(|(saved, ..)| *saved == hash))
    }
}

const BASE: &str = "https://api.example.test/";

fn token_of(link: &UnsubscribeLink) -> &str {
    link.url.rsplit('/').next().unwrap()
}

#[tokio::test]
async fn a_link_stores_only_the_hash_and_the_normalized_address() {
    let store = Store::default();
    let team = Uuid::new_v4();
    let link = issue(&store, BASE, &[team], "Pat <PAT@Example.com>")
        .await
        .unwrap()
        .unwrap();
    assert!(
        link.url
            .starts_with("https://api.example.test/unsubscribe/mun_")
    );
    let token = token_of(&link);
    assert!(well_formed(token), "{token}");
    let saved = store.saved.lock().unwrap();
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].0, token_hash(token));
    assert_eq!(saved[0].1, vec![team]);
    assert_eq!(saved[0].2, "pat@example.com");
    // The URL carries no address, team or anything derived from them.
    assert!(!link.url.contains("pat"));
    assert!(!link.url.contains(&team.to_string()));
}

#[tokio::test]
async fn every_link_is_different() {
    let store = Store::default();
    let team = [Uuid::new_v4()];
    let one = issue(&store, BASE, &team, "a@b.co").await.unwrap().unwrap();
    let two = issue(&store, BASE, &team, "a@b.co").await.unwrap().unwrap();
    assert_ne!(one, two);
}

#[tokio::test]
async fn no_link_without_a_team_an_address_or_https() {
    let store = Store::default();
    let team = [Uuid::new_v4()];
    assert!(issue(&store, BASE, &[], "a@b.co").await.unwrap().is_none());
    assert!(
        issue(&store, BASE, &team, "not an address")
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        issue(&store, "http://api.example.test", &team, "a@b.co")
            .await
            .unwrap()
            .is_none()
    );
    assert!(store.saved.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_storage_failure_on_issue_is_an_error() {
    let store = Store {
        fail: true,
        ..Store::default()
    };
    assert!(
        issue(&store, BASE, &[Uuid::new_v4()], "a@b.co")
            .await
            .is_err()
    );
}

#[tokio::test]
async fn redeeming_applies_the_hash_and_unknown_tokens_look_the_same() {
    let store = Store::default();
    let link = issue(&store, BASE, &[Uuid::new_v4()], "a@b.co")
        .await
        .unwrap()
        .unwrap();
    let token = token_of(&link).to_owned();
    redeem(&store, &token).await.unwrap();
    redeem(&store, &token).await.unwrap();
    // A token of the right shape nobody issued: same answer.
    let stranger = format!("{TOKEN_PREFIX}{}", "A".repeat(43));
    redeem(&store, &stranger).await.unwrap();
    let applied = store.applied.lock().unwrap();
    assert_eq!(
        *applied,
        vec![
            token_hash(&token),
            token_hash(&token),
            token_hash(&stranger)
        ]
    );
}

#[tokio::test]
async fn malformed_tokens_are_never_looked_up() {
    let store = Store::default();
    for token in [
        "",
        "mun_",
        "mun_short",
        "nope_AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
        &format!("{TOKEN_PREFIX}{}", "A".repeat(44)),
        &format!("{TOKEN_PREFIX}{}%", "A".repeat(42)),
    ] {
        redeem(&store, token).await.unwrap();
    }
    assert!(store.applied.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_storage_failure_on_redeem_is_an_error_so_the_client_retries() {
    let store = Store {
        fail: true,
        ..Store::default()
    };
    let token = format!("{TOKEN_PREFIX}{}", "A".repeat(43));
    assert!(redeem(&store, &token).await.is_err());
}

#[test]
fn only_a_message_to_one_person_gets_a_link() {
    assert_eq!(
        single_recipient(["Pat <pat@example.com>"]),
        Some("pat@example.com".to_owned())
    );
    // The same person twice is still one person.
    assert_eq!(
        single_recipient(["pat@example.com", "PAT@example.com"]),
        Some("pat@example.com".to_owned())
    );
    assert_eq!(single_recipient(["a@example.com", "b@example.com"]), None);
    assert_eq!(single_recipient(Vec::<&str>::new()), None);
    // An unreadable recipient could be anyone: no link.
    assert_eq!(single_recipient(["a@example.com", "someone"]), None);
}

#[test]
fn footers_go_at_the_end_or_inside_the_body() {
    let link = UnsubscribeLink {
        url: "https://api.example.test/unsubscribe/mun_x".to_owned(),
    };
    let text = with_footer("Hello\n\n", false, &link);
    assert_eq!(
        text,
        "Hello\n\n--\nTo stop receiving these emails, unsubscribe: https://api.example.test/unsubscribe/mun_x\n"
    );
    let html = with_footer("<html><body><p>Hi</p></BODY></html>", true, &link);
    assert!(html.starts_with("<html><body><p>Hi</p><p style="), "{html}");
    assert!(html.ends_with("</p></BODY></html>"), "{html}");
    assert!(html.contains("href=\"https://api.example.test/unsubscribe/mun_x\""));
    let bare = with_footer("<p>Hi</p>", true, &link);
    assert!(bare.starts_with("<p>Hi</p><p style="));
    assert_eq!(
        link.header(),
        "<https://api.example.test/unsubscribe/mun_x>"
    );
}

#[test]
fn only_a_public_https_base_makes_links() {
    assert_eq!(
        public_base(Some("https://console.example.test/agent-harness/")),
        Some("https://console.example.test/agent-harness".to_owned())
    );
    for raw in [
        None,
        Some(""),
        Some("   "),
        // The harness's in-network address: no mail client reaches it.
        Some("http://agent-harness-service:8080"),
        Some("https://"),
        Some("https:///agent-harness"),
        Some("https://a.test/agent harness"),
        Some("https://a.test/x?y=1"),
    ] {
        assert_eq!(public_base(raw), None, "{raw:?}");
    }
}

#[tokio::test]
async fn a_link_lives_below_the_public_route() {
    let store = Store::default();
    let base = public_base(Some("https://console.example.test/agent-harness")).unwrap();
    let link = issue(&store, &base, &[Uuid::new_v4()], "a@b.co")
        .await
        .unwrap()
        .unwrap();
    assert!(
        link.url
            .starts_with("https://console.example.test/agent-harness/unsubscribe/mun_"),
        "{}",
        link.url
    );
}
