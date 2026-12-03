//! Which hosts a connection may call, and the URL of one call. A host is an
//! exact public DNS name: never an IP literal, `localhost` or a private
//! suffix. Where a name resolves is checked again when the call connects
//! ([`is_public_address`]), so a name pointed at a private address is
//! refused too.

#[cfg(test)]
mod test;

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use serde_json::Value;
use url::Url;

use super::models::{FetchError, MAX_HOSTS};

/// Hosts of messaging, email and telephony APIs, which a custom connection
/// may not reach: sending messages to people goes through the workspace's
/// own checked paths, never a pasted login (no texting at launch). Matched
/// by suffix on dot boundaries; `*` stands for exactly one label.
pub const MESSAGING_HOST_SUFFIXES: [&str; 49] = [
    "twilio.com",
    "sendgrid.com",
    "sendgrid.net",
    "mailgun.net",
    "mailgun.org",
    "postmarkapp.com",
    "telnyx.com",
    "plivo.com",
    "messagebird.com",
    "nexmo.com",
    "vonage.com",
    "sinch.com",
    "bandwidth.com",
    "email.*.amazonaws.com",
    "email-smtp.*.amazonaws.com",
    "sns.*.amazonaws.com",
    "sns-fips.*.amazonaws.com",
    "email-fips.*.amazonaws.com",
    "resend.com",
    "mandrillapp.com",
    "brevo.com",
    "sendinblue.com",
    "klaviyo.com",
    "leadconnectorhq.com",
    "hubapi.com",
    "mailchimp.com",
    "sparkpost.com",
    "mailjet.com",
    "elasticemail.com",
    "smtp2go.com",
    "messente.com",
    "clicksend.com",
    // HighLevel: connected through the catalog, never a custom connection.
    "gohighlevel.com",
    "msgsndr.com",
    "ringcentral.com",
    "openphone.com",
    "dialpad.com",
    "aircall.io",
    "textmagic.com",
    "simpletexting.com",
    "infobip.com",
    "esendex.com",
    "mailersend.com",
    "zeptomail.com",
    // AWS dual-stack email and notification names.
    "email.*.api.aws",
    "sns.*.api.aws",
    // AWS End User Messaging (SMS and voice) and Pinpoint.
    "sms-voice.*.amazonaws.com",
    "sms-voice.pinpoint.*.amazonaws.com",
    "pinpoint.*.amazonaws.com",
];

/// What a refused messaging host is told.
pub const MESSAGING_HOST_REFUSAL: &str =
    "Sending messages through this app isn't available from a custom connection.";

/// Whether `host` (normalized) is a messaging, email or telephony API.
pub fn is_messaging_host(host: &str) -> bool {
    let labels: Vec<&str> = host.split('.').collect();
    MESSAGING_HOST_SUFFIXES.iter().any(|pattern| {
        let wanted: Vec<&str> = pattern.split('.').collect();
        if wanted.len() > labels.len() {
            return false;
        }
        let tail = &labels[labels.len() - wanted.len()..];
        tail.iter()
            .zip(&wanted)
            .all(|(label, want)| *want == "*" || label == want)
    })
}

/// Longest path of one call, in bytes.
pub const MAX_PATH_BYTES: usize = 2048;
/// Most query parameters of one call.
pub const MAX_QUERY_PARAMS: usize = 50;

/// Name suffixes that only make sense inside a private network.
const PRIVATE_SUFFIXES: [&str; 7] = [
    "localhost",
    "local",
    "localdomain",
    "internal",
    "intranet",
    "lan",
    "home.arpa",
];

