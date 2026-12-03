#!/usr/bin/env bash
# Build the Amalgament web app (apps/web/dist) with this deployment's origins
# and feature flags. Copy apps/web/dist to the host's --web directory after.
#
# Feature flags: the upstream app turns features on through PostHog, which
# this deployment does not run, so every PostHog-backed flag without a
# build-time value is off. Each flag is set here instead. The rule (owner
# direction, 2026-11-06, "production ready"): a flag the upstream app turns on
# in development is a working feature and is on; the exceptions are listed
# with a reason. Flags not named here keep their code default (off in a
# production build).
set -euo pipefail
cd "$(dirname "$0")/../../apps/web"

on() { for name in "$@"; do export "VITE_$name=true"; done; }
off() { for name in "$@"; do export "VITE_$name=false"; done; }

export VITE_APP_ORIGIN=https://console.amalgament.com
# /login, /signup and the welcome page send people to the platform.
export VITE_ACCOUNT_ORIGIN=https://account.amalgament.com
# The Amalgament GitHub App: GitHub's install page is where repositories are chosen.
export VITE_GITHUB_APP_SLUG=amalgament

# PostHog (our US Cloud project; the key is a public browser key). The
# host is a build value so moving to our own proxy is a config change; the
# build refuses an empty host or a Macro one (scripts/posthog-host-guard.ts).
# VITE_POSTHOG_ENABLED stays false: the code ships dark, and nothing is
# tracked until the cookie notice and privacy policy describe it and this
# line is changed on purpose. Even then the app skips PostHog for a visit
# with Global Privacy Control on.
export VITE_POSTHOG_API_KEY=phc_wpkCRysb8Zuy5HvsFvXMCJKzA3rFhUCXfsKXgPMskN3X
export VITE_POSTHOG_HOST=https://us.i.posthog.com
export VITE_POSTHOG_ENABLED=true
# PostHog serves no feature flag: every flag is set below or off by default,
# so an empty or misconfigured project cannot switch a hidden surface on. To
# roll a flag out from PostHog, name its key here (comma-separated).
export VITE_POSTHOG_REMOTE_FLAGS=none
# Browser tracing reads its switch from PostHog; there is no collector.
off ENABLE_BROWSER_OTEL

# Workspace features that are on in upstream development.
on ENABLE_DATABASES ENABLE_FORMS ENABLE_DASHBOARDS \
   ENABLE_CRM ENABLE_CRM_PIPELINES ENABLE_PROJECTS ENABLE_REMINDERS \
   ENABLE_CALENDAR_UI ENABLE_CALENDAR_SCHEDULING ENABLE_CALENDAR_MEETING_NOTES \
   ENABLE_CALENDAR_SEARCH_UI ENABLE_CALENDAR_TEAM_OOO ENABLE_CALENDAR_TEAM_SHARING \
   ENABLE_CALENDAR_GUEST_INVITES ENABLE_CALENDAR_INVITATION_FORWARD \
   ENABLE_CALENDAR_ADD_SHARED_EVENT ENABLE_GRAPHQL_CALENDAR \
   ENABLE_MULTI_INBOX ENABLE_EMAIL_SIGNATURES ENABLE_EMAIL_FOCUS ENABLE_INBOX_NOTIFIED_SORT \
   ENABLE_SNIPPETS ENABLE_SLACK_ARCHIVE_IMPORT \
   ENABLE_TAG_TEAM_SHARING ENABLE_CHANNEL_THREADS_PREVIEW \
   ENABLE_ENTITY_ACTIVITY_SECTION ENABLE_ACTIVITY_FEED ENABLE_RECENT_VIEW \
   ENABLE_HISTORY_COMPONENT ENABLE_AI_EDITOR \
   ENABLE_COMPOSER_AUTO_MODE ENABLE_CHAT_V3_AGENTS ENABLE_UNIVERSAL_INPUT \
   ENABLE_ROUTINE_CONDITIONS \
   ENABLE_PPTX_EDITOR ENABLE_PSD_EDITOR ENABLE_FIG_VIEWER

