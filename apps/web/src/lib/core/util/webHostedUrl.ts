/**
 * The URL to load an imported file that the build writes to `web-hosted/`
 * (videos; see `assetFileNames` in `vite.base.ts`). The web app serves these
 * files from its own origin, so the URL is used as is.
 */
export function webHostedUrl(url: string): string {
  return url;
}
