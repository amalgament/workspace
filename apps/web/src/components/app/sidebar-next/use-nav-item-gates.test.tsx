import { createRoot } from 'solid-js';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { useNavItemGates } from './use-nav-item-gates';
import { DEFAULT_HIDDEN_IDS } from './use-sidebar-prefs';

const mocks = vi.hoisted(() => ({
  appsEnabled: true,
  appsQuery: {
    isPending: false,
    data: undefined as unknown,
  },
  appsQueryEnabled: undefined as boolean | undefined,
}));

vi.mock('@app/features/activity/use-activity-feed-flag', () => ({
  useActivityFeedFlag: () => () => false,
}));
vi.mock('@app/features/calendar/hooks/use-calendar-ui-flag', () => ({
  useCalendarUiFlag: () => () => true,
}));
vi.mock(
  '@app/features/notifications-inbox/use-unified-notifications-flag',
  () => ({ useUnifiedNotificationsFlag: () => () => false })
);
vi.mock('@app/features/suggestions/use-suggestions-flag', () => ({
  useSuggestionsFlag: () => () => false,
}));
vi.mock('@app/lib/analytics/posthog', () => ({
  useFeatureFlag: (flag: { key: string }) => () => ({
    enabled: flag.key === 'enable-apps' && mocks.appsEnabled,
  }),
}));
vi.mock('@queries/team/teams', () => ({
  useCurrentTeamQuery: () => ({ isSuccess: false, data: undefined }),
}));
vi.mock('@queries/storage/apps', () => ({
  useAppsQuery: (enabled: () => boolean) => {
    mocks.appsQueryEnabled = enabled();
    return mocks.appsQuery;
  },
}));
vi.mock('./use-sidebar-prefs', async (importOriginal) => ({
  ...(await importOriginal<typeof import('./use-sidebar-prefs')>()),
  useSidebarPrefs: () => ({
    prefs: () => ({ hidden: new Set(DEFAULT_HIDDEN_IDS), order: [] }),
  }),
}));

const app = {
  id: 'app-1',
  name: 'Intake',
  ownerId: 'user-teammate',
  access: 'view',
  createdAt: '2026-11-01T00:00:00Z',
  updatedAt: '2026-11-01T00:00:00Z',
};

function readApps() {
  return createRoot((dispose) => {
    const apps = useNavItemGates()().apps;
    dispose();
    return apps;
  });
}

afterEach(() => {
  mocks.appsEnabled = true;
  mocks.appsQuery = { isPending: false, data: undefined };
  mocks.appsQueryEnabled = undefined;
});

describe('useNavItemGates apps', () => {
  it('passes the cached apps list through to the rail', () => {
    mocks.appsQuery = { isPending: false, data: [app] };

    expect(readApps()).toEqual([app]);
    expect(mocks.appsQueryEnabled).toBe(true);
  });

  it('lists no apps while the list is still loading', () => {
    mocks.appsQuery = { isPending: true, data: undefined };

    expect(readApps()).toEqual([]);
  });

  it('lists no apps and fetches none while apps are off', () => {
    mocks.appsEnabled = false;
    mocks.appsQuery = { isPending: false, data: [app] };

    expect(readApps()).toEqual([]);
    expect(mocks.appsQueryEnabled).toBe(false);
  });
});
