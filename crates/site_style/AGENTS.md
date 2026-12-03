# site_style

## What it is

Part of built things (Amalgament): `ReadSiteStyle` reads a live website's look (logo, colors and their roles, root CSS variables, fonts and web-font links, heading and button styles, navigation and footer links) from its public page, so the AI builds a workspace app in the style of the person's own site and publishes it on their domain (`crates/customer_domains`).

## Start here

- `src/domain/extract.rs`: what is read from the HTML and CSS, and the caps.
- `src/domain/css.rs`: the forgiving CSS reader (nom); unreadable CSS is skipped, never an error.

## Scope

- Owns: reading a public page's look.
- Not here: building or publishing the app → `crates/workspace_apps`, `crates/app_publishing`.

## Boundaries

- Depends on: `public_http` (feature `fetch`): https to public addresses only, on every redirect hop.
- Used by: `ai_tools` (every host).

## Checks

- `cargo test -p site_style --all-features` (no network: the fetcher is a fake).

## Gotchas

- Reads at most 6 linked stylesheets and 2 MB per resource; `notes` says what was missed. Pages that build their look in JavaScript show little; say so rather than guess.
- A published app's frame has no network but `img-src` for its manifest's `imageHosts`: the logo loads only when its host is declared there, and web fonts do not load, so apps name the font families with close fallbacks.
