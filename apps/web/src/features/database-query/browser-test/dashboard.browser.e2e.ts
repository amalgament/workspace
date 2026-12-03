import { expect, test } from '@playwright/test';

test('native dashboard updates and hides cached results after a simulated access failure', async ({
  page,
}) => {
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.goto('/src/features/database-query/browser-test/dashboard.html');
  await expect(
    page.getByRole('heading', { name: 'Operations dashboard' })
  ).toBeVisible();
  const chart = page.getByRole('img', {
    name: 'Count by Status. Bar chart.',
  });
  await expect(chart).toBeVisible();
  const domain = () =>
    chart.locator('svg.macro-chart').evaluate((element) =>
      (
        element as SVGSVGElement & {
          scale(name: string): { domain: number[] };
        }
      )
        .scale('x')
        .domain.at(-1)
    );
  await expect.poll(domain).toBe(5);
  await page.getByRole('button', { name: 'Update source' }).click();
  await expect.poll(domain).toBe(8);
  await page.getByRole('button', { name: 'Revoke access' }).click();
  await expect(chart).toHaveCount(0);
  await expect(page.getByRole('alert')).toHaveText('Answer unavailable');
  expect(errors).toEqual([]);
});
