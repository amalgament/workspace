/**
 * What may reach PostHog. Every event passes through `scrubCaptureResult`
 * (from `before_send`), so a call site that forgets a rule is still covered:
 *
 * - no email address, phone number, name, title, file name, search text,
 *   message, document or AI content, or IP in any event or person property;
 * - no money: credit balances, prices, amounts, margins or costs;
 * - URLs keep their path and campaign parameters, never other query
 *   parameters or the fragment;
 * - on billing and usage pages nothing but the page view, and no replay.
 *
 * Identity is an opaque id derived from the account id (`opaqueAnalyticsId`),
 * never the account id itself: in this app that id embeds the email.
 */
import type { CaptureResult } from 'posthog-js';

// Local part and domain, with `@` plain or URL-encoded (`%40`).
const EMAIL_PATTERN =
  /[A-Za-z0-9._%+-]+(?:@|%40)[A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)*\.[A-Za-z]{2,}/g;
// International (+1 555 123 4567), (555) 123-4567 and 555-123-4567 shapes.
// Bare digit runs are left alone: ids, timestamps and dates look the same.
const PHONE_PATTERN =
  /\+\d[\d\s().-]{7,}\d|\(\d{3}\)\s?\d{3}[-.\s]\d{4}|\b\d{3}[-.]\d{3}[-.]\d{4}\b/g;

/** Replaces email- and phone-shaped text in a string. */
export function scrubText(value: string): string {
  return value
    .replace(EMAIL_PATTERN, '[email]')
    .replace(PHONE_PATTERN, '[phone]');
}

/** Words that mark a property as personal or workspace content. */
const PERSONAL_WORDS = new Set([
  'email',
  'emails',
  'phone',
  'name',
  'names',
  'firstname',
  'lastname',
  'fullname',
  'displayname',
  'username',
  'title',
  'subject',
  'query',
  'search',
  'q',
  'text',
  'content',
  'body',
  'message',
  'prompt',
  'feedback',
  'comment',
  'note',
  'notes',
  'address',
  'password',
  'token',
  'secret',
  'label',
  'description',
  'snippet',
  'preview',
  'transcript',
  'filename',
  'summary',
  'ip',
]);

/** Contact words that are dropped whatever the value's type. */
const CONTACT_WORDS = new Set(['email', 'emails', 'phone', 'address', 'ip']);

/** A trailing word that makes a personal word a count or an id. */
const SAFE_LAST_WORDS = new Set([
  'count',
  'counts',
  'id',
  'ids',
  'length',
  'len',
  'type',
  'types',
  'kind',
  'size',
  'index',
  'source',
  'surface',
  'mode',
  'status',
  'state',
  'step',
  'provider',
  'connected',
]);

/** Money words: dropped whatever the value, counts included. */
const MONEY_WORDS = new Set([
  'amount',
  'amounts',
  'cents',
  'price',
  'prices',
  'pricing',
  'cost',
  'costs',
  'credit',
  'credits',
  'balance',
  'balances',
  'margin',
  'margins',
  'revenue',
  'invoice',
  'charge',
  'charges',
  'fee',
  'fees',
  'spend',
  'spent',
  'usd',
  'dollar',
  'dollars',
  'currency',
  'payment',
  'billing',
  'refund',
  'overage',
  'budget',
  'wallet',
]);

/** Ad click ids: personal identifiers, and ad tracking is off. */
const CLICK_ID_PATTERN =
  /(gclid|fbclid|twclid|rdt_cid|msclkid|gbraid|wbraid|ttclid|dclid|li_fat_id|igshid)$/i;

/**
 * Keys kept as they are: PostHog's required `token` (the project key) and
 * `distinct_id`, and names that look personal but hold a fixed vocabulary.
 */
const KEEP_KEYS = new Set(['token', 'distinct_id', 'idp_name', 'blockName']);

/** Person and group property bags nested in an event's properties. */
const NESTED_PROPERTY_BAGS = new Set(['$set', '$set_once', '$group_set']);

/** PostHog's own properties that carry page text or the address. */
const DROPPED_SYSTEM_KEYS = new Set(['$ip', '$title', '$el_text']);

/** Query parameters a URL keeps; everything else is dropped. */
const KEPT_URL_PARAMS = new Set([
  'utm_source',
  'utm_medium',
  'utm_campaign',
  'utm_term',
  'utm_content',
  'signup_flow',
]);

function keyWords(key: string): string[] {
  return key
    .replace(/([a-z0-9])([A-Z])/g, '$1 $2')
    .toLowerCase()
    .split(/[^a-z0-9]+/)
    .filter(Boolean);
}

