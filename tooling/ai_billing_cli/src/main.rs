//! Operator CLI for AI billing. See `AGENTS.md` for how to point it at an
//! environment.

use std::num::NonZeroU32;
use std::process::ExitCode;

use ai_billing::composition::pg_credit_grant_service;
use ai_billing::domain::CreditGrant;
use ai_usage::domain::financial::{ProviderModel, RateSnapshot, RateVersion, TokenRates};
use ai_usage::domain::financial_service::{
    CacheWritePolicy, CounterSemantics, FinancialRateCatalog, RatePublication,
};
use ai_usage::outbound::PgFinancialUsageRepo;
use chrono::{DateTime, Utc};
use clap::{Parser, Subcommand};
use macro_env_var::env_var;
use macro_user_id::user_id::MacroUserIdStr;
use macro_uuid::Uuid;
use sqlx::postgres::PgPoolOptions;
use std::path::PathBuf;

env_var! {
    struct DatabaseUrl;
}

#[derive(Parser)]
#[command(name = "ai-billing", about = "Operator tools for AI billing")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Add prepaid AI credit to the balance of the account that pays for a
    /// user. Credit funds usage beyond the plan allowance at the overage
    /// markup; it does not reset the allowance. Prints a dry run unless
    /// `--execute` is passed.
    GrantCredits {
        /// The user, as `macro|<email>`. A team member's grant lands on the
        /// team owner's balance.
        #[arg(long)]
        user: String,
        /// Customer cents to add, e.g. 1500 for $15.00 of credit.
        #[arg(long)]
        amount_cents: NonZeroU32,
        /// Why, and who issued it. Stored on the ledger entry.
        #[arg(long)]
        reason: String,
        /// Ledger entry id. Pass the id a dry run printed: re-running with the
        /// same id never books a second grant.
        #[arg(long)]
        grant_id: Option<Uuid>,
        /// Book the grant. Without it, nothing is written.
        #[arg(long)]
        execute: bool,
    },
    /// Publish one reviewed immutable provider rate; prints a dry run by default.
    PublishRate {
        /// JSON with the exact provider/model, validity window, rates, and source.
        #[arg(long)]
        file: PathBuf,
        /// Write the reviewed rate. An identical version replays; a conflict fails.
        #[arg(long)]
        execute: bool,
    },
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RateFile {
    version: Uuid,
    provider: String,
    model: String,
    effective_at: DateTime<Utc>,
    valid_until: DateTime<Utc>,
    source: String,
    verified_at: DateTime<Utc>,
    cache_write_policy: RateFileCacheWritePolicy,
    counter_semantics: RateFileCounterSemantics,
    supplier_fee_bps: u16,
    provider_tokens: RateFileTokens,
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
enum RateFileCacheWritePolicy {
    NotApplicable,
    ProviderDefault,
    FiveMinutes,
    OneHour,
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
enum RateFileCounterSemantics {
    Disjoint,
    InclusiveTotals,
    InputInclusive,
    OutputInclusive,
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RateFileTokens {
    input_pico_usd_per_token: u64,
    output_pico_usd_per_token: u64,
    cache_read_pico_usd_per_token: u64,
    cache_write_pico_usd_per_token: u64,
    reasoning_pico_usd_per_token: u64,
}

impl RateFile {
    fn into_publication(self) -> Result<RatePublication, rootcause::Report> {
        let source = url::Url::parse(&self.source)?;
        if source.scheme() != "https"
            || source.host_str().is_none()
            || !source.username().is_empty()
            || source.password().is_some()
            || source.query().is_some()
            || source.fragment().is_some()
        {
            return Err(rootcause::report!(
                "rate source must be a public HTTPS document URL"
            ));
        }
        if self.provider_tokens.input_pico_usd_per_token == 0
            || self.provider_tokens.output_pico_usd_per_token == 0
        {
            return Err(rootcause::report!(
                "provider input and output rates must be positive"
            ));
        }
        let provider_tokens = TokenRates {
            input: self.provider_tokens.input_pico_usd_per_token,
            output: self.provider_tokens.output_pico_usd_per_token,
            cache_read: self.provider_tokens.cache_read_pico_usd_per_token,
            cache_write: self.provider_tokens.cache_write_pico_usd_per_token,
            reasoning: self.provider_tokens.reasoning_pico_usd_per_token,
        };
        let publication = RatePublication {
            snapshot: RateSnapshot {
                version: RateVersion::try_from(self.version)?,
                model: ProviderModel::new(self.provider, self.model)?,
                effective_at: self.effective_at,
                tokens: provider_tokens.with_supplier_fee(self.supplier_fee_bps)?,
            },
            provider_tokens,
            supplier_fee_bps: self.supplier_fee_bps,
            valid_until: self.valid_until,
            source: self.source,
            verified_at: self.verified_at,
            cache_write_policy: match self.cache_write_policy {
                RateFileCacheWritePolicy::NotApplicable => CacheWritePolicy::NotApplicable,
                RateFileCacheWritePolicy::ProviderDefault => CacheWritePolicy::ProviderDefault,
                RateFileCacheWritePolicy::FiveMinutes => CacheWritePolicy::FiveMinutes,
                RateFileCacheWritePolicy::OneHour => CacheWritePolicy::OneHour,
            },
            counter_semantics: match self.counter_semantics {
                RateFileCounterSemantics::Disjoint => CounterSemantics::Disjoint,
                RateFileCounterSemantics::InclusiveTotals => CounterSemantics::InclusiveTotals,
                RateFileCounterSemantics::InputInclusive => CounterSemantics::InputInclusive,
                RateFileCounterSemantics::OutputInclusive => CounterSemantics::OutputInclusive,
            },
        };
        publication.validate()?;
        Ok(publication)
    }
}

#[tokio::main]
async fn main() -> ExitCode {
    match run(Cli::parse()).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(report) => {
            eprintln!("{report}");
            ExitCode::FAILURE
        }
    }
}

async fn run(cli: Cli) -> Result<(), rootcause::Report> {
    match cli.command {
        Command::GrantCredits {
            user,
            amount_cents,
            reason,
            grant_id,
            execute,
        } => grant_credits(user, amount_cents, reason, grant_id, execute).await,
        Command::PublishRate { file, execute } => publish_rate(file, execute).await,
    }
}

async fn grant_credits(
    user: String,
    amount_cents: NonZeroU32,
    reason: String,
    grant_id: Option<Uuid>,
    execute: bool,
) -> Result<(), rootcause::Report> {
    let user = MacroUserIdStr::try_from(user)?;
    let pool = PgPoolOptions::new()
        .max_connections(2)
        .connect(&DatabaseUrl::new()?)
        .await?;
    let service = pg_credit_grant_service(pool);
    let grant = CreditGrant {
        id: grant_id.unwrap_or_else(macro_uuid::generate_uuid_v7),
        amount_cents,
        note: format!("manual grant: {reason}"),
    };

    let target = service.target(&user).await?;
    let balance = service.balance_cents(&target.payer).await?;
    println!("user:     {}", user.as_ref());
    println!(
        "payer:    {} ({:?} plan)",
        target.payer.as_ref(),
        target.tier
    );
    println!("balance:  {balance} cents");
    println!("grant:    {amount_cents} cents, id {}", grant.id);
    println!("note:     {}", grant.note);
    if !execute {
        println!(
            "dry run: nothing written. Re-run with --execute --grant-id {}",
            grant.id
        );
        return Ok(());
    }

    let (_, inserted) = service.grant(&user, &grant).await?;
    let balance = service.balance_cents(&target.payer).await?;
    if inserted {
        println!("booked. balance now {balance} cents");
    } else {
        println!(
            "grant {} was already booked. balance {balance} cents",
            grant.id
        );
    }
    Ok(())
}

async fn publish_rate(file: PathBuf, execute: bool) -> Result<(), rootcause::Report> {
    let input = std::fs::read(&file)?;
    let publication = serde_json::from_slice::<RateFile>(&input)?.into_publication()?;
    let snapshot = &publication.snapshot;
    println!("version:  {}", snapshot.version.as_uuid());
    println!(
        "model:    {}/{}",
        snapshot.model.provider(),
        snapshot.model.model()
    );
    println!(
        "valid:    {} to {}",
        snapshot.effective_at, publication.valid_until
    );
    println!("source:   {}", publication.source);
    println!("verified: {}", publication.verified_at);
    println!(
        "provider: {:?} pico-USD per token",
        publication.provider_tokens
    );
    println!("supplier fee: {} bps", publication.supplier_fee_bps);
    println!("loaded:   {:?} pico-USD per token", snapshot.tokens);
    println!("cache:    {:?}", publication.cache_write_policy);
    println!("counters: {:?}", publication.counter_semantics);
    if !execute {
        println!("dry run: nothing written. Re-run with --execute using the same file");
        return Ok(());
    }
    let pool = PgPoolOptions::new()
        .max_connections(2)
        .connect(&DatabaseUrl::new()?)
        .await?;
    let disposition = PgFinancialUsageRepo::new(pool).publish(publication).await?;
    println!("publication: {disposition:?}");
    Ok(())
}

#[cfg(test)]
mod test;
