use std::net::IpAddr;

use serde_json::json;

use super::*;

fn hosts() -> Vec<String> {
    vec!["api.example.com".to_owned(), "sso.example.com".to_owned()]
}

#[test]
fn a_public_hostname_is_kept_lowercase_without_a_trailing_dot() {
    assert_eq!(
        normalize_host("API.Example.com.").unwrap(),
        "api.example.com"
    );
}

#[test]
fn ip_literals_localhost_and_private_names_are_refused() {
    for host in [
        "127.0.0.1",
        "10.0.0.5",
        "169.254.169.254",
        "::1",
        "[::1]",
        "127.1",
        "0x7f.1",
        "2130706433",
        "localhost",
        "api.localhost",
        "printer.local",
        "db.internal",
        "router.home.arpa",
        "intranet",
        "",
        "api.example.com:8443",
        "https://api.example.com",
        "api.example.com/path",
        "user@api.example.com",
        "-bad.example.com",
    ] {
        assert!(normalize_host(host).is_err(), "{host} should be refused");
    }
}

#[test]
fn hosts_are_one_to_ten_and_never_repeat() {
    assert!(normalize_hosts(&[]).is_err());
    assert!(normalize_hosts(&["a.example.com".to_owned(), "A.example.com".to_owned()]).is_err());
    let many: Vec<String> = (0..11).map(|i| format!("h{i}.example.com")).collect();
    assert!(normalize_hosts(&many).is_err());
}

#[test]
fn a_token_url_is_https_on_the_api_host_or_a_separate_token_host() {
    let same = check_token_url("https://api.example.com/oauth/token", "api.example.com").unwrap();
    assert_eq!(same.token_host, None);
    let split_sign_in = check_token_url(
        "https://sso.example.com/adfs/oauth2/token",
        "api.example.com",
    )
    .unwrap();
    assert_eq!(split_sign_in.token_host.as_deref(), Some("sso.example.com"));
    assert_eq!(
        split_sign_in.url.as_str(),
        "https://sso.example.com/adfs/oauth2/token"
    );
    // 443 written out is the default port, so the URL names no port.
    let default_port =
        check_token_url("https://sso.example.com:443/token", "api.example.com").unwrap();
    assert_eq!(default_port.url.as_str(), "https://sso.example.com/token");
}

#[test]
fn a_token_url_with_a_login_port_or_query_is_refused() {
    for url in [
        "https://user:pw@sso.example.com/token",
        "https://user@sso.example.com/token",
        "https://:pw@sso.example.com/token",
        "https://sso.example.com:8443/token",
        "https://sso.example.com:80/token",
        "https://sso.example.com/token?x=1",
        "https://sso.example.com/token?",
        "https://sso.example.com/token?resource=https://api.example.com",
        "https://sso.example.com/token#x",
        "http://sso.example.com/token",
        "sso.example.com/token",
    ] {
        assert!(
            check_token_url(url, "api.example.com").is_err(),
            "{url} should be refused"
        );
    }
}

#[test]
fn a_disguised_deny_listed_ip_or_private_token_host_is_refused() {
    for url in crate::test_support::DISGUISED_TOKEN_URLS {
        assert!(
            check_token_url(url, "api.example.com").is_err(),
            "{url} should be refused"
        );
    }
    // A messaging host is told so, in whatever form it was written.
    for url in [
        "https://API.TWILIO.COM/token",
        "https://api.twi\u{ad}lio.com/token",
        "https://api.\u{ff54}\u{ff57}\u{ff49}\u{ff4c}\u{ff49}\u{ff4f}.com/token",
    ] {
        assert_eq!(
            check_token_url(url, "api.example.com").unwrap_err(),
            MESSAGING_HOST_REFUSAL
        );
    }
    for (family, hosts) in crate::test_support::DENIED_HOST_FAMILIES {
        for host in hosts {
            assert_eq!(
                check_token_url(&format!("https://{host}/token"), "api.example.com").unwrap_err(),
                MESSAGING_HOST_REFUSAL,
                "{family}: {host}"
            );
        }
    }
}

#[test]
fn a_call_goes_to_the_first_host_by_default_with_its_query() {
    let query = json!({"page": 2, "active": true, "q": "a b&c"});
    let url = build_url(&hosts(), None, "/v1/loans", query.as_object()).unwrap();
    assert_eq!(
        url.as_str(),
        "https://api.example.com/v1/loans?page=2&active=true&q=a+b%26c"
    );
}

