import { describe, expect, it } from 'vitest';
import {
  appNavItems,
  customizableNavItems,
  moreMenuItems,
  type NavItemGates,
  orderNavItems,
  SIDEBAR_NEXT_NAV_ITEMS,
  visibleNavItems,
} from './nav-items';
import { DEFAULT_HIDDEN_IDS, type SidebarPrefs } from './use-sidebar-prefs';

const defaultPrefs = (overrides: Partial<SidebarPrefs> = {}): SidebarPrefs => ({
  hidden: new Set(DEFAULT_HIDDEN_IDS),
  order: [],
  ...overrides,
});

const defaultGates = (overrides: Partial<NavItemGates> = {}): NavItemGates => ({
  showNotifications: true,
  showForYou: false,
  showCalendar: true,
  showScheduling: true,
  showCustomers: true,
  showCalls: true,
  showReviews: true,
  showActivity: true,
  showPasswords: false,
  showProspecting: false,
  showContent: false,
  showExternal: true,
  apps: [],
  prefs: defaultPrefs(),
  ...overrides,
});

it('keeps reminders inside Email instead of offering a separate app', () => {
  const items = visibleNavItems(defaultGates());
  expect(items.some((item) => item.id === 'reminders')).toBe(false);
  expect(items.some((item) => item.id === 'mail')).toBe(true);
});

describe('sidebar visibility preferences', () => {
  it('hides calls and reviews from the rail by default', () => {
    const items = visibleNavItems(defaultGates());

    expect(items.some((item) => item.id === 'calls')).toBe(false);
    expect(items.some((item) => item.id === 'reviews')).toBe(false);
    expect(items.some((item) => item.id === 'home')).toBe(true);
    expect(items.some((item) => item.id === 'tasks')).toBe(true);
  });

  it('puts default-hidden items in the more menu', () => {
    const items = moreMenuItems(defaultGates());

    expect(items.map((item) => item.id)).toEqual([
      'calls',
      'reviews',
      'activity',
      'booking-links',
    ]);
  });

  it('starts Activity in More and keeps it absent when its flag is off', () => {
    expect(
      visibleNavItems(defaultGates()).some((item) => item.id === 'activity')
    ).toBe(false);
    expect(moreMenuItems(defaultGates())).toContainEqual(
      expect.objectContaining({ label: 'Activity', href: '/activity' })
    );

    const gates = defaultGates({
      showActivity: false,
      showPasswords: false,
      showProspecting: false,
      showContent: false,
      prefs: defaultPrefs({ hidden: new Set() }),
    });
    for (const items of [
      customizableNavItems(gates),
      visibleNavItems(gates),
      moreMenuItems(gates),
    ]) {
      expect(items.some((item) => item.id === 'activity')).toBe(false);
    }
  });

  it('shows an item on the rail when it is not hidden', () => {
    const items = visibleNavItems(
      defaultGates({
        prefs: defaultPrefs({ hidden: new Set(['reviews']) }),
      })
    );

    expect(items.find((item) => item.id === 'calls')).toMatchObject({
      label: 'Calls',
      href: '/calls',
    });
    expect(items.some((item) => item.id === 'reviews')).toBe(false);
  });

  it('never hides home from the rail', () => {
    const items = visibleNavItems(
      defaultGates({
        prefs: defaultPrefs({ hidden: new Set(['home', 'tasks']) }),
      })
    );

    expect(items.some((item) => item.id === 'home')).toBe(true);
    expect(items.some((item) => item.id === 'tasks')).toBe(false);
  });

  it('lists shown and hidden items in the customize menu', () => {
    const items = customizableNavItems(defaultGates());

    expect(items.some((item) => item.id === 'home')).toBe(true);
    expect(items.some((item) => item.id === 'calls')).toBe(true);
    expect(items.some((item) => item.id === 'reviews')).toBe(true);
  });

  it('offers Scheduling for customization and moves it between More and the rail', () => {
    expect(
      customizableNavItems(defaultGates()).find(
        (item) => item.id === 'booking-links'
      )
    ).toMatchObject({
      label: 'Scheduling',
      href: '/scheduling',
    });
    expect(
      visibleNavItems(defaultGates()).some(
        (item) => item.id === 'booking-links'
      )
    ).toBe(false);
    const gates = defaultGates({
      prefs: defaultPrefs({
        hidden: new Set(['calls', 'reviews']),
        order: ['booking-links', 'tasks'],
      }),
    });
    expect(
      visibleNavItems(gates)
        .map((item) => item.id)
        .slice(0, 3)
    ).toEqual(['home', 'booking-links', 'tasks']);
    expect(
      moreMenuItems(gates).some((item) => item.id === 'booking-links')
    ).toBe(false);
  });

  it('keeps Scheduling absent everywhere when its feature flag is off', () => {
    for (const hidden of [new Set<string>(), new Set(DEFAULT_HIDDEN_IDS)]) {
      const gates = defaultGates({
        showScheduling: false,
        prefs: defaultPrefs({ hidden }),
      });
      for (const items of [
        customizableNavItems(gates),
        visibleNavItems(gates),
        moreMenuItems(gates),
      ]) {
        expect(items.some((item) => item.id === 'booking-links')).toBe(false);
      }
    }
  });
});

describe('External', () => {
  it('shows External on the rail when WhatsApp linking is enabled', () => {
    expect(
      visibleNavItems(defaultGates()).some((item) => item.id === 'external')
    ).toBe(true);
  });

  it('keeps External absent everywhere when its feature flag is off', () => {
    for (const hidden of [new Set<string>(), new Set(['external'])]) {
      const gates = defaultGates({
        showExternal: false,
        prefs: defaultPrefs({ hidden }),
      });
      for (const items of [
        customizableNavItems(gates),
        visibleNavItems(gates),
        moreMenuItems(gates),
      ]) {
        expect(items.some((item) => item.id === 'external')).toBe(false);
      }
    }
  });
});

