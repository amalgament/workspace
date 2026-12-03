import type { CaptureResult } from 'posthog-js';
import { describe, expect, it } from 'vitest';
import {
  isBlockedProperty,
  isMoneyPage,
  maskReplayAttribute,
  SESSION_RECORDING_PRIVACY,
  sanitizeUrl,
  scrubCaptureResult,
  scrubProperties,
  scrubText,
} from './posthog-privacy';

const APP_PAGE = { pathname: '/app/md/doc-1', search: '', hash: '' };

function event(
  name: string,
  properties: Record<string, unknown>,
  extra: Partial<CaptureResult> = {}
): CaptureResult {
  return {
    uuid: 'event-1',
    event: name,
    properties,
    ...extra,
  } as CaptureResult;
}

describe('scrubText', () => {
  it('replaces email addresses, plain and URL-encoded', () => {
    expect(scrubText('macro|Jane.Doe+x@example.co.uk')).toBe('macro|[email]');
    expect(scrubText('/app/user/macro%7Cjane%40example.com')).toBe(
      '/app/user/[email]'
    );
  });

  it('replaces phone numbers but leaves ids and dates alone', () => {
    expect(scrubText('call +1 (555) 123-4567 now')).toBe('call [phone] now');
    expect(scrubText('555-123-4567')).toBe('[phone]');
    expect(scrubText('2026-11-18')).toBe('2026-11-18');
    expect(scrubText('0193a2b4-5c6d-7e8f-9a0b-1c2d3e4f5a6b')).toBe(
      '0193a2b4-5c6d-7e8f-9a0b-1c2d3e4f5a6b'
    );
    expect(scrubText('1731916800000')).toBe('1731916800000');
  });
});

describe('isBlockedProperty', () => {
  it.each([
    ['email', 'a@b.co'],
    ['fileName', 'plan.pdf'],
    ['documentTitle', 'Q3'],
    ['name', 'Acme'],
    ['query', 'jane'],
    ['searchText', 'jane'],
    ['messageContent', 'hi'],
    ['prompt', 'write'],
    ['feedback', 'too slow'],
    ['phone', 5551234567],
    ['$ip', '1.2.3.4'],
    ['$title', 'Q3 plan - Amalgament'],
    ['$el_text', 'Jane Doe'],
    ['$initial_gclid', 'abc'],
  ])('drops %s', (key, value) => {
    expect(isBlockedProperty(key, value)).toBe(true);
  });

  it.each([
    ['amountCents', 500],
    ['limitCents', 1000],
    ['creditBalance', 12],
    ['price', '9.99'],
    ['turnCost', 0.02],
    ['margin', 0.4],
    ['creditsCount', 3],
    ['$feature/enable-ai-usage-billing', true],
  ])('drops money property %s, counts included', (key, value) => {
    expect(isBlockedProperty(key, value)).toBe(true);
  });

  it.each([
    ['token', 'phc_x'],
    ['distinct_id', 'u_1'],
    ['entityId', 'doc-1'],
    ['messageId', 'm-1'],
    ['contentLength', 12],
    ['attachmentsLength', 1],
    ['notificationType', 'mention'],
    ['hasTitle', true],
    ['nameLength', 4],
    ['blockName', 'md'],
    ['idp_name', 'google'],
    ['viewId', 'home'],
    ['$current_url', 'https://x'],
    ['$exception_message', 'boom'],
  ])('keeps %s', (key, value) => {
    expect(isBlockedProperty(key, value)).toBe(false);
  });
});

describe('sanitizeUrl', () => {
  it('keeps the path and campaign parameters only', () => {
    expect(
      sanitizeUrl(
        'https://console.amalgament.com/app/search?q=jane&utm_source=ad&signup_flow=mobile_email#token'
      )
    ).toBe(
      'https://console.amalgament.com/app/search?utm_source=ad&signup_flow=mobile_email'
    );
    expect(sanitizeUrl('/app/md/1?draft=hello#top')).toBe('/app/md/1');
  });

  it('scrubs an email in the path', () => {
    expect(sanitizeUrl('https://x.test/app/u/jane@example.com')).toBe(
      'https://x.test/app/u/[email]'
    );
  });
});

describe('scrubProperties', () => {
  it('keeps exception structure while scrubbing its text', () => {
    const result = scrubProperties({
      $exception_list: [
        {
          type: 'Error',
          value: 'No access for jane@example.com',
          stacktrace: {
            frames: [{ filename: 'https://x.test/app/app.js', lineno: 1 }],
          },
        },
      ],
    });
    expect(result.$exception_list).toEqual([
      {
        type: 'Error',
        value: 'No access for [email]',
        stacktrace: {
          frames: [{ filename: 'https://x.test/app/app.js', lineno: 1 }],
        },
      },
    ]);
  });

  it('drops personal keys inside app payloads and person bags', () => {
    expect(
      scrubProperties({
        extra: { title: 'Secret plan', count: 2 },
        $set: { name: 'Jane', interface_language: 'de' },
        $group_set: { name: 'Acme', enterprise: false },
      })
    ).toEqual({
      extra: { count: 2 },
      $set: { interface_language: 'de' },
      $group_set: { enterprise: false },
    });
  });

  it('strips query strings and text from autocaptured elements', () => {
    const result = scrubProperties({
      $elements_chain:
        'a.link:attr__href="/app/search?q=jane"href="mailto:jane@example.com"nth-child="1"',
      $elements: [
        {
          tag_name: 'a',
          $el_text: 'Jane Doe',
          attr__href: '/app/search?q=jane',
        },
      ],
    });
    expect(result.$elements_chain).toBe(
      'a.link:attr__href="/app/search"href="mailto:[email]"nth-child="1"'
    );
    expect(result.$elements).toEqual([
      { tag_name: 'a', attr__href: '/app/search' },
    ]);
  });
});

