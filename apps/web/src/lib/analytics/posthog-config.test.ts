import { describe, expect, it } from 'vitest';
import {
  checkPosthogBuildEnv,
  checkPosthogHost,
  posthogMayServeFlag,
  resolvePosthogStart,
} from './posthog-config';

const ENABLED = {
  VITE_POSTHOG_ENABLED: 'true',
  VITE_POSTHOG_API_KEY: 'phc_test',
  VITE_POSTHOG_HOST: 'https://us.i.posthog.com',
};
const BROWSER = { development: false, nav: {} };

describe('checkPosthogHost', () => {
  it('accepts PostHog US Cloud and our own proxy', () => {
    expect(checkPosthogHost('https://us.i.posthog.com')).toEqual({
      ok: true,
      host: 'https://us.i.posthog.com',
    });
    expect(checkPosthogHost('https://e.amalgament.com/')).toEqual({
      ok: true,
      host: 'https://e.amalgament.com',
    });
  });

  it.each([
    undefined,
    '',
    '   ',
    'not a url',
    'http://us.i.posthog.com',
    'https://macro-prox.macroverse.workers.dev/i/ph',
    'https://MACROVERSE.example.dev',
    'https://macro.com',
    'https://ph.macro.com',
  ])('refuses %j', (host) => {
    expect(checkPosthogHost(host).ok).toBe(false);
  });

  it('does not mistake a host that merely contains "macro"', () => {
    expect(checkPosthogHost('https://notmacro.com').ok).toBe(true);
  });
});

describe('checkPosthogBuildEnv', () => {
  it('fails a build whose key has no host or an upstream host', () => {
    expect(checkPosthogBuildEnv({ VITE_POSTHOG_API_KEY: 'phc_test' })).toMatch(
      /empty/
    );
    expect(
      checkPosthogBuildEnv({
        VITE_POSTHOG_API_KEY: 'phc_test',
        VITE_POSTHOG_HOST: 'https://macro-prox.macroverse.workers.dev/i/ph',
      })
    ).toMatch(/upstream/);
  });

  it('passes a build without a key, or with an allowed host', () => {
    expect(checkPosthogBuildEnv({})).toBeUndefined();
    expect(checkPosthogBuildEnv(ENABLED)).toBeUndefined();
  });
});

describe('resolvePosthogStart', () => {
  it('starts with the switch on, a key, a host and no privacy signal', () => {
    expect(resolvePosthogStart(ENABLED, BROWSER)).toEqual({
      start: true,
      key: 'phc_test',
      host: 'https://us.i.posthog.com',
    });
  });

  it('stays off with a key unless the build switch is on', () => {
    expect(
      resolvePosthogStart(
        { ...ENABLED, VITE_POSTHOG_ENABLED: undefined },
        BROWSER
      )
    ).toEqual({ start: false, reason: 'disabled' });
    expect(
      resolvePosthogStart(
        { ...ENABLED, VITE_POSTHOG_ENABLED: 'false' },
        BROWSER
      )
    ).toEqual({ start: false, reason: 'disabled' });
  });

  it('does not load for a visit with Global Privacy Control on', () => {
    expect(
      resolvePosthogStart(ENABLED, {
        development: false,
        nav: { globalPrivacyControl: true },
      })
    ).toEqual({ start: false, reason: 'gpc' });
    expect(
      resolvePosthogStart(ENABLED, {
        development: false,
        nav: { globalPrivacyControl: false },
      }).start
    ).toBe(true);
  });

  it('refuses an upstream host at runtime too', () => {
    expect(
      resolvePosthogStart(
        { ...ENABLED, VITE_POSTHOG_HOST: 'https://ph.macro.com' },
        BROWSER
      )
    ).toEqual({ start: false, reason: 'bad-host' });
  });

  it('never starts in development or without a key', () => {
    expect(
      resolvePosthogStart(ENABLED, { development: true, nav: {} }).start
    ).toBe(false);
    expect(
      resolvePosthogStart({ ...ENABLED, VITE_POSTHOG_API_KEY: '' }, BROWSER)
    ).toEqual({ start: false, reason: 'no-key' });
  });
});

describe('posthogMayServeFlag', () => {
  it('lets PostHog serve every flag when the build names none', () => {
    expect(posthogMayServeFlag(undefined, 'enable-foo')).toBe(true);
  });

  it('serves no flag for `none` or an empty list', () => {
    expect(posthogMayServeFlag('none', 'enable-foo')).toBe(false);
    expect(posthogMayServeFlag('', 'enable-foo')).toBe(false);
  });

  it('serves only the named flags', () => {
    expect(posthogMayServeFlag('enable-foo, enable-bar', 'enable-bar')).toBe(
      true
    );
    expect(posthogMayServeFlag('enable-foo', 'enable-bar')).toBe(false);
  });
});
