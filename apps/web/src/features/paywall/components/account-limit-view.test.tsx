import { cleanup, fireEvent, render, screen } from '@solidjs/testing-library';
import { afterEach, expect, it, vi } from 'vitest';
import { AccountLimitView } from './account-limit-view';

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

it('offers credits on the account site when credits are the limit', () => {
  const open = vi.spyOn(window, 'open').mockReturnValue(null);
  const dismiss = vi.fn();
  render(() => (
    <AccountLimitView
      limit={{
        kind: 'credits',
        title: 'Out of credits',
        description: 'Add some.',
      }}
      billingUrl="https://account.example.com/billing"
      onDismiss={dismiss}
    />
  ));
  fireEvent.click(screen.getByRole('button', { name: 'Open billing' }));
  expect(open).toHaveBeenCalledWith(
    'https://account.example.com/billing',
    '_blank',
    'noopener,noreferrer'
  );
  expect(dismiss).toHaveBeenCalled();
});

it('sells nothing for a limit credits do not lift', () => {
  const dismiss = vi.fn();
  render(() => (
    <AccountLimitView
      limit={{
        kind: 'notice',
        title: 'Inbox limit reached',
        description: 'You can connect up to two inboxes.',
      }}
      billingUrl="https://account.example.com/billing"
      onDismiss={dismiss}
    />
  ));
  expect(screen.getByText('Inbox limit reached')).toBeTruthy();
  expect(screen.queryByRole('button', { name: 'Open billing' })).toBeNull();
  fireEvent.click(screen.getByRole('button', { name: 'Dismiss' }));
  expect(dismiss).toHaveBeenCalled();
});
