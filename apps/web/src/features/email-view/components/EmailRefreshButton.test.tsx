/** @vitest-environment jsdom */
import { cleanup, fireEvent, render, screen } from '@solidjs/testing-library';
import { err } from 'neverthrow';
import type { JSX } from 'solid-js';
import { afterEach, expect, it, vi } from 'vitest';
import { EmailRefreshButton } from './EmailRefreshButton';

const DAILY_LIMIT =
  "This inbox has used today's manual syncs. Workspaces with credits sync hourly.";

const mocks = vi.hoisted(() => ({
  failure: vi.fn(),
  refreshLink: vi.fn(),
}));

vi.mock('@core/component/Toast/Toast', () => ({
  toast: { failure: mocks.failure, success: vi.fn() },
}));
vi.mock('@core/context/user', () => ({ useUserId: () => () => 'me' }));
vi.mock('@queries/email/composio-links', () => ({
  invalidateComposioLinks: vi.fn(),
  useComposioLinksQuery: () => ({
    isSuccess: true,
    data: {
      links: [
        { link_id: 'own', interval_seconds: 86400, needs_reconnect: false },
      ],
    },
  }),
}));
vi.mock('@queries/email/link', () => ({
  invalidateEmailLinks: vi.fn(),
  useEmailLinksQuery: () => ({
    isSuccess: true,
    data: { links: [{ id: 'own', macro_id: 'me' }] },
  }),
}));
vi.mock('@service-email/client', () => ({
  REFRESH_THROTTLED: 'REFRESH_THROTTLED',
  emailClient: { refreshLink: mocks.refreshLink },
}));
vi.mock('../email-view-context', () => ({
  useEmailView: () => ({ state: { inboxIds: undefined } }),
}));
vi.mock('@ui', () => ({
  ButtonGroup: {
    Button: (props: {
      'aria-label': string;
      onClick: () => void;
      children: JSX.Element;
    }) => (
      <button
        type="button"
        aria-label={props['aria-label']}
        onClick={props.onClick}
      >
        {props.children}
      </button>
    ),
  },
}));

afterEach(() => {
  cleanup();
  vi.clearAllMocks();
});

it('shows why the server refused a refresh', async () => {
  mocks.refreshLink.mockResolvedValue(
    err([{ code: 'REFRESH_THROTTLED', message: DAILY_LIMIT }])
  );
  render(() => <EmailRefreshButton />);
  fireEvent.click(screen.getByRole('button', { name: 'Refresh now' }));
  await vi.waitFor(() =>
    expect(mocks.failure).toHaveBeenCalledWith(DAILY_LIMIT)
  );
});
