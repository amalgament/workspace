import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { parseInternalAppLink } from './macroAppUrl';

beforeEach(() => {
  vi.stubEnv('VITE_APP_ORIGIN', 'https://app.example.com');
  vi.stubEnv('VITE_APP_LINK_HOSTS', 'staging.example.com');
});

afterEach(() => {
  vi.unstubAllEnvs();
});

// jsdom's window.location.hostname is 'localhost', which
// isValidMacroAppHostname pairs with dev.macro.com.
describe('parseInternalAppLink', () => {
  it('parses a macro app link into path and query', () => {
    expect(
      parseInternalAppLink('https://dev.macro.com/app/component/abc?foo=bar')
    ).toEqual({ path: '/component/abc', query: 'foo=bar' });
  });

  it('keeps the fragment of a booking receipt link', () => {
    expect(
      parseInternalAppLink('https://dev.macro.com/app/booking/abc#token')
    ).toEqual({ path: '/booking/abc', query: '', fragment: 'token' });
  });

  it('maps a bare /app path to the router root', () => {
    expect(parseInternalAppLink('https://dev.macro.com/app')).toEqual({
      path: '/',
      query: '',
    });
  });

  it('accepts same-host links', () => {
    expect(
      parseInternalAppLink('http://localhost:3000/app/channel/123')
    ).toEqual({ path: '/channel/123', query: '' });
  });

  it('strips a www prefix from the hostname', () => {
    expect(parseInternalAppLink('https://www.dev.macro.com/app/x')).toEqual({
      path: '/x',
      query: '',
    });
  });

  it('does not treat a mid-string www. as a macro host', () => {
    // Only a leading `www.` is stripped, so `macro.www.com` (a subdomain of
    // the foreign `www.com`) must not collapse to `macro.com`.
    expect(
      parseInternalAppLink('https://macro.www.com/app/component/abc')
    ).toBeNull();
  });

  it('rejects non-/app paths on a macro host', () => {
    expect(parseInternalAppLink('https://dev.macro.com/pricing')).toBeNull();
    expect(parseInternalAppLink('https://dev.macro.com/apple')).toBeNull();
  });

  it('rejects /app paths on foreign hosts', () => {
    expect(
      parseInternalAppLink('https://evil.com/app/component/abc')
    ).toBeNull();
  });

  it('rejects configured app links when not on an app host', () => {
    expect(
      parseInternalAppLink('https://app.example.com/app/component/abc')
    ).toBeNull();
  });

  it('accepts extra link hosts when served from a configured app host', () => {
    const original = window.location;
    Object.defineProperty(window, 'location', {
      configurable: true,
      value: { hostname: 'app.example.com' },
    });
    try {
      expect(
        parseInternalAppLink('https://staging.example.com/app/component/abc')
      ).toEqual({ path: '/component/abc', query: '' });
    } finally {
      Object.defineProperty(window, 'location', {
        configurable: true,
        value: original,
      });
    }
  });

  it('rejects invalid urls', () => {
    expect(parseInternalAppLink('not a url')).toBeNull();
    expect(parseInternalAppLink('/app/component/abc')).toBeNull();
  });
});
