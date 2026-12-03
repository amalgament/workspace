use uuid::uuid;

use super::*;
use crate::domain::fakes::{MemoryHosts, MemoryStore};

const TEAM: Uuid = uuid!("a0000000-0000-0000-0000-00000000000a");

fn user(email: &str) -> MacroUserIdStr<'static> {
    MacroUserIdStr::try_from_email(email).expect("user")
}

#[test]
fn a_connected_hostname_proves_its_parent_domain_unless_shared() {
    assert_eq!(proven_domain("tools.example.com"), "example.com");
    assert_eq!(proven_domain("Tools.Example.co.uk."), "example.co.uk");
    assert_eq!(proven_domain("example.com"), "example.com");
    assert_eq!(proven_domain("tools.example.co.uk"), "example.co.uk");
    assert_eq!(proven_domain("example.co.uk"), "example.co.uk");
    assert_eq!(proven_domain("shop.vercel.app"), "shop.vercel.app");
    assert_eq!(proven_domain("me.wixsite.com"), "me.wixsite.com");
    assert!(within("www.example.com", "example.com"));
    assert!(within("example.com", "example.com"));
    assert!(!within("badexample.com", "example.com"));
    assert_eq!(site_of("WWW.Example.com."), "example.com");
}

#[test]
fn the_public_suffix_list_decides_what_a_name_proves() {
    // Under an ordinary suffix, a connected name proves its registrable
    // domain, however deep it is.
    assert_eq!(proven_domain("a.b.example.com.au"), "example.com.au");
    assert_eq!(registrable("shop.example.co.uk"), "example.co.uk");
    // A private suffix on the list (a provider's shared domain) proves only
    // the name itself, even for providers not on our own list.
    assert_eq!(
        proven_domain("mine.s3.amazonaws.com"),
        "mine.s3.amazonaws.com"
    );
    assert!(!within(
        "theirs.s3.amazonaws.com",
        &proven_domain("mine.s3.amazonaws.com")
    ));
    assert_eq!(proven_domain("deep.mine.github.io"), "deep.mine.github.io");
}

#[test]
fn only_public_website_names_may_be_visited() {
    for refused in [
        "127.0.0.1",
        "10.0.0.8",
        "169.254.169.254",
        "[::1]",
        "localhost",
        "app.localhost",
        "metadata.google.internal",
        "metadata.example.com",
        "printer.lan",
        "nas.local",
        "router.home",
        "intranet",
        "example.notarealsuffix",
        "under_score.example.com",
    ] {
        assert!(public_host(refused).is_err(), "{refused}");
    }
    assert_eq!(public_host("WWW.Example.com.").unwrap(), "www.example.com");
    assert_eq!(
        public_host("shop.example.co.uk").unwrap(),
        "shop.example.co.uk"
    );
}

#[tokio::test]
async fn a_site_on_a_connected_domain_is_allowed_and_logged() {
    let hosts = MemoryHosts {
        connected: vec!["tools.example.com".to_owned()],
        ..MemoryHosts::default()
    };
    let store = MemoryStore::default();
    let proof = check(
        &hosts,
        &store,
        TEAM,
        &user("ada@other.com"),
        "www.example.com",
        false,
    )
    .await
    .expect("allowed");
    assert_eq!(
        proof.proof,
        OwnershipProof::ConnectedDomain {
            hostname: "tools.example.com".to_owned()
        }
    );
    assert_eq!(proof.domain, "example.com");
    assert!(proof.covers("shop.example.com"));
    assert!(!proof.covers("example.net"));
    let checks = store.checks.lock().unwrap();
    assert_eq!(checks.len(), 1);
    assert_eq!(checks[0].outcome, "connected_domain");
    assert_eq!(checks[0].host, "www.example.com");
}

#[tokio::test]
async fn a_shared_host_proves_nothing_about_its_neighbors() {
    let hosts = MemoryHosts {
        connected: vec!["mine.vercel.app".to_owned()],
        ..MemoryHosts::default()
    };
    let store = MemoryStore::default();
    let refused = check(
        &hosts,
        &store,
        TEAM,
        &user("ada@other.com"),
        "theirs.vercel.app",
        true,
    )
    .await;
    assert!(matches!(refused, Err(CheckError::NotOwned(_))));
}

#[tokio::test]
async fn a_refusal_names_the_txt_record_and_the_record_then_allows_it() {
    let hosts = MemoryHosts::default();
    let store = MemoryStore::default();
    let Err(CheckError::NotOwned(refusal)) = check(
        &hosts,
        &store,
        TEAM,
        &user("ada@gmail.com"),
        "www.example.com",
        true,
    )
    .await
    else {
        panic!("a site with no proof is refused");
    };
    let record = refusal.record.expect("the record to add");
    assert_eq!(record.name, "_amalgament-site.example.com");
    assert!(record.value.starts_with(TXT_PREFIX));

    hosts
        .txt
        .lock()
        .unwrap()
        .insert(record.name.clone(), vec![format!("\"{}\"", record.value)]);
    let proof = check(
        &hosts,
        &store,
        TEAM,
        &user("ada@gmail.com"),
        "example.com",
        false,
    )
    .await
    .expect("allowed by the record");
    assert_eq!(proof.proof, OwnershipProof::DnsRecord);
    let outcomes: Vec<_> = store
        .checks
        .lock()
        .unwrap()
        .iter()
        .map(|check| check.outcome)
        .collect();
    assert_eq!(outcomes, ["refused", "dns_record"]);
}

#[tokio::test]
async fn the_email_domain_counts_only_when_the_person_confirms_and_it_is_not_free_mail() {
    let hosts = MemoryHosts::default();
    let store = MemoryStore::default();
    let owner = user("ada@example.com");

    let unconfirmed = check(&hosts, &store, TEAM, &owner, "www.example.com", false).await;
    let Err(CheckError::NotOwned(refusal)) = unconfirmed else {
        panic!("not confirmed");
    };
    assert!(refusal.reason.contains("confirm"));

    let proof = check(&hosts, &store, TEAM, &owner, "www.example.com", true)
        .await
        .expect("confirmed on the email's domain");
    assert_eq!(proof.proof, OwnershipProof::EmailDomain);

    let elsewhere = check(&hosts, &store, TEAM, &owner, "www.example.org", true).await;
    assert!(matches!(elsewhere, Err(CheckError::NotOwned(_))));

    let free_mail = check(
        &hosts,
        &store,
        TEAM,
        &user("ada@gmail.com"),
        "gmail.com",
        true,
    )
    .await;
    assert!(matches!(free_mail, Err(CheckError::NotOwned(_))));
}
