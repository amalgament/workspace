/**
 * Hostnames a team connects so its published apps are served at
 * `https://<host>/a/<slug>`: how their DNS records read on the page, and
 * when the page looks them up again. The server decides what is valid and
 * when a hostname is live.
 */

export type DomainState = 'pending' | 'active';

export type DnsRecord = {
  kind: 'CNAME' | 'TXT';
  name: string;
  value: string;
};

/** How often an open Domains page looks up a waiting hostname again. */
export const RECHECK_MS = 30_000;

/**
 * How long until the page checks this hostname again: every
 * {@link RECHECK_MS} while it waits for DNS, never once it is live.
 */
export function recheckInterval(
  state: DomainState | undefined
): number | false {
  return state === 'pending' ? RECHECK_MS : false;
}

const withoutDot = (name: string) => name.trim().replace(/\.$/, '');

/**
 * The zone a DNS provider usually manages for `hostname`: everything after
 * its first label (`tools.example.com` is in `example.com`). A two-label
 * hostname is its own zone. Registries like `co.uk` are not special-cased;
 * the full name is always shown beside the short one.
 */
function zoneOf(hostname: string): string {
  const labels = withoutDot(hostname).toLowerCase().split('.');
  return labels.length > 2 ? labels.slice(1).join('.') : labels.join('.');
}

/** A record as the page lists it: the full name, the name inside the zone, and the value to copy. */
export type RecordRow = {
  kind: DnsRecord['kind'];
  name: string;
  host: string;
  value: string;
};

/**
 * The records to add for `hostname`, CNAME first, each with the short host
 * most DNS providers ask for (`@` for the zone itself). Values are kept as
 * the server gave them, since they are copied exactly.
 */
export function recordRows(
  records: readonly DnsRecord[],
  hostname: string
): RecordRow[] {
  const zone = zoneOf(hostname);
  const rows = records.map((record) => {
    const name = withoutDot(record.name);
    const lower = name.toLowerCase();
    let host = name;
    if (lower === zone) host = '@';
    else if (lower.endsWith(`.${zone}`))
      host = name.slice(0, name.length - zone.length - 1);
    return { kind: record.kind, name, host, value: record.value };
  });

  const order = (kind: DnsRecord['kind']) => (kind === 'CNAME' ? 0 : 1);
  return rows.sort((a, b) => order(a.kind) - order(b.kind));
}

/**
 * The hostname in what someone typed or pasted: no scheme, path, port or
 * trailing dot, lowercased. Empty when nothing is left.
 */
export function hostnameFromInput(input: string): string {
  return withoutDot(
    input
      .trim()
      .replace(/^[a-z][a-z0-9+.-]*:\/\//i, '')
      .split(/[/?#]/)[0]
      .replace(/:\d+$/, '')
  ).toLowerCase();
}
