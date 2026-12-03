/**
 * The documents an app runs in. The host shows a wrapper frame; the wrapper
 * holds the app frame. Both are `srcdoc` frames sandboxed without
 * `allow-same-origin`, so each has its own opaque origin: no cookies, no
 * storage, no access to the page around it.
 *
 * Scripts run only by hash: the app frame's policy allows exactly two
 * inline scripts, the prelude and the app's own code, and no inline handler,
 * `javascript:` URL or eval. A frame the app nests inherits that policy, so
 * any script it holds is refused unless it is one of those two; the prelude
 * strips WebRTC and the other network constructors wherever it runs, and the
 * app's code runs only where the prelude ran first. That is what keeps
 * WebRTC, which no `connect-src` governs, out of every frame an app can make.
 *
 * The app's own content policy forbids every request its document makes,
 * except images from the exact hosts its manifest declares (`imageHosts`),
 * which both frames' policies list.
 * Navigating the app frame is governed by its parent's policy instead, so
 * the wrapper's policy allows no frame source at all: any navigation of the
 * app frame to a URL is refused before a request leaves. The wrapper relays
 * only the app's first hello (its private channel) and reports blocked
 * navigations to the host.
 */
import { CALL, FRAME_ERROR, HELLO, LEFT, RESULT } from './protocol';
import { scriptHashSource } from './sha256';

/** The sandbox tokens both frames get: scripts and forms, nothing else. */
export const APP_SANDBOX = 'allow-scripts allow-forms';

/** Features an app frame may never use, whatever its code asks for. */
export const NO_FEATURES = [
  'camera',
  'microphone',
  'geolocation',
  'clipboard-read',
  'clipboard-write',
  'display-capture',
  'payment',
  'usb',
  'serial',
  'bluetooth',
  'hid',
  'fullscreen',
]
  .map((feature) => `${feature} 'none'`)
  .join('; ');

/**
 * No network but images from the declared hosts; only the scripts whose hashes are given, inline
 * styles, and no frames or forms that leave. `webrtc 'block'` is in the
 * standard but no browser enforces it yet (each ignores it); the script
 * hashes are what keep WebRTC out today.
 */
export function appPolicy(
  scriptHashes: readonly string[],
  imageHosts: readonly string[] = []
): string {
  return [
    "default-src 'none'",
    `script-src ${scriptHashes.join(' ')}`,
    "style-src 'unsafe-inline'",
    imageSources(imageHosts),
    ...APP_POLICY_REST,
  ].join('; ');
}

/**
 * One host an app declared for images, as it may appear in a policy: a
 * lowercase DNS name of at least two labels, nothing else. The server
 * refuses anything else when the version is saved; this drops it again, so
 * no text from a manifest can add a directive or a scheme.
 */
