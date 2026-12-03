import { describe, expect, it } from 'vitest';
import { SOURCE_REPOSITORY_URL, sourceCodeUrl } from '.';

describe('sourceCodeUrl', () => {
  it('points at the commit the build is stamped with', () => {
    expect(sourceCodeUrl({ version: '2.5.0+684ead27d481' })).toBe(
      `${SOURCE_REPOSITORY_URL}/tree/684ead27d481`
    );
  });

  it('prefers the source URL the build sets', () => {
    expect(
      sourceCodeUrl({
        sourceUrl: 'https://github.com/amalgament/workspace/tree/v5.2.14',
        version: '2.5.0+684ead27d481',
      })
    ).toBe('https://github.com/amalgament/workspace/tree/v5.2.14');
  });

  it('ignores a source URL that is not https', () => {
    expect(
      sourceCodeUrl({ sourceUrl: 'javascript:alert(1)', version: 'dev' })
    ).toBe(SOURCE_REPOSITORY_URL);
  });

  it('falls back to the repository without a commit', () => {
    expect(sourceCodeUrl({ version: 'dev' })).toBe(SOURCE_REPOSITORY_URL);
    expect(sourceCodeUrl({})).toBe(SOURCE_REPOSITORY_URL);
  });
});
