# brand

## What it is

The product brand end users see in server output: name, AI assistant name,
web origin, email logo, support address, and legal/home links. Emails,
AI prompts, calendar files, PDFs, Stripe line items, and the public MCP
server read it so the backend can be white-labeled.

## Start here

- `src/lib.rs`: `Brand`, `brand()` (process-wide, read once from `BRAND_*`
  env vars with Amalgament defaults), `fill_html`/`fill_text` for
  `{{BRAND_*}}` tokens in plain-string templates and prompts, and
  `mail_domain` (the `BRAND_AUTH_SENDER` domain) for generated mail ids.

## Boundaries

- Depends on: `macro_env_var` (feature `env`, default) so `APP_SECRETS_JSON`
  is honored.
- Used by: `invite_email`, `email_formatting`, `ses_client`, `prompt`,
  `ai_tools`, `call`, `calendar_events`, `model_notifications`, `ai_billing`,
  `ai_engine`, `fig_engine`, `email_db_client`, `email_api_client`,
  `authentication_service`, `notification_service`, `agent_harness_service`.

## Checks

- `cargo test -p brand`

## Gotchas

- Every `BRAND_*` variable is optional; unset or blank falls back to the
  default, so a missing Doppler key never fails startup.
- Browser (wasm) engines (`fig_engine`, `ai_engine`) depend on it with
  `default-features = false`: no env reads, defaults only, and no
  `workspace-hack`, so this crate does not depend on `workspace-hack`.
- Prompts render tokens in `prompt`'s `StaticPrompt` `Display`; tests that read
  a prompt's raw `instructions` see `{{BRAND_NAME}}`, not the name.
- Per-organization branding is not wired yet. Take a `&Brand` where an
  organization is known instead of calling `brand()` deep inside, so a
  per-org brand can be passed in later.
