/**
 * DNS providers the AI can add a subdomain's record at, once the person
 * connects one, and which of them runs a domain's DNS. The server decides
 * which providers exist and reads the nameservers; this only arranges them.
 */

export type DnsProvider = { name: string; appSlug: string };

export type DnsHost = {
  /** The DNS host's name, when the nameservers say. */
  hostName?: string | null;
  /** The provider the AI can write to, when it is one. */
  provider?: DnsProvider | null;
  /** Every provider the AI can write to. */
  connectable: readonly DnsProvider[];
};

export type DnsProviderRow = DnsProvider & {
  connected: boolean;
  /** The provider the domain's DNS is at. */
  suggested: boolean;
};

/** The providers, the domain's own first, each with its connection. */
export function dnsProviderRows(
  host: DnsHost,
  connected: ReadonlySet<string>
): DnsProviderRow[] {
  const suggested = host.provider?.appSlug;
  const rows = host.connectable.map((provider) => ({
    ...provider,
    connected: connected.has(provider.appSlug),
    suggested: provider.appSlug === suggested,
  }));
  return [
    ...rows.filter((row) => row.suggested),
    ...rows.filter((row) => !row.suggested),
  ];
}

/** What the page says about where the domain's DNS is. */
export type DnsHostSummary =
  | { kind: 'connected'; name: string }
  | { kind: 'connect'; name: string }
  | { kind: 'manual'; name: string }
  | { kind: 'unknown' };

export function dnsHostSummary(
  host: DnsHost,
  connected: ReadonlySet<string>
): DnsHostSummary {
  if (host.provider) {
    return connected.has(host.provider.appSlug)
      ? { kind: 'connected', name: host.provider.name }
      : { kind: 'connect', name: host.provider.name };
  }
  if (host.hostName) return { kind: 'manual', name: host.hostName };
  return { kind: 'unknown' };
}

/**
 * The hostname to look up: the first one still waiting for DNS, else the
 * first one.
 */
export function hostnameToDetect(
  domains: readonly { hostname: string; state: 'pending' | 'active' }[]
): string | undefined {
  return (
    domains.find((domain) => domain.state === 'pending')?.hostname ??
    domains[0]?.hostname
  );
}
