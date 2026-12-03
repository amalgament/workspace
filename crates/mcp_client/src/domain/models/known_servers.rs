//! Remote MCP servers the AI may add by name, so a person never has to
//! know or paste an address.

/// A server known by name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KnownServer {
    /// What a person or the AI calls it, lowercase.
    pub slug: &'static str,
    /// Its display name.
    pub name: &'static str,
    /// Its official streamable HTTP address. Public, and holding no key:
    /// the person signs in through OAuth after adding it.
    pub url: &'static str,
}

/// Every known server.
pub const KNOWN_SERVERS: &[KnownServer] = &[KnownServer {
    slug: "zapier",
    name: "Zapier",
    // OAuth with dynamic client registration (its public metadata, checked
    // 2026-11-25). Not the older per-person `/api/mcp/s/<key>/mcp` address,
    // which carries a key.
    url: "https://mcp.zapier.com/api/v1/connect",
}];

/// The known server `named` names, ignoring case and surrounding space.
#[must_use]
pub fn known_server(named: &str) -> Option<KnownServer> {
    let named = named.trim();
    KNOWN_SERVERS
        .iter()
        .find(|server| server.slug.eq_ignore_ascii_case(named))
        .copied()
}
