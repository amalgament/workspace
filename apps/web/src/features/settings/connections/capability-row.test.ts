import { describe, expect, it } from 'vitest';
import { capabilityFacts } from './capability-row';

const row = {
  account: 'Connected account',
  scope: 'personal',
  mechanism: 'pipedream',
} as const;

describe('capabilityFacts', () => {
  // Amalgament: the vendor behind a managed connection is never named.
  it.each([
    ['connect', true],
    ['pipedream', true],
    ['connect', false],
    ['pipedream', false],
    [undefined, false],
  ] as const)(
    'does not name the vendor of a managed connection (grant: %s, flag: %s)',
    (grantProvider, macroConnect) => {
      expect(capabilityFacts({ ...row, grantProvider }, macroConnect)).toBe(
        'Managed connection'
      );
    }
  );

  it('does not name what would run an unconnected provider', () => {
    expect(capabilityFacts(undefined, true)).toBe('Managed connection');
    expect(capabilityFacts(undefined, false)).toBe('Managed connection');
  });

  it('shows the account and scope for a native MCP server, whatever the flag', () => {
    const native = { ...row, mechanism: 'native-mcp' } as const;
    expect(capabilityFacts(native, true)).toBe('Connected account · Personal');
    expect(capabilityFacts(native, false)).toBe('Connected account · Personal');
  });
});
