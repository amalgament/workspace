import type { Capability, CapabilityScope } from './model';

const SCOPE_LABEL: Record<CapabilityScope, string> = {
  personal: 'Personal',
  shared: 'Shared',
};

/**
 * With no row, names what would serve the provider once connected. Gated on
 * the `macro-connect` flag: without it every connection is labeled Pipedream.
 */
export function capabilityFacts(
  row:
    | Pick<Capability, 'account' | 'scope' | 'mechanism' | 'grantProvider'>
    | undefined,
  macroConnectEnabled: boolean
): string {
  // Amalgament: the vendor behind a managed connection is not named.
  if (!row || row.mechanism === 'pipedream') return 'Managed connection';
  return [row.account, SCOPE_LABEL[row.scope]].filter(Boolean).join(' · ');
}