# Apps the AI writes over workspace data; needs the /apps routes deployed.
on ENABLE_APPS

# Event-triggered routines for every business (owner decision, 2026-11-19).
# The harness decides who may save and run them (EVENT_ROUTINES_ENABLED with
# the outside-action meter, env/generate.py); this only shows the triggers.
on ENABLE_EVENT_ROUTINES

# Amalgament surfaces: billing and credits live on the account site, and
# developer surfaces (code reviews, code mode, runtimes, API keys, bots, the
# GitHub card, coding agents, git blame, PR and code blocks) are hidden. One
# flag drives all of it so the build cannot half-apply.
on ENABLE_AMALGAMENT_SURFACES

# The connections catalog: with CONNECTIONS_PROVIDER=composio on the server,
# Integrations search, Connect, pasted-token connect and Import are ours.
on ENABLE_PIPEDREAM_MCP

# Off on purpose.
# - AI is paid from organization credits on the account site, not through
#   the upstream app's own usage billing screens.
# - Sidebar promotions advertise upstream offers.
# - Agent DMs with Cursor and Codex need those vendors' accounts.
# - WhatsApp linking is hidden (owner decision, 2026-11-05).
# - Code reviews, git blame and bot management are developer surfaces,
#   hidden for Amalgament (owner decision, 2026-11-12).
# - Dictation: the server refuses it under prepaid credit until it is
#   priced, so the microphone would only error.
# - Ad tracking: the tag IDs in src/lib/analytics belong to the upstream
#   app's ad accounts (see docs/amalgament-self-host.md).
# - Inline AI editing (the document "Edit with AI" pill) posts straight to the
#   ai-editing worker, which spends provider keys with no prepaid-credit
#   reservation or usage row. The Caddyfile answers 404 for /ai-editing in
#   every `ai_editing` state (compose.yml), so the browser never reaches the
#   worker; the client also refuses to call it while this flag is off. Turn
#   on only once the worker reserves prepaid credit.
off ENABLE_AI_USAGE_BILLING ENABLE_SIDEBAR_PROMOTIONS ENABLE_AGENT_DMS \
    ENABLE_CODEX_AGENTS ENABLE_WHATSAPP_LINKED ENABLE_AD_TRACKING \
    INLINE_AI_EDITING ENABLE_TASKS_REVIEWS ENABLE_GIT_BLAME BOT_MANAGEMENT \
    ENABLE_DICTATION

# Off on purpose, from the 2026-11 upstream merge (owner decisions and the
# spend audit of 2026-11-17). Each is already off in a production build with
# no PostHog project; naming it here keeps it off if a default changes. The
# server side is held off separately (env/generate.py KEPT_OFF).
# - Team computers and their billing, Macro Connect and passwords are
#   upstream services this deployment does not run.
# - Agent teammates need LiveKit speech and agent repos, both off.
# - Suggestions and routine suggestions run AI nobody asked for.
# - Read receipts add a tracking image to every sent email; they are off in
#   the database and need disclosure before they are ever on.
# - Microsoft sign-up would create accounts outside the platform.
off ENABLE_MACRO_COMPUTERS ENABLE_MACRO_CONNECT ENABLE_PASSWORDS \
    ENABLE_AGENT_TEAMMATES ENABLE_SUGGESTIONS ENABLE_ROUTINE_SUGGESTIONS \
    ENABLE_EMAIL_READ_RECEIPTS ENABLE_MICROSOFT_SIGNUP

# The unified Notifications view (rail bell, /notifications, the Approve row
# for requests filed under a team such as an app's data share request).
# PostHog serves no flags to this build (VITE_POSTHOG_REMOTE_FLAGS=none), so
# it is switched on here; Home does not list team-filed requests.
on ENABLE_UNIFIED_NOTIFICATIONS

# App publishing (the Publish card and Settings > Domains). On with the
# server side: settings published_apps.enabled (env/generate.py) and the
# published-apps runtime deployed (both done for release 5.2). Turn off
# together with them.
on ENABLE_APP_PUBLISHING

NODE_OPTIONS=--max-old-space-size=14336 just build-prod
