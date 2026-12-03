//! A validated OpenRouter model id.

use std::fmt;

#[cfg(test)]
mod test;

/// The longest id the catalog stores.
const MAX_LEN: usize = 200;

/// An OpenRouter model id: `vendor/model`, e.g. `openai/gpt-5.6` or
/// `meta-llama/llama-4-scout:free`: a nonempty vendor, a `/`, a nonempty
/// name, at most 200 bytes, in ASCII letters, digits and `.`, `_`, `-`, `:`,
/// `~`, `/`. That is stricter than `ai_model_catalog.model_id`'s check, and
/// safe to place in a URL path unescaped.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct OpenRouterModelId(String);

/// The text is not an OpenRouter model id.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("not an OpenRouter model id")]
pub struct InvalidModelId;

impl OpenRouterModelId {
    /// Validate `id`.
    pub fn new(id: impl Into<String>) -> Result<Self, InvalidModelId> {
        let id = id.into();
        let valid = id.len() <= MAX_LEN
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-:~/".contains(&b))
            && id
                .split_once('/')
                .is_some_and(|(vendor, name)| !vendor.is_empty() && !name.is_empty());
        if valid {
            Ok(Self(id))
        } else {
            Err(InvalidModelId)
        }
    }

    /// The id as OpenRouter writes it.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The vendor: the part before the first `/`.
    pub fn vendor(&self) -> &str {
        self.0.split_once('/').map_or("", |(vendor, _)| vendor)
    }
}

impl fmt::Display for OpenRouterModelId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
