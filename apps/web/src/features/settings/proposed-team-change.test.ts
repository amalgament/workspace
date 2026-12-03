import { describe, expect, it } from 'vitest';
import { isPlainEmailAddress, outsideDomain } from './proposed-team-change';

describe('isPlainEmailAddress', () => {
  it('accepts a plain address', () => {
    expect(isPlainEmailAddress('jane@partner.com')).toBe(true);
  });

  it('refuses non-ASCII, control and bidi characters', () => {
    for (const email of [
      'jané@partner.com',
      'jane@pаrtner.com', // Cyrillic a
      'jane@partner.com\n',
      'ja\u0000ne@partner.com',
      'jane@‮partner.com',
      'jane‏@partner.com',
      'jane @partner.com',
      'jane.partner.com',
    ]) {
      expect(isPlainEmailAddress(email), JSON.stringify(email)).toBe(false);
    }
  });
});

describe('outsideDomain', () => {
  it('names a domain other than the owner’s', () => {
    expect(outsideDomain('jane@Partner.com', 'owner@acme.com')).toBe(
      'partner.com'
    );
  });

  it('is undefined for the owner’s own domain', () => {
    expect(outsideDomain('jane@ACME.com', 'owner@acme.com')).toBeUndefined();
  });
});
