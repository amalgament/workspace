# Macro App Frontend

This is the root directory for the [solidjs](https://www.solidjs.com/) frontend application known as _Macro_

We use the [bun](https://bun.sh/) as a javascript package manager and runtime for the [vite](https://vite.dev/) development server.

The production application is compiled down to a static javascript bundle using a traditional SPA-like architecture.

## Production analytics configuration

For local production builds, set `VITE_POSTHOG_API_KEY` in the environment
or the ignored `apps/web/.env.production.local`. Vite loads this file
automatically. CI continues to inject the GitHub `POSTHOG_API_KEY` secret. Keep
the value out of tracked env files. PostHog starts only with
`VITE_POSTHOG_ENABLED=true` and a `VITE_POSTHOG_HOST`; a build with a key and
an empty or Macro host fails (`src/lib/analytics/posthog-config.ts`).

### Toolchain Management

If you have the [nix](https://nixos.org/learn/) package manager installed on your system then you can drop into a nix shell where everything you need is installed for you.

`nix develop`

## Local Playwright

For the local smoke suite, prefer the repo-level harness:

```bash
just local-e2e
```

This starts a named headless stack through the same xtask orchestration as
`just run_local`, seeds local fixture data into that isolated instance, and
runs Playwright against a Vite server connected to the instance proxy. The
harness generates local bearer-token auth from the stack's generated env; it
does not need a refresh token or the legacy local-E2E compose overlay.

Set `LOCAL_E2E_INSTANCE` to reuse a different named stack. The default is
`local-e2e`.

The local smoke suite can import `localE2ESeed` from `tests/e2e/fixtures/local-e2e-seed.ts`. That helper loads the actual seed files used by `seed_cli` (`local_e2e/users.json`, `documents.json`, `channels.json`, and `channel_messages.json`) and exposes raw rows plus lookup maps by id/name/email. The small `local_e2e/manifest.json` only names the smoke aliases.

For Playwright UI mode, run:

```bash
just local-e2e-ui
```