/// `host` as it is stored: lowercase, without a trailing dot, once it is a
/// public DNS name. The text says what is wrong otherwise.
pub fn normalize_host(host: &str) -> Result<String, String> {
    let host = host.trim().trim_end_matches('.').to_ascii_lowercase();
    if host.is_empty() || host.len() > 253 {
        return Err("a host is 1 to 253 characters".to_owned());
    }
    if host.parse::<IpAddr>().is_ok() || host.starts_with('[') {
        return Err(format!("{host} is an IP address; use the API's hostname"));
    }
    if !host
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '.')
    {
        return Err(format!(
            "{host} is not a hostname (letters, digits, dots and dashes only; no scheme, port or path)"
        ));
    }
    let labels: Vec<&str> = host.split('.').collect();
    if labels.len() < 2 {
        return Err(format!("{host} is not a public hostname"));
    }
    if labels.iter().any(|label| {
        label.is_empty() || label.len() > 63 || label.starts_with('-') || label.ends_with('-')
    }) {
        return Err(format!("{host} is not a valid hostname"));
    }
    // A name whose last label is numeric (`127.1`, `0x7f.1`) is an address
    // some resolvers accept; no public name ends that way.
    if labels
        .last()
        .is_some_and(|tld| tld.chars().all(|c| c.is_ascii_digit()) || tld.starts_with("0x"))
    {
        return Err(format!("{host} is an IP address; use the API's hostname"));
    }
    if PRIVATE_SUFFIXES
        .iter()
        .any(|suffix| host == *suffix || host.ends_with(&format!(".{suffix}")))
    {
        return Err(format!("{host} is a private hostname"));
    }
    Ok(host)
}

/// A connection's hosts as stored: each normalized, no repeats, 1 to
/// [`MAX_HOSTS`].
pub fn normalize_hosts(hosts: &[String]) -> Result<Vec<String>, String> {
    if hosts.is_empty() || hosts.len() > MAX_HOSTS {
        return Err(format!("a connection allows 1 to {MAX_HOSTS} hosts"));
    }
    let mut normalized: Vec<String> = Vec::with_capacity(hosts.len());
    for host in hosts {
        let host = normalize_host(host)?;
        if normalized.contains(&host) {
            return Err(format!("{host} is listed twice"));
        }
        normalized.push(host);
    }
    Ok(normalized)
}

/// A checked OAuth token URL: where the sign-in is sent, and its host when
/// that is not the API host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenUrl {
    /// The URL, with its host normalized.
    pub url: Url,
    /// The token host, when it is not the API host. Used only for the token
    /// request: never a host a call may go to.
    pub token_host: Option<String>,
}

/// A token URL as stored, once it is plain https with no login, port, query
/// or fragment, on `api_host` or on a separate public host. The host is
/// held to the API host's rules after the URL's own normalization
/// (lowercase, IDNA mapping, no trailing dot), so a deny-listed host written
/// in another form is still refused.
pub fn check_token_url(token_url: &str, api_host: &str) -> Result<TokenUrl, String> {
    let mut url =
        Url::parse(token_url.trim()).map_err(|_| "the token URL is not a URL".to_owned())?;
    if url.scheme() != "https" {
        return Err("the token URL must be https".to_owned());
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("the token URL must not carry a login".to_owned());
    }
    // `port()` is `None` for 443 written out, which is the default anyway.
    if url.port().is_some() {
        return Err("the token URL must not name a port".to_owned());
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err("the token URL must have no query or fragment".to_owned());
    }
    let host = match url.host() {
        Some(url::Host::Domain(domain)) => normalize_host(domain)?,
        Some(url::Host::Ipv4(_) | url::Host::Ipv6(_)) => {
            return Err("the token URL's host is an IP address; use its hostname".to_owned());
        }
        None => return Err("the token URL has no host".to_owned()),
    };
    if is_messaging_host(&host) {
        return Err(MESSAGING_HOST_REFUSAL.to_owned());
    }
    url.set_host(Some(&host))
        .map_err(|_| format!("{host} is not a valid hostname"))?;
    let token_host = (host != api_host).then_some(host);
    Ok(TokenUrl { url, token_host })
}

