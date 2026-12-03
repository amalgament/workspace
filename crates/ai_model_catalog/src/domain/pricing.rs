//! Exact catalog prices: parsing, the highest provider rate, the long tier,
//! and a standard message's billed cost.
//!
//! Rates are integers in picodollars (10^-12 USD) per token, which is the
//! same number as microdollars per million tokens. OpenRouter publishes USD
//! per token as decimal strings; a string with more than 12 decimals rounds
//! up, so a parsed rate is never below the published one.

use std::collections::BTreeSet;

#[cfg(test)]
mod test;

/// Picodollars in one dollar.
pub const PICO_PER_USD: u128 = 1_000_000_000_000;

/// OpenRouter's fee on bought credits, in basis points (5.5%). A model's row
/// keeps its own `fee_bps`; this is only the value a new row starts with.
pub const DEFAULT_FEE_BPS: u16 = 550;

/// Rates for one token in each dimension, in picodollars.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Rates {
    /// Uncached input.
    pub prompt: u64,
    /// Output, including reasoning.
    pub completion: u64,
    /// Cache reads, when the provider prices them.
    pub cache_read: Option<u64>,
    /// Cache writes, when the provider prices them.
    pub cache_write: Option<u64>,
}

impl Rates {
    /// The higher rate in every dimension.
    pub fn max(self, other: Self) -> Self {
        Self {
            prompt: self.prompt.max(other.prompt),
            completion: self.completion.max(other.completion),
            cache_read: max_option(self.cache_read, other.cache_read),
            cache_write: max_option(self.cache_write, other.cache_write),
        }
    }
}

fn max_option(a: Option<u64>, b: Option<u64>) -> Option<u64> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (a, None) => a,
        (None, b) => b,
    }
}

/// Rates for a request whose prompt is over `threshold_tokens`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LongRates {
    /// Prompt tokens (input plus cache reads plus cache writes) above which
    /// `rates` apply to the whole request.
    pub threshold_tokens: u64,
    /// The long-context rates.
    pub rates: Rates,
}

/// One provider endpoint's published price.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct EndpointPrice {
    /// The endpoint's OpenRouter tag (`anthropic`, `deepinfra/fp8`), the
    /// slug a request names it by in `provider.only`.
    pub provider: String,
    /// Its published weight precision (`fp8`, `fp4`, `unknown`), if any.
    pub quantization: Option<String>,
    /// Its service tier when not the standard one (`flex`, `priority`).
    pub service_tier: Option<String>,
    /// Rates at or under the endpoint's long threshold.
    pub base: Rates,
    /// `(min_prompt_tokens, rates)` for each long-context override.
    pub overrides: Vec<(u64, Rates)>,
    /// Priced charges usage cannot bill (`request`, `image`, ...).
    pub unbilled: BTreeSet<String>,
}

/// Vendors whose models run only on the vendor's own endpoint: list price,
/// one prompt cache, and the data terms already reviewed.
pub const FIRST_PARTY_ONLY_VENDORS: &[&str] = &["anthropic"];

/// Weight precisions left out of a provider set unless a model is offered
/// at no other: a host is often cheap because it runs the model at lower
/// precision, a quality loss that has not been measured.
pub const LOW_PRECISION: &[&str] = &[
    "fp4", "mxfp4", "nvfp4", "fp6", "int4", "int3", "int2", "nf4",
];

/// Weight precisions known to be full quality. Anything else (missing,
/// `unknown`, a new label) ranks after these, ahead of [`LOW_PRECISION`].
pub const FULL_PRECISION: &[&str] = &["fp8", "mxfp8", "int8", "fp16", "bf16", "fp32"];

/// A provider stays in a set when its standard message costs at most this
/// percent of the cheapest one's.
const BAND_PERCENT: u128 = 125;

/// The most providers a request may be spread over. One: with
/// `allow_fallbacks: false`, OpenRouter serves only the first provider in
/// `order`, so pricing a larger set at its highest rate would overcharge.
/// Raise it only after a live check that failover stays inside `only`.
pub const MAX_PROVIDERS: usize = 1;

fn precision(endpoint: &EndpointPrice) -> Option<String> {
    endpoint
        .quantization
        .as_deref()
        .map(str::to_ascii_lowercase)
}

fn is_low_precision(endpoint: &EndpointPrice) -> bool {
    precision(endpoint).is_some_and(|q| LOW_PRECISION.contains(&q.as_str()))
}

fn is_unknown_precision(endpoint: &EndpointPrice) -> bool {
    !precision(endpoint).is_some_and(|q| FULL_PRECISION.contains(&q.as_str()))
}

/// The endpoints that are not `worse`, or all of them when every one is.
fn prefer(all: Vec<&EndpointPrice>, worse: fn(&EndpointPrice) -> bool) -> Vec<&EndpointPrice> {
    let better: Vec<&EndpointPrice> = all.iter().copied().filter(|e| !worse(e)).collect();
    if better.is_empty() { all } else { better }
}

