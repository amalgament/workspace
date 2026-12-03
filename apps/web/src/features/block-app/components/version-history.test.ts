import type { AppsError } from '@service-storage/apps';
import { describe, expect, it } from 'vitest';
import { restoreFailure } from './version-history';

function refused(error: Partial<AppsError>): AppsError {
  return {
    code: 'HTTP_ERROR',
    message: '',
    refusal: null,
    ...error,
  } as AppsError;
}

describe('a refused restore', () => {
  it('names the database the restorer cannot open', () => {
    expect(
      restoreFailure([
        refused({ refusal: 'data_unavailable', database: 'Loans' }),
      ])
    ).toBe(
      "You can't open Loans, which this version uses. Ask the owner to share it."
    );
  });

  it("gives the server's reason for any other refusal", () => {
    expect(
      restoreFailure([
        refused({ refusal: 'invalid', message: 'file x is gone' }),
      ])
    ).toBe('This version could not be restored: file x is gone');
  });

  it('falls back to the plain failure', () => {
    expect(restoreFailure([refused({})])).toBe(
      'This version could not be restored.'
    );
  });
});
