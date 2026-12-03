import { describe, expect, it } from 'vitest';
import { canBypassOnboarding, isMacroStaffEmail } from './staff';

// This build configures no staff domain, so no account gets staff shortcuts.
describe('canBypassOnboarding', () => {
  it('hides Bypass from every account', () => {
    expect(canBypassOnboarding('wolf@macro.com')).toBe(false);
    expect(canBypassOnboarding('ada@gmail.com')).toBe(false);
    expect(canBypassOnboarding(undefined)).toBe(false);
    expect(canBypassOnboarding('not-an-email')).toBe(false);
  });
});

describe('isMacroStaffEmail', () => {
  it('matches no domain', () => {
    expect(isMacroStaffEmail('ada@macro.com')).toBe(false);
    expect(isMacroStaffEmail('ada@amalgament.com')).toBe(false);
    expect(isMacroStaffEmail(undefined)).toBe(false);
  });
});
