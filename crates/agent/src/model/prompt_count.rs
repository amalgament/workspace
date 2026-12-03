//! Prompt counts with a model's own published tokenizer, for Vercel models
//! the gateway cannot count (its `count_tokens` answers `estimated: true`
//! for every non-Claude model). [`local_prompt_count`] gives the count, or
//! `None` for a model without a verified tokenizer. It sizes nothing by
//! itself: the transport records it on the attempt and logs it against the
//! billed prompt (`Attempt::report_local_count`) so it can be calibrated.
//!
//! What is counted is the request exactly as we send it, serialized as
//! compact JSON: every key, quote, brace and escape, more structure than any
//! provider's chat template keeps. [`LocalCount::bound`] adds to that count:
//!
//! - [`COUNT_MARGIN_DIVISOR`]: a quarter of the count, for the difference
//!   between JSON-escaped text and the provider's rendering of it (a
//!   byte-level BPE count is not monotone in its text), and for whatever the
//!   provider renders that we cannot see. Uncalibrated.
//! - Per-structure allowances for what a template writes around each part:
//!   turn markers per message and block, and an XML-style tool call
//!   (DeepSeek V4.1's DSML writes about fifteen tokens around every
//!   parameter, more than the parameter's JSON).
//! - [`TEMPLATE_FRAMING_TOKENS`], and [`TOOL_PROMPT_TOKENS`] when the request
//!   carries tools, for a template's own text (DeepSeek's tool-use system
//!   prompt is a few hundred tokens). The same numbers as the metering byte
//!   bound's provider framing.
//!
//! Special- and control-token text inside the prompt is counted as ordinary
//! text, never as one token, so content cannot shrink its own count.
//!
//! A model is counted only when its tokenizer file is the vendor's own,
//! pinned by revision and SHA-256 below and checked when it is loaded; a
//! file that fails the check, or a model not listed here, has no count.

use std::io::Read;
use std::sync::LazyLock;

use ai_usage::financial::ProviderModel;
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokenizers::Tokenizer;

use super::gateway::VERCEL_PROVIDER;

#[cfg(test)]
mod test;

/// A model whose prompt is counted locally, with the tokenizer its vendor
/// publishes for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LocalTokenizer {
    /// `deepseek/deepseek-v4.1-flash-1017` (Baseten serves the open weights).
    DeepSeekV41Flash1017,
    /// `mistral/mistral-large-4` (Mistral's own API).
    MistralLarge4,
}

/// The Vercel id each locally counted model is called by. Only these exact
/// ids are counted; any other model has no local count.
const COUNTED_MODELS: [(&str, LocalTokenizer); 2] = [
    (
        "deepseek/deepseek-v4.1-flash-1017",
        LocalTokenizer::DeepSeekV41Flash1017,
    ),
    ("mistral/mistral-large-4", LocalTokenizer::MistralLarge4),
];

/// `tokenizer.json` from
/// <https://huggingface.co/deepseek-ai/DeepSeek-V4.1-Flash-1017/resolve/08c8657f02291e11b6f6b63e0e16014f8e748518/tokenizer.json>
/// (revision `08c8657f02291e11b6f6b63e0e16014f8e748518`, 6,367,257 bytes,
/// MIT license, notice beside it), stored gzip-compressed.
const DEEPSEEK_V41_FLASH_1017: &[u8] =
    include_bytes!("../../tokenizers/deepseek-v4.1-flash-1017/tokenizer.json.gz");
/// SHA-256 of the uncompressed DeepSeek V4.1 Flash 1017 `tokenizer.json`.
const DEEPSEEK_V41_FLASH_1017_SHA256: &str =
    "c90dfa01249db1be4245780a052ede752e1361c612ac6d08e2bdada7d599476b";

/// `tokenizer.json` from
/// <https://huggingface.co/mistralai/Mistral-Large-4-1T-A52B/resolve/af26e7869af601441d5cdf75a1272469ddc3d059/tokenizer.json>
/// (revision `af26e7869af601441d5cdf75a1272469ddc3d059`, 27,851,075 bytes,
/// Mistral Ecosystem Open-Weight License, notice beside it), stored
/// gzip-compressed.
const MISTRAL_LARGE_4: &[u8] = include_bytes!("../../tokenizers/mistral-large-4/tokenizer.json.gz");
/// SHA-256 of the uncompressed Mistral Large 4 `tokenizer.json` (the same as
/// the repository's LFS pointer).
const MISTRAL_LARGE_4_SHA256: &str =
    "23a444357919e98375ac640bdd08723430ba5965da96c5f920ee2bad2390dc3e";

