/**
 * The app test runner: a headless Chromium that runs one app test at a time
 * for the apps service's TestApp tool (crates/workspace_apps, the
 * `AppTestRunner` port).
 *
 * The harness opens a WebSocket to /run and sends one `run` message: the
 * app version's html, css and js and the steps. The runner launches a fresh
 * Chromium, renders the app exactly as the workspace does (the web app's own
 * `wrapperDocument`, the same sandboxed frames, content policy and SDK
 * prelude), and blocks every request the page makes. Each bridge call the
 * app makes goes back over the same socket as a `call` message; the harness
 * answers it through the apps service as the person and sends a `result`.
 * The runner then does the steps, sends one `trace` message and kills the
 * browser. It holds no credentials and reaches nothing but the harness.
 */
import { chmodSync, rmSync } from 'node:fs';
import { createServer } from 'node:http';
import type { Browser, Frame, Locator, Page } from 'playwright-core';
import { chromium } from 'playwright-core';
import { type WebSocket, WebSocketServer } from 'ws';
import {
  APP_SANDBOX,
  NO_FEATURES,
  wrapperDocument,
} from '../../../apps/web/src/features/block-app/core/srcdoc';
import {
  CALL,
  FRAME_ERROR,
  HELLO,
  LEFT,
  RESULT,
} from '../../../apps/web/src/features/block-app/core/protocol';

/**
 * Where the runner listens: the Unix socket at APP_TEST_SOCKET (in
 * production, on the volume it shares with the harness; the container has no
 * network at all), else TCP PORT for a local run.
 */
const SOCKET = process.env.APP_TEST_SOCKET ?? '';
const PORT = Number(process.env.PORT ?? 8940);
/** Largest run message the harness may send. */
const MAX_PAYLOAD = 4 * 1024 * 1024;
/** How long a browser may take to close before the process exits. */
const CLOSE_MS = 10_000;
/**
 * The hard limit on one run: past it the process exits and the container
 * restarts, whatever is stuck (a hung launch or close).
 */
const HARD_MS = 75_000;
/** Longest a whole run may take before the browser is killed. */
const RUN_MS = 60_000;
/** Longest the harness may take to answer one bridge call. */
const CALL_MS = 20_000;
/** Longest the app gets to load and say hello. */
const LOAD_MS = 10_000;
/** How long a step waits for the app's calls to settle afterwards. */
const SETTLE_MS = 2_000;
const MAX_TEXT = 4_000;
const MAX_CONSOLE = 100;
const UNKNOWN_DIRECTIVE = "Unrecognized Content-Security-Policy directive 'webrtc'";
const BLOCKED_IMAGE = /^Loading the image '([^']*)' violates/;

type Step =
  | { action: 'fill'; target: string; value: string }
  | { action: 'click'; target: string }
  | { action: 'select'; target: string; value: string }
  | { action: 'check'; target: string; checked?: boolean }
  | { action: 'waitForText'; text: string; timeoutMs?: number }
  | { action: 'expectText'; text: string }
  | { action: 'expectNoText'; text: string };

type RunMessage = {
  type: 'run';
  html: string;
  css: string;
  js: string;
  steps: Step[];
};

type ResultMessage = {
  type: 'result';
  id: number;
  ok: boolean;
  value?: unknown;
  error?: string;
  code?: string;
};

type StepOutcome = { ok: boolean; error?: string; visibleText: string };
type ConsoleEntry = { level: 'error' | 'warning' | 'log'; text: string };

