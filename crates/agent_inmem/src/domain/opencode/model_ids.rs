//! How a picker model id becomes the id opencode is configured with, and the
//! id the metered proxy is sent.
//!
//! The runner's opencode has one provider, `anthropic`, pointed at the
//! egress's `/model/v1`. Every model is an entry under it: its key is a
//! plain alias ([`config_key`]) and its `id` is the wire id the proxy reads
//! ([`wire_id`]), which the proxy checks against the gateway allowlist as
//! `vercel/<wire id>`. A model the proxy cannot serve (a routed Fireworks or
//! Cerebras model, Auto before it is resolved) has no wire id.

#[cfg(test)]
mod test;

/// The provider every runner model is configured under.
pub const PROVIDER: &str = "anthropic";

/// The prefix of a gateway allowlist id.
const VERCEL_PREFIX: &str = "vercel/";

/// The id the metered proxy is sent for routable picker id `model`:
/// - a gateway allowlist id, `vercel/<vendor>/<model>`, without its prefix;
/// - a Claude chat model, `anthropic/claude-sonnet-5-5`, in the gateway's
///   dotted form, `anthropic/claude-sonnet-5.5`.
///
/// `None` for anything else, Auto included: resolve it first.
#[must_use]
pub fn wire_id(model: &str) -> Option<String> {
    let model = model.trim();
    if let Some(gateway) = model.strip_prefix(VERCEL_PREFIX) {
        let (vendor, name) = gateway.split_once('/')?;
        return (!vendor.is_empty() && !name.is_empty()).then(|| gateway.to_owned());
    }
    let name = model.strip_prefix("anthropic/")?;
    (!name.is_empty() && !name.contains('/')).then(|| format!("anthropic/{}", dotted(name)))
}

/// `claude-sonnet-5-5` as the gateway names it, `claude-sonnet-5.5`: a
/// trailing `-<major>-<minor>` of one or two digits each becomes
/// `-<major>.<minor>`. Anything else is kept.
fn dotted(name: &str) -> String {
    let version = |part: &str| {
        !part.is_empty() && part.len() <= 2 && part.bytes().all(|b| b.is_ascii_digit())
    };
    let parts: Vec<&str> = name.split('-').collect();
    match parts.as_slice() {
        [head @ .., major, minor] if head.len() >= 2 && version(major) && version(minor) => {
            format!("{}-{major}.{minor}", head.join("-"))
        }
        _ => name.to_owned(),
    }
}

/// The key a wire id is configured under: lowercase letters, digits and
/// single hyphens, with the vendor's `/` written `--` so two vendors' models
/// never share a key (`openai/gpt-6.2-sol` is `openai--gpt-6-2-sol`).
#[must_use]
pub fn config_key(wire_id: &str) -> String {
    let mut key = String::with_capacity(wire_id.len() + 1);
    for (index, part) in wire_id.split('/').enumerate() {
        if index > 0 {
            key.push_str("--");
        }
        let mut last_hyphen = true;
        for ch in part.chars() {
            if ch.is_ascii_alphanumeric() {
                key.push(ch.to_ascii_lowercase());
                last_hyphen = false;
            } else if !last_hyphen {
                key.push('-');
                last_hyphen = true;
            }
        }
        while key.ends_with('-') && !key.ends_with("--") {
            key.pop();
        }
    }
    key
}

/// How opencode names the model configured for `wire_id`:
/// `anthropic/<config key>`, the value its `model` config option takes.
#[must_use]
pub fn opencode_model(wire_id: &str) -> String {
    format!("{PROVIDER}/{}", config_key(wire_id))
}
