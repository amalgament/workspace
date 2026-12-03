import { cleanup, fireEvent, render, screen } from '@solidjs/testing-library';
import { QueryClient, QueryClientProvider } from '@tanstack/solid-query';
import type { JSX } from 'solid-js';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import {
  RailBusinessSwitcher,
  SupportSeatBanner,
} from './WorkspaceSwitcherViews';

const ORG_OWN = '11111111-1111-4111-8111-111111111111';
const ORG_CLIENT = '22222222-2222-4222-8222-222222222222';
const ORG_AGENCY = '33333333-3333-4333-8333-333333333333';

const mocks = vi.hoisted(() => ({
  surfaces: { enabled: true },
  account: 'https://account.example.com' as string | undefined,
  user: undefined as
    | {
        email: string;
        amalgament?: { platformOrgId: string | null; supportSeat: boolean };
      }
    | undefined,
  teamName: 'Acme Lending' as string | undefined,
  orgUrl: undefined as string | undefined,
  go: vi.fn(),
}));
vi.mock('@core/constant/featureFlags', async (importOriginal) => ({
  ...(await importOriginal<typeof import('@core/constant/featureFlags')>()),
  amalgamentSurfaces: mocks.surfaces,
  isFeatureEnabled: (flag: { enabled?: boolean }) => flag.enabled === true,
}));
vi.mock('@core/constant/brand', async (importOriginal) => ({
  ...(await importOriginal<typeof import('@core/constant/brand')>()),
  accountOrigin: () => mocks.account,
}));
vi.mock('@queries/auth/user-info', () => ({
  useUserInfoQuery: () => ({
    get isSuccess() {
      return mocks.user !== undefined;
    },
    get data() {
      return mocks.user;
    },
  }),
}));
vi.mock('@queries/team/teams', () => ({
  useCurrentTeamQuery: () => ({
    isSuccess: true,
    get data() {
      return mocks.teamName ? { team: { name: mocks.teamName } } : null;
    },
  }),
}));
vi.mock('../primitives/navigate', () => ({ goToBusiness: mocks.go }));
vi.mock('@queries/team/account-billing', () => ({
  useAccountOrgUrl: () => () => mocks.orgUrl,
}));

function stubPlatform(
  staff: { status: number; body: unknown },
  agency: { status: number; body: unknown } = { status: 200, body: { items: [] } }
) {
  vi.stubGlobal(
    'fetch',
    vi.fn(async (input: RequestInfo | URL) => {
      const url = String(input);
      const reply = url.endsWith('/api/v1/staff/orgs')
        ? staff
        : url.endsWith('/api/v1/agency/orgs')
          ? agency
          : {
            status: 200,
            body: {
              items: [
                { id: ORG_OWN, name: 'Acme Lending', slug: 'a', role: 'owner' },
              ],
            },
          };
      return new Response(JSON.stringify(reply.body), {
        status: reply.status,
        headers: { 'content-type': 'application/json' },
      });
    })
  );
}

const STAFF_LIST = {
  status: 200,
  body: { items: [{ id: ORG_CLIENT, name: 'Birch Mortgage', slug: 'b' }] },
};

/** Kobalte opens on pointer down or a key, not a synthetic click. */
async function openMenu() {
  const trigger = await screen.findByRole('button', {
    name: 'Switch business',
  });
  fireEvent.keyDown(trigger, { key: 'Enter' });
}

/** Chooses a menu item the way a keyboard user would. */
function choose(item: HTMLElement) {
  fireEvent.keyDown(item, { key: 'Enter' });
}

function mount(ui: () => JSX.Element) {
  const client = new QueryClient({
    defaultOptions: { queries: { retry: false } },
  });
  render(() => (
    <QueryClientProvider client={client}>{ui()}</QueryClientProvider>
  ));
}

beforeEach(() => {
  mocks.surfaces.enabled = true;
  mocks.account = 'https://account.example.com';
  mocks.user = {
    email: 'owner@acme.test',
    amalgament: { platformOrgId: ORG_OWN, supportSeat: false },
  };
  mocks.teamName = 'Acme Lending';
  mocks.orgUrl = undefined;
  mocks.go.mockClear();
});
afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

