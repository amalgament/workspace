import { describe, expect, it } from 'vitest';
import {
  hostnameFromInput,
  RECHECK_MS,
  recheckInterval,
  recordRows,
} from './domains';

describe('recheckInterval', () => {
  it('checks a waiting hostname again every 30 seconds', () => {
    expect(RECHECK_MS).toBe(30_000);
    expect(recheckInterval('pending')).toBe(30_000);
  });

  it('stops once the hostname is live or gone', () => {
    expect(recheckInterval('active')).toBe(false);
    expect(recheckInterval(undefined)).toBe(false);
  });
});

describe('recordRows', () => {
  it('lists CNAME first with the short host inside the zone', () => {
    expect(
      recordRows(
        [
          {
            kind: 'TXT',
            name: '_verify.tools.example.com.',
            value: 'token-123',
          },
          { kind: 'CNAME', name: 'tools.example.com', value: 'apps.host.net' },
        ],
        'tools.example.com'
      )
    ).toEqual([
      {
        kind: 'CNAME',
        name: 'tools.example.com',
        host: 'tools',
        value: 'apps.host.net',
      },
      {
        kind: 'TXT',
        name: '_verify.tools.example.com',
        host: '_verify.tools',
        value: 'token-123',
      },
    ]);
  });

  it('writes the zone itself as @ for a two-label hostname', () => {
    expect(
      recordRows(
        [{ kind: 'CNAME', name: 'Example.com', value: 'apps.host.net' }],
        'example.com'
      )
    ).toEqual([
      {
        kind: 'CNAME',
        name: 'Example.com',
        host: '@',
        value: 'apps.host.net',
      },
    ]);
  });

  it('keeps a name outside the zone whole', () => {
    expect(
      recordRows(
        [{ kind: 'TXT', name: 'other.org', value: 'v' }],
        'tools.example.com'
      )[0].host
    ).toBe('other.org');
  });
});

describe('hostnameFromInput', () => {
  it('drops scheme, path, port and trailing dot, and lowercases', () => {
    expect(hostnameFromInput('  https://Tools.Example.com:443/a/x?y  ')).toBe(
      'tools.example.com'
    );
    expect(hostnameFromInput('tools.example.com.')).toBe('tools.example.com');
    expect(hostnameFromInput('   ')).toBe('');
  });
});
