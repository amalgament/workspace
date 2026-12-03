import { describe, expect, it } from 'vitest';
import {
  creditsToDollars,
  formatUsd,
  microsToDollars,
  prospectCell,
  prospectStatus,
} from './display';

describe('prospecting display', () => {
  it('turns limits in micro-dollars and charges in credits into dollars', () => {
    expect(formatUsd(microsToDollars(2_000_000), 'en-US')).toBe('$2.00');
    expect(formatUsd(creditsToDollars(1_000), 'en-US')).toBe('$10.00');
    expect(formatUsd(creditsToDollars(7), 'en-US')).toBe('$0.07');
  });

  it('marks a row ready only when the CRM can take it', () => {
    expect(prospectStatus('people', { email: 'a@b.com' })).toBe('ready');
    expect(prospectStatus('people', { website: 'b.com' })).toBe('needs_email');
    expect(prospectStatus('companies', { website: 'b.com' })).toBe('ready');
    expect(prospectStatus('companies', { email: 'a@b.com' })).toBe(
      'needs_website'
    );
  });

  it('fills company and role from the facts a company has', () => {
    const acme = { name: 'Acme', website: 'acme.com', industry: 'Dentists' };
    expect(prospectCell('companies', 'company', acme)).toBe('acme.com');
    expect(prospectCell('companies', 'role', acme)).toBe('Dentists');
    expect(prospectCell('people', 'company', acme)).toBe('');
  });
});
