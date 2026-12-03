import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

const ORG_A = '11111111-1111-4111-8111-111111111111';
const ORG_B = '22222222-2222-4222-8222-222222222222';

type User = {
  email: string;
  amalgament?: { platformOrgId?: string | null; supportSeat: boolean } | null;
};

const state = vi.hoisted(() => ({
  user: undefined as User | undefined,
  /** The team's linked organization; undefined while it loads. */
  teamOrg: undefined as string | null | undefined,
}));

vi.mock('@queries/auth/user-info', () => ({
  useUserInfoQuery: () => ({
    get isSuccess() {
      return state.user !== undefined;
    },
    get data() {
      return state.user;
    },
  }),
}));
vi.mock('./platform-org', () => ({
  useTeamPlatformOrgQuery: () => ({
    get isSuccess() {
      return state.teamOrg !== undefined;
    },
    get data() {
      return state.teamOrg;
    },
  }),
}));

const { useAccountBillingUrl, useAccountOrgUrl } = await import(
  './account-billing'
);

beforeEach(() => {
  vi.stubEnv('VITE_ACCOUNT_ORIGIN', 'https://account.example.com');
  state.user = {
    email: 'owner@example.com',
    amalgament: { platformOrgId: ORG_B, supportSeat: false },
  };
  state.teamOrg = ORG_A;
});
afterEach(() => {
  vi.unstubAllEnvs();
});

describe('useAccountBillingUrl', () => {
  it("opens the workspace team's organization, never one the account site picks", () => {
    expect(useAccountBillingUrl()()).toBe(
      `https://account.example.com/orgs/${ORG_A}?tab=billing`
    );
  });

  it('shows no link for a support seat, by its flag or its address', () => {
    state.user = {
      email: 'staff@example.com',
      amalgament: { platformOrgId: ORG_A, supportSeat: true },
    };
    expect(useAccountBillingUrl()()).toBeUndefined();

    state.user = { email: `support+${ORG_A}@support.amalgament.com` };
    expect(useAccountBillingUrl()()).toBeUndefined();
  });

  it('shows no link when the team has no linked organization', () => {
    state.teamOrg = null;
    expect(useAccountBillingUrl()()).toBeUndefined();
  });

  it('shows no link until both the account and the organization are known', () => {
    state.teamOrg = undefined;
    expect(useAccountBillingUrl()()).toBeUndefined();

    state.teamOrg = ORG_A;
    state.user = undefined;
    expect(useAccountBillingUrl()()).toBeUndefined();
  });

  it('shows no link without an account site', () => {
    vi.stubEnv('VITE_ACCOUNT_ORIGIN', '');
    expect(useAccountBillingUrl()()).toBeUndefined();
  });
});

describe('useAccountOrgUrl', () => {
  it("opens the workspace team's organization page, with no tab", () => {
    expect(useAccountOrgUrl()()).toBe(
      `https://account.example.com/orgs/${ORG_A}`
    );
  });

  it('still opens the organization page for a support seat', () => {
    state.user = { email: `support+${ORG_A}@support.amalgament.com` };
    expect(useAccountOrgUrl()()).toBe(
      `https://account.example.com/orgs/${ORG_A}`
    );
    expect(useAccountBillingUrl()()).toBeUndefined();
  });

  it('shows no link when the team has no linked organization', () => {
    state.teamOrg = null;
    expect(useAccountOrgUrl()()).toBeUndefined();
  });
});
