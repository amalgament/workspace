import { describe, expect, it } from 'vitest';
import { currentBusinessId, launchUrl, mergeBusinesses } from './businesses';

const ORG_A = '11111111-1111-4111-8111-111111111111';
const ORG_B = '22222222-2222-4222-8222-222222222222';
const ORG_C = '33333333-3333-4333-8333-333333333333';

describe('mergeBusinesses', () => {
  it('lists own organizations first, then supported ones marked support, each once', () => {
    const merged = mergeBusinesses(
      [
        { id: ORG_A, name: 'Amalgament' },
        { id: ORG_B, name: 'Acme Lending' },
      ],
      [
        { id: ORG_B, name: 'Acme Lending' },
        { id: ORG_C, name: 'Birch Mortgage' },
      ]
    );
    expect(merged).toEqual([
      { id: ORG_A, name: 'Amalgament', support: false },
      { id: ORG_B, name: 'Acme Lending', support: false },
      { id: ORG_C, name: 'Birch Mortgage', support: true },
    ]);
  });
});

describe('mergeBusinesses with client businesses', () => {
  it('lists client businesses last, marked agency, and never twice', () => {
    const merged = mergeBusinesses(
      [{ id: ORG_A, name: 'Agency Co' }],
      [],
      [
        { id: ORG_A, name: 'Agency Co' },
        { id: ORG_B, name: 'Client One' },
      ]
    );
    expect(merged).toEqual([
      { id: ORG_A, name: 'Agency Co', support: false },
      { id: ORG_B, name: 'Client One', support: false, agency: true },
    ]);
  });
});

describe('currentBusinessId', () => {
  const list = mergeBusinesses(
    [{ id: ORG_A, name: 'Acme' }],
    [
      { id: ORG_B, name: 'Birch' },
      { id: ORG_C, name: 'birch ' },
    ]
  );

  it('prefers the linked organization id, case-insensitively', () => {
    expect(
      currentBusinessId(list, {
        platformOrgId: ORG_B.toUpperCase(),
        teamName: 'Acme',
      })
    ).toBe(ORG_B);
  });

  it('falls back to a unique name match against the team', () => {
    expect(currentBusinessId(list, { teamName: ' acme ' })).toBe(ORG_A);
    expect(
      currentBusinessId(list, { platformOrgId: 'unknown', teamName: 'Acme' })
    ).toBe(ORG_A);
  });

  it('marks nothing when the name is ambiguous or unknown', () => {
    expect(currentBusinessId(list, { teamName: 'Birch' })).toBeUndefined();
    expect(currentBusinessId(list, { teamName: 'Other' })).toBeUndefined();
    expect(currentBusinessId(list, {})).toBeUndefined();
  });
});

describe('launchUrl', () => {
  it('points at the platform launch route for the organization', () => {
    expect(launchUrl('https://account.example.com', ORG_A)).toBe(
      `https://account.example.com/api/launch/macro?org=${ORG_A}`
    );
    expect(launchUrl('https://account.example.com', 'a&b')).toBe(
      'https://account.example.com/api/launch/macro?org=a%26b'
    );
  });
});