describe('RailBusinessSwitcher', () => {
  it('lists own and supported businesses, checks the current one, and launches another', async () => {
    stubPlatform(STAFF_LIST);
    mount(() => <RailBusinessSwitcher />);
    await openMenu();
    const current = await screen.findByRole('menuitem', {
      name: /Acme Lending/,
    });
    expect(current.getAttribute('aria-current')).toBe('page');
    const client = screen.getByRole('menuitem', { name: /Birch Mortgage/ });
    expect(client.textContent).toContain('Support');
    expect(current.textContent).not.toContain('Support');
    choose(client);
    expect(mocks.go).toHaveBeenCalledWith(
      `https://account.example.com/api/launch/macro?org=${ORG_CLIENT}`
    );
  });

  it('choosing the current business goes nowhere', async () => {
    stubPlatform(STAFF_LIST);
    mount(() => <RailBusinessSwitcher />);
    await openMenu();
    choose(await screen.findByRole('menuitem', { name: /Acme Lending/ }));
    expect(mocks.go).not.toHaveBeenCalled();
  });

  it('with only one business, offers adding a client business and nothing to switch to', async () => {
    stubPlatform({ status: 404, body: {} });
    const open = vi.spyOn(window, 'open').mockReturnValue(null);
    mount(() => <RailBusinessSwitcher />);
    await openMenu();
    choose(
      await screen.findByRole('menuitem', { name: 'Add a client business' })
    );
    expect(open).toHaveBeenCalledWith(
      'https://account.example.com/agency',
      '_blank',
      'noopener,noreferrer'
    );
    open.mockRestore();
  });

  it('lists client businesses with an Agency badge and launches into one', async () => {
    stubPlatform(
      { status: 404, body: {} },
      {
        status: 200,
        body: { items: [{ id: ORG_CLIENT, name: 'Cedar Realty', slug: 'c' }] },
      }
    );
    mount(() => <RailBusinessSwitcher />);
    await openMenu();
    const client = await screen.findByRole('menuitem', {
      name: /Cedar Realty/,
    });
    expect(client.textContent).toContain('Agency');
    expect(client.textContent).not.toContain('Support');
    choose(client);
    expect(mocks.go).toHaveBeenCalledWith(
      `https://account.example.com/api/launch/macro?org=${ORG_CLIENT}`
    );
  });

  it('shows a support seat none of its staff account\'s client businesses', async () => {
    stubPlatform(STAFF_LIST, {
      status: 200,
      body: { items: [{ id: ORG_AGENCY, name: 'Cedar Realty', slug: 'c' }] },
    });
    mocks.user = {
      email: `support+${ORG_CLIENT}@support.amalgament.com`,
      amalgament: { platformOrgId: ORG_CLIENT, supportSeat: true },
    };
    mocks.teamName = 'Birch Mortgage';
    mount(() => <RailBusinessSwitcher />);
    await openMenu();
    await screen.findByRole('menuitem', { name: /Birch Mortgage/ });
    expect(screen.queryByRole('menuitem', { name: /Cedar Realty/ })).toBeNull();
    expect(
      vi.mocked(fetch).mock.calls.map(([input]) => String(input))
    ).not.toContain('https://account.example.com/api/v1/agency/orgs');
  });

  it('does not offer a support seat to add a client business', async () => {
    stubPlatform(STAFF_LIST);
    mocks.user = {
      email: `support+${ORG_CLIENT}@support.amalgament.com`,
      amalgament: { platformOrgId: ORG_CLIENT, supportSeat: true },
    };
    mocks.teamName = 'Birch Mortgage';
    mount(() => <RailBusinessSwitcher />);
    await openMenu();
    await screen.findByRole('menuitem', { name: /Birch Mortgage/ });
    expect(
      screen.queryByRole('menuitem', { name: 'Add a client business' })
    ).toBeNull();
  });

  it('is absent with the surfaces off or without an account origin', async () => {
    stubPlatform(STAFF_LIST);
    mocks.surfaces.enabled = false;
    mount(() => <RailBusinessSwitcher />);
    await new Promise((r) => setTimeout(r, 20));
    expect(
      screen.queryByRole('button', { name: 'Switch business' })
    ).toBeNull();
    expect(fetch).not.toHaveBeenCalled();
    cleanup();

    mocks.surfaces.enabled = true;
    mocks.account = undefined;
    mount(() => <RailBusinessSwitcher />);
    await new Promise((r) => setTimeout(r, 20));
    expect(
      screen.queryByRole('button', { name: 'Switch business' })
    ).toBeNull();
    expect(fetch).not.toHaveBeenCalled();
  });

  it("offers this business's account page even with nowhere to switch", async () => {
    stubPlatform({ status: 404, body: {} });
    mocks.orgUrl = `https://account.example.com/orgs/${ORG_OWN}`;
    const open = vi.spyOn(window, 'open').mockReturnValue(null);
    mount(() => <RailBusinessSwitcher />);
    await openMenu();
    choose(
      await screen.findByRole('menuitem', { name: 'Account and billing' })
    );
    expect(open).toHaveBeenCalledWith(
      `https://account.example.com/orgs/${ORG_OWN}`,
      '_blank',
      'noopener,noreferrer'
    );
    open.mockRestore();
  });

  it('gives a support seat the account page of the business it is in', async () => {
    stubPlatform(STAFF_LIST);
    mocks.user = {
      email: `support+${ORG_CLIENT}@support.amalgament.com`,
      amalgament: { platformOrgId: ORG_CLIENT, supportSeat: true },
    };
    mocks.teamName = 'Birch Mortgage';
    mocks.orgUrl = `https://account.example.com/orgs/${ORG_CLIENT}`;
    mount(() => <RailBusinessSwitcher />);
    await openMenu();
    expect(
      await screen.findByRole('menuitem', { name: 'Account and billing' })
    ).toBeTruthy();
  });

  it('matches the current business by team name when the link is unknown', async () => {
    stubPlatform(STAFF_LIST);
    mocks.user = { email: 'owner@acme.test' };
    mocks.teamName = 'Birch Mortgage';
    mount(() => <RailBusinessSwitcher />);
    await openMenu();
    const birch = await screen.findByRole('menuitem', { name: /Birch/ });
    expect(birch.getAttribute('aria-current')).toBe('page');
  });
});