describe('scrubCaptureResult', () => {
  it('scrubs properties and person properties', () => {
    const result = scrubCaptureResult(
      event(
        'share_entity',
        { entityId: 'doc-1', subject: 'Contract for Jane' },
        {
          $set: { email: 'jane@example.com', plan_tier: 'free' },
          $set_once: { $initial_current_url: 'https://x.test/a?q=1' },
        }
      ),
      APP_PAGE
    );
    expect(result?.properties).toEqual({ entityId: 'doc-1' });
    expect(result?.$set).toEqual({ plan_tier: 'free' });
    expect(result?.$set_once).toEqual({
      $initial_current_url: 'https://x.test/a',
    });
  });

  it('never sends purchase and plan events', () => {
    for (const name of [
      'subscription_start',
      'plan_changed',
      'ai_credits_checkout_start',
      'ai_overage_updated',
    ]) {
      expect(scrubCaptureResult(event(name, {}), APP_PAGE)).toBeNull();
    }
  });

  it('sends only page views from billing and usage pages', () => {
    for (const page of [
      { pathname: '/app/settings/billing' },
      { pathname: '/app/settings/usage' },
      { pathname: '/app/settings/subscription', search: '?x=1' },
    ]) {
      expect(isMoneyPage(page)).toBe(true);
      expect(scrubCaptureResult(event('$pageview', {}), page)).not.toBeNull();
      expect(
        scrubCaptureResult(event('app_page_viewed', {}), page)
      ).not.toBeNull();
      expect(scrubCaptureResult(event('$autocapture', {}), page)).toBeNull();
      expect(scrubCaptureResult(event('$snapshot', {}), page)).toBeNull();
      expect(scrubCaptureResult(event('$exception', {}), page)).toBeNull();
    }
    expect(isMoneyPage({ pathname: '/app/settings/billing-lab' })).toBe(false);
    expect(isMoneyPage({ pathname: '/app/settings/account' })).toBe(false);
  });

  it('passes replay snapshots elsewhere untouched (the recorder masks them)', () => {
    const snapshot = event('$snapshot', { $snapshot_data: [{ type: 2 }] });
    expect(scrubCaptureResult(snapshot, APP_PAGE)).toBe(snapshot);
  });
});

describe('session recording privacy', () => {
  it('masks all inputs and text and blocks private areas', () => {
    expect(SESSION_RECORDING_PRIVACY).toMatchObject({
      maskAllInputs: true,
      maskTextSelector: '*',
      blockSelector: '[data-analytics-private]',
    });
  });

  it('keeps only the path of recorded network requests', () => {
    expect(
      SESSION_RECORDING_PRIVACY.maskCapturedNetworkRequestFn({
        name: 'https://console.amalgament.com/api/search?q=jane',
        requestBody: '{"q":"jane"}',
      })
    ).toEqual({
      name: 'https://console.amalgament.com/api/search',
      requestHeaders: undefined,
      responseHeaders: undefined,
      requestBody: undefined,
      responseBody: undefined,
    });
  });
});

describe('replay attributes', () => {
  it('masks text-bearing attributes and keeps layout ones', () => {
    expect(maskReplayAttribute('title', 'Q3 plan for Jane')).toBe('***');
    expect(maskReplayAttribute('aria-label', 'Open Jane Doe')).toBe('***');
    expect(maskReplayAttribute('placeholder', 'Search')).toBe('***');
    expect(maskReplayAttribute('class', 'flex gap-2')).toBe('flex gap-2');
    expect(
      maskReplayAttribute('data-entity-id', 'macro|jane@example.com')
    ).toBe('macro|[email]');
  });

  it('keeps only the path of links and sources', () => {
    expect(maskReplayAttribute('href', '/app/search?q=jane')).toBe(
      '/app/search'
    );
    expect(
      maskReplayAttribute('src', 'https://files.test/img.png?token=abc')
    ).toBe('https://files.test/img.png');
  });
});

describe('heatmaps', () => {
  it('keys heatmap points by the scrubbed page URL', () => {
    expect(
      scrubProperties({
        $heatmap_data: { 'https://x.test/app/search?q=jane': [{ x: 1 }] },
      })
    ).toEqual({ $heatmap_data: { 'https://x.test/app/search': [{ x: 1 }] } });
  });
});