/// A non-standard service tier: `flex` is cheaper but slower and may be
/// throttled, which interactive chat cannot take; `priority` costs more.
fn is_special_tier(endpoint: &EndpointPrice) -> bool {
    endpoint
        .service_tier
        .as_deref()
        .is_some_and(|tier| !tier.is_empty() && tier != "standard" && tier != "default")
}

fn is_first_party(endpoint: &EndpointPrice, vendor: &str) -> bool {
    let provider = endpoint.provider.to_ascii_lowercase();
    let vendor = vendor.to_ascii_lowercase();
    provider == vendor
        || provider
            .strip_prefix(vendor.as_str())
            .is_some_and(|rest| rest.starts_with('/'))
}

/// The endpoints a request for a `vendor` model may use, cheapest first:
/// the vendor's own endpoint for a first-party-only vendor; otherwise
/// full-precision endpoints (low precision only if nothing else is offered)
/// within 1.25x of the cheapest standard message, at most [`MAX_PROVIDERS`]. Standard
/// service tiers are preferred the same way over `flex` and `priority`.
/// Endpoints without a tag cannot be named in a request and are left out.
pub fn provider_set(endpoints: &[EndpointPrice], vendor: &str) -> Vec<EndpointPrice> {
    let tagged: Vec<&EndpointPrice> = endpoints
        .iter()
        .filter(|e| !e.provider.is_empty())
        .collect();
    let tagged = prefer(tagged, is_special_tier);
    let mut candidates: Vec<&EndpointPrice> = if FIRST_PARTY_ONLY_VENDORS
        .iter()
        .any(|v| v.eq_ignore_ascii_case(vendor))
    {
        tagged
            .into_iter()
            .filter(|e| is_first_party(e, vendor))
            .collect()
    } else {
        // Known full precision first, then unlabelled, then low precision.
        prefer(prefer(tagged, is_low_precision), is_unknown_precision)
    };
    let cost = |endpoint: &EndpointPrice| {
        CatalogPrice::highest(std::slice::from_ref(endpoint)).map_or(u128::MAX, |price| {
            price.request_cost_pico(STANDARD_MESSAGE, 0)
        })
    };
    // Cheapest first; on a tie the vendor's own endpoint, then by tag.
    candidates.sort_by(|a, b| {
        cost(a)
            .cmp(&cost(b))
            .then_with(|| is_first_party(b, vendor).cmp(&is_first_party(a, vendor)))
            .then_with(|| a.provider.cmp(&b.provider))
    });
    let Some(cheapest) = candidates.first().map(|e| cost(e)) else {
        return Vec::new();
    };
    let limit = cheapest.saturating_mul(BAND_PERCENT) / 100;
    let mut seen = BTreeSet::new();
    candidates
        .into_iter()
        .filter(|e| cost(e) <= limit)
        .filter(|e| seen.insert(e.provider.clone()))
        .take(MAX_PROVIDERS)
        .cloned()
        .collect()
}

/// A model's billing price: the highest any of its endpoints charges.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogPrice {
    /// Base rates.
    pub base: Rates,
    /// The long tier, when any endpoint has one.
    pub long: Option<LongRates>,
    /// How many endpoints the rates were taken over.
    pub endpoints: u32,
    /// Charges some endpoint lists that usage cannot bill.
    pub unbilled: BTreeSet<String>,
    /// The endpoints' tags, in the order given (cheapest first from
    /// [`provider_set`]).
    pub providers: Vec<String>,
}

impl CatalogPrice {
    /// The highest price across `endpoints`, or `None` when there are none.
    ///
    /// The long tier starts at the lowest threshold any endpoint has and
    /// charges, in each dimension, the most any endpoint charges above its
    /// own threshold or at its base rate. An override that starts at the
    /// first token is part of the base rates.
    pub fn highest(endpoints: &[EndpointPrice]) -> Option<Self> {
        let mut base: Option<Rates> = None;
        let mut long_rates: Option<Rates> = None;
        let mut threshold: Option<u64> = None;
        let mut unbilled = BTreeSet::new();
        let mut providers = Vec::new();
        for endpoint in endpoints {
            if !endpoint.provider.is_empty() && !providers.contains(&endpoint.provider) {
                providers.push(endpoint.provider.clone());
            }
            let mut endpoint_base = endpoint.base;
            for &(min_prompt_tokens, rates) in &endpoint.overrides {
                if min_prompt_tokens <= 1 {
                    endpoint_base = endpoint_base.max(rates);
                } else {
                    let over = min_prompt_tokens - 1;
                    threshold = Some(threshold.map_or(over, |t| t.min(over)));
                    long_rates = Some(long_rates.map_or(rates, |r| r.max(rates)));
                }
            }
            base = Some(base.map_or(endpoint_base, |b| b.max(endpoint_base)));
            unbilled.extend(endpoint.unbilled.iter().cloned());
        }
        let base = base?;
        let long = threshold
            .zip(long_rates)
            .map(|(threshold_tokens, rates)| LongRates {
                threshold_tokens,
                // Above the threshold an endpoint without an override still
                // charges its base rate, so the long tier is never below base.
                rates: rates.max(base),
            });
        Some(Self {
            base,
            long,
            endpoints: u32::try_from(endpoints.len()).unwrap_or(u32::MAX),
            unbilled,
            providers,
        })
    }

