/** @vitest-environment jsdom */
import type { Link } from '@service-email/generated/schemas';
import { cleanup, render, screen } from '@solidjs/testing-library';
import { createSignal } from 'solid-js';
import { afterEach, expect, it, vi } from 'vitest';
import { EmailCard } from './Email';

const [intervals, setIntervals] = createSignal<Record<string, number>>({});

const link = (id: string, email: string): Link => ({
  id,
  email_address: email,
  macro_id: 'me',
  is_primary: id === 'own',
  provider: 'GMAIL',
  sync_status: 'UP_TO_DATE',
  needs_reauth: false,
  needs_calendar_permission: false,
  has_calendar_data: false,
  calendar_disabled: false,
  is_sync_active: true,
  fusionauth_user_id: 'fusion',
  created_at: '2026-11-10T00:00:00Z',
  updated_at: '2026-11-10T00:00:00Z',
  settings: {} as Link['settings'],
});

vi.mock('@core/email-link', () => ({
  useEmailLinks: () => ({
    query: {
      isSuccess: true,
      data: {
        links: [
          link('own', 'me@example.com'),
          link('other', 'other@example.com'),
        ],
      },
    },
    resyncInbox: vi.fn(),
  }),
  useEmailLinksStatus: () => () => true,
  useAddInboxFlow: () => vi.fn(),
}));
vi.mock('@queries/email/composio-links', () => ({
  useComposioLinksQuery: () => ({
    get data() {
      return {
        links: Object.entries(intervals()).map(([link_id, seconds]) => ({
          link_id,
          interval_seconds: seconds,
          needs_reconnect: false,
        })),
      };
    },
  }),
}));
vi.mock('@queries/auth/outlook-link', () => ({
  fetchEmailConnectionProviders: vi.fn(async () => ({ outlook: true })),
  useOutlookAvailable: () => () => true,
}));
vi.mock('@app/lib/analytics/posthog', () => ({
  useFeatureFlag: () => () => ({ enabled: false }),
}));
vi.mock('@core/constant/featureFlags', () => ({
  ENABLE_INBOX_RESYNC: false,
  ENABLE_INBOX_SYNC_STATUS: false,
  enableMultiInbox: 'enable-multi-inbox',
}));
vi.mock('@core/component/Toast/Toast', () => ({
  toast: { failure: vi.fn(), success: vi.fn() },
}));
vi.mock('@core/context/user', () => ({
  useEmail: () => () => 'me@example.com',
  useUserId: () => () => 'me',
}));
vi.mock('@queries/email/link', () => ({
  useRemoveInboxMutation: () => ({ mutate: vi.fn() }),
}));
vi.mock('@app/features/calendar/components/TurnOffCalendarDialog', () => ({
  TurnOffCalendarDialog: () => null,
}));
vi.mock('@app/features/calendar/hooks/use-calendar-ui-flag', () => ({
  useCalendarUiFlag: () => () => false,
}));
vi.mock('./InboxSettingsOperations', () => ({
  InboxSettingsOperations: () => null,
}));
vi.mock('./SignatureSection', () => ({ clearSignatureState: vi.fn() }));

afterEach(() => {
  cleanup();
  setIntervals({});
});

it('says how often each Composio inbox syncs', () => {
  setIntervals({ own: 86400 });
  render(() => <EmailCard />);
  expect(
    screen.getByText(
      'Syncs once a day. Use Refresh now to sync sooner. Workspaces with credits sync hourly.'
    )
  ).toBeTruthy();
  expect(screen.queryByText('Syncs hourly.')).toBeNull();

  setIntervals({ own: 3600 });
  expect(screen.getByText('Syncs hourly.')).toBeTruthy();
  expect(screen.queryByText(/Syncs once a day/)).toBeNull();
});

it('says nothing for an inbox that syncs as mail arrives', () => {
  render(() => <EmailCard />);
  expect(screen.queryByText(/^Syncs /)).toBeNull();
});
