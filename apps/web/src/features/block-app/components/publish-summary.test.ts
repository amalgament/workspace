import { describe, expect, it } from 'vitest';
import { consentSummary } from './publish-summary';

const LIMITS =
  'They can’t change or delete anything, open anything else in your workspace, or use AI.';

describe('consentSummary', () => {
  it('says what anyone with the link can see and add, then what they never can', () => {
    expect(
      consentSummary({
        queries: ['Listings'],
        inserts: [{ table: 'Requests', columns: ['Name', 'Email'] }],
      })
    ).toBe(
      `Anyone with the link can see Listings and add rows to Requests, filling Name and Email. ${LIMITS}`
    );
  });

  it('names every table anyone with the link can add to', () => {
    expect(
      consentSummary({
        queries: [],
        inserts: [
          { table: 'Requests', columns: ['Name'] },
          { table: 'Leads', columns: ['Phone', 'Email'] },
        ],
      })
    ).toBe(
      `Anyone with the link can add rows to Requests (Name) and Leads (Phone and Email). ${LIMITS}`
    );
  });

  it('lists several queries', () => {
    expect(
      consentSummary({
        queries: ['Listings', 'Openings', 'Staff'],
        inserts: [],
      })
    ).toBe(
      `Anyone with the link can see Listings, Openings, and Staff. ${LIMITS}`
    );
  });

  it('says plainly when outsiders get nothing from the workspace', () => {
    expect(consentSummary({ queries: [], inserts: [] })).toBe(
      `Anyone with the link can open the app, but it shows them nothing from your workspace and they can’t add anything. ${LIMITS}`
    );
  });

  it('names a table with no column ticked yet alone, never "filling ."', () => {
    const text = consentSummary({
      queries: [],
      inserts: [{ table: 'Requests', columns: [] }],
    });
    expect(text).toBe(
      `Anyone with the link can add rows to Requests. ${LIMITS}`
    );
    expect(text).not.toContain('filling');
  });
});
