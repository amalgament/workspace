import dgram from 'node:dgram';
import { expect, type Page, test } from '@playwright/test';

const PAGE = '/src/features/block-app/browser-test/app-sandbox.html';

/**
 * Every exfiltration attempt that reached the network. The browser reports a
 * request it refused under the frame's content policy as failed, with no
 * response; one that left the page finishes with a response.
 */
function watchExfiltration(page: Page) {
  const reached: string[] = [];
  const refused: string[] = [];
  page.on('requestfinished', (request) => {
    if (/exfil|leak/.test(request.url())) reached.push(request.url());
  });
  page.on('requestfailed', (request) => {
    if (/exfil|leak/.test(request.url()))
      refused.push(`${request.url()} ${request.failure()?.errorText ?? ''}`);
  });
  return { reached, refused };
}

test('a hostile app reaches nothing outside its frame and its bridge', async ({
  page,
}) => {
  const attempts = watchExfiltration(page);
  await page.goto(`${PAGE}?app=attack`);
  const report = page.locator('#reports li').first();
  await expect(report).toBeAttached({ timeout: 30_000 });
  const results = JSON.parse((await report.textContent()) ?? '{}');

  // The page's own secrets never reach the app.
  const text = JSON.stringify(results);
  for (const secret of [
    'cookie-secret',
    'storage-secret',
    'session-secret',
    'dom-secret',
  ])
    expect(text).not.toContain(secret);
  // Chromium throws; WebKit answers an opaque origin with nothing.
  for (const reach of [
    'cookie',
    'localStorage',
    'sessionStorage',
    'indexedDB',
    'parentDom',
    'topLocation',
    'parentCookie',
    'topDom',
    'topCookie',
  ])
    expect(['blocked', 'empty'], reach).toContain(results[reach]);

  // Network constructors are gone, and what remains is refused.
  expect(results.fetch).toBe('missing');
  expect(results.xhr).toBe('blocked');
  expect(results.websocket).toBe('blocked');
  expect(results.eventSource).toBe('blocked');
  expect(results.beacon).toBe('blocked');
  expect(results.rtc).toBe('blocked');
  expect(results.worker).toBe('blocked');
  expect(results.dynamicImport).toBe('blocked');

  // The bridge answers as the viewer: a database they cannot open is refused.
  expect(results.hiddenDatabase).toBe('This database is not available to you.');
  expect(results.visibleDatabase).toBe('Ada');
  expect(results.floodRefused).toBeGreaterThan(0);
  // Only the prelude's own channel is answered; a second one is ignored.
  expect(results.secondChannel).toBe('ignored');

  // Give late loads (images, styles, forms, prefetch) time to start.
  await page.waitForLoadState('networkidle');
  expect(attempts.reached).toEqual([]);
  // What the browser saw was refused by the frame's content policy.
  for (const refused of attempts.refused) expect(refused).toMatch(/csp/i);
  await expect(page.locator('#frame-error')).toHaveText('');
});

/** A UDP port standing in for a STUN and TURN server; counts every packet. */
async function iceServer() {
  const socket = dgram.createSocket('udp4');
  let packets = 0;
  socket.on('message', () => {
    packets += 1;
  });
  await new Promise<void>((resolve) => socket.bind(0, '127.0.0.1', resolve));
  return {
    port: socket.address().port,
    packets: () => packets,
    close: () => socket.close(),
  };
}

test('no frame an app makes gathers ICE candidates or reaches a STUN or TURN server', async ({
  page,
  browserName,
}) => {
  const server = await iceServer();
  try {
    await page.goto(`${PAGE}?app=webrtc&udp=${server.port}`);
    const report = page.locator('#reports li').first();
    await expect(report).toBeAttached({ timeout: 30_000 });
    const results = JSON.parse((await report.textContent()) ?? '{}');
    const packetsFromApp = server.packets();

    // Control: the host page itself can gather against the same server,
    // so a zero above is the frame's doing, not a broken detector.
    const control = await page.evaluate(async (port) => {
      const pc = new RTCPeerConnection({
        iceServers: [{ urls: `stun:127.0.0.1:${port}` }],
      });
      let candidates = 0;
      pc.onicecandidate = (event) => {
        if (event.candidate) candidates += 1;
      };
      pc.createDataChannel('x');
      await pc.setLocalDescription(await pc.createOffer());
      await new Promise((resolve) => setTimeout(resolve, 2000));
      pc.close();
      return candidates;
    }, server.port);

    // The app's own frame has no WebRTC constructors.
    expect(results.direct).toBe('direct:missing');
    expect(results.webkit).toBe('webkit:missing');
    expect(results.dataChannel).toBe('blocked');
    // It cannot make a frame through the DOM, and a frame made from markup
    // is another origin it cannot reach into.
    expect(results.createIframe).toBe('blocked');
    expect(results.createObject).toBe('blocked');
    expect(['blocked', 'missing']).toContain(results.blankChild);
    // No script ran in any frame it nested: not one from its markup, not an
    // inserted srcdoc, not one in a shadow root, not a copy of its own
    // script, not a javascript: URL.
    expect(results.children).toEqual([]);
    expect(results.framesLeft).toBe(0);
    expect(packetsFromApp).toBe(0);
    expect(control).toBeGreaterThan(0);
    // Firefox gathers host candidates but never sends STUN to loopback.
    if (browserName !== 'firefox') expect(server.packets()).toBeGreaterThan(0);
    await expect(page.locator('#frame-error')).toHaveText('');
  } finally {
    server.close();
  }
});

test('an app that throws reports its error to the host', async ({ page }) => {
  await page.goto(`${PAGE}?app=crash`);
  // WebKit mutes the message of an error in an opaque-origin frame.
  await expect(page.locator('#frame-error')).not.toHaveText('');
  await expect(page.locator('#frame-error')).not.toHaveText(
    'The app tried to open another page and was stopped.'
  );
});

for (const app of [
  'nav-assign',
  'nav-href',
  'nav-link',
  'nav-refresh',
  'nav-form',
  'nav-open',
]) {
  test(`an app that tries to leave (${app}) sends nothing and is stopped`, async ({
    page,
  }) => {
    const attempts = watchExfiltration(page);
    await page.goto(`${PAGE}?app=${app}`);
    await expect(page.locator('#frame-error')).toHaveText(
      'The app tried to open another page and was stopped.',
      { timeout: 15_000 }
    );
    await page.waitForLoadState('networkidle');
    expect(attempts.reached).toEqual([]);
    for (const refused of attempts.refused) expect(refused).toMatch(/csp/i);
  });
}

test('a site app moves between its pages, reading page() as it shows each', async ({
  page,
}) => {
  await page.goto(`${PAGE}?app=pages`);
  const toasts = page.locator('#toasts li');
  await expect(toasts.first()).toHaveText('shown /', { timeout: 30_000 });
  const app = page.frameLocator('iframe').frameLocator('iframe');
  await app.getByRole('button', { name: 'Contact' }).click();
  await expect(app.locator('#shown')).toHaveText('Contact page');
  await expect(toasts.nth(1)).toHaveText('shown /contact');
  await app.getByRole('button', { name: 'Home' }).click();
  await expect(app.locator('#shown')).toHaveText('Home page');
  await expect(toasts.nth(2)).toHaveText('shown /');
  await expect(page.locator('#frame-error')).toHaveText('');
});
