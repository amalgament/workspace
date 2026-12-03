import { getWebOrigin } from '@core/util/webOrigin';

/**
 * A note's link as a full workspace URL: a path in the app, or a link on the
 * app's own origin. Anything else is not opened.
 */
export function workspaceLink(
  link: string | null | undefined,
  origin: string = getWebOrigin()
): string | undefined {
  if (!link) return undefined;
  if (link.startsWith('/') && !link.startsWith('//') && !link.includes('\\'))
    return new URL(link, origin).toString();
  try {
    const url = new URL(link);
    return url.origin === new URL(origin).origin ? url.toString() : undefined;
  } catch {
    return undefined;
  }
}
