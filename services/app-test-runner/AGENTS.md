# app-test-runner

## What it is

The headless browser behind the TestApp AI tool: a Node process with
Playwright's Chromium headless shell that runs one app test at a time for the
harness and kills its browser after each run.

## How it works

The harness (`crates/workspace_apps/src/outbound/chromium_test_runner.rs`)
opens a WebSocket to `/run` over the Unix socket at `APP_TEST_SOCKET` (TCP
`PORT` when that is unset, for a local run) and sends one `run` message (the version's html,
css and js and the steps). `src/driver.ts` launches a fresh Chromium, renders
the app with the web app's own `wrapperDocument`
(`apps/web/src/features/block-app/core/srcdoc.ts`), so the frames, content
policy and SDK prelude are the workspace's, and refuses every request the page
makes. Each bridge call the app makes goes back over the socket as `call`;
the harness answers it as the person and sends `result`. After the steps it
sends one `trace` and closes the browser. A second connection while a run is
going is closed with 1013 (busy), and the harness tries again. The relay
functions are Playwright bindings that answer only the host page's own
frame. A browser that does not close within 10 s, or a run past 75 s, exits
the process, and the container restarts.

## Boundaries

- Holds no secrets and reads no env file. In production it runs in
  `infra/amalgament/compose.yml` as `app_test_runner` with no network
  (`network_mode: none`), 1 GB of memory, no capabilities and a read-only
  root; its only way out is the socket on the `app_test_socket` volume it
  shares with the harness.
- Not in the root Bun workspace: its own `package.json` and `bun.lock`.

## Checks

- Build the image: `docker build -f docker/app-test-runner.Dockerfile .`
  (its own `.dockerignore` sends only this package and the three frame
  files).
- Smoke test: run the image with the socket volume, then connect to
  `ws+unix://<socket>:/run`, send a `run`, answer each `call` with a
  `result`, and read the `trace`.

## Gotchas

- Chromium's own sandbox is off (`chromiumSandbox: false`): it needs user
  namespaces the container does not grant. The container is the sandbox.
- Images never load in a test (no network); a refused image is reported in
  `blockedRequests`, not as an app error. Chromium's notice about the frame
  policy's `webrtc` directive is dropped, since every app frame produces it.
