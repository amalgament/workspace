import { cleanup, fireEvent, render, screen } from '@solidjs/testing-library';
import { afterEach, expect, it, vi } from 'vitest';
import { AccountBillingCard } from './account-billing-card';

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

it('opens billing on the account site', () => {
  const open = vi.spyOn(window, 'open').mockReturnValue(null);
  render(() => (
    <AccountBillingCard billingUrl="https://account.example.com/billing" />
  ));
  expect(
    screen.getByText(
      'Billing and credits are managed in your Amalgament account.'
    )
  ).toBeTruthy();
  fireEvent.click(screen.getByRole('button', { name: 'Open billing' }));
  expect(open).toHaveBeenCalledWith(
    'https://account.example.com/billing',
    '_blank',
    'noopener,noreferrer'
  );
});

it('says who to ask when there is no account site', () => {
  render(() => <AccountBillingCard />);
  expect(screen.queryByRole('button', { name: 'Open billing' })).toBeNull();
  expect(screen.getByText(/Ask your organization admin\./)).toBeTruthy();
});

it('gives a support seat the organization page but no billing tab', () => {
  const open = vi.spyOn(window, 'open').mockReturnValue(null);
  render(() => (
    <AccountBillingCard orgUrl="https://account.example.com/orgs/org-a" />
  ));
  expect(screen.queryByRole('button', { name: /Open billing/ })).toBeNull();
  fireEvent.click(screen.getByRole('button', { name: /Account and billing/ }));
  expect(open).toHaveBeenCalledWith(
    'https://account.example.com/orgs/org-a',
    '_blank',
    'noopener,noreferrer'
  );
});
