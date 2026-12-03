# authentication_service

## What it is

Account sign-in and identity feature: FusionAuth-backed login, session/JWT
issuance, signup policy and allowlisting, OAuth/OAuth2 account linking
(Google/Microsoft/GitHub), subscription checkout status, Cursor/Codex API
key issuance, and account merge/link flows.

## Start here

- `src/api.rs`: route module list (`login`, `oauth`, `oauth2`, `session`,
  `jwt`, `webhooks`, `signup_policy`, `codex`, `cursor_api_key`, `merge`, ...).
- `src/service/signup_policy/`: `SignupPolicy` built at startup; enforced
  authoritatively by the FusionAuth `user.create` webhook
  (`src/api/webhooks`), not by the public precheck routes.
- `src/config.rs` + `src/doppler_config.rs`: env vars and the Doppler config
  validator binary (`authentication_service_doppler_config`).
- `README.md`: the Develop signup allowlist (bypass flag, rollout/rollback
  steps) and GTM invite links — read before touching signup policy.

## Scope

- Owns: FusionAuth-backed login/session issuance, JWT minting, signup
  allowlisting, OAuth/OAuth2 account linking, GTM invite links, the platform
  status banner API (`crates/system_status`), shared-mailbox
  relocation signup, Cursor/Codex API key endpoints, introductory trial
  eligibility and subscription checkout, and Macro computer purchase and
  billing (the `hosted_runtimes` team and internal routers, mounted with a
  `ComputerService` built here), and agent teammates (`crates/team_agents`
  at `/team_agents`, plus its internal enrollment route; computer-facing
  addresses come from `outbound/agent_addresses.rs`).
- Not here: authorization/permission decisions on other entities →
  `crates/macro_authorization`; metered AI credits → `crates/ai_billing`;
  team lifecycle and seats → `crates/teams`; a person's interface language
  (`/user/language`) → `crates/user_language`.

The optional Amalgament team bridge lives in `src/domain/amalgament.rs` with
platform HTTP and MacroDB adapters in `src/outbound/amalgament.rs`. Its
resource routes are `POST /amalgament/teams/{team_id}/summary` and
`POST /amalgament/teams/{team_id}/documents/{document_id}/summary`. Each consumes
a single-use assertion, rechecks live platform membership and local `team_user`.
The document route also enforces team ownership and existing `entity_access`.
Neither creates a Macro session or entity grant. `GET /amalgament/team/platform-org`
(signed-in team member, ordinary session) answers the platform organization
linked to the caller's own team (`amalgament_team_link`), or `null`; the web
app's team invite and pending-invitation list target only that organization.
The browser launch
(`src/api/amalgament.rs`) provisions a member with no link on first arrival
(`src/domain/amalgament/first_arrival.rs`, `src/outbound/amalgament/first_arrival.rs`):
it creates the FusionAuth user and the organization's team, refuses an
existing unlinked account with that email, and serializes concurrent launches
with advisory locks. See `docs/amalgament-identity-bridge.md` for its limits.

Platform credits for workspace AI (`src/domain/amalgament/credits.rs`,
`src/outbound/amalgament/credits.rs`): `POST /internal/amalgament/credits/check`
answers AI admission in other hosts for a user linked to a platform
organization. `POST /internal/amalgament/credits/reserve` resolves the same
current link and forwards one bounded attempt to the platform, with
`allowShortfall` when the caller sends it (the platform may then hold the
quote into the organization's negative cap; its `quotedAmountMinor` must
equal the hold, else a conflict) (platform 402
`ai_limit_reached` is `LimitReached`, answered 402 with that code, which the
workspace tells the person as the monthly limit; other 402s are `Denied`;
409 `prepaid_off` is refused as `PrepaidOff`; the platform's `{unbilled: true}`
for listed staff is answered `{unbilled: true, organizationId}`, never a hold,
and the caller funds it against the staff cap after `staff/check`, which for
listed staff also answers `platformUserId` and `dailyCapMicros`). Agent-action checks send
`purpose: agent_action`, which a prepaid platform still checks; AI checks send
no purpose. A 422 on a check is a bug here: logged, refused. Outside actions (a job's or agent's call
to an outside app) are admitted by `POST /internal/amalgament/outside-actions/admit`:
their own free daily allowance and daily cap, then a platform check with
`purpose: outside_action` and `charged`. Before a purchase the platform refuses every one;
a `selfOnly` call still runs up to `AMALGAMENT_OUTSIDE_SELF_FREE_BEFORE_PURCHASE` a day
(`admit_outside_action_reaching`). `credits/arm` promotes a persisted hold for its original
actor, and `credits/settle` forwards exact message holds and usage to the
platform without rechecking former membership (423 while the platform holds
the message). A settlement the platform could not fully charge
(`unchargedMinor`) is logged and stays settled. The harness settlement worker
calls it for closed runs.
`credits/trim` lowers one armed hold once its attempt's usage is known, with
the tier decided from the attempt's model by the same rule as settlement; the
platform only lowers a hold. A refused hold (402) is logged with the
platform's code.
`credits::run_charge_worker` (spawned in `src/server.rs`
only while the bridge is configured) closes linked users' counted `ai_usage`
into `amalgament_ai_charge_batch` rows and posts them to the platform every
60 s, skipping usage whose message has a prepaid hold.