/** Whether a property with this key and value must not be sent. */
export function isBlockedProperty(key: string, value: unknown): boolean {
  if (KEEP_KEYS.has(key)) return false;
  if (DROPPED_SYSTEM_KEYS.has(key)) return true;
  // Any PostHog title property (`$title`, `$initial_title`): page titles name
  // documents.
  if (key.startsWith('$') && /(^|_)title$/i.test(key)) return true;
  if (CLICK_ID_PATTERN.test(key)) return true;
  const words = keyWords(key);
  if (words.some((word) => MONEY_WORDS.has(word))) return true;
  // PostHog's own properties are kept; their values are still scrubbed.
  if (key.startsWith('$')) return false;
  if (words.some((word) => CONTACT_WORDS.has(word))) return true;
  const personal = words.some((word) => PERSONAL_WORDS.has(word));
  if (!personal) return false;
  const last = words[words.length - 1];
  if (last && SAFE_LAST_WORDS.has(last) && !PERSONAL_WORDS.has(last)) {
    return false;
  }
  // A flag or a number cannot hold the text the word names.
  return typeof value !== 'boolean' && typeof value !== 'number';
}

function isUrlKey(key: string): boolean {
  return /(url|referrer|href|pathname)$/i.test(key);
}

/**
 * Keeps a URL's origin and path, and only campaign parameters. Relative
 * input stays relative; text that is not a URL is only scrubbed.
 */
