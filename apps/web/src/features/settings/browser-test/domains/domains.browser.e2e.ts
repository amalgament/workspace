import { expect, type Page, test } from '@playwright/test';

/** Where `DOMAINS_SCREENSHOT_DIR` is set, each state is saved there too. */
const SCREENSHOT_DIR = process.env.DOMAINS_SCREENSHOT_DIR;

async function open(page: Page, query: string) {
  // Nothing leaves the page: the fixture seeds every answer.
  await page.route(
    (url) => url.hostname !== '127.0.0.1',
    (route) => route.abort()
  );
  await page.goto(`/?${query}`);
  await expect(page.getByRole('heading', { name: 'Domains' })).toBeVisible();
}

async function box(page: Page, selector: string) {
  const found = await page.locator(selector).first().boundingBox();
  if (!found) throw new Error(`${selector} is not laid out`);
  return found;
}

/** No part of the page reaches past the viewport. */
async function expectNoHorizontalOverflow(page: Page) {
  const overflow = await page.evaluate(() => {
    const scroller = document.querySelector('[data-settings-page]');
    return scroller ? scroller.scrollWidth - scroller.clientWidth : 0;
  });
  expect(overflow).toBeLessThanOrEqual(0);
}

async function snapshot(page: Page, name: string, project: string) {
  if (!SCREENSHOT_DIR) return;
  await page.screenshot({
    path: `${SCREENSHOT_DIR}/domains-${name}-${project}.png`,
    fullPage: true,
  });
}

for (const theme of ['', 'dark']) {
  test(`the connect row sits inside its card${theme ? ' (dark)' : ''}`, async ({
    page,
  }, info) => {
    await open(page, theme);
    const viewport = page.viewportSize();
    expect(await page.evaluate(() => window.innerWidth)).toBe(viewport?.width);

    const form = await box(page, 'form');
    const card = await box(
      page,
      'form >> xpath=ancestor::*[contains(@class,"p-4")][1]'
    );
    const input = await box(page, 'form input');
    const button = await box(page, 'form button[type="submit"]');

    // Padded on both sides, never clipped by the card's rounded edge.
    expect(input.x - card.x).toBeGreaterThanOrEqual(12);
    expect(
      card.x + card.width - (button.x + button.width)
    ).toBeGreaterThanOrEqual(12);
    expect(form.x + form.width).toBeLessThanOrEqual(card.x + card.width);

    // One row of equal height where there is room; the field fills it.
    expect(Math.abs(input.height - button.height)).toBeLessThanOrEqual(1);
    expect(Math.abs(input.y - button.y)).toBeLessThanOrEqual(1);
    expect(input.width).toBeGreaterThan(button.width);

    // The help text reads as the section's description, above the card.
    const note = page.getByText('Your DNS provider connected in Apps?');
    const noteBox = await note.boundingBox();
    expect(noteBox?.x ?? 0).toBeGreaterThanOrEqual(card.x);
    expect((noteBox?.y ?? 0) + (noteBox?.height ?? 0)).toBeLessThanOrEqual(
      card.y
    );

    const empty = await page.getByText('No domains yet.').boundingBox();
    expect(empty?.y ?? 0).toBeGreaterThan(card.y + card.height);

    await expectNoHorizontalOverflow(page);
    await snapshot(page, theme ? 'empty-dark' : 'empty', info.project.name);
  });
}

test('connected hostnames stay inside their card', async ({ page }, info) => {
  await open(page, 'domains');
  const rows = page.locator('li', { hasText: 'example.com' }).filter({
    has: page.getByRole('button', { name: 'Check again' }),
  });
  await expect(rows).toHaveCount(2);
  for (const index of [0, 1]) {
    const row = await rows.nth(index).boundingBox();
    const remove = await rows
      .nth(index)
      .getByRole('button', { name: 'Remove' })
      .boundingBox();
    if (!row || !remove) throw new Error('row is not laid out');
    expect(remove.x + remove.width).toBeLessThanOrEqual(row.x + row.width);
  }
  await expect(page.getByTestId('domain-records')).toBeVisible();
  await expectNoHorizontalOverflow(page);
  await snapshot(page, 'list', info.project.name);
});

test('the DNS provider section suggests the domain’s own provider', async ({
  page,
}, info) => {
  await open(page, 'domains');
  await expect(
    page.getByRole('heading', { name: 'Connect your DNS provider' })
  ).toBeVisible();
  await expect(
    page.getByText(/is at Cloudflare\. Connect it so the AI/)
  ).toBeVisible();
  const cloudflare = page.getByRole('button', { name: 'Connect Cloudflare' });
  await expect(cloudflare).toBeVisible();
  // The domain's own provider is listed first.
  const first = page
    .locator('li', { has: page.getByRole('button', { name: /^Connect / }) })
    .first();
  await expect(first).toContainText('Cloudflare');
  await expect(first).toContainText('Your DNS');
  await cloudflare.click();
  await expect(page.getByRole('dialog')).toContainText('Edit zone DNS');
  await expectNoHorizontalOverflow(page);
  await snapshot(page, 'dns-providers', info.project.name);
});

test('a member reads why they cannot manage domains', async ({
  page,
}, info) => {
  await open(page, 'member');
  const message = page.getByText(
    'Only team owners and admins can manage domains.'
  );
  await expect(message).toBeVisible();
  await expect(page.locator('form')).toHaveCount(0);
  // The words, not their block, sit inset from the card's edge.
  const inset = await message.evaluate((element) => {
    const range = document.createRange();
    range.selectNodeContents(element);
    const card = element.parentElement?.getBoundingClientRect();
    return range.getBoundingClientRect().left - (card?.left ?? 0);
  });
  expect(inset).toBeGreaterThanOrEqual(12);
  await expectNoHorizontalOverflow(page);
  await snapshot(page, 'member', info.project.name);
});
