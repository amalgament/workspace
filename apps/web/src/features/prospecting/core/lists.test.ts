import { describe, expect, it } from 'vitest';
import {
  draftToRequest,
  draftToSearch,
  EMPTY_DRAFT,
  newestFirst,
  positiveInt,
  splitLocations,
  splitValues,
  stoppedMessageKey,
} from './lists';

describe('prospecting lists core', () => {
  it('splits values on commas and lines, locations on semicolons', () => {
    expect(splitValues(' Dentists, ,Software\nLaw ')).toEqual([
      'Dentists',
      'Software',
      'Law',
    ]);
    expect(splitLocations('US; Denver, US\n')).toEqual(['US', 'Denver, US']);
  });

  it('reads only whole positive numbers', () => {
    expect(positiveInt('25')).toBe(25);
    expect(positiveInt('')).toBeUndefined();
    expect(positiveInt('0')).toBeUndefined();
    expect(positiveInt('2.5')).toBeUndefined();
    expect(positiveInt('ten')).toBeUndefined();
  });

  it('builds a companies request with the server field names', () => {
    expect(
      draftToRequest({
        ...EMPTY_DRAFT,
        name: ' Dentists ',
        industries: 'Dentists',
        locations: 'Denver, US',
        minEmployees: '5',
        rows: '100',
      })
    ).toEqual({
      ok: true,
      body: {
        name: 'Dentists',
        kind: 'companies',
        industries: ['Dentists'],
        locations: ['Denver, US'],
        keywords: undefined,
        minEmployees: 5,
        maxEmployees: undefined,
        rows: 100,
      },
    });
  });

  it('requires a name, and search text for local businesses', () => {
    expect(draftToRequest(EMPTY_DRAFT)).toEqual({ ok: false, problem: 'name' });
    expect(
      draftToRequest({ ...EMPTY_DRAFT, name: 'x', kind: 'local_businesses' })
    ).toEqual({ ok: false, problem: 'search' });
  });

  it('builds a people request with company domains', () => {
    const request = draftToRequest({
      ...EMPTY_DRAFT,
      name: 'Owners',
      kind: 'people',
      titles: 'Owner, Office Manager',
      companyWebsites: 'example.com',
    });
    expect(request.ok && request.body).toMatchObject({
      kind: 'people',
      titles: ['Owner', 'Office Manager'],
      companyDomains: ['example.com'],
    });
  });

  it('maps every stop reason to its message', () => {
    expect(stoppedMessageKey('day_limit')).toBe('prospecting.stoppedDayLimit');
    expect(stoppedMessageKey('out_of_credit')).toBe(
      'prospecting.stoppedOutOfCredit'
    );
  });

  it('orders lists newest first', () => {
    const list = (id: string, createdAt: string) => ({
      id,
      teamId: 't',
      name: id,
      kind: 'companies' as const,
      databaseId: `db-${id}`,
      rows: 0,
      recipe: null,
      createdAt,
      refreshedAt: createdAt,
    });
    expect(
      newestFirst([
        list('old', '2026-11-01T00:00:00Z'),
        list('new', '2026-11-20T00:00:00Z'),
      ]).map((item) => item.id)
    ).toEqual(['new', 'old']);
  });
});

describe('pricing a draft', () => {
  it('prices only a draft that names something to look for', () => {
    expect(
      draftToSearch({ ...EMPTY_DRAFT, kind: 'companies' })
    ).toBeUndefined();
    expect(
      draftToSearch({ ...EMPTY_DRAFT, kind: 'companies', locations: 'US' })
    ).toEqual({
      kind: 'companies',
      locations: ['US'],
      industries: undefined,
      keywords: undefined,
      minEmployees: undefined,
      maxEmployees: undefined,
      rows: undefined,
    });
    expect(
      draftToSearch({ ...EMPTY_DRAFT, kind: 'people', locations: 'US' })
    ).toBeUndefined();
    expect(
      draftToSearch({
        ...EMPTY_DRAFT,
        kind: 'local_businesses',
        search: 'dentists',
      })
    ).toEqual({
      kind: 'local_businesses',
      search: 'dentists',
      country: undefined,
    });
  });
});
