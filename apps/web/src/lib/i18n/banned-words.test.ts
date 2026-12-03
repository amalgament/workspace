import { describe, expect, it } from 'vitest';
import { BANNED_WORDS } from './banned-words';
import codeProjects from './locales/en/code-projects';
import workers from './locales/en/workers';

/** Every message in a catalog, with a plural message's forms spread out. */
function messages(catalog: Record<string, unknown>): [string, string][] {
  return Object.entries(catalog).flatMap(([key, value]): [string, string][] => {
    if (typeof value === 'string') return [[key, value]];
    if (value && typeof value === 'object')
      return messages(value as Record<string, unknown>).map(
        ([form, text]): [string, string] => [`${key}.${form}`, text]
      );
    throw new Error(`${key} is neither a message nor a plural message`);
  });
}

describe('the banned words', () => {
  it.each([
    'Saved to git',
    'One commit',
    'Two commits',
    'Committed',
    'On a branch',
    'Its branches',
    'SHA abc',
    'The repository',
    'Two repositories',
    'In the repo',
  ])('catch "%s"', (text) => {
    expect(text).toMatch(BANNED_WORDS);
  });

  it('leave everyday words that only contain them alone', () => {
    expect('Shared with a digit, and it is committing').not.toMatch(
      BANNED_WORDS
    );
  });
});

describe.each([
  ['codeProjects', codeProjects],
  ['workers', workers],
] as const)('the English %s messages', (_namespace, catalog) => {
  const all = messages(catalog);

  it('are all read', () => {
    expect(all.length).toBeGreaterThanOrEqual(Object.keys(catalog).length);
    expect(all.length).toBeGreaterThan(0);
  });

  it.each(all)('%s has no storage terms', (_key, text) => {
    expect(text).not.toMatch(BANNED_WORDS);
  });
});
