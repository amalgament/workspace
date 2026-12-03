/**
 * Where the source code of the build a person is using lives (AGPL section
 * 13: everyone who uses the app over a network can get its source).
 */
export const SOURCE_REPOSITORY_URL = 'https://github.com/amalgament/workspace';

/** A build's commit, from the version it is stamped with (`<semver>+<sha>`). */
const COMMIT = /\+([0-9a-f]{7,40})$/;

/**
 * The page for this build's source: the build's own `VITE_SOURCE_URL` when it
 * set an https one, else the repository at the commit the version names, else
 * the repository.
 */
export function sourceCodeUrl(
  build: { sourceUrl?: string; version?: string } = {
    sourceUrl: import.meta.env.VITE_SOURCE_URL,
    version: import.meta.env.__APP_VERSION__,
  }
): string {
  const configured = build.sourceUrl?.trim();
  if (configured?.startsWith('https://')) return configured;
  const commit = build.version?.match(COMMIT)?.[1];
  return commit
    ? `${SOURCE_REPOSITORY_URL}/tree/${commit}`
    : SOURCE_REPOSITORY_URL;
}
