import { createSignal } from 'solid-js';

/**
 * The product brand end users see: name, AI name, logo, links and support
 * address. Every user-visible product name, logo and outward link reads from
 * here, so the brand is swapped in one place.
 *
 * Organization override seam (not wired to the backend yet): once an
 * organization's branding loads, call
 * `applyBrandOverride({ name, logoUrl, accentColor })`. Components reading
 * `brand()` inside JSX or a memo update reactively; the accent color is
 * applied to the built-in default themes (see `@theme/utils/brandAccent`).
 * `clearBrandOverride()` restores the default brand. Strings computed once at
 * module load (rare; mostly error messages) keep the default name.
 */

export type BrandLinks = {
  privacy: string;
  terms: string;
  home: string;
  help: string;
};

export type Brand = {
  /** Product name, e.g. in "Welcome to {name}". */
  name: string;
  /** Name of the built-in AI, e.g. in "Message {aiName}". */
  aiName: string;
  /** Full-color logo image URL (an org override, else the default asset). */
  logoUrl: string;
  /** True when `logoUrl` came from an organization override. */
  hasCustomLogo: boolean;
  /** Small square icon used for the browser tab. */
  faviconUrl: string;
  links: BrandLinks;
  supportEmail: string;
  /** The origin share, invite and booking links are built on. */
  appOrigin: string;
  /** Organization accent color, when overridden. */
  accentColor?: string;
};

export type BrandOverride = {
  name?: string;
  logoUrl?: string;
  accentColor?: string;
};

const DEFAULT_NAME = 'Amalgament';

function publicAsset(path: string): string {
  const base = import.meta.env.BASE_URL ?? '/';
  return `${base.endsWith('/') ? base : `${base}/`}${path}`;
}

/**
 * The configured web app origin: `VITE_APP_ORIGIN` when set, else the origin
 * this bundle is served from.
 */
export function configuredAppOrigin(): string {
  const configured: string | undefined = import.meta.env.VITE_APP_ORIGIN;
  if (configured) return configured.replace(/\/+$/, '');
  return globalThis.location?.origin ?? '';
}

/**
 * Where people sign in, when the workspace is opened from a platform
 * (`VITE_ACCOUNT_ORIGIN`). Unset, the workspace shows its own sign-in pages.
 */
export function accountOrigin(): string | undefined {
  const configured: string | undefined = import.meta.env.VITE_ACCOUNT_ORIGIN;
  return configured ? configured.replace(/\/+$/, '') : undefined;
}

/**
 * Where a person picks which repositories the deployment's GitHub App may
 * read (`VITE_GITHUB_APP_SLUG`). Connecting GitHub through the hosted
 * provider only authorizes the app; repository access is chosen on GitHub's
 * install page, which a sign-in never shows. Unset: no such link.
 */
export function githubAppInstallUrl(): string | undefined {
  const slug: string | undefined = import.meta.env.VITE_GITHUB_APP_SLUG;
  return slug && /^[a-z0-9-]+$/.test(slug)
    ? `https://github.com/apps/${slug}/installations/new`
    : undefined;
}

/**
 * One platform organization's page on the account site: members, invitations
 * and billing. Unlike the site's home, it never sends a signed-in person
 * straight back into the workspace.
 */
export function accountOrgUrl(platformOrgId: string): string | undefined {
  const origin = accountOrigin();
  return origin
    ? `${origin}/orgs/${encodeURIComponent(platformOrgId)}`
    : undefined;
}

/**
 * The billing tab of one platform organization on the account site. Always
 * names the organization: the site's bare `/billing` picks one from the
 * browser's platform session, which can be another business of the same
 * person, or a support person's own. Never the site root either, which sends
 * a single-organization member straight back into the workspace.
 */
export function accountBillingUrl(platformOrgId: string): string | undefined {
  const origin = accountOrigin();
  return origin
    ? `${origin}/orgs/${encodeURIComponent(platformOrgId)}?tab=billing`
    : undefined;
}

function defaultBrand(): Brand {
  return {
    name: DEFAULT_NAME,
    aiName: `${DEFAULT_NAME} AI`,
    logoUrl: publicAsset('brand/dome.png'),
    hasCustomLogo: false,
    faviconUrl: publicAsset('favicon-32x32.png'),
    links: {
      privacy: 'https://amalgament.com/privacy',
      terms: 'https://amalgament.com/terms',
      home: 'https://amalgament.com',
      help: 'https://amalgament.com',
    },
    supportEmail: 'support@amalgament.com',
    appOrigin: configuredAppOrigin(),
  };
}

const [brandSignal, setBrandSignal] = createSignal<Brand>(defaultBrand());

/** The current brand. Reactive when read inside JSX, effects or memos. */
export const brand = brandSignal;

/** Applies an organization's branding over the default brand. */
export function applyBrandOverride(override: BrandOverride): void {
  const base = defaultBrand();
  const name = override.name?.trim() || base.name;
  setBrandSignal({
    ...base,
    name,
    aiName: `${name} AI`,
    logoUrl: override.logoUrl || base.logoUrl,
    hasCustomLogo: !!override.logoUrl,
    accentColor: override.accentColor,
  });
}

/** Restores the default brand (e.g. on sign-out). */
export function clearBrandOverride(): void {
  applyBrandOverride({});
}