## Recipes

- Add a route: domain crate (if any) → `src/api/<area>.rs` → `src/api.rs`
  (router) → `src/openapi.rs`.
- Change signup policy: `src/service/signup_policy/` → `src/config.rs` → the
  Develop allowlist rollout steps in `README.md`.
- Add a config value: `src/config.rs` → Doppler project
  `authentication-service` → verify with
  `authentication_service_doppler_config`.

## Computer billing identifiers

- Treat the six `STRIPE_COMPUTER_*_PRICE_ID` values as an optional all-or-none group: none means computer prices are not configured; any partial group fails startup and Doppler validation independently of physical fleet attachment. Validate configured price syntax in both startup and the Doppler binary.
- Store computer and seat prices as `stripe::PriceId` and reject malformed configured IDs during configuration loading with `config::configured_price_id` (async-stripe's parse accepts any string), including when no fleet is attached. `Config::computer_prices` returns a validation result.

## Checks

- `cargo test -p authentication_service` (`SQLX_OFFLINE` unset).
- The Amalgament bridge's focused HTTP-to-MacroDB test is
  `links_require_the_correct_team_and_live_membership`; compile it against a
  disposable migrated MacroDB because unrelated test queries lack SQLx offline
  metadata. It uses Wiremock for the platform and does not prove the Axum route.
  First arrival's DB tests are in `src/outbound/amalgament/first_arrival/test.rs`
  (stand-in platform and identity provider; includes the concurrency test).
  Platform credits: `cargo test -p authentication_service --lib credits`
  (migrated MacroDB, Wiremock platform).
- Signup-policy changes specifically:
  `cargo test -p authentication_service --lib config::test` (the lib's
  test-only queries need a live `DATABASE_URL`) and
  `cargo run -p authentication_service --bin authentication_service_doppler_config`.

## Macro computers billing

Team computer purchase and offers use the shared fail-closed
`enable-macro-computers` rollout via `ComputerService::with_rollout`; compose
it from the existing PostHog provider. Existing management keeps its authorization
policy. Every computer HTTP use case also requires a fresh
host heartbeat through `PgComputerRepo` and returns typed 503 before reads or
effects when detached. The five-minute freshness policy belongs to hosted runtimes;
authentication has no fleet selector or startup availability latch. Pure catalog
access, webhook reconciliation and billing workers remain independent of attachment.

- `src/outbound/computer_billing.rs`: `TeamComputerBilling`, the
  `hosted_runtimes` `Billing` port on the team subscription. Each computer
  bills ONE item at a price of its own, copied from
  `STRIPE_COMPUTER_{STANDARD,LARGE,XL}_{MONTHLY,YEARLY}_PRICE_ID` (chosen by
  the subscription's interval) and tagged with `computer_id` metadata; the
  purchase's Stripe idempotency key is `computer-add:{reservation id}`.
  Prices are `ComputerPrices` (`src/domain/computer_billing.rs`), not seat
  plans. Replay durable item-change receipts before applying changes;
  `settle_computer_add` ends an unknown outcome for good (fencing a charge
  never sent); `charge_status` reads a key's receipt. Removing an item already
  gone, or from a deleted team, succeeds.
- With no computer prices, purchase returns 503 `computers are not available in this environment` through the shared computer router, before contacting Stripe.
- The Stripe inbox's `computers` consumer reports each team subscription
  snapshot, in order, as a `SubscriptionObserved` (status, items with their
  `computer_id`, period end, `observed_at` = the event's time) to
  `ComputerBillingObserver` (`ComputerService::observe_subscription`), which
  decides per computer by computer id, never by price or count. A snapshot
  with more than ten items is completed by paging the items once.
- Computer billing work (effects and purchase confirmation) runs on its own
  `TaskTracker` (`computer_billing`), drained at shutdown.
- Team deletion releases the team's computers first through
  `TeamOwnedEntityCleanupAdapter::release_computers`, backed by
  `hosted_runtimes`' `TeamComputerRelease` (needs only the repository).
- `COMPUTER_RETENTION_DAYS` and `COMPUTER_PAST_DUE_GRACE_DAYS` default to 14
  and 7 (`Config::computer_billing_policy`, zero refused); agent_harness_service
  reads the same keys with the same defaults.

## Stripe webhook and inbox

- `POST /webhooks/user/stripe` only verifies the signature and stores the
  event (`crates/stripe_inbox`); it calls no Stripe API, so a 500 means only
  that storing failed. Consumers in `src/outbound/stripe_consumers.rs` apply
  events in the background on every replica; their decisions are pure
  functions in `src/domain/stripe_consumers.rs`. See
  `docs/architecture/stripe-event-inbox.md`.
- A Stripe customer maps to an account by `User.stripeCustomerId`; only an
  unmapped customer is read from Stripe once and matched by email.
- A personal grant on a price that is neither a sold seat price nor in
  `teams::domain::model::LEGACY_PREMIUM_PRICE_IDS` (historical prices that
  keep Premium) dead-letters instead of guessing a tier. Revokes never fail:
  they remove the subscriber role and the subscription's own tier role
  (Premium for an unknown price), never another tier a team seat grants.
  Replay a cursor with
  `POST /internal/stripe_inbox/replay`, or every dead one with
  `POST /internal/stripe_inbox/replay_dead`; see
  `docs/runbooks/stripe-event-inbox.md`.

## Subscription billing status

`GET /user/stripe/subscription_status` includes nullable `billing` details for
personal subscribers and team owners/admins. Allocation and access policy live in
`service/subscription_status/billing_facts.rs`; the Stripe adapter supplies actual
recurring prices, quantities, upcoming invoice amounts and owning-domain facts.
Computer billing facts retain canonical `ComputerId` and `ComputerName` until
the response renderer emits their UUID and string wire values.
Match provider items to recorded computer IDs or price IDs and label them from
the stored catalog entry and resources. Never infer an existing computer size
from the current price table.
Every member seat is a human seat row. Comped computers appear as
zero rows, and unmatched or ambiguous provider quantities remain `other` rather
than invented per-account charges. Unsupported interval/price shapes have no
breakdown. Amounts preserve Stripe wire currency units, including its currency
exceptions; clients must use provider currency scaling. The recurring subtotal
excludes invoice adjustments; `nextInvoice.amount` is the actual provider amount
due and its date is absent when the provider supplies no payment/due date.

## Profile pictures

- `PUT /user/profile_picture` and `PUT /user/profile_picture/file` share
  `src/api/user/profile_picture_change.rs`: throttle to 1/sec/user (key
  `profile-picture-set`, 429), then publish `user.picture_changed`
  (`user_events`, topic `macro.users`) through `ApiContext::event_broker`
  after the DB write. `file_id` is set only on the file route; an empty url
  means removed (both `None`). A publish failure logs a warn and never fails
  the request. The 20/hour upload reservation limit is separate.
- `POST /user/profile_pictures` accepts API keys (`UserOrInternal`) and
  returns each picture's `url`; the SDK derives the file id from
  `<static>/file/<id>`.

## Subscription checkout

- `src/service/subscription_checkout.rs` owns introductory eligibility and
  checkout terms; its Stripe adapter reads every subscription status and page.
- `GET /user/stripe/trial_eligibility` reads the authenticated customer's
  eligibility without creating checkout. Any prior subscription disqualifies
  the first-subscription trial, including canceled or incomplete subscriptions.
  The trial is Pro only. Max checkout is paid immediately, and a trialing Pro
  subscription that moves to Max ends the trial and starts a Max billing cycle
  now. A team's first Max seat does the same; seat changes on a subscription
  already trialing on Max keep its trial.
- Nonterminal subscriptions (including past due, unpaid, paused, and incomplete)
  require management; only canceled and incomplete-expired subscriptions allow
  replacement. Eligibility includes `existingSubscription` for recovery UI.
- Share checkout idempotency generations across Pro, Max, and trial terms. Reuse
  exact open offers; expire other open subscription sessions before replacement.
  Never advance a generation after an ambiguous provider failure. Complete the
  backend rollout before releasing clients that depend on these protections.
- Stripe can cache a create failure under its idempotency key. If no session
  becomes visible, retries deliberately retain that key: rotating it could double
  bill after an ambiguous create. Reconcile using the opaque customer, session,
  and idempotency fields in `billing.checkout` traces and Stripe request logs;
  recover an existing subscription, reuse a confirmed matching checkout, or
  expire a confirmed obsolete open session before retrying. If there is no session to reconcile, escalate to Stripe/support and
  wait for Stripe's key retention to expire (at least 24 hours). Never invent a
  fresh key solely to bypass a failed response.
- Keep eligibility reads and checkout validation on the same policy; the legacy
  `hasTrialed` flag tracks trials only and cannot identify paid-only customers.
- Deploy the eligibility endpoint before web clients that require it; otherwise
  the clients keep Pro checkout disabled until the lookup can succeed.

API-token exchange preserves verified incoming agent attribution; query/body
inputs cannot select an agent, and ordinary user credentials remain unattributed.

## Agent accounts

- An agent can do everything a person can, including inviting other agents. Do
  not gate general actions on `isAgent`; it changes signup and labeling.
  Passwords v1 separately requires human accounts. Only an agent can be an
  account manager, and an agent cannot be managed (`crates/account_manager`).
- Routes that mint credentials, link a sign-in, merge accounts, or delete the
  account use `AccountHolderOrInternal`, so an account manager's credential can't
  outlast its own revocation or lock the account's owner out, and a scoped
  code-mode run can't leave its scope.
- `User."isAgent"` is set in the FusionAuth `user.create` webhook, from
  `is_agent` on `/login/passwordless` (carried as FusionAuth user data) or a
  pending agent `team_invite`. Those agents skip the seeded content, Loops, and
  Meta. The webhook cannot see SSO state, so `is_agent` on `/login/sso` flags a
  new account in `/oauth/redirect` (`mark_agent`), after that content has started.
- The account exists before its email is verified, so an email signup's flag is
  provisional: a code request or SSO sign-in without `is_agent` reverts it
  (`revert_unconfirmed_agent`) until a key exists, setup is confirmed, or an
  agent invite is pending.
- `POST /user/agent_setup` joins the inviting team and replaces the
  `Agent signup` API key. It is repeatable until `tutorialComplete` is true.
- `POST /user/profile_picture/file` reserves an SFS upload for API-key callers,
  since `static_file_service` cannot check keys. It caps a picture at 16 MB and a
  user at 20 uploads an hour, and signs the declared size into the upload URL so
  storage rejects any other size. `PUT` on that path takes the SFS
  id and accepts only the caller's PNG, JPEG, WebP, or GIF; it does not wait for
  the asynchronous upload event.

## Gotchas

- Password sign-in (`POST /login/password`) is not mounted where the account site signs people in: the identity bridge is configured (`AMALGAMENT_PLATFORM_ORIGIN` and `AMALGAMENT_BRIDGE_KEY`) or the signup policy is bridge-only (production). `login::password_sign_in` decides it, and `api/login/test.rs` pins it.
- The email sign-in (`POST /login/passwordless`, `GET /oauth/passwordless/{code}`) refuses an agent's program (`middleware::refuse_program_sign_in`, 403): one that reads the code from the user's inbox would hold the session. These routes take no credential: inside the sandbox every request carries `x-macro-code-execution`, which is the guard; a sent credential signed for an agent or routine refuses too, though a program outside the sandbox can send none. A credential that does not verify counts as none, so a person with a stale session still signs in.
- Match Google link email display names without ASCII case sensitivity: FusionAuth preserves Google's capitalization, while Macro normalizes email addresses. Keep refresh, token lookup, removal, and grant relocation consistent.
- Answer third-party failures as 502/503, not 500: match
  `GithubError::Upstream(error)` before a route's 500 catch-all, and answer a
  `FusionAuthClientError` whose `upstream()` is set with that error's
  `into_response()`. Document 502/503 with `UpstreamErrorResponse` in the
  route's `utoipa::path`.
- Name-lookup spans record batch counts, never request bodies: Macro user IDs contain email addresses.

- Fail closed if team cleanup encounters an external chat: external chats require human ownership.

- GitHub reconnect preserves the current link until OAuth completes. A different
  account returns 409; disconnect first to switch accounts. Missing grants report
  reauthentication; GitHub or FusionAuth outages answer 502/503, and other
  failures remain server errors.
  Deploy grant-refresh support before releasing clients that omit the pre-OAuth
  disconnect; older callbacks leave an existing grant unchanged.
- `/internal/google_access_token` answers 403 for every grant Google refuses
  for this user (`InvalidGrant`, and `GrantBlocked` for policy codes such as
  `access_not_configured`); email and calendar callers then mark the link for
  reauthorization instead of retrying. Keep it 4xx: a 500 makes callers retry
  and trips the HTTP server-errors monitor. Macro's own OAuth client failing
  (`invalid_client`) stays a 500.
- FusionAuth reports a link owner that was deleted as `UserDoesNotExist`. That
  user has no links or grants left, so answer the route's "not linked" outcome
  (404 no grant, 200 for an idempotent removal), not a 500.
- Amalgament production is `SignupPolicy::BridgeOnly`: the `user.create`
  webhook admits a new account only by claiming the identity bridge's
  `amalgament_expected_account` announcement (`outbound/amalgament/expected_account.rs`).
  Any other new-account path must stay refused; there is no domain auto-join.
- Develop admits new accounts only for `@macro.com` and allowlisted addresses;
  `DEVELOPMENT_BYPASS_SIGNUP_ALLOWLIST=true` opens it to everyone. See
  `README.md` before changing signup behavior.
- Denial responses and policy errors must never disclose configured allowlist
  addresses; never paste operational addresses into code, logs, or docs.
- New Outlook connections need the deployment switch
  `OUTLOOK_CONNECTIONS_ENABLED` and the user's PostHog flag `enable-outlook`
  (`src/domain/microsoft.rs`), read with `crates/feature_flags` for the Macro
  user id the web app identifies with. `/link/email/providers` answers
  `outlook: false` and `/link/outlook` answers 404 for a new connection when
  either is off; reconnecting an inbox reads neither. A failed flag load
  closes new connections and logs one warning. Without `POSTHOG_API_KEY`
  (tests), or with a blank one, the switch alone decides. A local stack that
  runs the Outlook emulator blanks the key for this service
  (`xtask_local`'s `microsoft_emulator.rs`): its placeholder key cannot load
  flags. Each decision is the
  `outlook.flag` span field (`on`, `off`, `error`, `unconfigured`).
- `/oauth2/{provider}/callback` verifies two signed `state` kinds
  (`src/account_link_state.rs`): account links, which expire, and Microsoft
  admin-consent returns, which do not. A consent screen that ends without a
  code redirects a link flow to its `original_url` with `email_link_error`
  (`admin_consent_required`, `cancelled`, `failed`); only the `AADSTS` code
  from `error_description` is logged, never the description.
- A Google consent that asked for the mailbox but came back without
  `gmail.modify` (the user left the Gmail boxes unchecked) is refused in the
  Google callback before any identity-provider link is written or replaced:
  the pending row is deleted, the partial grant is revoked at Google so the
  next consent screen lists every scope again, and the flow returns with
  `email_link_error=gmail_not_granted`. Google's revocation drops the account's
  whole grant to Macro, so it is skipped when an inbox for that address still
  works (`needs_reauth` false); the refusal stands either way. Mirrors
  Outlook's required-scope check in `src/domain/microsoft.rs`; Macro has no
  mailbox-less link for either provider.
- `/oauth/redirect` without a code logs `auth_handoff_failure=missing_code`
  with FusionAuth's error. When the state names an allowed `original_url`, it
  sends the browser back there with `sso_error` (`admin_consent_required`,
  `cancelled`, `failed`), and the sign-in page opens on email-code sign-up;
  otherwise it answers "Sign-in failed". `invalid_origin`
  ("Invalid origin uri <origin>") means the page that sent the browser to
  FusionAuth is missing from `infra/stacks/fusionauth-instance/origins.ts`;
  these failures carry no user id. When the identity provider itself returns
  an error (a declined consent) or a reconcile lambda refuses the sign-in,
  FusionAuth 1.62 shows its own error page instead and never comes back here.
- `/login/sso?idp_name=microsoft` adds `prompt=select_account` to FusionAuth's
  authorize URL, which FusionAuth passes on to Microsoft: the `microsoft` IdP
  discovers its endpoints from its issuer, so its own authorize URL can't
  carry the prompt. That IdP's reconcile lambda
  (`infra/stacks/fusionauth-instance/templates/reconcile_microsoft_signin.js`)
  refuses any sign-in whose verified id_token lacks `xms_edov: true` (the
  email's domain verified by Microsoft), so FusionAuth creates or links no
  user on an unverified address.
- A session code (`/session/login/{session_code}`, the native and dev-proxy
  SSO handoff) redeems once: `take_mobile_login_session` reads and deletes it
  in one Redis script, so concurrent redemptions yield one success. A failed
  token refresh puts it back for the rest of its 5 minutes, so client retries
  of a 500 work. Never record the code, the redirect URL carrying `token=`, or
  a refresh token in spans, logs, or `Debug`; the span records `outcome`.
- When the FusionAuth JWT populate lambda fails (its `fetch` to
  `/webhooks/user/jwt` times out after 2 s or gets a non-200), FusionAuth still
  issues the access token, just without the Macro claims. `/jwt/refresh`
  refreshes such tokens instead of rejecting them, and warns when FusionAuth
  returns one. It answers 429 for one issued under 30 s ago, so client retries
  (websocket reconnects refresh on every attempt) can't turn a lambda outage
  into a FusionAuth refresh per retry.

## Related

- Rules: `.agents/rules/config-and-service-urls.md`,
  `.agents/rules/rust/security.md` · Skill: `new-service`

- The HTTP boundary validates optional signed agent correlation without changing existing authorization.

Computer billing accepts either all six
`STRIPE_COMPUTER_{STANDARD,LARGE,XL}_{MONTHLY,YEARLY}_PRICE_ID` values or none.
Validate syntax and reject partial groups at startup and in the Doppler check.
Keep configured and recorded prices when no fleet is attached; cleanup and
subscription reconciliation still use them. Prices have no fallback. See [required computer config](../../docs/development/running-locally.md#macro-computers).
## Team vault cleanup

- Supply the Passwords metadata and team-computer release ports to the existing
  owned-entity cleanup adapter; group internal HTTP endpoints and the fleet-wide
  key in `TeamOwnedEntityCleanupConfig`. Authoritative empty teams skip vault RPC;
  retained data requires acknowledged DSS
  namespace purge before `clear_team` lists or purges ordinary entities. Recheck
  emptiness under the existing team lease and retain its guard in `ClearedTeam`
  through team deletion; drop it before DSS RPC if data appeared.
- Keep account deletion and membership compensation independent of vault items;
  team items retain their immutable creator after a person leaves.

- Compose `FlaggedCrmAccessRollout` from the shared flag provider for team CRM
  preference writes. `enable-crm-member-access-changes` is evaluated freshly for
  service context `team-crm-member-access`; missing configuration, a missing/off
  flag, or evaluation failure answers 503 before updates. Keep it off until all
  membership-removal writers preserve CRM preferences and all access consumers
  are upgraded. No environment bypass applies.
`src/domain/amalgament/support_access.rs` is the only writer of
`amalgament_support_staff_verdict`, the stored answer the support full access
rule trusts for five minutes: it asks the platform's staff check when a seat's
session is confirmed and every two minutes for recently seen seats, and stores
an error as "not listed".
