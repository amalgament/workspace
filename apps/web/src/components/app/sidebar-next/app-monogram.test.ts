import { describe, expect, it } from 'vitest';
import { appMonogramLetter } from './app-monogram';

describe('appMonogramLetter', () => {
  it('takes the first letter or digit, upper-cased', () => {
    expect(appMonogramLetter('intake')).toBe('I');
    expect(appMonogramLetter('  2026 plan')).toBe('2');
    expect(appMonogramLetter('\u{1F680} launch')).toBe('L');
    expect(appMonogramLetter('éclair')).toBe('É');
  });

  it('has no letter for a name without one', () => {
    expect(appMonogramLetter('')).toBeUndefined();
    expect(appMonogramLetter('\u{1F680} !!')).toBeUndefined();
  });
});
