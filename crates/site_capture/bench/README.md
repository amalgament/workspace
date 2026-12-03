# Site rebuild bench

Scores how faithfully a model rebuilds a site from a capture: for each site it captures the site (up to `--max-pages`), shows the model the first page's desktop and phone screenshots and outline (`prompt.md`), compares the model's page with the original (`ComparePage`'s scoring), and writes `report.md`, `report.json` and `<site>-desktop.png` / `<site>-phone.png` side-by-side images (original left).

## In CI

`cargo test -p site_capture --all-features bench` runs the whole pipeline on recorded pages (`src/bench/test.rs`): no browser, no model.

## Recorded pages

`--fixtures <dir>` replays `<dir>/<site>/desktop.png|html`, `phone.png|html` (the site as captured) and `rebuild-desktop.png|html`, `rebuild-phone.png|html` (its rebuild as drawn), where `<site>` is the address as `site_capture::bench::slug` writes it. The HTML is a rendered document with the capture script's outline in it.

## Live (by hand)

Calls Browser Run (metered: a few browser minutes per site) and the model through the AI gateway (metered per token). Keep the site list outside the repository; run it only on sites you may benchmark.

```
BROWSER_RUN_ACCOUNT_ID=... BROWSER_RUN_API_TOKEN=... AI_GATEWAY_API_KEY=... \
  cargo run -p site_capture --features bench --bin site_capture_bench -- \
  --sites /path/to/sites.txt --out /path/to/bench-out --model anthropic/claude-sonnet-4.5 --max-pages 3
```