/// The bound adds one part in this many of the count (25%).
pub(crate) const COUNT_MARGIN_DIVISOR: u64 = 4;
/// Tokens a template may write around each message: role and turn markers.
pub(crate) const MESSAGE_ALLOWANCE: u64 = 16;
/// Tokens a template may write around each content block of a message or of
/// the system prompt.
pub(crate) const BLOCK_ALLOWANCE: u64 = 16;
/// Tokens an XML-style tool call writes around one call (its `invoke` and
/// `calls` tags), beyond its block.
pub(crate) const TOOL_CALL_ALLOWANCE: u64 = 48;
/// Tokens an XML-style tool call writes around each top-level argument.
pub(crate) const TOOL_ARGUMENT_ALLOWANCE: u64 = 24;
/// Tokens a template may write around each tool definition (an OpenAI-style
/// `{"type": "function", "function": ...}` wrapper).
pub(crate) const TOOL_DEFINITION_ALLOWANCE: u64 = 32;
/// Tokens a template adds around any request: turn and role markers.
pub(crate) const TEMPLATE_FRAMING_TOKENS: u64 = 64;
/// Tokens a template's tool-use system prompt adds when a request carries
/// tools.
pub(crate) const TOOL_PROMPT_TOKENS: u64 = 4_096;

/// A prompt's local count, and the most the provider should bill for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LocalCount {
    /// Tokens in the request's compact JSON, by the model's tokenizer.
    pub(crate) tokens: u64,
    /// The count with its margin, structure allowances and framing: the
    /// most the provider should bill. A bill over it is logged at error.
    pub(crate) bound: u64,
}

static DEEPSEEK_TOKENIZER: LazyLock<Option<Tokenizer>> = LazyLock::new(|| {
    load(
        LocalTokenizer::DeepSeekV41Flash1017,
        DEEPSEEK_V41_FLASH_1017,
        DEEPSEEK_V41_FLASH_1017_SHA256,
    )
});
static MISTRAL_TOKENIZER: LazyLock<Option<Tokenizer>> = LazyLock::new(|| {
    load(
        LocalTokenizer::MistralLarge4,
        MISTRAL_LARGE_4,
        MISTRAL_LARGE_4_SHA256,
    )
});

/// Decompress, check and parse one pinned tokenizer. `None` (logged) when
/// any step fails, so the model stays on its byte bound.
fn load(model: LocalTokenizer, compressed: &[u8], sha256: &str) -> Option<Tokenizer> {
    let mut json = Vec::new();
    if let Err(error) = flate2::read::GzDecoder::new(compressed).read_to_end(&mut json) {
        tracing::error!(?model, ?error, "local tokenizer does not decompress");
        return None;
    }
    let digest = format!("{:x}", Sha256::digest(&json));
    if digest != sha256 {
        tracing::error!(?model, digest, "local tokenizer is not the pinned file");
        return None;
    }
    // The added tokens (special and control tokens such as `<｜User｜>` or
    // `[AVAILABLE_TOOLS]`) are left out, so their text in a prompt is
    // counted as the ordinary text it is: content cannot make itself one
    // token here and several on a provider that never parses it as one.
    // Where a provider does parse it, it bills fewer tokens than counted.
    let mut parsed: Value = serde_json::from_slice(&json)
        .inspect_err(|error| tracing::error!(?model, ?error, "local tokenizer is not JSON"))
        .ok()?;
    let Some(added) = parsed.get_mut("added_tokens") else {
        tracing::error!(?model, "local tokenizer has no added tokens");
        return None;
    };
    *added = Value::Array(Vec::new());
    let json = serde_json::to_vec(&parsed).ok()?;
    Tokenizer::from_bytes(&json)
        .inspect_err(|error| tracing::error!(?model, ?error, "local tokenizer does not parse"))
        .ok()
}

