import { describe, expect, it } from 'vitest';
import {
  dnsHostSummary,
  dnsProviderRows,
  hostnameToDetect,
} from './dns-providers';

const CONNECTABLE = [
  { name: 'Cloudflare', appSlug: 'cloudflare_api_key' },
  { name: 'Vercel', appSlug: 'vercel' },
  { name: 'DigitalOcean', appSlug: 'digital_ocean' },
];

describe('dnsProviderRows', () => {
  it('puts the domain’s own provider first and marks connections', () => {
    const rows = dnsProviderRows(
      { provider: CONNECTABLE[1], connectable: CONNECTABLE },
      new Set(['digital_ocean'])
    );
    expect(rows.map((row) => row.appSlug)).toEqual([
      'vercel',
      'cloudflare_api_key',
      'digital_ocean',
    ]);
    expect(rows[0].suggested).toBe(true);
    expect(rows[2].connected).toBe(true);
    expect(rows[1].connected).toBe(false);
  });
});

describe('dnsHostSummary', () => {
  it('says where the DNS is and whether the AI can add the record', () => {
    expect(
      dnsHostSummary(
        { provider: CONNECTABLE[0], connectable: CONNECTABLE },
        new Set()
      )
    ).toEqual({ kind: 'connect', name: 'Cloudflare' });
    expect(
      dnsHostSummary(
        { provider: CONNECTABLE[0], connectable: CONNECTABLE },
        new Set(['cloudflare_api_key'])
      )
    ).toEqual({ kind: 'connected', name: 'Cloudflare' });
    expect(
      dnsHostSummary(
        { hostName: 'GoDaddy', connectable: CONNECTABLE },
        new Set()
      )
    ).toEqual({ kind: 'manual', name: 'GoDaddy' });
    expect(dnsHostSummary({ connectable: CONNECTABLE }, new Set())).toEqual({
      kind: 'unknown',
    });
  });
});

describe('hostnameToDetect', () => {
  it('prefers a hostname still waiting for DNS', () => {
    expect(
      hostnameToDetect([
        { hostname: 'tools.example.com', state: 'active' },
        { hostname: 'offers.example.com', state: 'pending' },
      ])
    ).toBe('offers.example.com');
    expect(
      hostnameToDetect([{ hostname: 'tools.example.com', state: 'active' }])
    ).toBe('tools.example.com');
    expect(hostnameToDetect([])).toBeUndefined();
  });
});
