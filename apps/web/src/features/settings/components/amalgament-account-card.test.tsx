import { cleanup, fireEvent, render, screen } from '@solidjs/testing-library';
import { afterEach, expect, it, vi } from 'vitest';
import { AmalgamentAccountCard } from './amalgament-account-card';

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

it("opens this business's page on the account site", () => {
  const open = vi.spyOn(window, 'open').mockReturnValue(null);
  render(() => (
    <AmalgamentAccountCard orgUrl="https://account.example.com/orgs/org-a" />
  ));
  fireEvent.click(screen.getByRole('button', { name: /Open account/ }));
  expect(open).toHaveBeenCalledWith(
    'https://account.example.com/orgs/org-a',
    '_blank',
    'noopener,noreferrer'
  );
});

it('shows nothing without a page to open', () => {
  render(() => <AmalgamentAccountCard />);
  expect(screen.queryByRole('button', { name: /Open account/ })).toBeNull();
});