/** The page the app's wrapper frame sits in, playing the workspace host. */
function hostDocument(html: string, css: string, js: string): string {
  // Tests run in the light look; the frame falls back to its own defaults.
  const wrapper = wrapperDocument({ html, css, js }, undefined, []);
  const literal = JSON.stringify(wrapper).replace(/</g, '\\u003c');
  return `<!doctype html>
<html><head><meta charset="utf-8"><style>html,body{margin:0;height:100%}iframe{display:block;width:1024px;height:768px;border:0}</style></head>
<body><script>(() => {
  const frame = document.createElement('iframe');
  frame.setAttribute('sandbox', '${APP_SANDBOX}');
  frame.setAttribute('allow', "${NO_FEATURES}");
  frame.setAttribute('referrerpolicy', 'no-referrer');
  frame.setAttribute('title', 'App');
  let port = null;
  window.addEventListener('message', (event) => {
    if (event.source !== frame.contentWindow) return;
    const data = event.data;
    if (data && data.type === '${LEFT}') { window.__amgReport('left'); return; }
    if (port || !data || data.type !== '${HELLO}' || event.ports.length !== 1) return;
    port = event.ports[0];
    port.onmessage = async (message) => {
      const data = message.data;
      if (!data) return;
      if (data.type === '${LEFT}') { window.__amgReport('left'); return; }
      if (data.type === '${FRAME_ERROR}') { window.__amgReport('error:' + String(data.message)); return; }
      if (data.type !== '${CALL}' || typeof data.id !== 'number') return;
      // A Blob cannot cross to the runner; a download is only recorded.
      const args = data.method === 'download' && data.args ? { name: data.args.name } : data.args;
      const answer = await window.__amgBridge(JSON.stringify({ method: data.method, args }));
      port.postMessage({ type: '${RESULT}', id: data.id, ...JSON.parse(answer) });
    };
    window.__amgReport('hello');
  });
  frame.srcdoc = ${literal};
  document.body.append(frame);
})();</script></body></html>`;
}

function shorten(text: string): string {
  const trimmed = text.trim();
  return trimmed.length > MAX_TEXT
    ? `${trimmed.slice(0, MAX_TEXT)} [...]`
    : trimmed;
}

/** The first of `candidates` that names something on the page. */
async function first(candidates: Locator[]): Promise<Locator | null> {
  for (const candidate of candidates) {
    try {
      if ((await candidate.count()) > 0) return candidate.first();
    } catch {
      // A target that is not a valid selector simply matches nothing.
    }
  }
  return null;
}

function field(frame: Frame, target: string): Promise<Locator | null> {
  return first([
    frame.getByLabel(target),
    frame.getByPlaceholder(target),
    frame.locator(`[name="${target.replace(/"/g, '\\"')}"]`),
    frame.locator(target),
  ]);
}

function control(frame: Frame, target: string): Promise<Locator | null> {
  return first([
    frame.getByRole('button', { name: target }),
    frame.getByRole('link', { name: target }),
    frame.getByText(target, { exact: true }),
    frame.getByText(target),
    frame.locator(target),
  ]);
}

async function visible(frame: Frame, text: string): Promise<boolean> {
  const matches = frame.getByText(text);
  const count = await matches.count();
  for (let index = 0; index < count; index += 1) {
    if (await matches.nth(index).isVisible()) return true;
  }
  return false;
}

async function appText(frame: Frame): Promise<string> {
  try {
    return shorten(await frame.locator('body').innerText({ timeout: 2_000 }));
  } catch {
    return '';
  }
}

/** Do one step; throws with a plain reason when it cannot. */
async function act(frame: Frame, step: Step): Promise<void> {
  const wait = 3_000;
  switch (step.action) {
    case 'fill': {
      const target = await field(frame, step.target);
      if (!target) throw new Error(`no field called ${step.target}`);
      await target.fill(step.value, { timeout: wait });
      return;
    }
    case 'click': {
      const target = await control(frame, step.target);
      if (!target) throw new Error(`nothing to click called ${step.target}`);
      await target.click({ timeout: wait });
      return;
    }
    case 'select': {
      const target = await field(frame, step.target);
      if (!target) throw new Error(`no list called ${step.target}`);
      await target.selectOption({ label: step.value }, { timeout: wait });
      return;
    }
    case 'check': {
      const target = await field(frame, step.target);
      if (!target) throw new Error(`no checkbox called ${step.target}`);
      await target.setChecked(step.checked ?? true, { timeout: wait });
      return;
    }
    case 'waitForText': {
      const timeout = Math.min(step.timeoutMs ?? 3_000, 10_000);
      try {
        await frame
          .getByText(step.text)
          .first()
          .waitFor({ state: 'visible', timeout });
      } catch {
        throw new Error(`"${step.text}" did not show within ${timeout} ms`);
      }
      return;
    }
    case 'expectText':
      if (!(await visible(frame, step.text)))
        throw new Error(`"${step.text}" is not on the page`);
      return;
    case 'expectNoText':
      if (await visible(frame, step.text))
        throw new Error(`"${step.text}" is on the page`);
      return;
  }
}

/** The app frame: the frame inside the wrapper frame. */
function appFrame(page: Page): Frame | null {
  const wrapper = page.mainFrame().childFrames()[0];
  return wrapper?.childFrames()[0] ?? null;
}

