import { createRoot } from 'solid-js';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { useSettingsTabs } from './settingsTabsConfig';

const touch = vi.hoisted(() => ({ current: false }));
const surfaces = vi.hoisted(() => ({ enabled: false }));
let agentsEnabled: () => boolean = () => false;

vi.mock('@app/lib/analytics/posthog', () => ({
  useFeatureFlag: (flag: { key: string }) => () => ({
    enabled: flag.key === 'enable-chat-v3-agents' && agentsEnabled(),
  }),
}));
vi.mock('./featureFlags', async (importOriginal) => ({
  ...(await importOriginal<typeof import('./featureFlags')>()),
  amalgamentSurfaces: surfaces,
}));
vi.mock('../mobile/isTouchDevice', () => ({
  isTouchDevice: () => touch.current,
}));
vi.mock('../context/user', () => ({
  useHasPermission: () => () => false,
  useEmail: () => () => undefined,
  useUserId: () => () => undefined,
}));
let dispose: () => void;
afterEach(() => dispose?.());

describe('Notifications settings', () => {
  it('is a standing Personal tab with every remote flag off', () => {
    const tabs = createRoot((cleanup) => {
      dispose = cleanup;
      return useSettingsTabs();
    });

    expect(tabs.isAvailable('Notifications')).toBe(true);
    const personal = tabs.groups().find((group) => group.label === 'Personal');
    expect(personal?.items.map((item) => item.tab)).toContain('Notifications');
  });
});

describe('Routines settings', () => {
  // Desktop lists Routines in the Agents sidebar, which touch hides.
  it.each([
    { onTouch: false, agents: true, expected: false },
    { onTouch: true, agents: false, expected: false },
    { onTouch: true, agents: true, expected: true },
  ])(
    'is available on touch=$onTouch with agents=$agents: $expected',
    ({ onTouch, agents, expected }) => {
      touch.current = onTouch;
      agentsEnabled = () => agents;
      const tabs = createRoot((cleanup) => {
        dispose = cleanup;
        return useSettingsTabs();
      });

      expect(tabs.isAvailable('Routines')).toBe(expected);
      const blocks = tabs.groups().find((group) => group.label === 'Blocks');
      expect(blocks?.items.map((item) => item.tab).includes('Routines')).toBe(
        expected
      );
      touch.current = false;
      agentsEnabled = () => false;
    }
  );
});

describe('Amalgament surfaces', () => {
  afterEach(() => {
    surfaces.enabled = false;
    agentsEnabled = () => false;
  });

  it('hides Usage and the developer pages, and keeps Agent under Workspace', () => {
    surfaces.enabled = true;
    agentsEnabled = () => true;
    const tabs = createRoot((cleanup) => {
      dispose = cleanup;
      return useSettingsTabs();
    });

    for (const tab of ['Usage', 'Harness', 'API Keys', 'Bots'] as const) {
      expect(tabs.isAvailable(tab)).toBe(false);
    }
    expect(tabs.isAvailable('Billing')).toBe(true);
    expect(tabs.isAvailable('Agents')).toBe(true);
    const labels = tabs.groups().map((group) => group.label);
    expect(labels).not.toContain('Developer');
    const workspace = tabs
      .groups()
      .find((group) => group.label === 'Workspace');
    expect(workspace?.items.map((item) => item.tab)).toEqual([
      'Tags',
      'Connected',
      'Agent',
    ]);
  });

  it('leaves the upstream layout alone when off', () => {
    agentsEnabled = () => true;
    const tabs = createRoot((cleanup) => {
      dispose = cleanup;
      return useSettingsTabs();
    });

    expect(tabs.isAvailable('Usage')).toBe(true);
    expect(tabs.isAvailable('API Keys')).toBe(true);
    expect(tabs.isAvailable('Harness')).toBe(true);
    const developer = tabs
      .groups()
      .find((group) => group.label === 'Developer');
    expect(developer?.items.map((item) => item.tab)).toEqual([
      'Harness',
      'Agent',
      'API Keys',
      'Account Managers',
    ]);
  });
});