#[test]
fn a_named_host_must_be_one_of_the_connections() {
    let url = build_url(&hosts(), Some("SSO.example.com"), "/x", None).unwrap();
    assert_eq!(url.host_str(), Some("sso.example.com"));
    for host in ["evil.example.net", "127.0.0.1", "localhost", "10.0.0.1"] {
        assert!(matches!(
            build_url(&hosts(), Some(host), "/x", None),
            Err(FetchError::HostNotAllowed(_))
        ));
    }
}

#[test]
fn a_path_is_never_a_url() {
    for path in [
        "https://evil.example.net/x",
        "//evil.example.net/x",
        "evil.example.net/x",
        "/x?y=1",
        "/x#frag",
        "/\\evil.example.net",
        "/a://b",
        "/line\nbreak",
        "",
    ] {
        assert!(
            build_url(&hosts(), None, path, None).is_err(),
            "{path:?} should be refused"
        );
    }
}

#[test]
fn userinfo_or_dot_segments_in_a_path_stay_on_the_host() {
    for path in [
        "/@evil.example.net/x",
        "/../../etc",
        "/%2e%2e/admin",
        "/user:pw@evil.net",
    ] {
        let url = build_url(&hosts(), None, path, None).unwrap();
        assert_eq!(url.host_str(), Some("api.example.com"), "{path}");
        assert!(url.username().is_empty() && url.password().is_none());
    }
}

#[test]
fn messaging_hosts_are_denied_on_dot_boundaries() {
    for host in [
        "api.twilio.com",
        "twilio.com",
        "api.sendgrid.com",
        "api.mailgun.net",
        "rest.nexmo.com",
        "us.sms.api.sinch.com",
        "messaging.bandwidth.com",
        "email.us-east-1.amazonaws.com",
        "email-smtp.us-east-2.amazonaws.com",
        "sns.eu-west-1.amazonaws.com",
        "services.leadconnectorhq.com",
        "api.hubapi.com",
        "a.klaviyo.com",
        "api.telnyx.com",
        "api.plivo.com",
        "rest.messagebird.com",
        "api.nexmo.com",
        "api.vonage.com",
        "api.postmarkapp.com",
        "api.resend.com",
        "mandrillapp.com",
        "api.brevo.com",
        "api.sendinblue.com",
        "sns-fips.us-east-1.amazonaws.com",
    ] {
        assert!(is_messaging_host(host), "{host} should be denied");
    }
    for host in [
        "eviltwilio.com",
        "twilio.com.example.net",
        "api.example.com",
        "s3.us-east-1.amazonaws.com",
        "notsinch.com",
    ] {
        assert!(!is_messaging_host(host), "{host} should not be denied");
    }
}

#[test]
fn only_public_addresses_are_reachable() {
    for address in [
        "127.0.0.1",
        "10.1.2.3",
        "172.16.0.1",
        "192.168.1.1",
        "169.254.169.254",
        "100.64.0.1",
        "0.0.0.0",
        "255.255.255.255",
        "224.0.0.1",
        "198.18.0.1",
        "::1",
        "::",
        "fc00::1",
        "fd12:3456::1",
        "fe80::1",
        "::ffff:127.0.0.1",
        "::ffff:10.0.0.1",
        "64:ff9b::a9fe:a9fe",
        "2002:7f00:1::",
        "2001:db8::1",
    ] {
        let ip: IpAddr = address.parse().unwrap();
        assert!(!is_public_address(ip), "{address} should not be public");
    }
    for address in [
        "93.184.216.34",
        "8.8.8.8",
        "2606:4700::1111",
        "::ffff:8.8.8.8",
    ] {
        let ip: IpAddr = address.parse().unwrap();
        assert!(is_public_address(ip), "{address} should be public");
    }
}

#[test]
fn every_denied_host_family_matches_with_its_subdomains() {
    for (family, hosts) in crate::test_support::DENIED_HOST_FAMILIES {
        for host in hosts {
            assert!(is_messaging_host(host), "{family}: {host}");
        }
    }
    for host in [
        "notgohighlevel.com",
        "pinpoint.example.com",
        "api.aws",
        "s3.us-east-1.api.aws",
    ] {
        assert!(!is_messaging_host(host), "{host} should not be denied");
    }
}