/// The URL of one call: `https://<host><path>?<query>`, where `host` is one
/// of `hosts` (the first when not given) and `path` is a path, never a URL.
pub fn build_url(
    hosts: &[String],
    host: Option<&str>,
    path: &str,
    query: Option<&serde_json::Map<String, Value>>,
) -> Result<Url, FetchError> {
    let host = match host {
        Some(asked) => {
            let asked = normalize_host(asked).map_err(FetchError::HostNotAllowed)?;
            hosts
                .iter()
                .find(|allowed| **allowed == asked)
                .ok_or_else(|| {
                    FetchError::HostNotAllowed(format!(
                        "{asked} is not one of this connection's hosts"
                    ))
                })?
                .clone()
        }
        None => hosts
            .first()
            .ok_or_else(|| FetchError::HostNotAllowed("this connection has no hosts".to_owned()))?
            .clone(),
    };
    check_path(path)?;
    let mut url = Url::parse(&format!("https://{host}/"))
        .map_err(|_| FetchError::HostNotAllowed(format!("{host} is not a valid hostname")))?;
    url.set_path(path);
    if let Some(query) = query {
        if query.len() > MAX_QUERY_PARAMS {
            return Err(FetchError::Invalid(format!(
                "a call has at most {MAX_QUERY_PARAMS} query parameters"
            )));
        }
        if !query.is_empty() {
            let mut pairs = url.query_pairs_mut();
            for (name, value) in query {
                let value = match value {
                    Value::String(text) => text.clone(),
                    Value::Number(number) => number.to_string(),
                    Value::Bool(flag) => flag.to_string(),
                    _ => {
                        return Err(FetchError::Invalid(format!(
                            "query parameter {name} must be text, a number or true/false"
                        )));
                    }
                };
                pairs.append_pair(name, &value);
            }
        }
    }
    // Whatever the path held, the call still goes to that host over https.
    if url.scheme() != "https"
        || url.host_str() != Some(host.as_str())
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(FetchError::HostNotAllowed(
            "the path changed where the call goes".to_owned(),
        ));
    }
    Ok(url)
}

/// Refuse a path that is a URL, or could be read as one.
fn check_path(path: &str) -> Result<(), FetchError> {
    if path.len() > MAX_PATH_BYTES {
        return Err(FetchError::Invalid(format!(
            "a path is at most {MAX_PATH_BYTES} bytes"
        )));
    }
    if !path.starts_with('/') || path.starts_with("//") {
        return Err(FetchError::Invalid(
            "the path must start with a single / (pass the host separately, never a full URL)"
                .to_owned(),
        ));
    }
    if path.contains("://") || path.contains('\\') {
        return Err(FetchError::Invalid("the path must not be a URL".to_owned()));
    }
    if path.contains('?') || path.contains('#') {
        return Err(FetchError::Invalid(
            "pass query parameters as `query`, not in the path".to_owned(),
        ));
    }
    if path.chars().any(char::is_control) {
        return Err(FetchError::Invalid(
            "the path must not hold control characters".to_owned(),
        ));
    }
    Ok(())
}

/// Whether an address is on the public internet: not loopback, private,
/// link-local (cloud metadata), shared, reserved, multicast or
/// documentation, and no IPv6 form that wraps such an IPv4 address.
pub fn is_public_address(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(v4) => is_public_v4(v4),
        IpAddr::V6(v6) => is_public_v6(v6),
    }
}

fn is_public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    !(ip.is_unspecified()
        || ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || ip.is_broadcast()
        || ip.is_multicast()
        || ip.is_documentation()
        || a == 0
        // Shared address space (carrier NAT).
        || (a == 100 && (64..=127).contains(&b))
        // IETF protocol assignments.
        || (a == 192 && b == 0 && c == 0)
        // Benchmarking.
        || (a == 198 && (b == 18 || b == 19))
        // Reserved, through broadcast.
        || a >= 240)
}

fn is_public_v6(ip: Ipv6Addr) -> bool {
    if let Some(v4) = ip.to_ipv4_mapped() {
        return is_public_v4(v4);
    }
    let segments = ip.segments();
    // NAT64 (64:ff9b::/96) and 6to4 (2002::/16) carry an IPv4 address.
    if segments[0] == 0x64 && segments[1] == 0xff9b && segments[2..6] == [0, 0, 0, 0] {
        let [_, _, _, _, _, _, high, low] = segments;
        return is_public_v4(Ipv4Addr::from((u32::from(high) << 16) | u32::from(low)));
    }
    if segments[0] == 0x2002 {
        return is_public_v4(Ipv4Addr::from(
            (u32::from(segments[1]) << 16) | u32::from(segments[2]),
        ));
    }
    !(ip.is_unspecified()
        || ip.is_loopback()
        || ip.is_multicast()
        // IPv4-compatible (deprecated) ::a.b.c.d.
        || segments[..6] == [0, 0, 0, 0, 0, 0]
        // Unique local fc00::/7.
        || (segments[0] & 0xfe00) == 0xfc00
        // Link-local fe80::/10 and site-local fec0::/10.
        || (segments[0] & 0xffc0) == 0xfe80
        || (segments[0] & 0xffc0) == 0xfec0
        // Documentation 2001:db8::/32 and Teredo 2001::/32.
        || (segments[0] == 0x2001 && (segments[1] == 0x0db8 || segments[1] == 0)))
}