async function run(
  socket: WebSocket,
  message: RunMessage,
  holder: { browser: Browser | null }
): Promise<void> {
  const pending = new Map<number, (answer: ResultMessage) => void>();
  let nextId = 1;
  let inflight = 0;
  let settled: (() => void) | null = null;
  socket.on('message', (raw) => {
    let data: ResultMessage;
    try {
      data = JSON.parse(String(raw));
    } catch {
      return;
    }
    if (data.type !== 'result') return;
    const resolve = pending.get(data.id);
    pending.delete(data.id);
    resolve?.(data);
  });
  const ask = (method: string, args: unknown): Promise<ResultMessage> =>
    new Promise((resolve) => {
      const id = nextId++;
      const timer = setTimeout(() => {
        pending.delete(id);
        resolve({
          type: 'result',
          id,
          ok: false,
          error: 'The workspace did not answer in time.',
        });
      }, CALL_MS);
      pending.set(id, (answer) => {
        clearTimeout(timer);
        resolve(answer);
      });
      send(socket, JSON.stringify({ type: 'call', id, method, args }));
    });

  const messages: ConsoleEntry[] = [];
  const blocked: string[] = [];
  const note = (entry: ConsoleEntry) => {
    // Every app frame's policy names webrtc, which Chromium does not know
    // yet; that notice is the platform's, not the app's.
    if (entry.text.startsWith(UNKNOWN_DIRECTIVE)) return;
    // Images load in a test from nowhere (a test has no network), so a
    // refused image is reported as blocked, not as the app's error.
    const image = BLOCKED_IMAGE.exec(entry.text);
    if (image) {
      if (blocked.length < MAX_CONSOLE) blocked.push(shorten(image[1] ?? ''));
      return;
    }
    if (messages.length < MAX_CONSOLE)
      messages.push({ ...entry, text: shorten(entry.text) });
  };
  let hello: () => void = () => {};
  const helloSeen = new Promise<void>((resolve) => {
    hello = resolve;
  });
  const trace = {
    type: 'trace',
    loaded: false,
    loadedText: '',
    steps: [] as StepOutcome[],
    console: messages,
    blockedRequests: blocked,
  };
  try {
    const browser = await chromium.launch({
      headless: true,
      // The container is the sandbox: no secrets, no network but the harness,
      // no capabilities, a read-only root. Chromium's own sandbox needs user
      // namespaces the container does not grant.
      chromiumSandbox: false,
      args: ['--disable-dev-shm-usage', '--no-first-run'],
    });
    holder.browser = browser;
    const context = await browser.newContext({
      serviceWorkers: 'block',
      viewport: { width: 1024, height: 768 },
    });
    // Nothing leaves: every request the app or its frames make is refused
    // and reported. srcdoc documents need no request.
    await context.route('**/*', (route) => {
      const url = route.request().url();
      if (blocked.length < MAX_CONSOLE) blocked.push(shorten(url));
      return route.abort('blockedbyclient');
    });
    const page = await context.newPage();
    page.on('console', (entry) => {
      const type = entry.type();
      note({
        level:
          type === 'error' ? 'error' : type === 'warning' ? 'warning' : 'log',
        text: entry.text(),
      });
    });
    page.on('pageerror', (error) =>
      note({ level: 'error', text: error.message })
    );
    // Bindings, not plain functions: Playwright installs them in every
    // frame, so each answers only the host page's own script, never the
    // app's frames, which reach the host only through their port.
    const fromHost = (source: { frame: Frame }) =>
      source.frame === page.mainFrame();
    await page.exposeBinding('__amgReport', (source, what: string) => {
      if (!fromHost(source) || typeof what !== 'string') return;
      if (what === 'hello') hello();
      else if (what === 'left')
        note({ level: 'error', text: 'The app tried to open another page.' });
      else if (what.startsWith('error:'))
        note({ level: 'error', text: what.slice('error:'.length) });
    });
    await page.exposeBinding('__amgBridge', async (source, json: string) => {
      if (!fromHost(source) || typeof json !== 'string')
        return JSON.stringify({ ok: false, error: 'Not available here.' });
      inflight += 1;
      try {
        const { method, args } = JSON.parse(json);
        const answer = await ask(method, args);
        return JSON.stringify(
          answer.ok
            ? { ok: true, value: answer.value ?? null }
            : { ok: false, error: answer.error ?? 'Failed', code: answer.code }
        );
      } finally {
        inflight -= 1;
        if (inflight === 0) settled?.();
      }
    });
    const quiet = () =>
      inflight === 0
        ? Promise.resolve()
        : new Promise<void>((resolve) => {
            const timer = setTimeout(resolve, SETTLE_MS);
            settled = () => {
              clearTimeout(timer);
              settled = null;
              resolve();
            };
          });

    await page.setContent(
      hostDocument(message.html, message.css, message.js),
      {
        waitUntil: 'load',
        timeout: LOAD_MS,
      }
    );
    const loadedIn = await Promise.race([
      helloSeen.then(() => true),
      new Promise<boolean>((resolve) =>
        setTimeout(() => resolve(false), LOAD_MS)
      ),
    ]);
    const frame = appFrame(page);
    if (!loadedIn || !frame) {
      send(socket, JSON.stringify(trace));
      return;
    }
    // Let the app's first loads land before reading or acting.
    await page.waitForTimeout(300);
    await quiet();
    trace.loaded = true;
    trace.loadedText = await appText(frame);
    for (const step of message.steps) {
      try {
        await act(frame, step);
        await page.waitForTimeout(150);
        await quiet();
        trace.steps.push({ ok: true, visibleText: await appText(frame) });
      } catch (error) {
        trace.steps.push({
          ok: false,
          error: error instanceof Error ? error.message : String(error),
          visibleText: await appText(frame),
        });
        break;
      }
    }
    send(socket, JSON.stringify(trace));
  } finally {
    // Killed after every run, so nothing an app did outlives its test.
    await holder.browser?.close().catch(() => {});
    holder.browser = null;
  }
}