const IMAGE_HOST =
  /^(?=.{1,253}$)(?:[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?\.)+[a-z]{2,63}$/;

/** `img-src`: inline images, and https from exactly the declared hosts. */
export function imageSources(imageHosts: readonly string[]): string {
  const hosts = [...new Set(imageHosts)]
    .filter((host) => IMAGE_HOST.test(host))
    .map((host) => `https://${host}`);
  return ['img-src data: blob:', ...hosts].join(' ');
}

const APP_POLICY_REST = [
  'font-src data:',
  'media-src data: blob:',
  "connect-src 'none'",
  "form-action 'none'",
  "frame-src 'none'",
  "child-src 'none'",
  "worker-src 'none'",
  "object-src 'none'",
  "manifest-src 'none'",
  "base-uri 'none'",
  "webrtc 'block'",
];

/**
 * The wrapper's policy. `frame-src 'none'` refuses every URL its child, the
 * app frame, could navigate to; the app frame itself is `srcdoc`, which no
 * frame source governs. A `srcdoc` document also inherits this policy, so it
 * allows the inline images and fonts the app's own policy allows.
 */
export function wrapperPolicy(imageHosts: readonly string[] = []): string {
  return [
    "default-src 'none'",
    "script-src 'unsafe-inline'",
    "style-src 'unsafe-inline'",
    imageSources(imageHosts),
    'font-src data:',
    'media-src data: blob:',
    "frame-src 'none'",
    "child-src 'none'",
    "form-action 'none'",
    "base-uri 'none'",
  ].join('; ');
}

/** The wrapper's policy for an app that declares no image hosts. */
export const WRAPPER_CSP = wrapperPolicy();

export type AppSource = { html: string; css: string; js: string };

/**
 * The workspace look, handed to the app frame so plain HTML matches the
 * workspace with no framework and no network: `--amg-*` variables that follow
 * the workspace's light or dark theme, and a base stylesheet for plain
 * controls. Values are read from the host page's resolved tokens; the frame
 * stays exactly as sandboxed as before (inline styles were already allowed).
 */
export type AppTheme = {
  /** Whether the workspace is in light mode. */
  light: boolean;
  /** `--amg-*` variable to its resolved value. */
  tokens: Readonly<Record<string, string>>;
};

/** Each app variable and the workspace token it follows. */
export const APP_THEME_TOKENS: Readonly<Record<string, string>> = {
  '--amg-bg': '--color-surface',
  '--amg-panel': '--color-panel',
  '--amg-ink': '--color-ink',
  '--amg-ink-muted': '--color-ink-muted',
  '--amg-ink-subtle': '--color-ink-subtle',
  '--amg-accent': '--color-accent',
  '--amg-accent-ink': '--button-accent-ink',
  '--amg-edge': '--color-edge',
  '--amg-edge-muted': '--color-edge-muted',
  '--amg-danger': '--color-red',
  '--amg-button-bg': '--button-primary-bg',
  '--amg-button-ink': '--button-primary-ink',
  '--amg-button-secondary-bg': '--button-secondary-bg',
  '--amg-button-secondary-hover': '--button-secondary-hover',
  '--amg-button-hover': '--button-primary-hover',
  '--amg-button-border': '--border-secondary',
  '--amg-hover': '--color-hover',
  '--amg-active': '--color-active',
  '--amg-edge-frame': '--color-edge-frame',
  '--amg-edge-button': '--color-edge-button',
  '--amg-control': '--color-control',
  '--amg-dialog': '--color-dialog',
  '--amg-overlay': '--color-modal-overlay',
  '--amg-ink-faint': '--color-ink-extra-muted',
  '--amg-placeholder': '--color-ink-placeholder',
  '--amg-accent-bg': '--color-accent-bg',
  '--amg-success': '--color-success',
  '--amg-success-bg': '--color-success-bg',
  '--amg-warning': '--color-warning',
  '--amg-warning-bg': '--color-warning-bg',
  '--amg-danger-bg': '--color-failure-bg',
  '--amg-font': '--font-sans',
  '--amg-font-mono': '--font-mono',
};

/**
 * A token value that can only ever be one declaration's value: no way out
 * of the rule, the style element or the document.
 */
const SAFE_TOKEN_VALUE = /^[^<>{};\\@]{1,400}$/;

/** Whether `value` is safe as one variable's value; never a URL. */
function safeTokenValue(value: string): boolean {
  return SAFE_TOKEN_VALUE.test(value) && !/url\(|image-set|src\(/i.test(value);
}

/** The workspace's resolved theme, read from the host document. */
export function hostAppTheme(element: HTMLElement): AppTheme {
  const style = window.getComputedStyle(element);
  const tokens: Record<string, string> = {};
  for (const [name, source] of Object.entries(APP_THEME_TOKENS)) {
    const value = style.getPropertyValue(source).trim();
    if (safeTokenValue(value)) tokens[name] = value;
  }
  return { light: element.dataset.themeLight === 'true', tokens };
}

/** Values used where the host gives none (a test page, an unset token). */
const LIGHT_DEFAULTS = `--amg-bg: #ffffff; --amg-panel: #f6f6f7; --amg-ink: #1d1d1f; --amg-ink-muted: #5f6066; --amg-ink-subtle: #8a8b91; --amg-accent: #3b6fd8; --amg-accent-ink: #ffffff; --amg-edge: #d4d4d8; --amg-edge-muted: #e7e7ea; --amg-danger: #d23b3b; --amg-button-bg: #000000; --amg-button-ink: #ffffff; --amg-button-secondary-bg: #f1f1f3; --amg-button-secondary-hover: #e7e7ea; --amg-button-hover: #2e2e30; --amg-button-border: rgba(0,0,0,0.12); --amg-hover: rgba(0,0,0,0.03); --amg-active: rgba(0,0,0,0.06); --amg-edge-frame: rgba(0,0,0,0.08); --amg-edge-button: rgba(0,0,0,0.05); --amg-control: #ffffff; --amg-dialog: #ffffff; --amg-overlay: rgba(0,0,0,0.25); --amg-ink-faint: #a0a1a6; --amg-placeholder: #a0a1a6; --amg-accent-bg: rgba(59,111,216,0.08); --amg-success: #2f9e5b; --amg-success-bg: rgba(47,158,91,0.12); --amg-warning: #c98a12; --amg-warning-bg: rgba(201,138,18,0.14); --amg-danger-bg: rgba(210,59,59,0.1);`;
const DARK_DEFAULTS = `--amg-bg: #161618; --amg-panel: #1e1e21; --amg-ink: #ededef; --amg-ink-muted: #a1a1a8; --amg-ink-subtle: #75757c; --amg-accent: #6f9cf0; --amg-accent-ink: #ffffff; --amg-edge: #3a3a3f; --amg-edge-muted: #2a2a2e; --amg-danger: #f06565; --amg-button-bg: #ffffff; --amg-button-ink: #000000; --amg-button-secondary-bg: rgba(255,255,255,0.05); --amg-button-secondary-hover: rgba(255,255,255,0.08); --amg-button-hover: #d6d6d8; --amg-button-border: transparent; --amg-hover: rgba(255,255,255,0.03); --amg-active: rgba(255,255,255,0.06); --amg-edge-frame: rgba(255,255,255,0.08); --amg-edge-button: rgba(255,255,255,0.05); --amg-control: #222225; --amg-dialog: #222225; --amg-overlay: rgba(0,0,0,0.5); --amg-ink-faint: #6b6b72; --amg-placeholder: #6b6b72; --amg-accent-bg: rgba(111,156,240,0.12); --amg-success: #4cc17f; --amg-success-bg: rgba(76,193,127,0.14); --amg-warning: #e0a83a; --amg-warning-bg: rgba(224,168,58,0.16); --amg-danger-bg: rgba(240,101,101,0.16);`;

/**
 * The base stylesheet. Every selector is wrapped in `:where()`, so it has no
 * specificity and any rule of the app's own wins. Spacing and type are
 * fixed variables an app may use too. Layout defaults (media and code capped
 * at the frame, wrapping long words, rows and toolbars that wrap, controls
 * that shrink) keep a typical app inside a phone-width frame.
 *
 * It is also the app UI kit, so a built app looks like the workspace's own
 * screens (the CRM, Email, Calendar and Tasks views) without CSS of its own.
 * Sizes follow the web app's primitives: 48px header (`ViewShell.TopBar`),
 * 32px sidebar rows (`ViewSidebar.Item`), pill buttons and tabs (`Button`,
 * `Tabs`), 8px-rounded inputs (`Input`), 12px-rounded cards (`Card`), 20px
 * badges (`Badge`), a 24px-rounded dialog (`Dialog`) and the empty state
 * (`EmptyStatePanel`). The CreateApp tool description lists it for the model
 * (`crates/workspace_apps/src/inbound/toolset.rs`); keep the two together.
 *
 * - App shell: `amg-app` (full-height screen), `amg-header` (title bar:
 *   `h1`, then `amg-actions`), `amg-body` (sidebar beside main; stacked on a
 *   phone), `amg-sidebar` (left panel), `amg-main` (scrolling content),
 *   `amg-heading` (a sidebar section label).
 * - Rows: `amg-item` (a selectable row; selected with `aria-current`,
 *   `aria-selected="true"` or `amg-selected`), `amg-meta` (its trailing
 *   count or date).
 * - Layout: `amg-page` (centered column), `amg-section`, `amg-stack`
 *   (vertical, gapped), `amg-row` (wrapping row), `amg-grow` (the row item
 *   that takes the rest), `amg-grid`, `amg-toolbar` (title and actions),
 *   `amg-nav` (or a plain `nav` other than `amg-sidebar`: its links sit
 *   together at the start and never stretch across).
 * - Surfaces: `amg-card` (outlined, padded), `amg-panel` (filled), `amg-list` (rows
 *   with dividers), `amg-scroll` (a wide table scrolls inside it),
 *   `amg-table` (sticky header, selectable rows), `amg-tabs` with `amg-tab`,
 *   `amg-modal` (a `<dialog>`; a bottom sheet on a phone) with
 *   `amg-modal-actions`.
 * - Empty state: `amg-empty` holding `amg-empty-art` (a thin-line drawing on
 *   a dashed platform; an empty one draws a default card), `h2`, one `p`
 *   and one button, which shows as the white pill.
 * - Forms: `amg-field` (label, control, `amg-help`), `amg-input` for a
 *   control that is not a plain input, select or textarea.
 * - Buttons (pills): `amg-btn` on a link; `amg-primary`, `amg-secondary`,
 *   `amg-accent`, `amg-ghost`, `amg-danger`, `amg-pill` (the call to
 *   action); sizes `amg-sm`, `amg-lg`, and `amg-icon` for a square one.
 * - Text: `amg-muted`, `amg-badge` (with `amg-accent`, `amg-success`,
 *   `amg-warning`, `amg-danger` or `amg-outline`), `amg-error`.
 */
export const APP_KIT_CSS = `:root { color-scheme: light dark; ${LIGHT_DEFAULTS} --amg-font: -apple-system, BlinkMacSystemFont, "Inter Variable", Roboto, "Helvetica Neue", Arial, sans-serif; --amg-font-mono: ui-monospace, Menlo, monospace; --amg-text: 14px; --amg-text-sm: 12px; --amg-text-lg: 16px; --amg-text-xl: 18px; --amg-space-1: 4px; --amg-space-2: 8px; --amg-space-3: 12px; --amg-space-4: 16px; --amg-space-6: 24px; --amg-radius: 8px; --amg-radius-lg: 12px; --amg-control-height: 32px; --amg-row-height: 32px; }
@media (prefers-color-scheme: dark) { :root { ${DARK_DEFAULTS} } }
:where(html) { background: var(--amg-bg); color: var(--amg-ink); font: var(--amg-text)/1.45 var(--amg-font); -webkit-font-smoothing: antialiased; }
:where(body) { margin: 0; padding: var(--amg-space-4); overflow-wrap: break-word; }
:where(img, video) { max-width: 100%; }
:where(pre) { max-width: 100%; overflow-x: auto; }
:where([hidden]) { display: none !important; }
:where(h1) { font-size: var(--amg-text-xl); font-weight: 600; margin: 0 0 var(--amg-space-3); }
:where(h2) { font-size: var(--amg-text-lg); font-weight: 600; margin: 0 0 var(--amg-space-2); }
:where(h3) { font-size: var(--amg-text); font-weight: 600; margin: 0 0 var(--amg-space-2); }
:where(p) { margin: 0 0 var(--amg-space-2); }
:where(a) { color: var(--amg-accent); text-decoration: none; }
:where(a:hover) { text-decoration: underline; }
:where(hr) { border: 0; border-top: 1px solid var(--amg-edge-muted); margin: var(--amg-space-3) 0; }
:where(code, pre) { font-family: var(--amg-font-mono); font-size: var(--amg-text-sm); }
:where(label) { color: var(--amg-ink-muted); font-size: var(--amg-text-sm); }
:where(button, .amg-btn) { box-sizing: border-box; display: inline-flex; align-items: center; justify-content: center; gap: 6px; min-height: var(--amg-control-height); padding: 2px var(--amg-space-3); border: 1px solid var(--amg-button-border); border-radius: 999px; background: var(--amg-button-secondary-bg); color: var(--amg-ink-muted); font: inherit; font-size: var(--amg-text); font-weight: 500; line-height: 20px; cursor: pointer; white-space: nowrap; text-decoration: none; transition: background-color 150ms, color 150ms; }
:where(button:hover, .amg-btn:hover) { background: var(--amg-button-secondary-hover); color: var(--amg-ink); text-decoration: none; }
:where(button:disabled, .amg-btn:disabled) { opacity: 0.45; cursor: not-allowed; }
:where(button[type="submit"], .amg-primary, .amg-pill) { background: var(--amg-button-bg); color: var(--amg-button-ink); border-color: transparent; }
:where(button[type="submit"]:hover, .amg-primary:hover, .amg-pill:hover) { background: var(--amg-button-hover); color: var(--amg-button-ink); }
:where(.amg-pill) { padding: var(--amg-space-1) var(--amg-space-4); }
:where(.amg-accent) { background: var(--amg-accent); color: var(--amg-accent-ink); border-color: transparent; }
:where(.amg-ghost) { background: transparent; border-color: transparent; }
:where(.amg-ghost:hover) { background: var(--amg-hover); }
:where(.amg-secondary) { background: var(--amg-button-secondary-bg); color: var(--amg-ink-muted); border-color: var(--amg-button-border); }
:where(.amg-danger) { color: var(--amg-danger); }
:where(button.amg-danger, .amg-btn.amg-danger) { background: var(--amg-danger-bg); border-color: transparent; }
:where(.amg-sm) { min-height: 28px; padding: 2px var(--amg-space-2); }
:where(.amg-lg) { min-height: 40px; padding: var(--amg-space-1) var(--amg-space-4); font-size: var(--amg-text-lg); }
:where(.amg-icon) { width: var(--amg-control-height); padding: 0; }
:where(.amg-icon.amg-sm) { width: 28px; }
:where(input:not([type="checkbox"], [type="radio"], [type="range"], [type="color"], [type="file"]), select, textarea, .amg-input) { box-sizing: border-box; min-width: 0; max-width: 100%; height: var(--amg-control-height); padding: 0 var(--amg-space-3); border: 1px solid var(--amg-edge); border-radius: var(--amg-radius); background: var(--amg-control); color: var(--amg-ink); font: inherit; font-size: var(--amg-text); }
:where(textarea) { height: auto; min-height: 72px; padding: var(--amg-space-2) var(--amg-space-3); resize: vertical; }
:where(input, select, textarea):focus { outline: none; box-shadow: 0 0 0 2px var(--amg-edge-muted); }
:where(input, select, textarea)::placeholder { color: var(--amg-placeholder); }
:where(input[type="checkbox"], input[type="radio"]) { accent-color: var(--amg-accent); }
:where(button, .amg-btn, .amg-item):focus-visible { outline: 2px solid var(--amg-accent); outline-offset: -2px; }
:where(table) { width: 100%; max-width: 100%; border-collapse: collapse; }
:where(th, td) { overflow-wrap: anywhere; }
:where(th) { height: var(--amg-row-height); text-align: left; font-weight: 500; font-size: var(--amg-text-sm); color: var(--amg-ink-muted); padding: 0 var(--amg-space-2); border-bottom: 1px solid var(--amg-edge-muted); }
:where(td) { padding: 6px var(--amg-space-2); border-bottom: 1px solid var(--amg-edge-muted); }
:where(tbody tr:hover) { background: var(--amg-hover); }
:where(.amg-table thead th) { position: sticky; top: 0; z-index: 1; background: var(--amg-bg); }
:where(.amg-table td) { height: 40px; padding-top: 0; padding-bottom: 0; }
:where(.amg-table tr[aria-selected="true"], .amg-table tr.amg-selected) { background: var(--amg-active); }
:where(body:has(> .amg-app)) { padding: 0; }
:where(.amg-app) { box-sizing: border-box; display: flex; flex-direction: column; height: 100vh; min-height: 0; }
:where(.amg-header) { box-sizing: border-box; display: flex; flex-shrink: 0; align-items: center; gap: var(--amg-space-2); min-width: 0; height: 48px; padding: 0 var(--amg-space-4) 0 var(--amg-space-3); }
:where(.amg-header > h1, .amg-header > h2, .amg-title) { flex: 1 1 auto; min-width: 4rem; margin: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-size: var(--amg-text); font-weight: 600; letter-spacing: -0.03em; color: var(--amg-ink); }
:where(.amg-actions) { display: flex; flex-shrink: 1; align-items: center; gap: var(--amg-space-2); min-width: 0; margin-left: auto; overflow-x: auto; scrollbar-width: none; }
:where(.amg-body) { display: flex; flex: 1 1 auto; min-height: 0; }
:where(.amg-sidebar) { box-sizing: border-box; display: flex; flex-direction: column; flex-shrink: 0; gap: 2px; width: 240px; overflow-y: auto; padding: var(--amg-space-2); background: var(--amg-panel); border-right: 1px solid var(--amg-edge-frame); }
:where(.amg-main) { box-sizing: border-box; display: flex; flex-direction: column; flex: 1 1 auto; min-width: 0; overflow: auto; padding: var(--amg-space-4); }
:where(.amg-heading) { margin: 0; padding: var(--amg-space-3) var(--amg-space-2) var(--amg-space-1); font-size: var(--amg-text-sm); font-weight: 500; color: var(--amg-ink-faint); }
:where(.amg-item) { box-sizing: border-box; display: flex; flex-shrink: 0; align-items: center; justify-content: flex-start; gap: 6px; width: 100%; min-width: 0; min-height: var(--amg-row-height); padding: 0 var(--amg-space-2); border: 0; border-radius: var(--amg-radius); background: transparent; color: var(--amg-ink-muted); font: inherit; font-size: var(--amg-text); font-weight: 400; line-height: 20px; text-align: left; text-decoration: none; cursor: pointer; }
:where(.amg-item:hover) { background: var(--amg-hover); color: var(--amg-ink); text-decoration: none; }
:where(.amg-item[aria-current]:not([aria-current="false"]), .amg-item[aria-selected="true"], .amg-item.amg-selected) { background: var(--amg-active); color: var(--amg-ink); }
:where(.amg-meta) { flex-shrink: 0; margin-left: auto; color: var(--amg-ink-faint); font-size: var(--amg-text-sm); }
:where(.amg-page) { box-sizing: border-box; width: 100%; max-width: 960px; margin: 0 auto; display: flex; flex-direction: column; gap: var(--amg-space-6); }
:where(.amg-section) { display: flex; flex-direction: column; gap: var(--amg-space-2); }
:where(.amg-card, .amg-panel) { box-sizing: border-box; max-width: 100%; border: 1px solid var(--amg-edge-muted); border-radius: var(--amg-radius-lg); padding: var(--amg-space-3); }
:where(.amg-panel) { background: var(--amg-panel); padding: var(--amg-space-4); }
:where(.amg-card > h2, .amg-card > h3) { font-size: var(--amg-text); }
:where(.amg-toolbar) { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: var(--amg-space-2); margin-bottom: var(--amg-space-3); }
:where(.amg-toolbar > h1, .amg-toolbar > h2, .amg-toolbar > h3) { margin: 0; }
:where(nav:not(.amg-sidebar), .amg-nav) { display: flex; flex-wrap: wrap; align-items: center; justify-content: flex-start; gap: var(--amg-space-4); }
:where(nav:not(.amg-sidebar) > *, .amg-nav > *) { flex: 0 0 auto; }
:where(.amg-stack) { display: flex; flex-direction: column; gap: var(--amg-space-3); }
:where(.amg-row) { display: flex; flex-wrap: wrap; align-items: center; gap: var(--amg-space-2); }
:where(.amg-page > *, .amg-section > *, .amg-stack > *, .amg-row > *, .amg-toolbar > *, .amg-field > *) { min-width: 0; }
:where(.amg-grow) { flex: 1 1 12rem; }
:where(.amg-grid) { display: grid; grid-template-columns: repeat(auto-fill, minmax(min(220px, 100%), 1fr)); gap: var(--amg-space-3); }
:where(.amg-field) { display: flex; flex-direction: column; gap: var(--amg-space-1); }
:where(.amg-field > input, .amg-field > select, .amg-field > textarea, .amg-field > .amg-input) { width: 100%; }
:where(.amg-help) { margin: 0; color: var(--amg-ink-muted); font-size: var(--amg-text-sm); }
:where(.amg-list) { margin: 0; padding: 0; list-style: none; }
:where(.amg-list > li) { display: flex; flex-wrap: wrap; align-items: center; gap: var(--amg-space-2); min-width: 0; padding: var(--amg-space-2) 0; border-bottom: 1px solid var(--amg-edge-muted); }
:where(.amg-list > li:last-child) { border-bottom: 0; }
:where(.amg-scroll) { max-width: 100%; overflow-x: auto; }
:where(.amg-tabs) { display: flex; flex-wrap: wrap; align-items: center; gap: var(--amg-space-1); }
:where(.amg-tab) { min-height: var(--amg-control-height); padding: 2px var(--amg-space-3); border: 1px solid var(--amg-edge-button); border-radius: 999px; background: var(--amg-control); color: var(--amg-ink-muted); }
:where(.amg-tab:hover) { background: var(--amg-hover); color: var(--amg-ink); }
:where(.amg-tab[aria-selected="true"], .amg-tab.amg-selected) { background: var(--amg-active); color: var(--amg-ink); }
:where(.amg-modal) { box-sizing: border-box; width: min(480px, calc(100vw - 16px)); max-height: calc(100vh - 32px); padding: 20px; border: 0; border-radius: 24px; background: var(--amg-dialog); color: var(--amg-ink); box-shadow: 0 16px 48px color-mix(in srgb, black 24%, transparent); }
:where(.amg-modal)::backdrop { background: var(--amg-overlay, color-mix(in srgb, black 30%, transparent)); }
:where(.amg-modal > h2) { margin-bottom: var(--amg-space-3); }
:where(.amg-modal-actions) { display: flex; flex-wrap: wrap; justify-content: flex-end; gap: var(--amg-space-2); margin-top: var(--amg-space-4); }
:where(.amg-muted) { color: var(--amg-ink-muted); }
:where(.amg-badge) { box-sizing: border-box; display: inline-flex; align-items: center; gap: var(--amg-space-1); height: 20px; padding: 0 var(--amg-space-2); border: 1px solid transparent; border-radius: 999px; background: var(--amg-button-secondary-bg); color: var(--amg-ink); font-size: var(--amg-text-sm); font-weight: 500; white-space: nowrap; }
:where(.amg-badge.amg-accent) { background: var(--amg-accent-bg); color: var(--amg-accent); }
:where(.amg-badge.amg-success) { background: var(--amg-success-bg); color: var(--amg-success); }
:where(.amg-badge.amg-warning) { background: var(--amg-warning-bg); color: var(--amg-warning); }
:where(.amg-badge.amg-danger) { background: var(--amg-danger-bg); color: var(--amg-danger); }
:where(.amg-badge.amg-outline) { background: transparent; border-color: var(--amg-edge-muted); color: var(--amg-ink-muted); }
:where(.amg-empty) { box-sizing: border-box; display: flex; flex: 1 1 auto; flex-direction: column; align-items: center; justify-content: center; margin: 0; padding: var(--amg-space-6); text-align: center; color: var(--amg-ink-muted); }
:where(.amg-empty-art) { position: relative; width: 160px; height: 120px; margin-bottom: var(--amg-space-2); color: var(--amg-ink); opacity: 0.7; }
:where(.amg-empty-art)::before { content: ""; position: absolute; left: 50%; top: 62%; width: 84px; height: 84px; border: 1px dashed currentColor; border-radius: 16px; opacity: 0.5; transform: translate(-50%, -50%) rotateX(60deg) rotateZ(45deg); }
:where(.amg-empty-art:empty)::after { content: ""; position: absolute; left: 50%; top: 14px; width: 52px; height: 64px; border: 1px solid currentColor; border-radius: 10px; background: linear-gradient(currentColor, currentColor) 12px 16px / 28px 1px no-repeat, linear-gradient(currentColor, currentColor) 12px 24px / 18px 1px no-repeat, var(--amg-bg); transform: translateX(-50%); }
:where(.amg-empty-art > svg) { position: relative; display: block; width: 100%; height: 100%; }
:where(.amg-empty > h2, .amg-empty > h3) { margin: 0; font-size: var(--amg-text-lg); font-weight: 600; color: var(--amg-ink); }
:where(.amg-empty > p) { max-width: 28rem; margin: var(--amg-space-3) 0 0; line-height: 24px; color: var(--amg-ink-muted); }
:where(.amg-empty > button, .amg-empty > .amg-btn) { margin-top: var(--amg-space-3); padding: var(--amg-space-1) var(--amg-space-4); border-color: transparent; background: var(--amg-button-bg); color: var(--amg-button-ink); }
:where(.amg-empty > button:hover, .amg-empty > .amg-btn:hover) { background: var(--amg-button-hover); color: var(--amg-button-ink); }
:where(.amg-error) { color: var(--amg-danger); }
@media (pointer: coarse) { :where(button, .amg-btn, .amg-tab) { min-height: 36px; } :where(.amg-item) { min-height: 44px; } }
@media (max-width: 640px) { :where(.amg-body) { flex-direction: column; } :where(.amg-sidebar) { width: auto; max-height: 40vh; border-right: 0; border-bottom: 1px solid var(--amg-edge-frame); } :where(.amg-header) { padding: 0 var(--amg-space-3); } :where(.amg-main) { padding: var(--amg-space-3); } :where(.amg-modal) { width: 100vw; max-width: 100vw; margin: auto 0 0; border-radius: 24px 24px 0 0; padding-bottom: calc(20px + env(safe-area-inset-bottom)); } }
`;

/** The variables for `theme`, after the kit's own defaults. */
export function themeCss(theme: AppTheme | undefined): string {
  if (!theme) return '';
  const declarations = Object.entries(theme.tokens)
    .filter(
      ([name, value]) =>
        Object.hasOwn(APP_THEME_TOKENS, name) && safeTokenValue(value)
    )
    .map(([name, value]) => `${name}: ${value};`)
    .join(' ');
  // Secondary buttons drop their edge in dark mode, as the workspace's do.
  const dark = theme.light ? '' : ' --amg-button-border: transparent;';
  return `:root { color-scheme: ${theme.light ? 'light' : 'dark'}; ${declarations}${dark} }`;
}

/**
 * The prelude's date helpers, as one object expression. A calendar day
 * ('YYYY-MM-DD', how readRows returns a date with no time) is read as that
 * day in the viewer's zone, never as midnight UTC, so it never shows as the
 * day before west of UTC. No backslashes: this text sits in a template.
 */
export const DATE_HELPERS = `(() => {
  const DAY = /^([0-9]{4})-([0-9]{2})-([0-9]{2})$/;
  const pad = (number) => String(number).padStart(2, '0');
  return {
    formatDate: (value, options) => {
      if (value === null || value === undefined || value === '') return '';
      const parts = typeof value === 'string' ? DAY.exec(value) : null;
      const date = parts ? new Date(Number(parts[1]), Number(parts[2]) - 1, Number(parts[3])) : new Date(value);
      if (Number.isNaN(date.getTime())) return String(value);
      return parts ? date.toLocaleDateString(undefined, options) : date.toLocaleString(undefined, options);
    },
    today: () => {
      const now = new Date();
      return now.getFullYear() + '-' + pad(now.getMonth() + 1) + '-' + pad(now.getDate());
    },
  };
})()`;

/**
 * `workspace.page()` and `workspace.navigate(path)` for a site app with
 * several pages: the code shows the page `page()` names and calls
 * `navigate('/contact')` from its links; every change, its own or (once
 * published) the browser's Back and Forward, fires `workspace:navigate` on
 * `window` with `{path}`. In the workspace the page stays inside the frame
 * (a srcdoc frame has no address of its own to read or push); the published
 * runtime gives each page its own address and title. Paths match
 * `AppPage.path` in `crates/workspace_apps` (`domain/pages.rs`). No
 * backslashes: this text sits in a template.
 *
 * `page()` answers at once with `{path}`, so `workspace.page().path` works,
 * and `navigate` sets the path before it fires the event, so a listener
 * that reads `page()` sees the new page. The answer is also thenable (a
 * hidden `then`), so code that awaits `page()` or calls `.then` on it, as
 * the other calls are used, keeps working.
 */
export const PAGE_HELPERS = `((host) => {
  const PAGE_PATH = /^[/]([a-z0-9-]+([/][a-z0-9-]+)*)?$/;
  let path = '/';
  const answer = () => {
    const current = { path };
    Object.defineProperty(current, 'then', { enumerable: false, value: (done, failed) => Promise.resolve({ path: current.path }).then(done, failed) });
    return current;
  };
  return {
    page: answer,
    navigate: (to) => {
      if (typeof to !== 'string' || to.length > 100 || !PAGE_PATH.test(to)) return Promise.reject(new Error('navigate needs a page path such as / or /contact'));
      path = to;
      host.dispatchEvent(new CustomEvent('workspace:navigate', { detail: { path } }));
      return Promise.resolve({ path });
    },
  };
})`;

/**
 * The `workspace` global. The prelude opens a private channel and hands one
 * end to its parent in its first message, before any app code runs; every
 * call and answer then travels on it. If the frame's document is replaced,
 * the channel dies with it. Uncaught errors are reported on the channel, as
 * are attempts to leave (a refused form, `window.open`). The browser APIs
 * that could reach the network are removed before the app runs.
 */
export const SDK_PRELUDE = `(() => {
  'use strict';
  const lock = (owner, key, descriptor) => { try { Object.defineProperty(owner, key, { ...descriptor, configurable: false }); } catch {} };
  const refuse = () => { throw new DOMException('An app cannot open frames.', 'NotSupportedError'); };
  const FRAMES = ['iframe', 'frame', 'object', 'embed', 'portal', 'fencedframe'];
  const isFrame = (name) => FRAMES.includes(String(name).toLowerCase());
  const create = Document.prototype.createElement;
  const createNS = Document.prototype.createElementNS;
  lock(Document.prototype, 'createElement', { value: function (name, options) { if (isFrame(name)) refuse(); return create.call(this, name, options); } });
  lock(Document.prototype, 'createElementNS', { value: function (ns, name, options) { if (isFrame(String(name).split(':').pop())) refuse(); return createNS.call(this, ns, name, options); } });
  for (const type of ['HTMLIFrameElement', 'HTMLFrameElement', 'HTMLObjectElement', 'HTMLEmbedElement']) {
    const proto = window[type] && window[type].prototype;
    if (!proto) continue;
    for (const key of ['contentWindow', 'contentDocument']) lock(proto, key, { get: () => null });
    for (const key of ['src', 'srcdoc', 'data']) lock(proto, key, { get: () => '', set: refuse });
    lock(proto, 'getSVGDocument', { value: () => null });
  }
  const drop = (node) => { if (node.nodeType === 1 && (isFrame(node.localName) || node.querySelector(FRAMES.join(',')))) { for (const frame of [node, ...node.querySelectorAll(FRAMES.join(','))]) if (isFrame(frame.localName)) frame.remove(); } };
  new MutationObserver((records) => { for (const record of records) for (const node of record.addedNodes) drop(node); }).observe(document, { childList: true, subtree: true });
  for (const name of ['RTCPeerConnection', 'webkitRTCPeerConnection', 'RTCDataChannel', 'RTCSessionDescription', 'RTCIceCandidate', 'WebTransport', 'Worker', 'SharedWorker', 'EventSource', 'WebSocket', 'XMLHttpRequest', 'fetch', 'Request', 'navigator.sendBeacon']) {
    const [owner, key] = name.includes('.') ? [navigator, name.split('.')[1]] : [window, name];
    try { Object.defineProperty(owner, key, { value: undefined, writable: false, configurable: false }); } catch {}
  }
  const send = MessagePort.prototype.postMessage;
  const channel = new MessageChannel();
  const port = channel.port1;
  window.parent.postMessage({ type: '${HELLO}' }, '*', [channel.port2]);
  const pending = new Map();
  let next = 1;
  const post = (message) => send.call(port, message);
  const report = (message) => post({ type: '${FRAME_ERROR}', message: String(message ?? 'Unknown error').slice(0, 500) });
  const left = () => post({ type: '${LEFT}' });
  try { Object.defineProperty(window, 'open', { value: () => { left(); return null; }, writable: false, configurable: false }); } catch {}
  document.addEventListener('securitypolicyviolation', (event) => {
    if (event.effectiveDirective === 'form-action' || event.effectiveDirective === 'navigate-to') left();
  });
  window.addEventListener('error', (event) => report(event.message));
  window.addEventListener('unhandledrejection', (event) => report(event.reason && event.reason.message ? event.reason.message : event.reason));
  port.onmessage = (event) => {
    const data = event.data;
    if (!data || data.type !== '${RESULT}' || !pending.has(data.id)) return;
    const { resolve, reject } = pending.get(data.id);
    pending.delete(data.id);
    if (data.ok) { resolve(data.value); return; }
    // A call a published app does not answer carries code 'not_available', so an app can catch it quietly.
    const error = new Error(data.error);
    if (data.code === 'not_available') error.code = data.code;
    reject(error);
  };
  const call = (method, args) => new Promise((resolve, reject) => {
    const id = next++;
    pending.set(id, { resolve, reject });
    post({ type: '${CALL}', id, method, args });
  });
  const dates = ${DATE_HELPERS};
  const pages = (${PAGE_HELPERS})(window);
  Object.defineProperty(window, 'workspace', { writable: false, configurable: false, value: Object.freeze({
    runQuery: (name) => call('runQuery', { name }),
    readRows: (args) => call('readRows', args),
    addRow: (args) => call('addRow', args),
    updateRow: (args) => call('updateRow', args),
    listTasks: (args) => call('listTasks', args ?? {}),
    createTask: (args) => call('createTask', args),
    listContacts: (args) => call('listContacts', args ?? {}),
    listCompanies: (args) => call('listCompanies', args ?? {}),
    runAction: (name, input) => call('runAction', { name, input: input ?? {} }),
    me: () => call('me', {}),
    toast: (message, options) => call('toast', { message, kind: options && options.kind }),
    showFile: (fileId) => call('showFile', { fileId }),
    download: (args) => call('download', args),
    print: (args) => call('print', args),
    createDocument: (args) => call('createDocument', args),
    copyText: (text) => call('copyText', { text }),
    formatDate: dates.formatDate,
    today: dates.today,
    page: pages.page,
    navigate: pages.navigate,
  }) });
  document.currentScript && document.currentScript.remove();
})();`;

/**
 * The first statement of the app's script. A frame the app nests can hold an
 * exact copy of its script, which the policy allows; without the prelude
 * there it has no own `workspace` (a named element only shadows one), so the
 * copy stops before any app code runs.
 */
export const APP_GUARD =
  "if (!Object.getOwnPropertyDescriptor(window, 'workspace')) throw new Error('The app ran outside its frame.');\n";

/** Text exactly as the HTML parser hands it to a script, so its hash holds. */
function asParsed(text: string): string {
  return text.replace(/\r\n?/g, '\n').replace(/\0/g, '\uFFFD');
}

/** Keep app text from closing the element it is placed in. */
function inert(text: string, tag: 'script' | 'style'): string {
  return text.replace(new RegExp(`</(${tag})`, 'gi'), '<\\/$1');
}

const PRELUDE_SCRIPT = asParsed(SDK_PRELUDE);
const PRELUDE_HASH = scriptHashSource(PRELUDE_SCRIPT);

/** The app frame's document for an app's source, in the workspace's look. */
export function appDocument(
  source: AppSource,
  theme?: AppTheme,
  imageHosts: readonly string[] = []
): string {
  const script = asParsed(APP_GUARD + inert(source.js, 'script'));
  const policy = appPolicy(
    [PRELUDE_HASH, scriptHashSource(script)],
    imageHosts
  );
  return `<!doctype html>
<html>
<head>
<meta charset="utf-8">
<meta http-equiv="Content-Security-Policy" content="${policy}">
<meta http-equiv="x-dns-prefetch-control" content="off">
<meta name="referrer" content="no-referrer">
<meta name="viewport" content="width=device-width, initial-scale=1">
<script>${PRELUDE_SCRIPT}</script>
<style>${APP_KIT_CSS}${themeCss(theme)}</style>
<style>${inert(source.css, 'style')}</style>
</head>
<body>
${source.html}
<script>${script}</script>
</body>
</html>`;
}

/**
 * The wrapper's script. It mounts the app frame, relays the app's first
 * hello (and nothing else from it) to the host, and reports a refused
 * navigation or a replaced app document as an attempt to leave.
 */
function wrapperScript(app: string): string {
  // `<` is escaped so the app's text can never close this script element.
  const literal = JSON.stringify(app).replace(/</g, '\\u003c');
  return `(() => {
  'use strict';
  const host = window.parent;
  const frame = document.createElement('iframe');
  frame.setAttribute('sandbox', '${APP_SANDBOX}');
  frame.setAttribute('allow', "${NO_FEATURES}");
  frame.setAttribute('referrerpolicy', 'no-referrer');
  frame.setAttribute('title', 'App');
  let relayed = false;
  let loads = 0;
  const left = () => host.postMessage({ type: '${LEFT}' }, '*');
  document.addEventListener('securitypolicyviolation', (event) => {
    if (event.effectiveDirective === 'frame-src' || event.effectiveDirective === 'child-src') left();
  });
  frame.addEventListener('load', () => { loads += 1; if (loads > 1) left(); });
  window.addEventListener('message', (event) => {
    if (relayed || event.source !== frame.contentWindow) return;
    const data = event.data;
    if (!data || data.type !== '${HELLO}' || event.ports.length !== 1) return;
    relayed = true;
    host.postMessage({ type: '${HELLO}' }, '*', [event.ports[0]]);
  });
  frame.srcdoc = ${literal};
  document.body.append(frame);
})();`;
}

/** The wrapper frame's document, holding the app frame for `source`. */
export function wrapperDocument(
  source: AppSource,
  theme?: AppTheme,
  imageHosts: readonly string[] = []
): string {
  // Behind the app while it loads, so a dark workspace never flashes white.
  const background = theme?.tokens['--amg-bg'] ?? 'transparent';
  return `<!doctype html>
<html>
<head>
<meta charset="utf-8">
<meta http-equiv="Content-Security-Policy" content="${wrapperPolicy(imageHosts)}">
<meta name="referrer" content="no-referrer">
<style>html, body { margin: 0; height: 100%; } iframe { display: block; width: 100%; height: 100%; border: 0; background: ${background}; }</style>
</head>
<body>
<script>${wrapperScript(appDocument(source, theme, imageHosts))}</script>
</body>
</html>`;
}
