import { afterEach, describe, expect, it, vi } from 'vitest';

const surfaces = vi.hoisted(() => ({ enabled: false }));
vi.mock('./featureFlags', async (importOriginal) => ({
  ...(await importOriginal<typeof import('./featureFlags')>()),
  amalgamentSurfaces: surfaces,
}));
vi.mock('@app/constants/docs-links', () => ({
  docsUrl: (path: string) => path,
}));

const { ACCOUNT_LIMITS, PaywallKey, accountLimit, usePaywallState } =
  await import('./PaywallState');

afterEach(() => {
  surfaces.enabled = false;
  usePaywallState().hidePaywall();
});

describe('account-site paywall policy', () => {
  it('never names a Macro plan', () => {
    for (const limit of Object.values(ACCOUNT_LIMITS)) {
      if (limit.kind === 'none') continue;
      expect(`${limit.title} ${limit.description}`).not.toMatch(
        /\b(Pro|Max|Free|plan|upgrade)\b/i
      );
    }
  });

  it('drops limits the server does not enforce', () => {
    for (const key of [
      PaywallKey.FILE_LIMIT,
      PaywallKey.O1_LIMIT,
      PaywallKey.REMOVE_SIGNATURE,
      PaywallKey.TEAMS,
    ]) {
      expect(accountLimit(key).kind).toBe('none');
    }
  });

  it('sends payment refusals to credits and explains enforced limits', () => {
    expect(accountLimit(PaywallKey.CHAT_LIMIT).kind).toBe('credits');
    expect(accountLimit(null).kind).toBe('credits');
    expect(accountLimit(PaywallKey.MULTI_INBOX).kind).toBe('notice');
  });
});

describe('showPaywall', () => {
  it('opens nothing for a dropped limit with Amalgament surfaces', () => {
    surfaces.enabled = true;
    const state = usePaywallState();
    state.showPaywall(PaywallKey.FILE_LIMIT);
    expect(state.paywallOpen()).toBe(false);
    state.showPaywall(PaywallKey.MULTI_INBOX);
    expect(state.paywallOpen()).toBe(true);
    expect(state.paywallKey()).toBe(PaywallKey.MULTI_INBOX);
  });

  it('opens for every limit when off', () => {
    const state = usePaywallState();
    state.showPaywall(PaywallKey.FILE_LIMIT);
    expect(state.paywallOpen()).toBe(true);
  });
});
