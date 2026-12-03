import { configuredAppOrigin } from '@core/constant/brand';

/**
 * The web app origin links should point at: `VITE_APP_ORIGIN` when set, else
 * the page origin.
 */
export function getWebOrigin(): string {
  if (import.meta.env.VITE_APP_ORIGIN) return configuredAppOrigin();
  return window.location.origin;
}