describe('orderNavItems', () => {
  it('keeps home first and applies a custom order', () => {
    const ordered = orderNavItems(SIDEBAR_NEXT_NAV_ITEMS, [
      'tasks',
      'mail',
      'home',
      'documents',
    ]);

    expect(ordered.map((item) => item.id).slice(0, 5)).toEqual([
      'home',
      'for-you',
      'tasks',
      'mail',
      'documents',
    ]);
  });

  it('keeps For you where the person put it', () => {
    const ordered = orderNavItems(SIDEBAR_NEXT_NAV_ITEMS, ['tasks', 'for-you']);

    expect(ordered.map((item) => item.id).slice(0, 3)).toEqual([
      'home',
      'tasks',
      'for-you',
    ]);
  });
});

it('lists For you only when suggestions are on', () => {
  const hidden = visibleNavItems(defaultGates());
  const shown = visibleNavItems(defaultGates({ showForYou: true }));

  expect(hidden.some((item) => item.id === 'for-you')).toBe(false);
  expect(shown.map((item) => item.id).slice(0, 2)).toEqual(['home', 'for-you']);
});

describe('Passwords on the rail', () => {
  it('is absent for accounts without a team and sits between Calendar and Agents by default', () => {
    expect(
      visibleNavItems(defaultGates({ showPasswords: false })).map(
        (item) => item.id
      )
    ).not.toContain('passwords');
    const ids = visibleNavItems(defaultGates({ showPasswords: true })).map(
      (item) => item.id
    );
    expect(
      ids.slice(ids.indexOf('calendar'), ids.indexOf('calendar') + 3)
    ).toEqual(['calendar', 'passwords', 'agents']);
  });

  it('joins a saved order right after Calendar and keeps every other position', () => {
    const order = ['home', 'agents', 'mail', 'calendar', 'tasks', 'documents'];
    const ids = orderNavItems(SIDEBAR_NEXT_NAV_ITEMS, order).map(
      (item) => item.id
    );
    // For you keeps its place under Home in an order saved before it existed.
    expect(ids.slice(0, 8)).toEqual([
      'home',
      'for-you',
      'agents',
      'mail',
      'calendar',
      'passwords',
      'tasks',
      'documents',
    ]);
  });

  it('keeps a saved position the user chose for it', () => {
    const order = ['home', 'passwords', 'mail', 'calendar', 'agents'];
    const ids = orderNavItems(SIDEBAR_NEXT_NAV_ITEMS, order).map(
      (item) => item.id
    );
    expect(ids.filter((id) => id !== 'for-you').slice(0, 5)).toEqual(order);
  });
});

describe('built apps', () => {
  const owned = {
    id: 'app-owned',
    name: 'Intake',
    ownerId: 'user-me',
    access: 'owner',
    createdAt: '2026-11-02T00:00:00Z',
    updatedAt: '2026-11-20T00:00:00Z',
  } as const;
  const shared = {
    id: 'app-shared',
    name: 'Pricing',
    ownerId: 'user-teammate',
    access: 'view',
    createdAt: '2026-11-01T00:00:00Z',
    updatedAt: '2026-11-03T00:00:00Z',
  } as const;

  it('shows owned and shared apps after the views, oldest first', () => {
    const items = visibleNavItems(defaultGates({ apps: [owned, shared] }));

    expect(items.slice(-2).map((item) => [item.id, item.label])).toEqual([
      ['app:app-shared', 'Pricing'],
      ['app:app-owned', 'Intake'],
    ]);
    expect(items.at(-1)?.content).toEqual({ type: 'app', id: 'app-owned' });
  });

  it('adds nothing when the viewer has no apps', () => {
    const ids = visibleNavItems(defaultGates()).map((item) => item.id);

    expect(ids.some((id) => id.startsWith('app:'))).toBe(false);
    expect(
      visibleNavItems(defaultGates({ apps: [owned] })).map((item) => item.id)
    ).toEqual([...ids, 'app:app-owned']);
  });

  it("gives each app its name's letter, and the app glyph without one", () => {
    const [intake, pricing, symbols] = appNavItems([
      owned,
      { ...shared, createdAt: '2026-11-03T00:00:00Z' },
      {
        ...owned,
        id: 'app-symbols',
        name: '\u{1F680} !!',
        createdAt: '2026-11-04T00:00:00Z',
      },
    ]);

    expect(intake?.icon).not.toBe(pricing?.icon);
    expect(intake?.icon).toBe(
      appNavItems([{ ...owned, id: 'other', name: 'inbox' }])[0]?.icon
    );
    expect(symbols?.icon).toBe(
      appNavItems([{ ...owned, id: 'blank', name: '' }])[0]?.icon
    );
    expect(symbols?.icon).not.toBe(intake?.icon);
  });

  it('follows the saved order and hidden set like any rail item', () => {
    const gates = defaultGates({
      apps: [owned, shared],
      prefs: defaultPrefs({
        order: ['home', 'app:app-owned', 'mail'],
        hidden: new Set(['app:app-shared']),
      }),
    });

    expect(
      visibleNavItems(gates)
        .slice(0, 3)
        .map((item) => item.id)
    ).toEqual(['home', 'app:app-owned', 'mail']);
    expect(moreMenuItems(gates).map((item) => item.id)).toEqual([
      'app:app-shared',
    ]);
  });
});
