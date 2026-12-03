import { expect, type Page, test } from '@playwright/test';

async function openComposer(page: Page) {
  await page.route('**/*', async (route) => {
    const url = new URL(route.request().url());
    if (
      url.hostname === 'localhost' &&
      !url.pathname.startsWith('/__macro_dev/')
    ) {
      await route.continue();
    } else {
      await route.fulfill({
        status: 401,
        contentType: 'application/json',
        body: '{"responses":[]}',
      });
    }
  });
  await page.routeWebSocket('**/*', (socket) => socket.close());
  await page.goto('/src/features/channel/Input/browser-test/draft.html');
  await expect(page.locator('[data-markdown-editable]')).toBeAttached({
    timeout: 60_000,
  });
}

async function tapAttach(page: Page) {
  await page.getByRole('button', { name: 'Add', exact: true }).tap();
  await page.locator('[data-composer-add-item="attach"]').tap();
}

async function chooseAttachOnDesktop(page: Page) {
  const chooser = page.waitForEvent('filechooser');
  await page.getByRole('button', { name: 'Add', exact: true }).click();
  await page.getByRole('menuitem', { name: 'Attach files' }).click();
  return (await chooser).element();
}

test('a desktop browser narrows the file picker to channel file types', async ({
  page,
}) => {
  await openComposer(page);
  const picker = await chooseAttachOnDesktop(page);
  expect(await picker.getAttribute('accept')).toContain('.png');
});

test('a phone browser opens the file picker from the add drawer', async ({
  browser,
}) => {
  const context = await browser.newContext({
    viewport: { width: 390, height: 844 },
    isMobile: true,
    hasTouch: true,
  });
  const page = await context.newPage();
  await openComposer(page);

  const chooser = page.waitForEvent('filechooser');
  await tapAttach(page);
  expect((await chooser).isMultiple()).toBe(true);
  await context.close();
});