/** Send to the harness, unless it already went away. */
function send(socket: WebSocket, message: string): void {
  if (socket.readyState === socket.OPEN) socket.send(message);
}

let busy = false;
/** Exit now; the container's restart policy starts a fresh runner. */
function hardExit(why: string): void {
  process.stderr.write(`app test runner exiting: ${why}\n`);
  process.exit(70);
}

const http = createServer();
const server = new WebSocketServer({
  server: http,
  path: '/run',
  maxPayload: MAX_PAYLOAD,
});
server.on('connection', (socket) => {
  if (busy) {
    // Turned away after its run arrives, so the harness reads the close
    // instead of failing to send, and tries again.
    socket.once('message', () => socket.close(1013, 'busy'));
    return;
  }
  busy = true;
  const holder: { browser: Browser | null } = { browser: null };
  // A run past its time, or whose harness went away, loses its browser,
  // which ends every wait the run is in.
  const kill = () => {
    const browser = holder.browser;
    if (!browser) return;
    const stalled = setTimeout(
      () => hardExit('the browser did not close'),
      CLOSE_MS
    );
    browser
      .close()
      .catch(() => {})
      .finally(() => clearTimeout(stalled));
  };
  const hard = setTimeout(() => hardExit('a run passed its hard limit'), HARD_MS);
  const timer = setTimeout(() => {
    kill();
    socket.close(1011, 'run timed out');
  }, RUN_MS);
  let started = false;
  socket.once('message', (raw) => {
    let message: RunMessage;
    try {
      message = JSON.parse(String(raw));
    } catch {
      socket.close(1003, 'not a run');
      return;
    }
    if (message.type !== 'run') {
      socket.close(1003, 'not a run');
      return;
    }
    started = true;
    run(socket, message, holder)
      .catch((error) =>
        send(socket, 
          JSON.stringify({
            type: 'failed',
            error: error instanceof Error ? error.message : String(error),
          })
        )
      )
      .finally(() => {
        clearTimeout(timer);
        clearTimeout(hard);
        busy = false;
        socket.close(1000);
      });
  });
  socket.on('close', () => {
    kill();
    if (!started) {
      clearTimeout(timer);
      clearTimeout(hard);
      busy = false;
    }
  });
});
if (SOCKET) {
  // A socket left by the runner before a restart would refuse the listen.
  rmSync(SOCKET, { force: true });
  http.listen(SOCKET, () => {
    // Only the harness (root in its container) and this user use it.
    chmodSync(SOCKET, 0o660);
    process.stdout.write(`app test runner listening on ${SOCKET}\n`);
  });
} else {
  http.listen(PORT, () =>
    process.stdout.write(`app test runner listening on ${PORT}\n`)
  );
}
