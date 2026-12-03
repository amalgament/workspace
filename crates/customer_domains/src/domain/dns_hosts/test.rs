use super::*;

fn ns(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| (*name).to_owned()).collect()
}

#[test]
fn nameservers_name_the_dns_host() {
    assert_eq!(
        host_of(&ns(&["ada.ns.cloudflare.com.", "bob.ns.cloudflare.com"])),
        DnsHostKind::Connectable(DnsProvider::Cloudflare)
    );
    assert_eq!(
        host_of(&ns(&["ns1.vercel-dns.com"])),
        DnsHostKind::Connectable(DnsProvider::Vercel)
    );
    assert_eq!(
        host_of(&ns(&["ns1.digitalocean.com"])),
        DnsHostKind::Connectable(DnsProvider::DigitalOcean)
    );
    assert_eq!(
        host_of(&ns(&["ns3.linode.com"])),
        DnsHostKind::Connectable(DnsProvider::Linode)
    );
    assert_eq!(
        host_of(&ns(&["ns51.domaincontrol.com"])),
        DnsHostKind::Manual("GoDaddy")
    );
    assert_eq!(
        host_of(&ns(&["ns-1203.awsdns-22.org"])),
        DnsHostKind::Manual("Amazon Route 53")
    );
    assert_eq!(
        host_of(&ns(&["dns1.registrar-servers.com"])),
        DnsHostKind::Manual("Namecheap")
    );
    assert_eq!(host_of(&ns(&["ns1.example.net"])), DnsHostKind::Unknown);
    assert_eq!(host_of(&[]), DnsHostKind::Unknown);
}

#[test]
fn a_lookalike_nameserver_is_not_the_provider() {
    // Only a name under the provider's own domain counts.
    assert_eq!(
        host_of(&ns(&["ns.cloudflare.com.example.net"])),
        DnsHostKind::Unknown
    );
    assert_eq!(host_of(&ns(&["notlinode.com"])), DnsHostKind::Unknown);
}

#[test]
fn zone_candidates_walk_up_to_two_labels() {
    let host = Hostname::parse("a.b.example.com").expect("hostname");
    assert_eq!(
        zone_candidates(&host),
        vec!["a.b.example.com", "b.example.com", "example.com"]
    );
    let apex = Hostname::parse("example.com").expect("hostname");
    assert_eq!(zone_candidates(&apex), vec!["example.com"]);
}

#[test]
fn providers_round_trip_their_app_slugs() {
    for provider in DNS_PROVIDERS {
        assert_eq!(
            DnsProvider::from_app_slug(provider.app_slug()),
            Some(provider)
        );
    }
    assert_eq!(DnsProvider::from_app_slug("cloudflare"), None);
    assert_eq!(DnsProvider::from_app_slug("hubspot"), None);
}

#[test]
fn the_view_suggests_the_connectable_provider() {
    let host = Hostname::parse("tools.example.com").expect("hostname");
    let view = DnsHostView::new(
        &host,
        Some("example.com".to_owned()),
        ns(&["ada.ns.cloudflare.com"]),
    );
    assert_eq!(view.host_name.as_deref(), Some("Cloudflare"));
    assert_eq!(
        view.provider.map(|provider| provider.app_slug),
        Some("cloudflare_api_key".to_owned())
    );
    assert_eq!(view.connectable.len(), DNS_PROVIDERS.len());

    let manual = DnsHostView::new(
        &host,
        Some("example.com".to_owned()),
        ns(&["ns1.hover.com"]),
    );
    assert_eq!(manual.host_name.as_deref(), Some("Hover"));
    assert_eq!(manual.provider, None);
}