    /// Billed picodollars for one request, fee included, rounded up.
    pub fn request_cost_pico(&self, shape: RequestShape, fee_bps: u16) -> u128 {
        let prompt_tokens = shape.input + shape.cache_read + shape.cache_write;
        let rates = match self.long {
            Some(long) if prompt_tokens > long.threshold_tokens => long.rates,
            _ => self.base,
        };
        // A missing cache rate bills reads at input and writes at 1.25x
        // input, as ai_usage does, so the estimate matches the charge.
        let prompt = u128::from(rates.prompt);
        let cache_read = rates.cache_read.map_or(prompt, u128::from);
        let cache_write = rates
            .cache_write
            .map_or((prompt * 5).div_ceil(4), u128::from);
        let cost = u128::from(shape.input) * prompt
            + u128::from(shape.output) * u128::from(rates.completion)
            + u128::from(shape.cache_read) * cache_read
            + u128::from(shape.cache_write) * cache_write;
        let scaled = cost * (10_000 + u128::from(fee_bps));
        scaled.div_ceil(10_000)
    }
}

/// Token counts of one request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RequestShape {
    /// Uncached input.
    pub input: u64,
    /// Cache writes.
    pub cache_write: u64,
    /// Cache reads.
    pub cache_read: u64,
    /// Output.
    pub output: u64,
}

/// The measured standard chat message (Amalgament tiered price card,
/// 2026-11-06): 8 uncached, 12.2k cache write, 153.6k cache read, 1.7k out.
pub const STANDARD_MESSAGE: RequestShape = RequestShape {
    input: 8,
    cache_write: 12_200,
    cache_read: 153_600,
    output: 1_700,
};

/// A model's price group, from the billed cost of one standard message.
/// Labels only: the price card charges a standard model a flat price and
/// other models their cost-based floor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Tier {
    /// Under $0.01.
    Cheap,
    /// $0.01 to under $0.05.
    Medium,
    /// $0.05 to under $0.25.
    Expensive,
    /// $0.25 or more: the product asks before running it.
    Premium,
}

impl Tier {
    /// The tier for a message costing `pico` picodollars.
    pub fn of_message_cost(pico: u128) -> Self {
        const CENT: u128 = PICO_PER_USD / 100;
        if pico < CENT {
            Self::Cheap
        } else if pico < 5 * CENT {
            Self::Medium
        } else if pico < 25 * CENT {
            Self::Expensive
        } else {
            Self::Premium
        }
    }

    /// The stored name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Cheap => "cheap",
            Self::Medium => "medium",
            Self::Expensive => "expensive",
            Self::Premium => "premium",
        }
    }

    /// The tier a stored name names.
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "cheap" => Some(Self::Cheap),
            "medium" => Some(Self::Medium),
            "expensive" => Some(Self::Expensive),
            "premium" => Some(Self::Premium),
            _ => None,
        }
    }
}

/// Why a published price could not be read.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PriceError {
    /// Not a plain nonnegative decimal (negative, exponent, empty, ...).
    #[error("price is not a plain nonnegative decimal")]
    NotDecimal,
    /// Larger than any real rate.
    #[error("price is out of range")]
    OutOfRange,
}

/// Parse USD per token (`"0.000003"`) into picodollars per token, rounding
/// any digits past the twelfth decimal up.
pub fn parse_usd_per_token(text: &str) -> Result<u64, PriceError> {
    use nom::Parser;
    use nom::bytes::complete::{take_while, take_while1};
    use nom::character::complete::char;
    use nom::combinator::{all_consuming, opt};
    use nom::sequence::preceded;

    let digits = |c: char| c.is_ascii_digit();
    let (_, (whole, fraction)) = all_consuming((
        take_while1::<_, &str, nom::error::Error<&str>>(digits),
        opt(preceded(char('.'), take_while(digits))),
    ))
    .parse(text)
    .map_err(|_| PriceError::NotDecimal)?;
    let fraction = fraction.unwrap_or("");

    let whole: u64 = whole.parse().map_err(|_| PriceError::OutOfRange)?;
    // $1,000 per token is far past any real rate; refuse rather than wrap.
    if whole >= MAX_USD_PER_TOKEN {
        return Err(PriceError::OutOfRange);
    }
    let (kept, rest) = fraction.split_at(fraction.len().min(PICO_DIGITS));
    let mut pico_fraction: u64 = 0;
    for (place, digit) in kept.bytes().enumerate() {
        let scale = 10u64.pow(u32::try_from(PICO_DIGITS - 1 - place).unwrap_or(0));
        pico_fraction += u64::from(digit - b'0') * scale;
    }
    if rest.bytes().any(|b| b != b'0') {
        pico_fraction += 1;
    }
    Ok(whole * PICO_PER_USD_U64 + pico_fraction)
}

/// Decimal places a picodollar keeps.
const PICO_DIGITS: usize = 12;
/// [`PICO_PER_USD`] as a `u64`.
const PICO_PER_USD_U64: u64 = 1_000_000_000_000;
/// The first whole-dollar per-token rate refused as out of range.
const MAX_USD_PER_TOKEN: u64 = 1_000;
