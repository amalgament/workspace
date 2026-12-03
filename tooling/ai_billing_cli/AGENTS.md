# ai_billing_cli

## What it is

Operator CLI for AI billing (`ai-billing`). `grant-credits` adds prepaid AI
credit to the account that pays for a user, e.g. to refund usage. The use case
lives in `crates/ai_billing` (`domain/credit_grant.rs`); this binary only
parses arguments and prints. `publish-rate` validates and publishes an immutable
provider rate through `ai_usage::FinancialRateCatalog`. A dry run reads no
database; `--execute` writes the exact reviewed version or replays it.

## Recipes

- Dry run, then book with the id it printed:

  ```bash
  DATABASE_URL=... cargo run -p ai_billing_cli -- grant-credits \
    --user 'macro|someone@example.com' --amount-cents 1500 \
    --reason 'refund of October usage, by <you>'
  # ...then the same command plus --execute --grant-id <printed id>
  ```

- Prod: use the `DATABASE_URL` from Doppler `global_databases` / `prd`. The
  database only accepts allowlisted IPs (security group `macrodb-sg-prod`),
  such as the NYC office; elsewhere, tunnel through an allowlisted machine.
  Writing to prod needs explicit permission (root `CLAUDE.md`).
- Prepare a reviewed JSON rate file with `version`, `provider`, `model`,
  `effectiveAt`, `validUntil`, `source` (public HTTPS URL without credentials
  or query parameters), `verifiedAt`,
  `cacheWritePolicy`, `counterSemantics`, `supplierFeeBps`, and
  `providerTokens`. Token fields are
  `inputPicoUsdPerToken`, `outputPicoUsdPerToken`,
  `cacheReadPicoUsdPerToken`, `cacheWritePicoUsdPerToken`, and
  `reasoningPicoUsdPerToken`. One USD per million tokens is 1,000,000
  pico-USD per token. The CLI adds the supplier fee to each base rate and
  persists both the base rates and the loaded rates. Use exact provider/API
  model identifiers and a new UUID
  for every price version. Review the cache and counter regimes separately
  from the price. Run `ai-billing publish-rate --file ...` to inspect the
  decoded facts, then `--execute` only when publication is authorized.

## Checks

- `cargo test -p ai_billing credit_grant` (`SQLX_OFFLINE` unset).
- `cargo test -p ai_billing_cli` (`SQLX_OFFLINE` unset).

## Gotchas

- Credit is in customer cents and funds only usage beyond a paid plan's
  allowance, at the overage markup (`AI_USAGE_OVERAGE_MARKUP_PERCENT`): $15 of
  credit covers $12 of usage at a 25% markup. It does not reset the allowance,
  and free users are refused (they are hard-capped).
- `--user` takes the billing id `macro|<email>`, not the `macro_user` UUID.
- Publishing a rate does not activate a provider model. Its exact request
  support profile, financial scope, and run closure must also be wired.
