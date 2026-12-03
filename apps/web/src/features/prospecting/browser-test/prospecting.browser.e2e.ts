import { expect, type Page, test } from '@playwright/test';

const fixture = '/src/features/prospecting/browser-test/prospecting.html';
const shots = process.env.PROSPECTING_SCREENSHOT_DIR;

async function open(page: Page, which: string) {
  await page.setViewportSize({ width: 1440, height: 860 });
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.goto(`${fixture}?page=${which}`, { waitUntil: 'networkidle' });
  expect(errors).toEqual([]);
  if (shots)
    await page.screenshot({ path: `${shots}/prospecting-${which}.png` });
}

test('a company list shows in the shell with its table', async ({ page }) => {
  await open(page, 'list');
  await expect(
    page.getByRole('heading', { name: 'Prospecting' })
  ).toBeVisible();
  await expect(
    page.getByRole('button', { name: /Denver dentists/ })
  ).toBeVisible();
  await expect(page.getByRole('columnheader')).toHaveText([
    'Name',
    'Website',
    'Industry',
    'Location',
    'Source',
    'Status',
  ]);
  await expect(page.getByRole('row')).toHaveCount(7);
});

test('a people list shows status by email', async ({ page }) => {
  await open(page, 'people');
  await expect(page.getByRole('row', { name: /Bob Ray/ })).toContainText(
    'No email'
  );
});

test('the run panel prices the search under its limits', async ({ page }) => {
  await open(page, 'search');
  await expect(page.getByText('Up to $0.10 for this run')).toBeVisible();
  await expect(
    page.getByText(/Limits: \$2\.00 a run, \$10\.00 a day/)
  ).toBeVisible();
});

test('the run history shows each run and its charge', async ({ page }) => {
  await open(page, 'runs');
  await expect(page.getByRole('listitem')).toHaveCount(3);
  await expect(page.getByRole('listitem').nth(1)).toContainText('Settling');
});

test('the empty state matches the built-in apps', async ({ page }) => {
  await open(page, 'empty');
  await expect(page.getByText('Find your next customers.')).toBeVisible();
  await expect(page.getByText('New list', { exact: true })).toBeVisible();
  await open(page, 'limits');
  await expect(page.getByText('Charged today: $0.06 of $10.00')).toBeVisible();
});