export function sanitizeUrl(value: string): string {
  const relative = value.startsWith('/') && !value.startsWith('//');
  let url: URL;
  try {
    url = new URL(value, 'https://relative.invalid');
  } catch {
    return scrubText(value);
  }
  if (!relative && url.origin === 'https://relative.invalid') {
    return scrubText(value);
  }
  // mailto:, tel: and other schemes: no query, and the address scrubbed.
  if (url.protocol !== 'https:' && url.protocol !== 'http:') {
    return scrubText(value.split(/[?#]/)[0] ?? '');
  }
  const kept = new URLSearchParams();
  for (const [name, param] of url.searchParams) {
    if (KEPT_URL_PARAMS.has(name)) kept.set(name, param);
  }
  const query = kept.toString();
  const path = `${url.pathname}${query ? `?${query}` : ''}`;
  return scrubText(relative ? path : `${url.origin}${path}`);
}

const ELEMENT_HREF = /((?:attr__)?href)="([^"]*)"/g;

function scrubElementsChain(chain: string): string {
  return scrubText(
    chain.replace(
      ELEMENT_HREF,
      (_match, name: string, href: string) => `${name}="${sanitizeUrl(href)}"`
    )
  );
}

const MAX_DEPTH = 8;

/** Scrubs text in a nested value; `blockKeys` also drops personal keys. */
function scrubValue(
  value: unknown,
  blockKeys: boolean,
  depth: number
): unknown {
  if (typeof value === 'string') return scrubText(value);
  if (depth >= MAX_DEPTH || value === null || typeof value !== 'object') {
    return value;
  }
  if (Array.isArray(value)) {
    return value.map((item) => scrubValue(item, blockKeys, depth + 1));
  }
  const result: Record<string, unknown> = {};
  for (const [key, item] of Object.entries(value)) {
    if (blockKeys && isBlockedProperty(key, item)) continue;
    result[key] = scrubValue(item, blockKeys, depth + 1);
  }
  return result;
}

/**
 * Scrubs one property bag: drops personal and money keys, strips URLs to
 * their path, and replaces email- and phone-shaped text everywhere. Inside
 * PostHog's own `$` properties (exception frames, elements) only text is
 * scrubbed, so their structure survives.
 */
export function scrubProperties(
  properties: Record<string, unknown>
): Record<string, unknown> {
  const result: Record<string, unknown> = {};
  for (const [key, value] of Object.entries(properties)) {
    if (isBlockedProperty(key, value)) continue;
    if (
      NESTED_PROPERTY_BAGS.has(key) &&
      value &&
      typeof value === 'object' &&
      !Array.isArray(value)
    ) {
      result[key] = scrubProperties(value as Record<string, unknown>);
    } else if (key === '$elements_chain' && typeof value === 'string') {
      result[key] = scrubElementsChain(value);
    } else if (key === '$elements' && Array.isArray(value)) {
      result[key] = value.map((element: unknown) => {
        if (!element || typeof element !== 'object') return element;
        const copy: Record<string, unknown> = {};
        for (const [name, item] of Object.entries(element)) {
          if (name === '$el_text') continue;
          copy[name] =
            name === 'attr__href' && typeof item === 'string'
              ? sanitizeUrl(item)
              : scrubValue(item, false, 1);
        }
        return copy;
      });
    } else if (
      key === '$heatmap_data' &&
      value &&
      typeof value === 'object' &&
      !Array.isArray(value)
    ) {
      // Heatmap points are keyed by page URL.
      const byPage: Record<string, unknown> = {};
      for (const [url, points] of Object.entries(value)) {
        byPage[sanitizeUrl(url)] = scrubValue(points, false, 1);
      }
      result[key] = byPage;
    } else if (isUrlKey(key) && typeof value === 'string') {
      result[key] = sanitizeUrl(value);
    } else {
      result[key] = scrubValue(value, !key.startsWith('$'), 1);
    }
  }
  return result;
}

/** Settings pages that show plans, credits, usage or invoices. */
const MONEY_PAGE = /\/settings\/(billing|usage|subscription)(?=$|[/?#])/;

/** Whether this location shows money (billing, usage, credits). */
export function isMoneyPage(location: {
  pathname: string;
  search?: string;
  hash?: string;
}): boolean {
  return MONEY_PAGE.test(
    `${location.pathname}${location.search ?? ''}${location.hash ?? ''}`
  );
}

/** Events that name a purchase or plan change; never sent. */
const MONEY_EVENT =
  /^(subscription_|plan_changed$|ai_credits_|ai_overage_|checkout_|purchase)/;

/** The only events sent from a billing or usage page. */
const PAGE_VIEW_EVENTS = new Set(['$pageview', 'app_page_viewed']);

/**
 * Applies the privacy rules to an event about to be sent. Returns null to
 * drop it. Session replay snapshots are masked by the recorder and only
 * dropped here on billing and usage pages.
 */
export function scrubCaptureResult(
  cr: CaptureResult,
  location: { pathname: string; search?: string; hash?: string }
): CaptureResult | null {
  if (MONEY_EVENT.test(cr.event)) return null;
  const moneyPage = isMoneyPage(location);
  if (cr.event === '$snapshot') return moneyPage ? null : cr;
  if (moneyPage && !PAGE_VIEW_EVENTS.has(cr.event)) return null;

  cr.properties = scrubProperties(cr.properties ?? {});
  if (cr.$set) cr.$set = scrubProperties(cr.$set);
  if (cr.$set_once) cr.$set_once = scrubProperties(cr.$set_once);
  return cr;
}

/** Attributes that carry the words on screen; masked like text nodes. */
const TEXT_ATTRIBUTES = new Set([
  'title',
  'alt',
  'aria-label',
  'aria-description',
  'aria-valuetext',
  'aria-placeholder',
  'aria-roledescription',
  'placeholder',
  'value',
  'label',
  'content',
  'download',
]);

const URL_ATTRIBUTES = new Set(['href', 'src', 'action', 'poster', 'data']);

/** How a recorded DOM attribute is kept: masked, path-only, or scrubbed. */
export function maskReplayAttribute(name: string, value: string): string {
  const lower = name.toLowerCase();
  if (TEXT_ATTRIBUTES.has(lower) || lower.startsWith('data-tooltip')) {
    return value ? '***' : value;
  }
  if (lower === 'srcset') return '';
  if (URL_ATTRIBUTES.has(lower)) return sanitizeUrl(value);
  return scrubText(value);
}

/** Recorder options that keep replay masked and private areas out. */
export const SESSION_RECORDING_PRIVACY = {
  maskAllInputs: true,
  // Mirrors the project's server setting: every text node is masked.
  maskTextSelector: '*',
  // Billing, usage and agent transcripts are not recorded at all.
  blockSelector: '[data-analytics-private]',
  recordCrossOriginIframes: false,
  captureJsonLd: false,
  // Text-bearing attributes (titles, labels, alt text) are masked like text;
  // links and sources keep their path only.
  maskAttributeFn: (name: string, value: string) =>
    maskReplayAttribute(name, value),
  // Network timing keeps the path only: no query, headers or bodies.
  maskCapturedNetworkRequestFn: <T extends { name: string }>(request: T) => ({
    ...request,
    name: sanitizeUrl(request.name),
    requestHeaders: undefined,
    responseHeaders: undefined,
    requestBody: undefined,
    responseBody: undefined,
  }),
} as const;

const OPAQUE_ID_SALT = 'amalgament-posthog-v1';

/**
 * A stable pseudonymous PostHog id for an account. The account id is
 * `macro|<email>`, so it is never sent itself: this is a salted SHA-256 of
 * it. Undefined where Web Crypto is unavailable (no identify then).
 */
export async function opaqueAnalyticsId(
  accountId: string
): Promise<string | undefined> {
  const subtle = globalThis.crypto?.subtle;
  if (!subtle) return undefined;
  const bytes = new TextEncoder().encode(`${OPAQUE_ID_SALT}\u0000${accountId}`);
  const digest = new Uint8Array(await subtle.digest('SHA-256', bytes));
  let hex = '';
  for (const byte of digest) hex += byte.toString(16).padStart(2, '0');
  return `u_${hex.slice(0, 32)}`;
}