impl LocalTokenizer {
    /// The local tokenizer for `model`, when it is one of [`COUNTED_MODELS`]
    /// called through Vercel.
    pub(crate) fn for_model(model: &ProviderModel) -> Option<Self> {
        if model.provider() != VERCEL_PROVIDER {
            return None;
        }
        COUNTED_MODELS
            .iter()
            .find(|(id, _)| *id == model.model())
            .map(|(_, tokenizer)| *tokenizer)
    }

    fn tokenizer(self) -> Option<&'static Tokenizer> {
        match self {
            Self::DeepSeekV41Flash1017 => DEEPSEEK_TOKENIZER.as_ref(),
            Self::MistralLarge4 => MISTRAL_TOKENIZER.as_ref(),
        }
    }

    /// Tokens in `text`, without special tokens added. `None` when the
    /// tokenizer did not load or could not encode the text. CPU-bound: run
    /// it off the async runtime.
    pub(crate) fn count_text(self, text: &str) -> Option<u64> {
        let encoding = self
            .tokenizer()?
            .encode_fast(text, false)
            .inspect_err(|error| tracing::warn!(model = ?self, ?error, "local count failed"))
            .ok()?;
        u64::try_from(encoding.len()).ok()
    }

    /// The local count of `body`, an Anthropic Messages request. CPU-bound:
    /// run it off the async runtime.
    pub(crate) fn count(self, body: &Value) -> Option<LocalCount> {
        let text = serde_json::to_string(body).ok()?;
        let tokens = self.count_text(&text)?;
        Some(LocalCount {
            tokens,
            bound: bound_for(tokens, body),
        })
    }
}

/// The bound of a prompt of `tokens` counted tokens: the count, its margin,
/// the structure allowances of `body` and the template framing.
pub(crate) fn bound_for(tokens: u64, body: &Value) -> u64 {
    let framing = if body.get("tools").is_some() {
        TEMPLATE_FRAMING_TOKENS + TOOL_PROMPT_TOKENS
    } else {
        TEMPLATE_FRAMING_TOKENS
    };
    tokens
        .saturating_add(tokens.div_ceil(COUNT_MARGIN_DIVISOR))
        .saturating_add(structure_allowance(body))
        .saturating_add(framing)
}

/// The local count of `body`, an Anthropic Messages request for `model`:
/// `None` unless `model` is a Vercel model with a verified tokenizer
/// ([`LocalTokenizer::for_model`]), or when the count fails. CPU-bound (a
/// large prompt takes a while): run it off the async runtime.
pub(crate) fn local_prompt_count(model: &ProviderModel, body: &Value) -> Option<LocalCount> {
    LocalTokenizer::for_model(model)?.count(body)
}

/// What a chat template may write around `body`'s messages, system blocks,
/// tool calls and tool definitions ([`MESSAGE_ALLOWANCE`] and the rest).
fn structure_allowance(body: &Value) -> u64 {
    let blocks = |content: Option<&Value>| -> u64 {
        let Some(blocks) = content.and_then(Value::as_array) else {
            // A string content (or none) is one block.
            return BLOCK_ALLOWANCE;
        };
        blocks
            .iter()
            .map(|block| {
                let is_call = block.get("type").is_some_and(|t| t == "tool_use");
                if !is_call {
                    return BLOCK_ALLOWANCE;
                }
                let arguments = block
                    .get("input")
                    .and_then(Value::as_object)
                    .map_or(0, |input| u64::try_from(input.len()).unwrap_or(u64::MAX));
                BLOCK_ALLOWANCE
                    .saturating_add(TOOL_CALL_ALLOWANCE)
                    .saturating_add(arguments.saturating_mul(TOOL_ARGUMENT_ALLOWANCE))
            })
            .fold(0, u64::saturating_add)
    };
    let messages = body
        .get("messages")
        .and_then(Value::as_array)
        .map_or(0, |messages| {
            messages
                .iter()
                .map(|message| MESSAGE_ALLOWANCE.saturating_add(blocks(message.get("content"))))
                .fold(0, u64::saturating_add)
        });
    let system = body.get("system").map_or(0, |system| blocks(Some(system)));
    let tools = body
        .get("tools")
        .and_then(Value::as_array)
        .map_or(0, |tools| {
            u64::try_from(tools.len())
                .unwrap_or(u64::MAX)
                .saturating_mul(TOOL_DEFINITION_ALLOWANCE)
        });
    messages.saturating_add(system).saturating_add(tools)
}