describe('SupportSeatBanner', () => {
  it('names the business while signed in as a support seat', async () => {
    stubPlatform(STAFF_LIST);
    mocks.user = {
      email: `support+${ORG_CLIENT}@support.amalgament.com`,
      amalgament: { platformOrgId: ORG_CLIENT, supportSeat: true },
    };
    mocks.teamName = 'Birch Mortgage';
    mount(() => <SupportSeatBanner />);
    expect((await screen.findByRole('status')).textContent).toBe(
      'You’re in Birch Mortgage as Amalgament support'
    );
  });

  it('falls back to the seat address before the backend reports the flag', async () => {
    stubPlatform(STAFF_LIST);
    mocks.user = { email: `support+${ORG_CLIENT}@support.amalgament.com` };
    mocks.teamName = 'Birch Mortgage';
    mount(() => <SupportSeatBanner />);
    expect((await screen.findByRole('status')).textContent).toContain(
      'Birch Mortgage'
    );
  });

  it('is absent for members and with the surfaces off', async () => {
    stubPlatform(STAFF_LIST);
    mount(() => <SupportSeatBanner />);
    await new Promise((r) => setTimeout(r, 20));
    expect(screen.queryByRole('status')).toBeNull();
    cleanup();

    mocks.surfaces.enabled = false;
    mocks.user = {
      email: `support+${ORG_CLIENT}@support.amalgament.com`,
      amalgament: { platformOrgId: ORG_CLIENT, supportSeat: true },
    };
    mount(() => <SupportSeatBanner />);
    await new Promise((r) => setTimeout(r, 20));
    expect(screen.queryByRole('status')).toBeNull();
  });
});
